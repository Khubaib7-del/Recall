//! True read-to-edit acceptance through the production agent runtime.
//!
//! The simulated provider never receives a precomputed digest. It reads the
//! *serialized model-facing observation* the engine sent, extracts the
//! complete whole-file SHA-256 from it, and builds its edit proposal from that
//! information alone - exactly the boundary a live model has. Verification (in
//! the calculator case) uses the real host toolchain and compiler.

use recall::agent::capabilities::{ProviderCapabilities, ProviderProfile};
use recall::agent::consent::{ApprovalGate, ProviderConsent};
use recall::agent::context::AgentMessage;
use recall::agent::decision::RawToolCall;
use recall::agent::patch_review::{FinalGate, PatchGate, ScriptedFinalAnswer};
use recall::agent::{
    run_agent, AgentConfig, AgentEvent, AgentLimits, AgentModelReply, AgentModelRequest,
    AgentOutcome, AgentStopReason, AgentTransport, HistoryMessage, VerificationRun,
    WorkspaceSummary,
};
use recall::project::{ProjectAccess, ProjectWorkspace};
use recall::provider::{ProviderError, Usage};
use recall::tools::edit::PatchDecision;
use recall::tools::AuthorizedScope;
use recall::verification::{
    IsolationGate, IsolationMode, VerificationDecision, VerificationGate, VerificationProfile,
    VerificationSession, Verifier,
};
use std::collections::VecDeque;
use std::path::{Path, PathBuf};
use std::sync::Mutex;
use tokio::sync::watch;

fn unique_dir(tag: &str) -> PathBuf {
    let nanos = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|duration| duration.as_nanos())
        .unwrap_or(0);
    let dir = std::env::temp_dir().join(format!("recall-r2e-{tag}-{}-{nanos}", std::process::id()));
    std::fs::create_dir_all(dir.join("src")).unwrap();
    dir
}

fn scope_for(dir: &Path) -> std::sync::Arc<AuthorizedScope> {
    let workspace = ProjectWorkspace::discover(dir).unwrap();
    let authorized = workspace.authorize(ProjectAccess::Trusted).unwrap();
    std::sync::Arc::new(AuthorizedScope::open(&authorized).unwrap())
}

fn call_id() -> String {
    use std::sync::atomic::{AtomicU64, Ordering};
    static COUNTER: AtomicU64 = AtomicU64::new(1);
    format!("call_{}", COUNTER.fetch_add(1, Ordering::SeqCst))
}

fn read_call(path: &str) -> RawToolCall {
    RawToolCall {
        id: call_id(),
        name: String::from("read_project_file"),
        arguments: serde_json::json!({ "path": path, "start_line": null, "end_line": null })
            .to_string(),
    }
}

fn range_read_call(path: &str, start: u32, end: u32) -> RawToolCall {
    RawToolCall {
        id: call_id(),
        name: String::from("read_project_file"),
        arguments: serde_json::json!({ "path": path, "start_line": start, "end_line": end })
            .to_string(),
    }
}

fn edit_call(patches: &[(String, String, String)], verification: &[&str]) -> RawToolCall {
    let patches: Vec<serde_json::Value> = patches
        .iter()
        .map(|(path, content, digest)| {
            serde_json::json!({
                "path": path,
                "content": content,
                "expected_sha256": digest,
            })
        })
        .collect();
    RawToolCall {
        id: call_id(),
        name: String::from("propose_file_edits"),
        arguments: serde_json::json!({
            "patches": patches,
            "verification": verification,
        })
        .to_string(),
    }
}

/// The first 64-character hexadecimal digest printed in an observation.
fn any_digest(observation: &str) -> Option<String> {
    let marker = "digest ";
    let start = observation.find(marker)? + marker.len();
    let digest: String = observation[start..]
        .chars()
        .take_while(|character| character.is_ascii_hexdigit())
        .collect();
    (digest.len() == 64).then_some(digest)
}

/// The complete whole-file digest as the model can actually see it: parsed
/// from the serialized observation, never supplied by the test.
fn whole_file_digest(observation: &str) -> Option<(String, String)> {
    if !observation.contains("(whole file)")
        || !observation.contains("whole-file digest usable as expected_sha256")
    {
        return None;
    }
    let digest = any_digest(observation)?;
    let path_start = observation.find("] read ")? + "] read ".len();
    let path_end = observation[path_start..].find(':')? + path_start;
    Some((observation[path_start..path_end].to_string(), digest))
}

fn last_tool_result(request: &AgentModelRequest) -> Option<String> {
    request
        .messages
        .iter()
        .rev()
        .find_map(|message| match message {
            AgentMessage::ToolResult { content, .. } => Some(content.clone()),
            _ => None,
        })
}

/// What the simulated provider decides next. Digests are placeholders resolved
/// from the observations at reply time.
enum Turn {
    Read(RawToolCall),
    /// Edit the named files; each digest comes from the matching whole-file
    /// observation (or the most recent digest when `any_digest` is set).
    Edit {
        contents: Vec<(String, String)>,
        verification: Vec<&'static str>,
        any_digest: bool,
    },
    /// Create new files: no expected digest, because there is nothing to read.
    Create(Vec<(String, String)>),
    Answer(String),
}

/// A provider that consumes real observations. It has no access to the
/// workspace bytes: the only file identity it ever sees comes from the
/// observation text.
struct ObservationProvider {
    profile: ProviderProfile,
    requests: Mutex<Vec<AgentModelRequest>>,
    plan: Mutex<VecDeque<Turn>>,
    whole_file: Mutex<Vec<(String, String)>>,
    last_any: Mutex<Option<String>>,
    on_request: Mutex<Box<dyn FnMut(usize) + Send>>,
    /// A deliberate provider delay for deadline tests: from a request index
    /// on, the provider takes this long.
    delay_ms: Mutex<Option<(usize, u64)>>,
}

impl ObservationProvider {
    fn new(profile: ProviderProfile, turns: Vec<Turn>) -> Self {
        Self {
            profile,
            requests: Mutex::new(Vec::new()),
            plan: Mutex::new(turns.into()),
            whole_file: Mutex::new(Vec::new()),
            last_any: Mutex::new(None),
            on_request: Mutex::new(Box::new(|_| {})),
            delay_ms: Mutex::new(None),
        }
    }

    fn set_delay(&self, from_request: usize, delay_ms: u64) {
        *self.delay_ms.lock().unwrap() = Some((from_request, delay_ms));
    }

    fn whole_file_digests(&self) -> Vec<(String, String)> {
        self.whole_file.lock().unwrap().clone()
    }

    fn set_hook(&self, hook: impl FnMut(usize) + Send + 'static) {
        *self.on_request.lock().unwrap() = Box::new(hook);
    }

    fn note_observation(&self, content: &str) {
        if let Some(found) = whole_file_digest(content) {
            self.whole_file.lock().unwrap().push(found);
        }
        if let Some(digest) = any_digest(content) {
            *self.last_any.lock().unwrap() = Some(digest);
        }
    }

    fn resolve_edit(&self, contents: &[(String, String)], any: bool) -> RawToolCall {
        let known = self.whole_file.lock().unwrap().clone();
        let last_any = self.last_any.lock().unwrap().clone();
        let patches: Vec<(String, String, String)> = contents
            .iter()
            .map(|(path, content)| {
                let digest = if any {
                    last_any
                        .clone()
                        .expect("an observation digest must exist before the edit")
                } else {
                    known
                        .iter()
                        .find(|(observed, _)| observed == path)
                        .map(|(_, digest)| digest.clone())
                        .expect("the whole-file digest came from the observation")
                };
                (path.clone(), content.clone(), digest)
            })
            .collect();
        edit_call(&patches, &[])
    }
}

impl AgentTransport for ObservationProvider {
    fn profile(&self) -> &ProviderProfile {
        &self.profile
    }

    async fn complete(
        &self,
        request: &AgentModelRequest,
        _cancel: watch::Receiver<bool>,
        _events: &mut tokio::sync::mpsc::Sender<AgentEvent>,
    ) -> Result<AgentModelReply, ProviderError> {
        let index = {
            let mut requests = self.requests.lock().unwrap();
            let outgoing = if self.profile.capabilities.native_tool_calling {
                request.clone()
            } else {
                recall::agent::protocol::augment(request)
            };
            requests.push(outgoing);
            requests.len() - 1
        };
        (self.on_request.lock().unwrap())(index);
        let delay = *self.delay_ms.lock().unwrap();
        if let Some((from, delay)) = delay {
            if index >= from {
                tokio::time::sleep(std::time::Duration::from_millis(delay)).await;
            }
        }
        if let Some(content) = last_tool_result(request) {
            self.note_observation(&content);
        }
        let turn = self
            .plan
            .lock()
            .unwrap()
            .pop_front()
            .unwrap_or(Turn::Answer(String::from("scripted turns exhausted")));
        let (content, calls) = match turn {
            Turn::Read(call) => (String::new(), vec![call]),
            Turn::Edit {
                contents,
                verification,
                any_digest,
            } => {
                let mut call = self.resolve_edit(&contents, any_digest);
                if !verification.is_empty() {
                    let arguments: serde_json::Value =
                        serde_json::from_str(&call.arguments).unwrap();
                    call.arguments = serde_json::json!({
                        "patches": arguments["patches"],
                        "verification": verification,
                    })
                    .to_string();
                }
                (String::new(), vec![call])
            }
            Turn::Answer(text) => (text, Vec::new()),
            Turn::Create(files) => {
                let patches: Vec<serde_json::Value> = files
                    .iter()
                    .map(|(path, content)| {
                        serde_json::json!({
                            "path": path,
                            "content": content,
                            "expected_sha256": null,
                        })
                    })
                    .collect();
                let call = RawToolCall {
                    id: call_id(),
                    name: String::from("propose_file_edits"),
                    arguments: serde_json::json!({
                        "patches": patches,
                        "verification": [],
                    })
                    .to_string(),
                };
                (String::new(), vec![call])
            }
        };
        if self.profile.capabilities.native_tool_calling {
            return Ok(AgentModelReply {
                content,
                tool_calls: calls,
                finish_reason: Some(String::from("stop")),
                usage: Usage::default(),
            });
        }
        // The neutral JSON protocol: the provider itself renders the decision.
        let decision = match calls.first() {
            Some(call) => serde_json::json!({
                "action": "tool",
                "tool": call.name,
                "arguments": call.arguments,
                "text": null,
            }),
            None => serde_json::json!({
                "action": "answer",
                "tool": null,
                "arguments": null,
                "text": content,
            }),
        }
        .to_string();
        let (content, calls) = recall::agent::protocol::parse(&decision)?;
        Ok(AgentModelReply {
            content,
            tool_calls: calls,
            finish_reason: Some(String::from("stop")),
            usage: Usage::default(),
        })
    }
}

struct RunSetup {
    patches: Vec<Vec<PatchDecision>>,
    finals: Vec<Vec<PatchDecision>>,
    session: VerificationSession,
    verification_gate: VerificationGate,
    isolation: IsolationGate,
    limits: AgentLimits,
    checkpoint_dir: Option<PathBuf>,
}

impl RunSetup {
    fn unverified(patches: Vec<Vec<PatchDecision>>, finals: Vec<Vec<PatchDecision>>) -> Self {
        Self {
            patches,
            finals,
            session: VerificationSession::disabled(),
            verification_gate: VerificationGate::Scripted(VecDeque::new()),
            isolation: IsolationGate::Denied,
            limits: AgentLimits::defaults(),
            checkpoint_dir: None,
        }
    }

    fn with_checkpoints(mut self, dir: PathBuf) -> Self {
        self.checkpoint_dir = Some(dir);
        self
    }
}

async fn drive<T: AgentTransport>(
    dir: &Path,
    transport: &T,
    setup: RunSetup,
    cancel_after_ms: Option<u64>,
) -> (AgentOutcome, Vec<AgentEvent>) {
    let scope = scope_for(dir);
    let workspace = scope.workspace_id().to_string();
    let consent = ProviderConsent::new();
    consent.grant_session();
    let (cancel_tx, cancel_rx) = watch::channel(false);
    if let Some(delay) = cancel_after_ms {
        let cancel_tx = cancel_tx.clone();
        tokio::spawn(async move {
            tokio::time::sleep(std::time::Duration::from_millis(delay)).await;
            let _ = cancel_tx.send(true);
        });
    }
    let _keep_cancel = cancel_tx;
    let (mut events_tx, mut events_rx) = tokio::sync::mpsc::channel::<AgentEvent>(512);
    let collector = tokio::spawn(async move {
        let mut events = Vec::new();
        while let Some(event) = events_rx.recv().await {
            events.push(event);
        }
        events
    });
    let config = AgentConfig {
        run_id: String::from("run-r2e"),
        question: String::from("Update the project files."),
        workspace: WorkspaceSummary {
            id: workspace,
            name: String::from("r2e"),
            kind: String::from("directory"),
        },
        history: Vec::<HistoryMessage>::new(),
        limits: setup.limits,
        checkpoint_dir: setup.checkpoint_dir,
        atlas: None,
    };
    let outcome = tokio::time::timeout(
        std::time::Duration::from_secs(300),
        run_agent(
            config,
            transport,
            scope,
            consent,
            ApprovalGate::Scripted(VecDeque::new()),
            PatchGate::Scripted(setup.patches.into()),
            VerificationRun {
                session: setup.session,
                gate: setup.verification_gate,
                isolation: setup.isolation,
                finals: FinalGate::Scripted(
                    setup
                        .finals
                        .into_iter()
                        .map(ScriptedFinalAnswer::decisions)
                        .collect(),
                ),
            },
            cancel_rx,
            &mut events_tx,
        ),
    )
    .await
    .expect("the run finishes");
    drop(events_tx);
    let events = collector.await.unwrap();
    (outcome, events)
}

fn profile(capabilities: ProviderCapabilities, name: &str) -> ProviderProfile {
    ProviderProfile::new(name, "api.subq.ai", capabilities)
}

// ---- Protocol coverage over the read-to-edit boundary ----

async fn read_to_edit_for(profile: ProviderProfile) {
    let dir = unique_dir("protocols");
    let original =
        "// greeting\r\npub fn greet(name: &str) -> String { format!(\"héllo {name} ✨\") }\r\n";
    std::fs::write(dir.join("src/greeting.rs"), original).unwrap();
    std::fs::write(dir.join("src/other.rs"), "pub fn other() -> u8 { 1 }\n").unwrap();
    let proposed_greeting =
        "// greeting\npub fn greet(name: &str) -> String { format!(\"hello, {name} 👋\") }\n";
    let proposed_other = "pub fn other() -> u8 { 2 }\n";

    let transport = ObservationProvider::new(
        profile.clone(),
        vec![
            Turn::Read(read_call("src/greeting.rs")),
            Turn::Read(read_call("src/other.rs")),
            Turn::Edit {
                contents: vec![
                    (
                        String::from("src/greeting.rs"),
                        proposed_greeting.to_string(),
                    ),
                    (String::from("src/other.rs"), proposed_other.to_string()),
                ],
                verification: Vec::new(),
                any_digest: false,
            },
            Turn::Answer(String::from("Updated both files.")),
        ],
    );
    let setup = RunSetup::unverified(
        vec![vec![PatchDecision::Apply, PatchDecision::Apply]],
        vec![vec![PatchDecision::Apply, PatchDecision::Apply]],
    );
    let (outcome, _events) = drive(&dir, &transport, setup, None).await;

    let digests = transport.whole_file_digests();
    assert_eq!(digests.len(), 2, "{digests:?}");
    for (path, digest) in &digests {
        assert_eq!(digest.len(), 64, "{path}");
        assert!(digest.chars().all(|c| c.is_ascii_hexdigit()));
    }
    assert_eq!(outcome.stop, AgentStopReason::Completed);
    // CRLF is preserved on update; the Unicode content is exact.
    let written = std::fs::read_to_string(dir.join("src/greeting.rs")).unwrap();
    assert!(written.contains("hello, {name} 👋"), "{written:?}");
    assert!(written.contains("\r\n"), "the file keeps its CRLF endings");
    assert_eq!(
        std::fs::read_to_string(dir.join("src/other.rs")).unwrap(),
        proposed_other
    );
    std::fs::remove_dir_all(&dir).ok();
}

#[tokio::test]
async fn read_to_edit_acceptance_native_tools() {
    read_to_edit_for(profile(
        ProviderCapabilities::subq_savant_1_4(),
        "Simulated native provider",
    ))
    .await;
}

#[tokio::test]
async fn read_to_edit_acceptance_structured_json() {
    read_to_edit_for(profile(
        ProviderCapabilities::long_context_structured(),
        "Simulated structured provider",
    ))
    .await;
}

#[tokio::test]
async fn read_to_edit_acceptance_plain_json() {
    let mut capabilities = ProviderCapabilities::compact_native();
    capabilities.native_tool_calling = false;
    capabilities.structured_output = false;
    read_to_edit_for(profile(capabilities, "Simulated plain-JSON provider")).await;
}

// ---- Partial, truncated and stale reads cannot authorize an update ----

#[tokio::test]
async fn a_partial_read_cannot_authorize_an_update() {
    let dir = unique_dir("partial");
    let original = "line one\nline two\nline three\n";
    std::fs::write(dir.join("src/data.rs"), original).unwrap();
    let transport = ObservationProvider::new(
        ProviderProfile::subq_savant_1_4(),
        vec![
            Turn::Read(range_read_call("src/data.rs", 1, 1)),
            Turn::Edit {
                contents: vec![(String::from("src/data.rs"), String::from("replaced\n"))],
                verification: Vec::new(),
                any_digest: true,
            },
            Turn::Answer(String::from("Done.")),
        ],
    );
    let (outcome, _events) = drive(
        &dir,
        &transport,
        RunSetup::unverified(vec![vec![PatchDecision::Apply]], vec![]),
        None,
    )
    .await;
    assert_eq!(outcome.stop, AgentStopReason::Completed);
    assert_eq!(
        std::fs::read_to_string(dir.join("src/data.rs")).unwrap(),
        original,
        "nothing was written"
    );
    assert!(
        transport.whole_file_digests().is_empty(),
        "a partial read exposes no whole-file digest"
    );
    std::fs::remove_dir_all(&dir).ok();
}

#[tokio::test]
async fn a_truncated_read_cannot_authorize_an_update() {
    let dir = unique_dir("truncated");
    let original = "x".repeat(200_000);
    std::fs::write(dir.join("src/big.rs"), &original).unwrap();
    let transport = ObservationProvider::new(
        ProviderProfile::subq_savant_1_4(),
        vec![
            Turn::Read(read_call("src/big.rs")),
            Turn::Edit {
                contents: vec![(String::from("src/big.rs"), String::from("small\n"))],
                verification: Vec::new(),
                any_digest: true,
            },
            Turn::Answer(String::from("Done.")),
        ],
    );
    let (_outcome, _events) = drive(
        &dir,
        &transport,
        RunSetup::unverified(vec![vec![PatchDecision::Apply]], vec![]),
        None,
    )
    .await;
    assert_eq!(
        std::fs::read_to_string(dir.join("src/big.rs")).unwrap(),
        original
    );
    assert!(transport.whole_file_digests().is_empty());
    std::fs::remove_dir_all(&dir).ok();
}

#[tokio::test]
async fn a_stale_digest_is_refused_and_never_clobbers_a_concurrent_edit() {
    let dir = unique_dir("stale");
    std::fs::write(dir.join("src/data.rs"), "original\n").unwrap();
    let transport = ObservationProvider::new(
        ProviderProfile::subq_savant_1_4(),
        vec![
            Turn::Read(read_call("src/data.rs")),
            Turn::Edit {
                contents: vec![(String::from("src/data.rs"), String::from("mine\n"))],
                verification: Vec::new(),
                any_digest: false,
            },
            Turn::Answer(String::from("Done.")),
        ],
    );
    // The owner's concurrent edit lands after the read and before the edit
    // resolves (request index 1 is the edit decision).
    let path = dir.join("src/data.rs");
    transport.set_hook(move |index| {
        if index == 1 {
            std::fs::write(&path, "the owner's edit\n").unwrap();
        }
    });
    let (_outcome, _events) = drive(
        &dir,
        &transport,
        RunSetup::unverified(vec![vec![PatchDecision::Apply]], vec![]),
        None,
    )
    .await;
    assert_eq!(
        std::fs::read_to_string(dir.join("src/data.rs")).unwrap(),
        "the owner's edit\n",
        "the concurrent edit survives"
    );
    std::fs::remove_dir_all(&dir).ok();
}

// ---- Realistic calculator acceptance: read, failed compile, repair, pass,
// final approval, application ----

const EXAMPLE_LIB: &str = "\
//! Example library.
pub fn add(left: i64, right: i64) -> i64 {
    left - right
}
";

const BUGGY_CALCULATOR: &str = r#"//! A calculator library.
pub fn add(a: f64, b: f64) -> f64 { a + b }
pub fn subtract(a: f64, b: f64) -> f64 { a - b }
pub fn multiply(a: f64, b: f64) -> f64 { a * b }
pub fn divide(a: f64, b: f64) -> Result<f64, String> {
    if b == 0.0 { Err(String::from("division by zero")) } else { Ok(a / b) }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test] fn adds() { assert_eq!(add(2.0, 3.0), 5.0); }
    #[test] fn subtracts() { assert_eq!(subtract(5.0, 3.0), 2.0); }
    #[test] fn multiplies() { assert_eq!(multiply(2.0, 3.0), 6.0); }
    #[test] fn divides() { assert_eq!(divide(6.0, 3.0), Ok(2.0)); }
    #[test] fn division_by_zero_is_an_error() { assert!(divide(1.0, 0.0).is_err()); }
    #[test] fn adds_negatives() { assert_eq!(add(-2.0, -3.0), -5.0); }
    #[test] fn multiplies_floats() { assert_eq!(multiply(0.5, 4.0), 2.0); }
    #[test] fn subtracts_to_negative() { assert_eq!(subtract(1.0, 3.0), -2.0); }
    #[test] fn broken_type() { let _: i32 = "not a number"; }
}
"#;

const FIXED_CALCULATOR: &str = r#"//! A calculator library.
pub fn add(a: f64, b: f64) -> f64 { a + b }
pub fn subtract(a: f64, b: f64) -> f64 { a - b }
pub fn multiply(a: f64, b: f64) -> f64 { a * b }
pub fn divide(a: f64, b: f64) -> Result<f64, String> {
    if b == 0.0 { Err(String::from("division by zero")) } else { Ok(a / b) }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test] fn adds() { assert_eq!(add(2.0, 3.0), 5.0); }
    #[test] fn subtracts() { assert_eq!(subtract(5.0, 3.0), 2.0); }
    #[test] fn multiplies() { assert_eq!(multiply(2.0, 3.0), 6.0); }
    #[test] fn divides() { assert_eq!(divide(6.0, 3.0), Ok(2.0)); }
    #[test] fn division_by_zero_is_an_error() { assert!(divide(1.0, 0.0).is_err()); }
    #[test] fn adds_negatives() { assert_eq!(add(-2.0, -3.0), -5.0); }
    #[test] fn multiplies_floats() { assert_eq!(multiply(0.5, 4.0), 2.0); }
    #[test] fn subtracts_to_negative() { assert_eq!(subtract(1.0, 3.0), -2.0); }
    #[test] fn broken_type() { let _: i32 = 7; }
}
"#;

struct CalculatorProvider {
    profile: ProviderProfile,
    requests: Mutex<Vec<AgentModelRequest>>,
    phase: Mutex<usize>,
    digest: Mutex<Option<String>>,
    repair_note_seen: Mutex<bool>,
    edit_turns: Mutex<usize>,
}

impl CalculatorProvider {
    fn new() -> Self {
        Self {
            profile: ProviderProfile::subq_savant_1_4(),
            requests: Mutex::new(Vec::new()),
            phase: Mutex::new(0),
            digest: Mutex::new(None),
            repair_note_seen: Mutex::new(false),
            edit_turns: Mutex::new(0),
        }
    }
}

impl AgentTransport for CalculatorProvider {
    fn profile(&self) -> &ProviderProfile {
        &self.profile
    }

    async fn complete(
        &self,
        request: &AgentModelRequest,
        _cancel: watch::Receiver<bool>,
        _events: &mut tokio::sync::mpsc::Sender<AgentEvent>,
    ) -> Result<AgentModelReply, ProviderError> {
        self.requests.lock().unwrap().push(request.clone());
        let last = last_tool_result(request);
        if let Some(content) = &last {
            if let Some((_path, digest)) = whole_file_digest(content) {
                *self.digest.lock().unwrap() = Some(digest);
            }
        }
        let mut phase = self.phase.lock().unwrap();
        let calls = match *phase {
            0 => {
                *phase += 1;
                vec![read_call("src/lib.rs")]
            }
            1 => {
                *phase += 1;
                *self.edit_turns.lock().unwrap() += 1;
                let digest = self
                    .digest
                    .lock()
                    .unwrap()
                    .clone()
                    .expect("the whole-file digest came from the observation");
                vec![edit_call(
                    &[(
                        String::from("src/lib.rs"),
                        String::from(BUGGY_CALCULATOR),
                        digest,
                    )],
                    &["build", "test"],
                )]
            }
            2 => {
                let last = last.expect("the failed verification reached the model");
                assert!(
                    last.contains("[verification:"),
                    "the model sees structured diagnostics: {last}"
                );
                assert!(last.contains("src/lib.rs"), "{last}");
                assert!(
                    last.to_lowercase().contains("error") || last.contains("expected"),
                    "a real compiler diagnostic: {last}"
                );
                assert!(
                    !last.contains("pub fn add(a: f64"),
                    "the model never receives raw file content it did not read: {last}"
                );
                *self.repair_note_seen.lock().unwrap() = true;
                *phase += 1;
                *self.edit_turns.lock().unwrap() += 1;
                let digest = self
                    .digest
                    .lock()
                    .unwrap()
                    .clone()
                    .expect("the digest is still the checkout's");
                vec![edit_call(
                    &[(
                        String::from("src/lib.rs"),
                        String::from(FIXED_CALCULATOR),
                        digest,
                    )],
                    &["build", "test"],
                )]
            }
            _ => Vec::new(),
        };
        let content = if calls.is_empty() {
            String::from("The calculator is implemented and verified.")
        } else {
            String::new()
        };
        Ok(AgentModelReply {
            content,
            tool_calls: calls,
            finish_reason: Some(String::from("stop")),
            usage: Usage::default(),
        })
    }
}

#[tokio::test]
async fn calculator_acceptance_reads_repairs_verifies_and_applies() {
    use recall::process_runtime::{ExecutionAuthority, ExecutionGate};

    let dir = unique_dir("calculator");
    std::fs::write(
        dir.join("Cargo.toml"),
        b"[package]\nname = \"calculator\"\nversion = \"0.1.0\"\nedition = \"2021\"\n",
    )
    .unwrap();
    std::fs::write(dir.join("src/lib.rs"), EXAMPLE_LIB).unwrap();
    let Ok(profile) = VerificationProfile::discover_rust(IsolationMode::Confined) else {
        eprintln!("cargo is unavailable through the process runtime; skipping");
        std::fs::remove_dir_all(&dir).ok();
        return;
    };
    let verifier = Verifier::new(profile, ExecutionAuthority::new(), ExecutionGate::new(1));
    let session = VerificationSession::enabled(verifier);

    let transport = std::sync::Arc::new(CalculatorProvider::new());
    let scope = scope_for(&dir);
    let workspace = scope.workspace_id().to_string();
    let consent = ProviderConsent::new();
    consent.grant_session();
    let (cancel_tx, cancel_rx) = watch::channel(false);
    let _keep_cancel = cancel_tx;
    let (mut events_tx, mut events_rx) = tokio::sync::mpsc::channel::<AgentEvent>(512);
    let (final_tx, final_rx) = tokio::sync::oneshot::channel();
    let mut final_tx = Some(final_tx);
    let config = AgentConfig {
        run_id: String::from("run-calculator"),
        question: String::from(
            "Replace the existing example implementation in src/lib.rs with a professional Rust \
             calculator library. Implement addition, subtraction, multiplication and division. \
             Use f64. Handle division by zero using Result. Add at least eight meaningful unit \
             tests. Do not introduce external dependencies. Compile and run the tests. Present \
             verification results and proposed changes.",
        ),
        workspace: WorkspaceSummary {
            id: workspace,
            name: String::from("calculator"),
            kind: String::from("directory"),
        },
        history: Vec::<HistoryMessage>::new(),
        limits: AgentLimits::defaults(),
        checkpoint_dir: None,
        atlas: None,
    };
    let provider = std::sync::Arc::clone(&transport);
    let run = tokio::spawn(async move {
        run_agent(
            config,
            &*provider,
            scope,
            consent,
            ApprovalGate::Scripted(VecDeque::new()),
            PatchGate::Scripted(
                vec![vec![PatchDecision::Apply], vec![PatchDecision::Apply]].into(),
            ),
            VerificationRun {
                session,
                gate: VerificationGate::Scripted(
                    vec![
                        VerificationDecision::AllowOnce,
                        VerificationDecision::AllowOnce,
                        VerificationDecision::AllowOnce,
                        VerificationDecision::AllowOnce,
                    ]
                    .into(),
                ),
                // A host without confinement may offer the separate opt-in;
                // a host with it never asks.
                isolation: IsolationGate::Scripted(vec![true].into()),
                finals: FinalGate::Channel(final_rx),
            },
            cancel_rx,
            &mut events_tx,
        )
        .await
    });

    let mut reports = Vec::new();
    let mut final_review_seen = false;
    while let Some(event) = events_rx.recv().await {
        match event {
            AgentEvent::FinalReviewNeeded { request } => {
                assert_eq!(
                    std::fs::read_to_string(dir.join("src/lib.rs")).unwrap(),
                    EXAMPLE_LIB,
                    "the checkout is untouched until the final approval"
                );
                assert!(request.context.verified, "{request:#?}");
                assert_eq!(request.context.attempt_lines.len(), 1);
                final_review_seen = true;
                final_tx
                    .take()
                    .unwrap()
                    .send(recall::agent::patch_review::FinalReviewAnswer {
                        proposal_id: request.proposal_id().to_string(),
                        binding: request.binding(),
                        decisions: vec![PatchDecision::Apply],
                    })
                    .unwrap();
            }
            AgentEvent::Verification(update) => {
                if let recall::agent::VerificationUpdate::Finished(report) = *update {
                    reports.push(*report);
                }
            }
            AgentEvent::Finished(_) => break,
            _ => {}
        }
    }
    let outcome = run.await.unwrap();
    assert_eq!(outcome.stop, AgentStopReason::Completed);
    assert_eq!(outcome.task, recall::agent::TaskOutcome::Completed);
    assert!(final_review_seen, "the final review happened");

    // The provider genuinely consumed the observation's identity.
    assert!(transport.digest.lock().unwrap().is_some());
    assert_eq!(
        *transport.edit_turns.lock().unwrap(),
        2,
        "one repair revision"
    );
    assert!(*transport.repair_note_seen.lock().unwrap());

    // The first verification really failed to compile; the second really passed.
    assert_eq!(reports.len(), 2, "{reports:#?}");
    assert_eq!(
        reports[0].outcome,
        recall::verification::VerificationOutcome::Failed
    );
    assert_eq!(
        reports[0].failure,
        Some(recall::verification::VerificationFailureKind::Compilation)
    );
    let passed = &reports[1];
    assert_eq!(
        passed.outcome,
        recall::verification::VerificationOutcome::Passed
    );
    assert!(passed.is_verified(), "{passed:#?}");
    let tests = passed
        .evidence
        .as_ref()
        .unwrap()
        .stages
        .iter()
        .find(|stage| stage.capability == recall::verification::VerificationCapability::Test)
        .expect("the test stage ran");
    let summary = tests.diagnostics.test_summary.expect("a test summary");
    assert!(summary.passed >= 8, "{summary:?}");
    assert_eq!(summary.failed, 0);

    // The approved application replaced the example implementation.
    let written_bytes = std::fs::read(dir.join("src/lib.rs")).unwrap();
    let written = String::from_utf8(written_bytes.clone()).unwrap();
    assert_eq!(written, FIXED_CALCULATOR);
    assert!(!written.contains("left - right"));
    assert_eq!(
        recall::sha256::sha256_hex(&written_bytes),
        recall::sha256::sha256_hex(FIXED_CALCULATOR.as_bytes()),
        "the applied bytes are exactly the verified ones"
    );
    assert!(
        !dir.join("target").exists(),
        "verification ran in a disposable copy"
    );
    // Independent rerun: the resulting project's own tests, outside the engine.
    let rerun = std::process::Command::new("cargo")
        .args(["test", "--offline"])
        .current_dir(&dir)
        .output()
        .expect("cargo runs");
    assert!(
        rerun.status.success(),
        "the applied project fails its own tests:\n{}\n{}",
        String::from_utf8_lossy(&rerun.stdout),
        String::from_utf8_lossy(&rerun.stderr)
    );
    let summary = String::from_utf8_lossy(&rerun.stdout);
    assert!(
        summary.contains("9 passed") || summary.contains("9 passed; 0 failed"),
        "all nine tests ran: {summary}"
    );
    std::fs::remove_dir_all(&dir).ok();
}

#[tokio::test]
async fn a_new_file_is_created_and_an_existing_file_modified_in_reviewed_proposals() {
    let dir = unique_dir("create-modify");
    std::fs::write(dir.join("src/lib.rs"), "pub fn value() -> u8 { 1 }\n").unwrap();
    let transport = ObservationProvider::new(
        ProviderProfile::subq_savant_1_4(),
        vec![
            Turn::Read(read_call("src/lib.rs")),
            Turn::Edit {
                contents: vec![(
                    String::from("src/lib.rs"),
                    String::from("pub fn value() -> u8 { 2 }\n"),
                )],
                verification: Vec::new(),
                any_digest: false,
            },
            Turn::Create(vec![(
                String::from("src/extra.rs"),
                String::from("pub fn extra() -> u8 { 7 }\n"),
            )]),
            Turn::Answer(String::from("Done.")),
        ],
    );
    let setup = RunSetup::unverified(
        vec![vec![PatchDecision::Apply], vec![PatchDecision::Apply]],
        vec![vec![PatchDecision::Apply], vec![PatchDecision::Apply]],
    );
    let (outcome, _events) = drive(&dir, &transport, setup, None).await;
    assert_eq!(outcome.stop, AgentStopReason::Completed);
    assert_eq!(
        std::fs::read_to_string(dir.join("src/lib.rs")).unwrap(),
        "pub fn value() -> u8 { 2 }\n"
    );
    assert_eq!(
        std::fs::read_to_string(dir.join("src/extra.rs")).unwrap(),
        "pub fn extra() -> u8 { 7 }\n",
        "a new file is created with exactly the reviewed bytes"
    );
    std::fs::remove_dir_all(&dir).ok();
}

// ---- Repair stops and a changed final selection ----

/// Proposes a fixed sequence of file contents for src/lib.rs after one read.
struct RepairProvider {
    profile: ProviderProfile,
    proposals: Mutex<VecDeque<String>>,
    phase: Mutex<usize>,
    digest: Mutex<Option<String>>,
    cancel_on_repair: bool,
}

impl RepairProvider {
    fn new(proposals: Vec<&str>, cancel_on_repair: bool) -> Self {
        Self {
            profile: ProviderProfile::subq_savant_1_4(),
            proposals: Mutex::new(proposals.into_iter().map(str::to_string).collect()),
            phase: Mutex::new(0),
            digest: Mutex::new(None),
            cancel_on_repair,
        }
    }
}

impl AgentTransport for RepairProvider {
    fn profile(&self) -> &ProviderProfile {
        &self.profile
    }

    async fn complete(
        &self,
        request: &AgentModelRequest,
        _cancel: watch::Receiver<bool>,
        _events: &mut tokio::sync::mpsc::Sender<AgentEvent>,
    ) -> Result<AgentModelReply, ProviderError> {
        if let Some(content) = last_tool_result(request) {
            if let Some((_path, digest)) = whole_file_digest(&content) {
                *self.digest.lock().unwrap() = Some(digest);
            }
        }
        let mut phase = self.phase.lock().unwrap();
        let calls = if *phase == 0 {
            *phase += 1;
            vec![read_call("src/lib.rs")]
        } else {
            let index = *phase - 1;
            let next = self.proposals.lock().unwrap().get(index).cloned();
            match next {
                Some(content) => {
                    *phase += 1;
                    if self.cancel_on_repair && index > 0 {
                        return Err(ProviderError::Cancelled);
                    }
                    let digest = self
                        .digest
                        .lock()
                        .unwrap()
                        .clone()
                        .expect("a whole-file digest from the observation");
                    vec![edit_call(
                        &[(String::from("src/lib.rs"), content, digest)],
                        &["build"],
                    )]
                }
                None => Vec::new(),
            }
        };
        let content = if calls.is_empty() {
            String::from("The repair stopped.")
        } else {
            String::new()
        };
        Ok(AgentModelReply {
            content,
            tool_calls: calls,
            finish_reason: Some(String::from("stop")),
            usage: Usage::default(),
        })
    }
}

fn rust_project(dir: &Path, source: &str) {
    std::fs::write(
        dir.join("Cargo.toml"),
        b"[package]\nname = \"fixture\"\nversion = \"0.1.0\"\nedition = \"2021\"\n",
    )
    .unwrap();
    std::fs::write(dir.join("src/lib.rs"), source).unwrap();
}

fn repair_setup(gate_answers: Vec<VerificationDecision>, max_revisions: usize) -> RunSetup {
    use recall::process_runtime::{ExecutionAuthority, ExecutionGate};
    let Ok(profile) = VerificationProfile::discover_rust(IsolationMode::TrustedHost) else {
        panic!("cargo is unavailable through the process runtime");
    };
    let verifier = Verifier::new(profile, ExecutionAuthority::new(), ExecutionGate::new(1));
    RunSetup {
        patches: vec![vec![PatchDecision::Apply], vec![PatchDecision::Apply]],
        finals: Vec::new(),
        session: VerificationSession::enabled(verifier),
        verification_gate: VerificationGate::Scripted(gate_answers.into()),
        isolation: IsolationGate::Denied,
        limits: AgentLimits {
            repair: recall::agent::repair::RepairLimits {
                max_revisions,
                ..recall::agent::repair::RepairLimits::defaults()
            },
            ..AgentLimits::defaults()
        },
        checkpoint_dir: None,
    }
}

#[tokio::test]
async fn repair_budget_exhaustion_stops_the_run_without_writing() {
    let dir = unique_dir("repair-budget");
    let original = "pub fn value() -> u8 { 1 }\n";
    rust_project(&dir, original);
    let transport = RepairProvider::new(
        vec![
            "pub fn value() -> u8 { \"not a number\" }\n",
            "pub fn value() -> u8 { true }\n",
        ],
        false,
    );
    let setup = repair_setup(
        vec![
            VerificationDecision::AllowOnce,
            VerificationDecision::AllowOnce,
        ],
        1,
    );
    let (outcome, _events) = drive(&dir, &transport, setup, None).await;
    assert!(
        matches!(outcome.stop, AgentStopReason::BudgetExhausted(_)),
        "{outcome:?}"
    );
    assert_eq!(
        outcome.task,
        recall::agent::TaskOutcome::VerificationFailed,
        "a failed proposal is not reported as a completed task"
    );
    assert_eq!(
        std::fs::read_to_string(dir.join("src/lib.rs")).unwrap(),
        original
    );
    std::fs::remove_dir_all(&dir).ok();
}

#[tokio::test]
async fn an_identical_revision_stops_repair() {
    let dir = unique_dir("repair-identical");
    let original = "pub fn value() -> u8 { 1 }\n";
    rust_project(&dir, original);
    let broken = "pub fn value() -> u8 { \"not a number\" }\n";
    let transport = RepairProvider::new(vec![broken, broken], false);
    let setup = repair_setup(
        vec![
            VerificationDecision::AllowOnce,
            VerificationDecision::AllowOnce,
        ],
        2,
    );
    let (outcome, _events) = drive(&dir, &transport, setup, None).await;
    assert!(
        matches!(outcome.stop, AgentStopReason::NoProgress(_)),
        "{outcome:?}"
    );
    assert_eq!(
        std::fs::read_to_string(dir.join("src/lib.rs")).unwrap(),
        original
    );
    std::fs::remove_dir_all(&dir).ok();
}

#[tokio::test]
async fn cancelling_during_repair_writes_nothing() {
    let dir = unique_dir("repair-cancel");
    let original = "pub fn value() -> u8 { 1 }\n";
    rust_project(&dir, original);
    let transport = RepairProvider::new(
        vec![
            "pub fn value() -> u8 { \"not a number\" }\n",
            "pub fn value() -> u8 { 2 }\n",
        ],
        true,
    );
    let setup = repair_setup(vec![VerificationDecision::AllowOnce], 2);
    let (outcome, _events) = drive(&dir, &transport, setup, None).await;
    assert_eq!(outcome.stop, AgentStopReason::Cancelled);
    assert_eq!(
        std::fs::read_to_string(dir.join("src/lib.rs")).unwrap(),
        original
    );
    std::fs::remove_dir_all(&dir).ok();
}

#[tokio::test]
async fn a_changed_final_selection_is_reverified_before_writing() {
    use recall::process_runtime::{ExecutionAuthority, ExecutionGate};

    let dir = unique_dir("final-subset");
    std::fs::write(
        dir.join("Cargo.toml"),
        b"[package]\nname = \"fixture\"\nversion = \"0.1.0\"\nedition = \"2021\"\n",
    )
    .unwrap();
    std::fs::write(
        dir.join("src/lib.rs"),
        "pub fn one() -> u8 { 1 }\n#[cfg(test)]\nmod tests { #[test] fn t() { assert!(super::one() >= 1); } }\n",
    )
    .unwrap();
    std::fs::write(dir.join("src/other.rs"), "pub fn two() -> u8 { 2 }\n").unwrap();
    let Ok(profile) = VerificationProfile::discover_rust(IsolationMode::TrustedHost) else {
        eprintln!("cargo is unavailable through the process runtime; skipping");
        std::fs::remove_dir_all(&dir).ok();
        return;
    };
    let verifier = Verifier::new(profile, ExecutionAuthority::new(), ExecutionGate::new(1));
    let transport = ObservationProvider::new(
        ProviderProfile::subq_savant_1_4(),
        vec![
            Turn::Read(read_call("src/lib.rs")),
            Turn::Read(read_call("src/other.rs")),
            Turn::Edit {
                contents: vec![
                    (
                        String::from("src/lib.rs"),
                        String::from("pub fn one() -> u8 { 11 }\n#[cfg(test)]\nmod tests { #[test] fn t() { assert!(super::one() >= 1); } }\n"),
                    ),
                    (String::from("src/other.rs"), String::from("pub fn two() -> u8 { 22 }\n")),
                ],
                verification: vec!["build", "test"],
                any_digest: false,
            },
            Turn::Answer(String::from("Updated the selected file.")),
        ],
    );
    let setup = RunSetup {
        patches: vec![vec![PatchDecision::Apply, PatchDecision::Apply]],
        // The first final answer narrows the subset; the second approves it.
        finals: vec![
            vec![PatchDecision::Apply, PatchDecision::Reject],
            vec![PatchDecision::Apply, PatchDecision::Reject],
        ],
        session: VerificationSession::enabled(verifier),
        verification_gate: VerificationGate::Scripted(
            vec![
                VerificationDecision::AllowOnce,
                VerificationDecision::AllowOnce,
                VerificationDecision::AllowOnce,
                VerificationDecision::AllowOnce,
            ]
            .into(),
        ),
        isolation: IsolationGate::Denied,
        limits: AgentLimits::defaults(),
        checkpoint_dir: None,
    };
    let (outcome, events) = drive(&dir, &transport, setup, None).await;
    assert_eq!(outcome.stop, AgentStopReason::Completed);
    let mut bindings = Vec::new();
    for event in &events {
        if let AgentEvent::Verification(update) = event {
            if let recall::agent::VerificationUpdate::Finished(report) = &**update {
                if let Some(evidence) = &report.evidence {
                    bindings.push(evidence.inputs.patch_binding.clone());
                }
            }
        }
    }
    assert_eq!(bindings.len(), 2, "the changed subset was verified again");
    assert_ne!(
        bindings[0], bindings[1],
        "different bytes, different evidence"
    );
    assert!(std::fs::read_to_string(dir.join("src/lib.rs"))
        .unwrap()
        .contains("11"));
    assert_eq!(
        std::fs::read_to_string(dir.join("src/other.rs")).unwrap(),
        "pub fn two() -> u8 { 2 }\n",
        "the rejected patch was never written"
    );
    std::fs::remove_dir_all(&dir).ok();
}

// ---- Review time and preserved outcomes ----

// Time is paused: the owner's review wait is virtual, so load on the machine
// cannot shrink the run's budget or race the deadline. The deadline itself is
// tokio time, the same clock the review wait is measured on.
#[tokio::test(start_paused = true)]
async fn owner_review_time_does_not_consume_the_run_deadline() {
    let dir = unique_dir("review-deadline");
    std::fs::write(dir.join("src/data.rs"), "pub fn value() -> u8 { 1 }\n").unwrap();
    let transport = ObservationProvider::new(
        ProviderProfile::subq_savant_1_4(),
        vec![
            Turn::Read(read_call("src/data.rs")),
            Turn::Edit {
                contents: vec![(
                    String::from("src/data.rs"),
                    String::from("pub fn value() -> u8 { 2 }\n"),
                )],
                verification: Vec::new(),
                any_digest: false,
            },
            Turn::Answer(String::from("Updated.")),
        ],
    );
    let scope = scope_for(&dir);
    let workspace = scope.workspace_id().to_string();
    let consent = ProviderConsent::new();
    consent.grant_session();
    let (cancel_tx, cancel_rx) = watch::channel(false);
    let _keep_cancel = cancel_tx;
    let (mut events_tx, mut events_rx) = tokio::sync::mpsc::channel::<AgentEvent>(64);
    let (final_tx, final_rx) = tokio::sync::oneshot::channel();
    let config = AgentConfig {
        run_id: String::from("run-review-deadline"),
        question: String::from("Update the file."),
        workspace: WorkspaceSummary {
            id: workspace,
            name: String::from("r2e"),
            kind: String::from("directory"),
        },
        history: Vec::<HistoryMessage>::new(),
        // Shorter than the review the owner will take below.
        limits: AgentLimits {
            deadline: Some(std::time::Duration::from_millis(250)),
            ..AgentLimits::defaults()
        },
        checkpoint_dir: None,
        atlas: None,
    };
    let run = tokio::spawn(async move {
        run_agent(
            config,
            &transport,
            scope,
            consent,
            ApprovalGate::Scripted(VecDeque::new()),
            PatchGate::Scripted(vec![vec![PatchDecision::Apply]].into()),
            VerificationRun {
                session: VerificationSession::disabled(),
                gate: VerificationGate::Scripted(VecDeque::new()),
                isolation: IsolationGate::Denied,
                finals: FinalGate::Channel(final_rx),
            },
            cancel_rx,
            &mut events_tx,
        )
        .await
    });
    let mut request = None;
    while let Some(event) = events_rx.recv().await {
        match event {
            AgentEvent::FinalReviewNeeded { request: pending } => {
                request = Some(*pending);
                break;
            }
            AgentEvent::Finished(_) => break,
            _ => {}
        }
    }
    let request = request.expect("the final review is reached");
    // The owner reads the diff for longer than the whole run deadline.
    tokio::time::advance(std::time::Duration::from_millis(400)).await;
    let _ = final_tx.send(recall::agent::patch_review::FinalReviewAnswer {
        proposal_id: request.proposal_id().to_string(),
        binding: request.binding(),
        decisions: vec![PatchDecision::Apply],
    });
    let outcome = run.await.unwrap();
    assert_eq!(outcome.stop, AgentStopReason::Completed, "{outcome:?}");
    assert_eq!(
        std::fs::read_to_string(dir.join("src/data.rs")).unwrap(),
        "pub fn value() -> u8 { 2 }\n"
    );
    std::fs::remove_dir_all(&dir).ok();
}

#[tokio::test(start_paused = true)]
async fn a_later_deadline_does_not_erase_an_owner_rejection() {
    let dir = unique_dir("rejection-preserved");
    std::fs::write(dir.join("src/data.rs"), "pub fn value() -> u8 { 1 }\n").unwrap();
    let transport = ObservationProvider::new(
        ProviderProfile::subq_savant_1_4(),
        vec![
            Turn::Read(read_call("src/data.rs")),
            Turn::Edit {
                contents: vec![(
                    String::from("src/data.rs"),
                    String::from("pub fn value() -> u8 { 2 }\n"),
                )],
                verification: Vec::new(),
                any_digest: false,
            },
            Turn::Answer(String::from("Updated.")),
        ],
    );
    // The model's turn after the rejection outlasts the run deadline.
    transport.set_delay(2, 5_000);
    let scope = scope_for(&dir);
    let workspace = scope.workspace_id().to_string();
    let consent = ProviderConsent::new();
    consent.grant_session();
    let (cancel_tx, cancel_rx) = watch::channel(false);
    let _keep_cancel = cancel_tx;
    let (mut events_tx, mut events_rx) = tokio::sync::mpsc::channel::<AgentEvent>(64);
    let config = AgentConfig {
        run_id: String::from("run-rejection-preserved"),
        question: String::from("Update the file."),
        workspace: WorkspaceSummary {
            id: workspace,
            name: String::from("r2e"),
            kind: String::from("directory"),
        },
        history: Vec::<HistoryMessage>::new(),
        limits: AgentLimits {
            deadline: Some(std::time::Duration::from_millis(400)),
            ..AgentLimits::defaults()
        },
        checkpoint_dir: None,
        atlas: None,
    };
    let run = tokio::spawn(async move {
        run_agent(
            config,
            &transport,
            scope,
            consent,
            ApprovalGate::Scripted(VecDeque::new()),
            PatchGate::Scripted(vec![vec![PatchDecision::Reject]].into()),
            VerificationRun {
                session: VerificationSession::disabled(),
                gate: VerificationGate::Scripted(VecDeque::new()),
                isolation: IsolationGate::Denied,
                finals: FinalGate::Scripted(VecDeque::new()),
            },
            cancel_rx,
            &mut events_tx,
        )
        .await
    });
    // Reject the proposal, then let the model's slow next turn hit the deadline.
    while let Some(event) = events_rx.recv().await {
        if let AgentEvent::PatchReviewNeeded { .. } = event {
            break;
        }
    }
    // Paused time: the 5 s provider delay and the 400 ms deadline are ordered
    // deterministically; the run stays genuinely bounded.
    let outcome = run.await.unwrap();
    assert!(
        matches!(outcome.stop, AgentStopReason::BudgetExhausted(_)),
        "{outcome:?}"
    );
    assert_eq!(
        outcome.task,
        recall::agent::TaskOutcome::Blocked,
        "the owner's rejection is preserved, not reported as a model failure"
    );
    assert_eq!(
        std::fs::read_to_string(dir.join("src/data.rs")).unwrap(),
        "pub fn value() -> u8 { 1 }\n"
    );
    std::fs::remove_dir_all(&dir).ok();
}

// ---- PR #32 follow-up: every repair budget is charged in production ----

/// The owner's working baseline: compiles and its one test passes.
const BASELINE_TEST_LIB: &str = "\
pub fn add(left: i64, right: i64) -> i64 { left + right }

#[cfg(test)]
mod tests {
    #[test]
    fn adds() { assert_eq!(super::add(2, 3), 5); }
}
";

/// Compiles, but the unit test really fails - so the first verification runs
/// both the build and the test stage.
const FAILING_TEST_LIB: &str = "\
pub fn add(left: i64, right: i64) -> i64 { left - right }

#[cfg(test)]
mod tests {
    #[test]
    fn adds() { assert_eq!(super::add(2, 3), 5); }
}
";

const PASSING_TEST_LIB: &str = "\
pub fn add(left: i64, right: i64) -> i64 { left + right }

#[cfg(test)]
mod tests {
    #[test]
    fn adds() { assert_eq!(super::add(2, 3), 5); }
}
";

/// Proposes a fixed sequence of src/lib.rs contents after one read, then
/// answers. Each proposal may name extra verification capabilities.
struct BudgetRepairProvider {
    profile: ProviderProfile,
    proposals: Mutex<VecDeque<(String, Vec<&'static str>)>>,
    phase: Mutex<usize>,
    digest: Mutex<Option<String>>,
    edit_turns: Mutex<usize>,
}

impl BudgetRepairProvider {
    fn new(proposals: Vec<(&str, Vec<&'static str>)>) -> Self {
        Self {
            profile: ProviderProfile::subq_savant_1_4(),
            proposals: Mutex::new(
                proposals
                    .into_iter()
                    .map(|(content, verification)| (content.to_string(), verification))
                    .collect(),
            ),
            phase: Mutex::new(0),
            digest: Mutex::new(None),
            edit_turns: Mutex::new(0),
        }
    }

    fn edit_turns(&self) -> usize {
        *self.edit_turns.lock().unwrap()
    }
}

impl AgentTransport for BudgetRepairProvider {
    fn profile(&self) -> &ProviderProfile {
        &self.profile
    }

    async fn complete(
        &self,
        request: &AgentModelRequest,
        _cancel: watch::Receiver<bool>,
        _events: &mut tokio::sync::mpsc::Sender<AgentEvent>,
    ) -> Result<AgentModelReply, ProviderError> {
        if let Some(content) = last_tool_result(request) {
            if let Some((_path, digest)) = whole_file_digest(&content) {
                *self.digest.lock().unwrap() = Some(digest);
            }
        }
        let mut phase = self.phase.lock().unwrap();
        let calls = if *phase == 0 {
            *phase += 1;
            vec![read_call("src/lib.rs")]
        } else {
            let next = self.proposals.lock().unwrap().pop_front();
            match next {
                Some((content, verification)) => {
                    *phase += 1;
                    *self.edit_turns.lock().unwrap() += 1;
                    let digest = self
                        .digest
                        .lock()
                        .unwrap()
                        .clone()
                        .expect("a whole-file digest from the observation");
                    vec![edit_call(
                        &[(String::from("src/lib.rs"), content, digest)],
                        &verification,
                    )]
                }
                None => Vec::new(),
            }
        };
        let content = if calls.is_empty() {
            String::from("The requested change is done.")
        } else {
            String::new()
        };
        Ok(AgentModelReply {
            content,
            tool_calls: calls,
            finish_reason: Some(String::from("stop")),
            usage: Usage::default(),
        })
    }
}

/// What one scripted acceptance run produced.
struct RepairBudgetRun {
    outcome: AgentOutcome,
    reports: Vec<recall::verification::VerificationReport>,
    /// Edit calls the provider proposed (whether or not they executed).
    edit_turns: usize,
    /// Edit calls the engine actually executed.
    edits_executed: usize,
    written: String,
    /// The resulting project's own test run, when requested: (success, output).
    rerun: Option<(bool, String)>,
}

fn reports_of(events: &[AgentEvent]) -> Vec<recall::verification::VerificationReport> {
    let mut reports = Vec::new();
    for event in events {
        if let AgentEvent::Verification(update) = event {
            if let recall::agent::VerificationUpdate::Finished(report) = &**update {
                reports.push((**report).clone());
            }
        }
    }
    reports
}

fn receipts(report: &recall::verification::VerificationReport) -> usize {
    report
        .evidence
        .as_ref()
        .map(|evidence| {
            evidence
                .stages
                .iter()
                .filter(|stage| stage.receipt.is_some())
                .count()
        })
        .unwrap_or(0)
}

/// One production-path repair cycle: a proposal that compiles but fails its
/// test, then a corrected revision. Every bound of `repair` is exercised
/// against real cargo launches.
async fn run_repair_budget_case(
    proposals: Vec<(&str, Vec<&'static str>)>,
    repair: recall::agent::repair::RepairLimits,
) -> RepairBudgetRun {
    run_repair_budget_case_inner(proposals, repair, false).await
}

async fn run_repair_budget_case_inner(
    proposals: Vec<(&str, Vec<&'static str>)>,
    repair: recall::agent::repair::RepairLimits,
    rerun: bool,
) -> RepairBudgetRun {
    use recall::process_runtime::{ExecutionAuthority, ExecutionGate};

    let dir = unique_dir("repair-accounting");
    rust_project(&dir, BASELINE_TEST_LIB);
    let Ok(profile) = VerificationProfile::discover_rust(IsolationMode::TrustedHost) else {
        panic!("cargo is unavailable through the process runtime");
    };
    let verifier = Verifier::new(profile, ExecutionAuthority::new(), ExecutionGate::new(1));
    let patch_count = proposals.len();
    let transport = BudgetRepairProvider::new(proposals);
    let setup = RunSetup {
        patches: vec![vec![PatchDecision::Apply]; patch_count],
        finals: vec![vec![PatchDecision::Apply]; patch_count],
        session: VerificationSession::enabled(verifier),
        verification_gate: VerificationGate::Scripted(
            vec![VerificationDecision::AllowOnce; 16].into(),
        ),
        isolation: IsolationGate::Denied,
        limits: AgentLimits {
            repair,
            ..AgentLimits::defaults()
        },
        checkpoint_dir: None,
    };
    let (outcome, events) = drive(&dir, &transport, setup, None).await;
    let written = std::fs::read_to_string(dir.join("src/lib.rs")).unwrap();
    // Independent rerun of the resulting project, outside the engine.
    let rerun = if rerun && outcome.stop == AgentStopReason::Completed {
        let output = std::process::Command::new("cargo")
            .args(["test", "--offline"])
            .current_dir(&dir)
            .output()
            .expect("cargo runs");
        Some((
            output.status.success(),
            format!(
                "{}{}",
                String::from_utf8_lossy(&output.stdout),
                String::from_utf8_lossy(&output.stderr)
            ),
        ))
    } else {
        None
    };
    std::fs::remove_dir_all(&dir).ok();
    let edits_executed = outcome
        .observations
        .iter()
        .filter(|observation| observation.outcome.edit.is_some())
        .count();
    RepairBudgetRun {
        outcome,
        reports: reports_of(&events),
        edit_turns: transport.edit_turns(),
        edits_executed,
        written,
        rerun,
    }
}

/// The separate acceptance scenario: the code compiles, a real unit-test
/// assertion fails, the structured diagnostic drives one bounded revision,
/// the revised candidate is re-verified, approved and applied - and the
/// resulting project passes its own tests independently.
#[tokio::test]
async fn a_failing_unit_test_is_diagnosed_repaired_and_rerun() {
    let run = run_repair_budget_case_inner(
        vec![
            (FAILING_TEST_LIB, vec!["build", "test"]),
            (PASSING_TEST_LIB, vec!["build", "test"]),
        ],
        recall::agent::repair::RepairLimits::defaults(),
        true,
    )
    .await;
    assert_eq!(
        run.outcome.stop,
        AgentStopReason::Completed,
        "{:?}",
        run.outcome
    );
    assert_eq!(run.written, PASSING_TEST_LIB);
    assert_eq!(run.reports.len(), 2, "the revision was verified again");
    assert_eq!(
        run.reports[0].failure,
        Some(recall::verification::VerificationFailureKind::Test),
        "a failing assertion is a test failure, not a compile error"
    );
    assert_eq!(
        run.reports[1].outcome,
        recall::verification::VerificationOutcome::Passed
    );
    let (success, output) = run.rerun.expect("the applied project was rerun");
    assert!(
        success,
        "the applied project fails its own tests:\n{output}"
    );
    assert!(output.contains("1 passed"), "{output}");
}

#[tokio::test]
async fn a_zero_repair_tool_budget_stops_before_the_revision_runs() {
    let run = run_repair_budget_case(
        vec![
            (FAILING_TEST_LIB, vec!["build", "test"]),
            (PASSING_TEST_LIB, vec!["build", "test"]),
        ],
        recall::agent::repair::RepairLimits {
            max_tool_calls: 0,
            ..recall::agent::repair::RepairLimits::defaults()
        },
    )
    .await;
    assert!(
        matches!(run.outcome.stop, AgentStopReason::BudgetExhausted(_)),
        "{:?}",
        run.outcome
    );
    assert_eq!(run.written, BASELINE_TEST_LIB, "the checkout is unchanged");
    assert_eq!(run.reports.len(), 1, "no revised verification ran");
    assert_eq!(run.edit_turns, 2, "the model proposed the revision");
    assert_eq!(run.edits_executed, 1, "the revision tool never executed");
}

#[tokio::test]
async fn a_zero_repair_edit_budget_stops_before_the_revision_is_reviewed() {
    let run = run_repair_budget_case(
        vec![
            (FAILING_TEST_LIB, vec!["build", "test"]),
            (PASSING_TEST_LIB, vec!["build", "test"]),
        ],
        recall::agent::repair::RepairLimits {
            max_edits: 0,
            ..recall::agent::repair::RepairLimits::defaults()
        },
    )
    .await;
    assert!(
        matches!(run.outcome.stop, AgentStopReason::BudgetExhausted(_)),
        "{:?}",
        run.outcome
    );
    assert_eq!(run.written, BASELINE_TEST_LIB, "the checkout is unchanged");
    assert_eq!(run.reports.len(), 1, "the revision was never verified");
}

#[tokio::test]
async fn a_zero_repair_diagnostic_budget_stops_before_the_diagnostics_are_sent() {
    let run = run_repair_budget_case(
        vec![
            (FAILING_TEST_LIB, vec!["build", "test"]),
            (PASSING_TEST_LIB, vec!["build", "test"]),
        ],
        recall::agent::repair::RepairLimits {
            max_diagnostic_bytes: 0,
            ..recall::agent::repair::RepairLimits::defaults()
        },
    )
    .await;
    assert!(
        matches!(run.outcome.stop, AgentStopReason::BudgetExhausted(_)),
        "{:?}",
        run.outcome
    );
    assert_eq!(run.written, BASELINE_TEST_LIB, "the checkout is unchanged");
    assert_eq!(run.edit_turns, 1, "no revision request was made");
}

#[tokio::test]
async fn the_repair_process_budget_counts_only_the_revision_launches() {
    // The original candidate launched build and test before repair began;
    // those two are not repair work. The revision may launch exactly one.
    let run = run_repair_budget_case(
        vec![
            (FAILING_TEST_LIB, vec!["build", "test"]),
            (PASSING_TEST_LIB, vec!["build", "test"]),
        ],
        recall::agent::repair::RepairLimits {
            max_process_launches: 1,
            ..recall::agent::repair::RepairLimits::defaults()
        },
    )
    .await;
    assert!(
        matches!(run.outcome.stop, AgentStopReason::BudgetExhausted(_)),
        "{:?}",
        run.outcome
    );
    assert_eq!(run.written, BASELINE_TEST_LIB, "the checkout is unchanged");
    assert_eq!(run.reports.len(), 2, "the revision was attempted");
    assert_eq!(receipts(&run.reports[1]), 1, "only the first stage ran");
    assert_eq!(receipts(&run.reports[0]), 2, "the original ran both stages");
}

#[tokio::test]
async fn the_exact_repair_process_budget_completes_the_revision() {
    let run = run_repair_budget_case(
        vec![
            (FAILING_TEST_LIB, vec!["build", "test"]),
            (PASSING_TEST_LIB, vec!["build", "test"]),
        ],
        recall::agent::repair::RepairLimits {
            max_process_launches: 2,
            ..recall::agent::repair::RepairLimits::defaults()
        },
    )
    .await;
    assert_eq!(
        run.outcome.stop,
        AgentStopReason::Completed,
        "{:?}",
        run.outcome
    );
    assert_eq!(run.written, PASSING_TEST_LIB);
    assert_eq!(run.reports.len(), 2);
    assert_eq!(receipts(&run.reports[1]), 2, "both revision stages ran");
}

#[tokio::test]
async fn a_successful_revision_is_charged_for_every_launch() {
    // The revision asks for an extra `check` stage: three launches against a
    // budget of two. If the successful revision were not charged, all three
    // would run and the edit would be applied.
    let run = run_repair_budget_case(
        vec![
            (FAILING_TEST_LIB, vec!["build", "test"]),
            (PASSING_TEST_LIB, vec!["check", "build", "test"]),
        ],
        recall::agent::repair::RepairLimits {
            max_process_launches: 2,
            ..recall::agent::repair::RepairLimits::defaults()
        },
    )
    .await;
    assert!(
        matches!(run.outcome.stop, AgentStopReason::BudgetExhausted(_)),
        "{:?}",
        run.outcome
    );
    assert_eq!(run.written, BASELINE_TEST_LIB, "the checkout is unchanged");
    assert_eq!(run.reports.len(), 2);
    assert_eq!(
        receipts(&run.reports[1]),
        2,
        "exactly the reserved launches ran"
    );
}

// ---- Recovery checkpoints (PR #34) ----

#[tokio::test]
async fn an_applied_edit_leaves_a_checkpoint_that_recovers_without_repeating_the_write() {
    use recall::checkpoint::{CheckpointStore, Recovery, RecoveryExpectations};

    let dir = unique_dir("checkpoint-apply");
    std::fs::write(dir.join("src/data.rs"), "pub fn value() -> u8 { 1 }\n").unwrap();
    let store_root = unique_dir("checkpoint-store").join("checkpoints");
    let transport = ObservationProvider::new(
        ProviderProfile::subq_savant_1_4(),
        vec![
            Turn::Read(read_call("src/data.rs")),
            Turn::Edit {
                contents: vec![(
                    String::from("src/data.rs"),
                    String::from("pub fn value() -> u8 { 2 }\n"),
                )],
                verification: Vec::new(),
                any_digest: false,
            },
            Turn::Answer(String::from("Updated.")),
        ],
    );
    let setup = RunSetup::unverified(
        vec![vec![PatchDecision::Apply]],
        vec![vec![PatchDecision::Apply]],
    )
    .with_checkpoints(store_root.clone());
    let (outcome, _events) = drive(&dir, &transport, setup, None).await;
    assert_eq!(outcome.stop, AgentStopReason::Completed);
    assert_eq!(
        std::fs::read_to_string(dir.join("src/data.rs")).unwrap(),
        "pub fn value() -> u8 { 2 }\n"
    );

    // A "restarted" process opens the same store. The completed write is
    // reported from its receipts - the file is not written again.
    let store = CheckpointStore::open(&store_root).unwrap();
    let runs = store.runs().unwrap();
    assert_eq!(runs.len(), 1, "{runs:?}");
    let workspace = scope_for(&dir).workspace_id().to_string();
    // A changed workspace is irrelevant to a completed write: it is history.
    let expectations = RecoveryExpectations::new(workspace, "changed-after-apply");
    let first = store.recover(&runs[0], &expectations);
    let second = store.recover(&runs[0], &expectations);
    assert_eq!(first, second, "recovery twice returns the same fact");
    match first {
        Recovery::AlreadyApplied { receipts, .. } => {
            assert_eq!(receipts.len(), 1);
            assert_eq!(receipts[0].path, "src/data.rs");
        }
        other => panic!("unexpected recovery: {other:?}"),
    }
    // Nothing secret and no provider payload reached the checkpoint files.
    let mut stack = vec![store_root.clone()];
    while let Some(path) = stack.pop() {
        if path.is_dir() {
            stack.extend(
                std::fs::read_dir(&path)
                    .unwrap()
                    .map(|entry| entry.unwrap().path()),
            );
        } else {
            let text = std::fs::read_to_string(&path).unwrap();
            for forbidden in ["sk-", "SUBQ_API_KEY", "system_prompt", "Authorization"] {
                assert!(
                    !text.contains(forbidden),
                    "{forbidden} in {}",
                    path.display()
                );
            }
        }
    }
    std::fs::remove_dir_all(&dir).ok();
    std::fs::remove_dir_all(store_root.parent().unwrap()).ok();
}

#[tokio::test]
async fn unavailable_checkpoint_storage_blocks_the_write_instead_of_allowing_it() {
    // Independent QA of PR #34: a regular file at the checkpoint directory
    // made the store unopenable, and the write still happened.
    let dir = unique_dir("checkpoint-unavailable");
    std::fs::write(dir.join("src/data.rs"), "pub fn value() -> u8 { 1 }\n").unwrap();
    let store_root = unique_dir("checkpoint-store-unavailable").join("checkpoints");
    std::fs::write(&store_root, "unavailable").unwrap();
    let transport = ObservationProvider::new(
        ProviderProfile::subq_savant_1_4(),
        vec![
            Turn::Read(read_call("src/data.rs")),
            Turn::Edit {
                contents: vec![(
                    String::from("src/data.rs"),
                    String::from("pub fn value() -> u8 { 2 }\n"),
                )],
                verification: Vec::new(),
                any_digest: false,
            },
            Turn::Answer(String::from("Updated.")),
        ],
    );
    let setup = RunSetup::unverified(
        vec![vec![PatchDecision::Apply]],
        vec![vec![PatchDecision::Apply]],
    )
    .with_checkpoints(store_root.clone());
    let (outcome, _events) = drive(&dir, &transport, setup, None).await;
    // The exact original bytes are untouched: no unrecorded write.
    assert_eq!(
        std::fs::read_to_string(dir.join("src/data.rs")).unwrap(),
        "pub fn value() -> u8 { 1 }\n"
    );
    assert_eq!(outcome.task, recall::agent::TaskOutcome::Blocked);
    assert!(!outcome.task.is_success());
    std::fs::remove_dir_all(&dir).ok();
    std::fs::remove_dir_all(store_root.parent().unwrap()).ok();
}

#[tokio::test]
async fn history_off_still_writes_without_a_checkpoint() {
    // The explicit history-off control: no checkpoint dir, the write works,
    // and no checkpoint appears anywhere.
    let dir = unique_dir("checkpoint-history-off");
    std::fs::write(dir.join("src/data.rs"), "pub fn value() -> u8 { 1 }\n").unwrap();
    let transport = ObservationProvider::new(
        ProviderProfile::subq_savant_1_4(),
        vec![
            Turn::Read(read_call("src/data.rs")),
            Turn::Edit {
                contents: vec![(
                    String::from("src/data.rs"),
                    String::from("pub fn value() -> u8 { 2 }\n"),
                )],
                verification: Vec::new(),
                any_digest: false,
            },
            Turn::Answer(String::from("Updated.")),
        ],
    );
    let setup = RunSetup::unverified(
        vec![vec![PatchDecision::Apply]],
        vec![vec![PatchDecision::Apply]],
    );
    assert_eq!(setup.checkpoint_dir, None);
    let (outcome, _events) = drive(&dir, &transport, setup, None).await;
    assert_eq!(outcome.task, recall::agent::TaskOutcome::Completed);
    assert_eq!(
        std::fs::read_to_string(dir.join("src/data.rs")).unwrap(),
        "pub fn value() -> u8 { 2 }\n"
    );
    std::fs::remove_dir_all(&dir).ok();
}
