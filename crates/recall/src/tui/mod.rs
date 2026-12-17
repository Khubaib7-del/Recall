//! Terminal interface: a Ratatui front end over the shared application layer.
//!
//! The reducer in [`app`] is pure. This module owns the event loop: it draws,
//! polls for input, dispatches ticks only while something animates and
//! executes the effects the reducer returns. Network calls run as tasks on one
//! shared Tokio runtime owned here - never in the renderer - and feed a
//! bounded async channel. Cancellation is per request generation, so a
//! cancelled request can never block or corrupt the next one.

pub mod actions;
pub mod app;
pub mod clipboard;
pub mod commands;
pub mod input;
pub mod layout;
pub mod markdown;
pub mod masked;
pub mod preferences;
pub mod render;
pub mod silk;
pub mod silk_data;
pub mod terminal;
pub mod text;
pub mod theme;

use crate::agent::consent::{ApprovalDecision, ApprovalGate, ProviderConsent};
use crate::agent::patch_review::PatchGate;
use crate::agent::{
    run_agent, AgentConfig, AgentEvent, AgentLimits, AgentOutcome, AgentStopReason, HistoryMessage,
    HistoryRole, WorkspaceSummary,
};
use crate::async_transport::{AsyncSubqTransport, StreamEvent, SubqAgentTransport, TimeoutPolicy};
use crate::auth::{AuthState, CredentialStatus, SaveChoice};
use crate::chat::Message;
use crate::provider::ProviderError;
use crate::session_store::{HistoryMode, SessionStore};
use crate::tui::clipboard::Clipboard as _;
use app::{AppEvent, AppState, ChatOutcome, Effect, FailureKind, Screen};
use std::io;
use std::time::Instant;
use theme::Theme;
use tokio::sync::mpsc::{self as async_mpsc, Receiver as AsyncReceiver, Sender as AsyncSender};
use tokio::sync::watch;

/// Bounded queue between workers and the UI. Senders await capacity, so no
/// streamed text is ever dropped during normal backpressure.
pub const EVENT_QUEUE: usize = 1024;

/// Bounded queue between one agent run and the UI.
pub const AGENT_EVENT_QUEUE: usize = 256;

/// Longest the loop waits for terminal input before checking the worker
/// channel again. Without it an idle screen would never process a tool result
/// or a late run event that arrives while no key is pressed.
pub const IDLE_POLL: std::time::Duration = std::time::Duration::from_millis(250);

/// How stale the launch-relative clock may be before an input event is
/// preceded by a fresh tick. The reducer timestamps requests with it.
pub const CLOCK_FRESHNESS: std::time::Duration = std::time::Duration::from_millis(50);

/// Whether an animation tick is due. Shared by the event loop and its tests,
/// so continuous input can never starve the clock by policy.
pub fn tick_due(
    interval: Option<std::time::Duration>,
    since_last_tick: std::time::Duration,
) -> bool {
    interval.is_some_and(|interval| since_last_tick >= interval)
}

/// Whether the launch-relative clock is too stale to timestamp new input.
pub fn clock_stale(since_last_tick: std::time::Duration) -> bool {
    since_last_tick >= CLOCK_FRESHNESS
}

/// Map the credential service's status to what the header may claim.
pub fn connection_from(auth: &AuthState) -> app::ConnectionView {
    match auth.status() {
        CredentialStatus::Absent => app::ConnectionView::offline(),
        CredentialStatus::Present => app::ConnectionView::stored(),
        CredentialStatus::Verified => app::ConnectionView::verified(),
        CredentialStatus::Rejected => app::ConnectionView::rejected(),
        CredentialStatus::TemporarilyUnavailable => app::ConnectionView::stored(),
    }
}

fn failure_kind(error: &ProviderError) -> FailureKind {
    match error {
        ProviderError::Unauthorized => FailureKind::Unauthorized,
        ProviderError::Throttled => FailureKind::Throttled,
        ProviderError::Timeout => FailureKind::Timeout,
        ProviderError::Network(_) => FailureKind::Network,
        ProviderError::ServerError(_) => FailureKind::Server,
        _ => FailureKind::Other,
    }
}

/// Forward stream events to the UI with backpressure that cancellation can
/// interrupt. Owns one generation's cancellation receiver.
async fn forward_events(
    mut events: async_mpsc::Receiver<StreamEvent>,
    ui: AsyncSender<AppEvent>,
    mut cancel: watch::Receiver<bool>,
    request_id: u64,
) {
    loop {
        tokio::select! {
            biased;
            _ = cancel.changed() => break,
            event = events.recv() => match event {
                Some(StreamEvent::Delta(text)) => {
                    let event = AppEvent::ChatDelta { request_id, text };
                    if ui.send(event).await.is_err() { break; }
                }
                Some(StreamEvent::Usage(usage)) => {
                    let event = AppEvent::ChatUsage { request_id, usage };
                    if ui.send(event).await.is_err() { break; }
                }
                None => break,
            },
        }
    }
}

/// Owns the shared runtime and the cancellation handle of the active request.
///
/// Dispatching never joins or waits: the previous generation is signalled and
/// abandoned, and its tasks end on their own when the request future drops.
struct Worker {
    runtime: Option<tokio::runtime::Runtime>,
    transport: AsyncSubqTransport,
    ui: AsyncSender<AppEvent>,
    cancel: Option<watch::Sender<bool>>,
    /// Active project tool generation: request identity and its token.
    tool_cancel: Option<(u64, crate::tools::Cancellation)>,
    /// Pending provider-consent answer for the active agent run.
    approval: Option<(u64, tokio::sync::oneshot::Sender<ApprovalDecision>)>,
    /// Pending patch-review answer for the active agent run.
    patch_review: Option<(
        u64,
        tokio::sync::oneshot::Sender<crate::tools::edit::PatchReviewAnswer>,
    )>,
    /// Pending final write approval for the active agent run.
    final_review: Option<(
        u64,
        tokio::sync::oneshot::Sender<crate::agent::patch_review::FinalReviewAnswer>,
    )>,
    /// Pending verification execution decisions for the active agent run.
    verification: Option<(u64, tokio::sync::mpsc::Sender<app::VerificationChoice>)>,
    /// Pending unconfined-execution opt-in answer for the active agent run.
    isolation: Option<(u64, tokio::sync::mpsc::Sender<bool>)>,
    /// Shared across runs so a session execution approval outlives one run.
    execution_authority: crate::process_runtime::ExecutionAuthority,
    execution_gate: crate::process_runtime::ExecutionGate,
    /// Root for recovery checkpoints; `None` in tests and history-off sessions.
    checkpoint_root: Option<std::path::PathBuf>,
    /// Mirrors the current history mode: checkpoints are conversation history.
    checkpoints_enabled: bool,
    /// This workspace's Atlas graph session, shared by runs and `/atlas`.
    atlas: crate::agent::atlas::AtlasHandle,
    /// Run slow OS and disk operations on the blocking pool instead of the
    /// interface thread. Off in unit tests, where `execute` stays synchronous
    /// and deterministic; the production event loop turns it on.
    defer: bool,
    /// Latest credential decision, shared with in-flight background writes so
    /// a slower earlier write is skipped instead of overwriting a newer key.
    credential_generation: std::sync::Arc<std::sync::atomic::AtomicU64>,
    /// Constructor for the credential store used by background writes. The
    /// production default is the OS keyring; tests substitute a fake so no
    /// real credential is ever touched.
    credential_store:
        std::sync::Arc<dyn Fn() -> Box<dyn crate::auth::CredentialStore + Send> + Send + Sync>,
}

impl Worker {
    fn new(transport: AsyncSubqTransport, ui: AsyncSender<AppEvent>) -> Self {
        let runtime = tokio::runtime::Builder::new_multi_thread()
            .worker_threads(2)
            .enable_all()
            .build()
            .expect("a Tokio runtime can be created");
        Self {
            runtime: Some(runtime),
            transport,
            ui,
            cancel: None,
            tool_cancel: None,
            approval: None,
            patch_review: None,
            final_review: None,
            verification: None,
            isolation: None,
            execution_authority: crate::process_runtime::ExecutionAuthority::new(),
            execution_gate: crate::process_runtime::ExecutionGate::new(1),
            checkpoint_root: None,
            checkpoints_enabled: true,
            atlas: crate::agent::atlas::new_handle(),
            defer: false,
            credential_generation: std::sync::Arc::new(std::sync::atomic::AtomicU64::new(0)),
            credential_store: std::sync::Arc::new(|| Box::new(crate::auth::KeyringStore::new())),
        }
    }

    /// Run one slow operation on the blocking pool and deliver its answer as
    /// a `Background` event. The interface thread never waits for it.
    fn background(&mut self, job: impl FnOnce() -> app::BackgroundResult + Send + 'static) {
        let ui = self.ui.clone();
        self.runtime
            .as_ref()
            .expect("runtime lives until drop")
            .spawn_blocking(move || {
                let result = job();
                let _ = ui.blocking_send(AppEvent::Background(Box::new(result)));
            });
    }

    fn dispatch(&mut self, request_id: u64, messages: Vec<Message>, key: Option<String>) {
        // Cancel the previous generation; never wait for it.
        self.cancel_active();
        let (cancel_tx, cancel_rx) = watch::channel(false);
        self.cancel = Some(cancel_tx);
        let transport = self.transport.clone();
        let ui = self.ui.clone();
        self.runtime
            .as_ref()
            .expect("runtime lives until drop")
            .spawn(async move {
                let (mut event_tx, event_rx) = async_mpsc::channel::<StreamEvent>(256);
                let forwarder = tokio::spawn(forward_events(
                    event_rx,
                    ui.clone(),
                    cancel_rx.clone(),
                    request_id,
                ));
                let started = Instant::now();
                let result = match key {
                    Some(key) => {
                        transport
                            .stream(&messages, &key, cancel_rx, &mut event_tx)
                            .await
                    }
                    None => Err(ProviderError::MissingKey),
                };
                drop(event_tx);
                let _ = forwarder.await;
                let elapsed_ms = started.elapsed().as_millis() as u64;
                let event = match result {
                    Ok(()) => AppEvent::ChatFinished {
                        request_id,
                        outcome: ChatOutcome::Completed,
                        usage: None,
                        elapsed_ms,
                    },
                    Err(ProviderError::Cancelled) => AppEvent::ChatFinished {
                        request_id,
                        outcome: ChatOutcome::Cancelled(app::CancelReason::Superseded),
                        usage: None,
                        elapsed_ms,
                    },
                    Err(error) => AppEvent::ChatFinished {
                        request_id,
                        outcome: ChatOutcome::Failed {
                            message: error.to_string(),
                            kind: failure_kind(&error),
                        },
                        usage: None,
                        elapsed_ms,
                    },
                };
                let _ = ui.send(event).await;
            });
    }

    /// Read this workspace's durable checkpoints off the UI thread.
    fn discover_recoveries(&mut self, workspace_id: String, workspace_root: std::path::PathBuf) {
        let root = self
            .checkpoint_root
            .clone()
            .filter(|_| self.checkpoints_enabled);
        let ui = self.ui.clone();
        self.runtime
            .as_ref()
            .expect("runtime lives until drop")
            .spawn(async move {
                let result = tokio::task::spawn_blocking(move || {
                    let Some(root) = root else {
                        return Err(String::from("history is off"));
                    };
                    let store = crate::checkpoint::CheckpointStore::open(&root)?;
                    let runs = store.for_workspace(&workspace_id)?;
                    Ok(runs
                        .into_iter()
                        .map(|(run, _record)| store.inspect(&run, &workspace_root, None))
                        .collect())
                })
                .await;
                let event = match result {
                    Ok(Ok(entries)) => AppEvent::RecoveriesLoaded {
                        entries,
                        error: None,
                    },
                    Ok(Err(error)) => AppEvent::RecoveriesLoaded {
                        entries: Vec::new(),
                        error: Some(error),
                    },
                    Err(error) => AppEvent::RecoveriesLoaded {
                        entries: Vec::new(),
                        error: Some(format!("checkpoint scan failed: {error}")),
                    },
                };
                let _ = ui.send(event).await;
            });
    }

    /// Establish the truth of one interrupted write. Records only the
    /// checkpoint; it never writes to the workspace.
    fn reconcile_recovery(&mut self, run_id: String, workspace_root: std::path::PathBuf) {
        let root = self
            .checkpoint_root
            .clone()
            .filter(|_| self.checkpoints_enabled);
        let ui = self.ui.clone();
        self.runtime
            .as_ref()
            .expect("runtime lives until drop")
            .spawn(async move {
                let task = run_id.clone();
                let result = tokio::task::spawn_blocking(move || {
                    let Some(root) = root else {
                        return Err(String::from("history is off"));
                    };
                    let store = crate::checkpoint::CheckpointStore::open(&root)?;
                    Ok(store.reconcile(&task, &workspace_root))
                })
                .await;
                let event = match result {
                    Ok(Ok(inspection)) => AppEvent::RecoveryUpdated(Box::new(inspection)),
                    Ok(Err(error)) => AppEvent::RecoveryUpdated(Box::new(
                        crate::checkpoint::RecoveryInspection::error(&run_id, error),
                    )),
                    Err(error) => AppEvent::RecoveryUpdated(Box::new(
                        crate::checkpoint::RecoveryInspection::error(
                            &run_id,
                            format!("recovery failed: {error}"),
                        ),
                    )),
                };
                let _ = ui.send(event).await;
            });
    }

    fn cancel_active(&mut self) {
        if let Some(cancel) = self.cancel.take() {
            let _ = cancel.send(true);
        }
        // Dropping a pending prompt sender resolves it as a rejection.
        self.approval = None;
        self.patch_review = None;
        self.final_review = None;
        self.verification = None;
        self.isolation = None;
    }

    /// Run one read-only project tool on the blocking pool with cooperative
    /// cancellation. The previous tool generation is cancelled, never joined.
    fn dispatch_tool(
        &mut self,
        request_id: u64,
        request: crate::tools::ToolRequest,
        project_dir: std::path::PathBuf,
        workspace_id: String,
    ) {
        self.cancel_tool(None);
        let token = crate::tools::Cancellation::new();
        self.tool_cancel = Some((request_id, token.clone()));
        let ui = self.ui.clone();
        let atlas = self.atlas.clone();
        self.runtime
            .as_ref()
            .expect("runtime lives until drop")
            .spawn_blocking(move || {
                let outcome =
                    run_project_tool(request, &project_dir, &workspace_id, &token, &atlas);
                let _ = ui.blocking_send(AppEvent::ToolFinished {
                    request_id,
                    outcome: Box::new(outcome),
                });
            });
    }

    /// Cancel the active tool. With `Some(id)`, only when it is still the
    /// same generation.
    fn cancel_tool(&mut self, request_id: Option<u64>) {
        let matches = match (&self.tool_cancel, request_id) {
            (Some((active, _)), Some(requested)) => *active == requested,
            (Some(_), None) => true,
            _ => false,
        };
        if matches {
            if let Some((_, token)) = self.tool_cancel.take() {
                token.cancel();
            }
        }
    }

    /// Answer the pending consent prompt of one run. A stale id is ignored.
    fn resolve_approval(&mut self, request_id: u64, decision: ApprovalDecision) {
        let matches = matches!(&self.approval, Some((active, _)) if *active == request_id);
        if matches {
            if let Some((_, sender)) = self.approval.take() {
                let _ = sender.send(decision);
            }
        }
    }

    /// Answer the pending verification prompt of one run. A stale id is
    /// ignored; the answer is bound to the exact execution request inside the
    /// engine.
    fn resolve_verification(&mut self, request_id: u64, decision: app::VerificationChoice) {
        let matches = matches!(&self.verification, Some((active, _)) if *active == request_id);
        if matches {
            if let Some((_, sender)) = &self.verification {
                // A closed channel is a denial, never an approval.
                let _ = sender.try_send(decision);
            }
        }
    }

    /// Answer the pending patch review of one run. A stale id is ignored, and
    /// the answer stays bound to its proposal inside the engine.
    fn resolve_patch_review(
        &mut self,
        request_id: u64,
        answer: crate::tools::edit::PatchReviewAnswer,
    ) {
        let matches = matches!(&self.patch_review, Some((active, _)) if *active == request_id);
        if matches {
            if let Some((_, sender)) = self.patch_review.take() {
                let _ = sender.send(answer);
            }
        }
    }

    /// Answer the pending final write approval. A stale id is ignored and the
    /// binding is re-checked by the engine.
    fn resolve_final_review(
        &mut self,
        request_id: u64,
        answer: crate::agent::patch_review::FinalReviewAnswer,
    ) {
        let matches = matches!(&self.final_review, Some((active, _)) if *active == request_id);
        if matches {
            if let Some((_, sender)) = self.final_review.take() {
                let _ = sender.send(answer);
            }
        }
    }

    /// Answer the pending unconfined-execution opt-in. A closed channel is a
    /// no, never an approval.
    fn resolve_isolation(&mut self, request_id: u64, allow: bool) {
        let matches = matches!(&self.isolation, Some((active, _)) if *active == request_id);
        if matches {
            if let Some((_, sender)) = &self.isolation {
                let _ = sender.try_send(allow);
            }
        }
    }

    /// Enumerate one directory for the folder picker off the interface
    /// thread. This is user-directed navigation, not project inspection.
    fn dispatch_directory_listing(&mut self, request_id: u64, path: std::path::PathBuf) {
        let ui = self.ui.clone();
        self.runtime
            .as_ref()
            .expect("runtime lives until drop")
            .spawn_blocking(move || {
                let mut entries = Vec::new();
                let mut error = None;
                match std::fs::read_dir(&path) {
                    Ok(reader) => {
                        for entry in reader {
                            match entry {
                                Ok(entry) => {
                                    let is_dir = entry
                                        .file_type()
                                        .map(|kind| kind.is_dir())
                                        .unwrap_or(false);
                                    entries.push((
                                        entry.file_name().to_string_lossy().into_owned(),
                                        is_dir,
                                    ));
                                }
                                Err(entry_error) => {
                                    error = Some(entry_error.to_string());
                                }
                            }
                        }
                    }
                    Err(read_error) => error = Some(read_error.to_string()),
                }
                let _ = ui.blocking_send(AppEvent::DirectoryListed {
                    request_id,
                    path,
                    entries,
                    error,
                });
            });
    }

    /// Validate and open one workspace off the interface thread. No
    /// process-wide current directory is changed.
    fn dispatch_workspace_open(&mut self, request_id: u64, path: std::path::PathBuf) {
        let ui = self.ui.clone();
        self.runtime
            .as_ref()
            .expect("runtime lives until drop")
            .spawn_blocking(move || {
                let result =
                    crate::project::WorkspaceHandle::open(&path).map_err(|error| error.to_string());
                let _ = ui.blocking_send(AppEvent::WorkspaceOpened { request_id, result });
            });
    }

    /// Run one agent turn off the interface thread on the shared runtime.
    fn dispatch_agent(
        &mut self,
        request_id: u64,
        question: String,
        history: Vec<crate::chat::Message>,
        project_dir: std::path::PathBuf,
        consent: ProviderConsent,
        key: String,
    ) {
        // A new run supersedes any previous generation; it is never joined.
        self.cancel_active();
        let (cancel_tx, cancel_rx) = watch::channel(false);
        self.cancel = Some(cancel_tx);
        let (approval_tx, approval_rx) = tokio::sync::oneshot::channel();
        self.approval = Some((request_id, approval_tx));
        let (patch_tx, patch_rx) = tokio::sync::oneshot::channel();
        self.patch_review = Some((request_id, patch_tx));
        let (final_tx, final_rx) = tokio::sync::oneshot::channel();
        self.final_review = Some((request_id, final_tx));
        let (verification_tx, verification_rx) = tokio::sync::mpsc::channel(8);
        self.verification = Some((request_id, verification_tx));
        let (isolation_tx, isolation_rx) = tokio::sync::mpsc::channel(4);
        self.isolation = Some((request_id, isolation_tx));
        let execution_authority = self.execution_authority.clone();
        let execution_gate = self.execution_gate.clone();
        let checkpoint_dir = self
            .checkpoint_root
            .clone()
            .filter(|_| self.checkpoints_enabled);
        let atlas = self.atlas.clone();
        let ui = self.ui.clone();
        let transport = SubqAgentTransport::new(self.transport.clone(), key);
        self.runtime
            .as_ref()
            .expect("runtime lives until drop")
            .spawn(async move {
                let run_id = format!("run-{request_id}");
                let (mut event_tx, mut event_rx) =
                    async_mpsc::channel::<AgentEvent>(AGENT_EVENT_QUEUE);
                let forward = tokio::spawn({
                    let ui = ui.clone();
                    async move {
                        while let Some(event) = event_rx.recv().await {
                            if ui
                                .send(AppEvent::Agent {
                                    request_id,
                                    event: Box::new(event),
                                })
                                .await
                                .is_err()
                            {
                                break;
                            }
                        }
                    }
                });
                let prepared = prepare_agent_workspace(&project_dir).map(|(workspace, scope)| {
                    let config = AgentConfig {
                        run_id: run_id.clone(),
                        question,
                        workspace,
                        history: history
                            .into_iter()
                            .map(|message| HistoryMessage {
                                role: match message.role {
                                    crate::chat::Role::User => HistoryRole::User,
                                    crate::chat::Role::Assistant => HistoryRole::Assistant,
                                },
                                content: message.content,
                            })
                            .collect(),
                        limits: AgentLimits::defaults(),
                        checkpoint_dir: checkpoint_dir.clone(),
                        atlas: Some(atlas.clone()),
                    };
                    (config, scope)
                });
                match prepared {
                    Ok((config, scope)) => {
                        // The host owns the profile and the programs; the
                        // model only names capabilities. Agent-generated code
                        // defaults to enforced confinement: a host without a
                        // backend shows the limitation and asks a separate
                        // opt-in question before anything runs unconfined.
                        let session = verification_session_for(
                            &project_dir,
                            execution_authority,
                            execution_gate,
                        );
                        let verification = crate::agent::VerificationRun {
                            session,
                            gate: crate::verification::VerificationGate::Channel(verification_rx),
                            isolation: crate::verification::IsolationGate::Channel(isolation_rx),
                            finals: crate::agent::patch_review::FinalGate::Channel(final_rx),
                        };
                        run_agent(
                            config,
                            &transport,
                            std::sync::Arc::new(scope),
                            consent,
                            ApprovalGate::Channel(approval_rx),
                            PatchGate::Channel(patch_rx),
                            verification,
                            cancel_rx,
                            &mut event_tx,
                        )
                        .await;
                    }
                    Err(message) => {
                        let outcome =
                            AgentOutcome::failed(run_id, AgentStopReason::Failed(message));
                        let _ = event_tx.send(AgentEvent::Finished(Box::new(outcome))).await;
                    }
                }
                drop(event_tx);
                let _ = forward.await;
            });
    }
}

/// The verification session the production terminal builds for a project.
///
/// Agent-generated code is confined by default. A host that cannot enforce
/// confinement is not silently downgraded: the session keeps the confined
/// profile (so the run surfaces `Unsupported`) and the owner gets a separate,
/// informed opt-in question before anything runs unconfined.
fn verification_session_for(
    project_dir: &std::path::Path,
    authority: crate::process_runtime::ExecutionAuthority,
    gate: crate::process_runtime::ExecutionGate,
) -> crate::verification::VerificationSession {
    if !project_dir.join("Cargo.toml").is_file() {
        return crate::verification::VerificationSession::disabled();
    }
    let mode = crate::verification::VerificationProfile::default_isolation_mode();
    match crate::verification::VerificationProfile::discover_rust(mode) {
        Ok(profile) => crate::verification::VerificationSession::enabled(
            crate::verification::Verifier::new(profile, authority, gate),
        ),
        Err(error) => crate::verification::VerificationSession::unavailable(error.to_string()),
    }
}

/// Re-authorize the workspace inside the worker and open its scope. The
/// reducer's checks are never trusted alone.
fn prepare_agent_workspace(
    project_dir: &std::path::Path,
) -> Result<(WorkspaceSummary, crate::tools::AuthorizedScope), String> {
    use crate::project::{ProjectAccess, ProjectWorkspace};
    let workspace = ProjectWorkspace::discover(project_dir).map_err(|error| error.to_string())?;
    let summary = WorkspaceSummary {
        id: workspace.id().to_string(),
        name: workspace.name().to_string(),
        kind: workspace.kind.label().to_string(),
    };
    let authorized = workspace
        .authorize(ProjectAccess::Trusted)
        .map_err(|error| error.to_string())?;
    let scope =
        crate::tools::AuthorizedScope::open(&authorized).map_err(|failure| failure.to_string())?;
    Ok((summary, scope))
}

impl Drop for Worker {
    fn drop(&mut self) {
        self.cancel_active();
        self.cancel_tool(None);
        // Bounded shutdown: tasks are cancelled, the wait is capped.
        if let Some(runtime) = self.runtime.take() {
            runtime.shutdown_timeout(self.transport.policy.shutdown);
        }
    }
}

/// Authorize and execute one tool request. Every failure path yields a
/// structured outcome rather than a panic; the workspace is re-authorized here
/// so the worker never trusts the reducer alone.
fn run_project_tool(
    request: crate::tools::ToolRequest,
    project_dir: &std::path::Path,
    workspace_id: &str,
    cancel: &crate::tools::Cancellation,
    atlas: &crate::agent::atlas::AtlasHandle,
) -> crate::tools::ToolOutcome {
    use crate::project::{ProjectAccess, ProjectWorkspace};
    use crate::tools::{AuthorizedScope, ToolFailure, ToolOutcome};
    let refused = |failure: ToolFailure| {
        ToolOutcome::failed(
            request.operation_id().to_string(),
            workspace_id.to_string(),
            request.kind(),
            failure,
        )
    };
    let workspace = match ProjectWorkspace::discover(project_dir) {
        Ok(workspace) => workspace,
        Err(error) => {
            return refused(ToolFailure::Unauthorized {
                reason: error.to_string(),
            })
        }
    };
    let authorized = match workspace.authorize(ProjectAccess::Trusted) {
        Ok(authorized) => authorized,
        Err(error) => {
            return refused(ToolFailure::Unauthorized {
                reason: error.to_string(),
            })
        }
    };
    let scope = match AuthorizedScope::open(&authorized) {
        Ok(scope) => scope,
        Err(failure) => return refused(failure),
    };
    // Atlas answers from this workspace's graph session; everything else runs
    // directly against the scope.
    if matches!(request.arguments(), crate::tools::ToolArguments::Atlas(_)) {
        return crate::agent::atlas::execute(&request, atlas, &scope, cancel);
    }
    request.execute(&scope, cancel)
}

/// The one post-render feedback path. Both the production loop and the
/// integration tests call this, so a missing feedback step fails the tests.
pub fn post_render_events(cache: &mut render::chat::TranscriptCache) -> Option<AppEvent> {
    cache
        .viewport()
        .map(|(total_lines, view_height)| AppEvent::ViewportInfo {
            total_lines,
            view_height,
        })
}

/// Reset the render cache when the conversation identity changed. Shared by
/// the event loop and the tests so cache invalidation cannot drift from
/// production behavior.
pub fn sync_render_cache(
    cache: &mut render::chat::TranscriptCache,
    generation: &mut u64,
    state: &AppState,
) {
    if state.conversation_generation != *generation {
        *generation = state.conversation_generation;
        cache.reset();
    }
}

fn execute(
    effect: Effect,
    state: &mut AppState,
    auth: &mut AuthState,
    worker: &mut Worker,
    clipboard: &mut dyn crate::tui::clipboard::Clipboard,
    store: &mut SessionStore,
) {
    match effect {
        Effect::Quit => state.should_quit = true,
        Effect::Connect { key, save } => {
            // In the deferred path the session adopts the key at once and only
            // the OS credential write moves to a worker: the interface never
            // waits for a locked credential store.
            let deferred = worker.defer;
            let choice = if save && !deferred {
                SaveChoice::Save
            } else {
                SaveChoice::Once
            };
            let result = auth.login(key.expose(), choice);
            match result {
                Ok(()) => {
                    if !deferred && save {
                        state.auth_notice =
                            Some(format!("Credential saved via {}.", auth.store_label()));
                    }
                }
                Err(_) => {
                    // Never plaintext: fall back to session-only and say so.
                    match auth.login(key.expose(), SaveChoice::Once) {
                        Ok(()) => {
                            state.auth_notice = Some(String::from(
                                "OS credential store unavailable; the key is kept for this session only.",
                            ));
                        }
                        Err(error) => state.auth_error = Some(error),
                    }
                }
            }
            if deferred && save && state.auth_error.is_none() {
                state.auth_generation += 1;
                let generation = state.auth_generation;
                let latest = worker.credential_generation.clone();
                latest.store(generation, std::sync::atomic::Ordering::SeqCst);
                let secret = key.clone();
                let store_factory = worker.credential_store.clone();
                worker.background(move || {
                    use std::sync::atomic::Ordering;
                    // Superseded by a newer decision: writing the older key
                    // now could overwrite it.
                    let result = if latest.load(Ordering::SeqCst) == generation {
                        store_factory().set(&secret)
                    } else {
                        Ok(())
                    };
                    app::BackgroundResult::CredentialSaved { generation, result }
                });
            }
            if state.auth_error.is_none() {
                state.screen = state.auth_return;
                state.auth_input.clear();
                state.auth_existing = true;
            }
            state.connection = connection_from(auth);
        }
        Effect::SendChat {
            request_id,
            messages,
        } => {
            let key = auth.key().map(str::to_string);
            if key.is_none() {
                state.chat_phase = app::ChatPhase::Failed {
                    request_id,
                    message: String::from("no usable credential; use /login"),
                };
                return;
            }
            worker.dispatch(request_id, messages, key);
        }
        Effect::CancelRequest { .. } => {
            worker.cancel_active();
        }
        Effect::RunTool {
            request_id,
            request,
            ..
        } => {
            if state.project_access != crate::project::ProjectAccess::Trusted {
                state.notify(
                    app::NoticeKind::Warning,
                    "Project inspection is not authorized. Run /project trust first.",
                );
                return;
            }
            worker.dispatch_tool(
                request_id,
                request,
                state.project_dir.clone(),
                state.project_id.clone(),
            );
        }
        Effect::CancelTool { request_id } => {
            worker.cancel_tool(Some(request_id));
        }
        Effect::StartAgent {
            request_id,
            question,
            history,
        } => {
            if state.project_access != crate::project::ProjectAccess::Trusted {
                state.notify(
                    app::NoticeKind::Warning,
                    "Project inspection is not authorized. Run /project trust first.",
                );
                return;
            }
            let Some(key) = auth.key().map(str::to_string) else {
                state.chat_phase = app::ChatPhase::Failed {
                    request_id,
                    message: String::from("no usable credential; use /login"),
                };
                state.agent_active = None;
                return;
            };
            worker.dispatch_agent(
                request_id,
                question,
                history,
                state.project_dir.clone(),
                state.provider_consent.clone(),
                key,
            );
        }
        Effect::DiscoverRecoveries {
            workspace_id,
            workspace_root,
        } => worker.discover_recoveries(workspace_id, workspace_root),
        Effect::ReconcileRecovery {
            run_id,
            workspace_root,
        } => worker.reconcile_recovery(run_id, workspace_root),
        Effect::ResolveApproval {
            request_id,
            decision,
        } => worker.resolve_approval(request_id, decision),
        Effect::ResolvePatchReview { request_id, answer } => {
            worker.resolve_patch_review(request_id, answer)
        }
        Effect::ResolveFinalReview { request_id, answer } => {
            worker.resolve_final_review(request_id, answer)
        }
        Effect::ResolveIsolation { request_id, allow } => {
            worker.resolve_isolation(request_id, allow)
        }
        Effect::ResolveVerification {
            request_id,
            decision,
        } => worker.resolve_verification(request_id, decision),
        Effect::ListDirectory { request_id, path } => {
            worker.dispatch_directory_listing(request_id, path)
        }
        Effect::OpenWorkspace { request_id, path } => {
            worker.dispatch_workspace_open(request_id, path)
        }
        Effect::LoadRecentProjects => match store.list_projects() {
            Ok(projects) => {
                let entries = projects
                    .into_iter()
                    .map(|project| {
                        let available = std::path::Path::new(&project.root).is_dir();
                        let latest_chat = store
                            .list_sessions(&project.id)
                            .ok()
                            .and_then(|sessions| sessions.first().map(|s| s.title.clone()));
                        app::RecentProject {
                            id: project.id,
                            name: project.name,
                            root: project.root,
                            last_seen: project.last_seen,
                            available,
                            latest_chat,
                        }
                    })
                    .collect();
                for effect in app::reduce(state, AppEvent::RecentLoaded(entries)) {
                    execute(effect, state, auth, worker, clipboard, store);
                }
            }
            Err(error) => state.notify(app::NoticeKind::Error, format!("history error: {error}")),
        },
        Effect::RemoveRecentProject { id } => {
            match store.remove_project(&id) {
                Ok(_) => state.notify(
                    app::NoticeKind::Info,
                    "Reference removed. The project and its conversations are untouched.",
                ),
                Err(error) => {
                    state.notify(app::NoticeKind::Error, format!("history error: {error}"))
                }
            }
            execute(
                Effect::LoadRecentProjects,
                state,
                auth,
                worker,
                clipboard,
                store,
            );
        }
        Effect::RegisterProject { id, name, root } => {
            if let Err(error) = store.register_project(&id, &name, &root) {
                state.notify(app::NoticeKind::Error, format!("history error: {error}"));
            }
        }
        Effect::ClipboardRead => {
            if worker.defer {
                worker.background(|| {
                    let mut clipboard = crate::tui::clipboard::SystemClipboard::new();
                    app::BackgroundResult::ClipboardRead(clipboard.get_text())
                });
                return;
            }
            for effect in app::reduce(
                state,
                AppEvent::Background(Box::new(app::BackgroundResult::ClipboardRead(
                    clipboard.get_text(),
                ))),
            ) {
                execute(effect, state, auth, worker, clipboard, store);
            }
        }
        Effect::ClipboardWrite { text, label } => {
            let shown = text.chars().count();
            if worker.defer {
                worker.background(move || {
                    let mut clipboard = crate::tui::clipboard::SystemClipboard::new();
                    let result = clipboard.set_text(&text);
                    app::BackgroundResult::ClipboardWrite {
                        label,
                        shown,
                        result,
                    }
                });
                return;
            }
            for effect in app::reduce(
                state,
                AppEvent::Background(Box::new(app::BackgroundResult::ClipboardWrite {
                    label,
                    shown,
                    result: clipboard.set_text(&text),
                })),
            ) {
                execute(effect, state, auth, worker, clipboard, store);
            }
        }
        Effect::RefreshSessions { query } => refresh_sessions(state, store, &query),
        Effect::OpenSession { id } => match store.load_messages(&state.project_id, &id) {
            Ok(messages) => match store.get_session(&state.project_id, &id) {
                Ok(Some(session)) => {
                    state.sidebar_open = false;
                    state.composer_focused = true;
                    for effect in
                        app::reduce(state, AppEvent::SessionRestored { session, messages })
                    {
                        execute(effect, state, auth, worker, clipboard, store);
                    }
                }
                Ok(None) => state.notify(
                    app::NoticeKind::Error,
                    "That conversation no longer exists.",
                ),
                Err(error) => {
                    state.notify(app::NoticeKind::Error, format!("history error: {error}"))
                }
            },
            Err(error) => state.notify(app::NoticeKind::Error, format!("history error: {error}")),
        },
        Effect::AppendHistory {
            session_id,
            title,
            turn,
            role,
            content,
            state: message_state,
            usage_json,
        } => {
            // Create the session on first use, then append.
            let session_id = match (session_id, &title) {
                (Some(id), _) => Some(id),
                (None, Some(title)) => {
                    let project = state.project.clone();
                    let model = state
                        .last_model
                        .clone()
                        .unwrap_or_else(|| crate::provider::DEFAULT_MODEL.to_string());
                    match store.create_session(&state.project_id, &project, title, &model) {
                        Ok(session) => {
                            let id = session.id.clone();
                            // Through the reducer, so lifecycle rules apply.
                            for effect in app::reduce(state, AppEvent::SessionAssigned(session)) {
                                execute(effect, state, auth, worker, clipboard, store);
                            }
                            // The sidebar reflects the new conversation at once.
                            let query = state.sidebar_search.trimmed();
                            refresh_sessions(state, store, &query);
                            Some(id)
                        }
                        Err(error) => {
                            state.notify(app::NoticeKind::Error, format!("history error: {error}"));
                            None
                        }
                    }
                }
                (None, None) => None,
            };
            if let Some(session_id) = session_id {
                if let Err(error) = store.append_message(
                    &state.project_id,
                    &session_id,
                    turn,
                    role,
                    &content,
                    message_state,
                    usage_json.as_deref(),
                ) {
                    state.notify(app::NoticeKind::Error, format!("history error: {error}"));
                }
            }
        }
        Effect::RenameSession { id, title } => {
            if let Err(error) = store.rename_session(&state.project_id, &id, &title) {
                state.notify(app::NoticeKind::Error, format!("history error: {error}"));
            } else {
                if let Some(active) = &mut state.active_session {
                    if active.id == id {
                        active.title = title.clone();
                    }
                }
                let query = state.sidebar_search.trimmed();
                refresh_sessions(state, store, &query);
                state.notify(
                    app::NoticeKind::Success,
                    format!("Renamed to \u{201c}{title}\u{201d}."),
                );
            }
        }
        Effect::DeleteSession { id } => {
            // Deletion truncates the WAL and vacuums the database, which is
            // unbounded work: in the deferred path it runs on a worker with its
            // own connection, and the answer comes back as an event. The target
            // id is pinned here; the workspace id pins the answer's owner.
            if worker.defer && state.history_mode == HistoryMode::Local {
                if let Some(path) = state.history_db_path.clone() {
                    if state.pending_deletes.iter().any(|pending| pending == &id) {
                        state.notify(
                            app::NoticeKind::Info,
                            "That conversation is already being deleted.",
                        );
                        return;
                    }
                    state.pending_deletes.push(id.clone());
                    state.notify(app::NoticeKind::Info, "Deleting the conversation…");
                    let project_id = state.project_id.clone();
                    worker.background(move || {
                        let result = match SessionStore::open(&path) {
                            Ok(store) => store.delete_session(&project_id, &id),
                            Err(error) => Err(error),
                        };
                        app::BackgroundResult::SessionDeleted {
                            project_id,
                            id,
                            result,
                        }
                    });
                    return;
                }
            }
            let result = store.delete_session(&state.project_id, &id);
            for effect in app::reduce(
                state,
                AppEvent::Background(Box::new(app::BackgroundResult::SessionDeleted {
                    project_id: state.project_id.clone(),
                    id,
                    result,
                })),
            ) {
                execute(effect, state, auth, worker, clipboard, store);
            }
        }
        Effect::ListLegacy { name } => match store.list_legacy(&name) {
            Ok(sessions) if sessions.is_empty() => {
                state.notify(
                    app::NoticeKind::Info,
                    format!("No legacy history saved under {name:?}."),
                );
            }
            Ok(sessions) => {
                let ids: Vec<String> = sessions
                    .iter()
                    .map(|session| session.id.chars().take(8).collect())
                    .collect();
                state.notify(
                    app::NoticeKind::Info,
                    format!(
                        "{} legacy conversation(s) from before project identity: {}. Use /legacy adopt <id-prefix> to bring one here.",
                        sessions.len(),
                        ids.join(", ")
                    ),
                );
            }
            Err(error) => state.notify(app::NoticeKind::Error, format!("history error: {error}")),
        },
        Effect::AdoptLegacy { prefix, project_id } => {
            match store.adopt_legacy(&prefix, &project_id) {
                Ok(0) => state.notify(
                    app::NoticeKind::Warning,
                    "No legacy conversation matched that prefix.",
                ),
                Ok(count) => {
                    state.notify(
                        app::NoticeKind::Success,
                        format!("Adopted {count} conversation(s) into this project."),
                    );
                    let query = state.sidebar_search.trimmed();
                    refresh_sessions(state, store, &query);
                }
                Err(error) => {
                    state.notify(app::NoticeKind::Error, format!("history error: {error}"))
                }
            }
        }
        Effect::SetHistoryMode(mode) => {
            if state.chat_phase.is_active() {
                state.notify(
                    app::NoticeKind::Warning,
                    "Cancel the active request before changing history storage.",
                );
                return;
            }
            if mode == state.history_mode {
                state.notify(
                    app::NoticeKind::Info,
                    format!("History is already {}.", state.history_mode.label()),
                );
                return;
            }
            let opened = match mode {
                HistoryMode::Local => match &state.history_db_path {
                    Some(path) => SessionStore::open(path),
                    None => Err(String::from("no local history store in this session")),
                },
                HistoryMode::SessionOnly => SessionStore::in_memory(),
            };
            match opened {
                Ok(new_store) => {
                    let had_transcript = !state.transcript.is_empty();
                    *store = new_store;
                    state.history_mode = mode;
                    // Switching storage never discards the visible
                    // conversation. It is detached from the old store's
                    // session; in local mode it is only written again when the
                    // owner explicitly saves it.
                    state.active_session = None;
                    state.history_hold = mode == HistoryMode::Local && had_transcript;
                    state.sessions.clear();
                    state.sidebar_selected = 0;
                    state.sidebar_scroll = 0;
                    state.sidebar_hover = None;
                    register_current_project(state, store);
                    state.notify(
                        app::NoticeKind::Info,
                        match mode {
                            HistoryMode::Local if had_transcript => String::from(
                                "History: saved locally. The conversation stays visible but is not saved yet: run /history save to store it, or /new to start a saved one.",
                            ),
                            HistoryMode::Local => String::from(
                                "History: saved locally on this machine.",
                            ),
                            HistoryMode::SessionOnly => String::from(
                                "History: session only. The conversation stays open in memory; nothing new is written to disk and saved conversations remain on disk.",
                            ),
                        },
                    );
                }
                Err(error) => {
                    state.notify(
                        app::NoticeKind::Warning,
                        format!(
                            "history unavailable ({error}); keeping {}",
                            state.history_mode.label()
                        ),
                    );
                }
            }
        }
        Effect::SaveConversation { title, messages } => {
            let model = state
                .last_model
                .clone()
                .unwrap_or_else(|| crate::provider::DEFAULT_MODEL.to_string());
            match store.create_session(&state.project_id, &state.project, &title, &model) {
                Ok(session) => {
                    let id = session.id.clone();
                    for effect in app::reduce(state, AppEvent::SessionAssigned(session)) {
                        execute(effect, state, auth, worker, clipboard, store);
                    }
                    for message in messages {
                        if let Err(error) = store.append_message(
                            &state.project_id,
                            &id,
                            message.turn,
                            message.role,
                            &message.content,
                            message.state,
                            None,
                        ) {
                            state.notify(app::NoticeKind::Error, format!("history error: {error}"));
                            break;
                        }
                    }
                    state.history_hold = false;
                    let query = state.sidebar_search.trimmed();
                    refresh_sessions(state, store, &query);
                    state.notify(
                        app::NoticeKind::Success,
                        "Conversation saved to local history.",
                    );
                }
                Err(error) => {
                    state.notify(app::NoticeKind::Error, format!("history error: {error}"))
                }
            }
        }
        Effect::SetReducedMotion(enabled) => {
            state.reduced_motion = enabled;
            state.notify(
                app::NoticeKind::Info,
                format!("Reduced motion {}.", if enabled { "on" } else { "off" }),
            );
        }
        Effect::SavePreferences => {
            if worker.defer {
                let current = preferences::Preferences {
                    reduced_motion: state.reduced_motion,
                    history: state.history_mode,
                    startup: state.startup,
                };
                worker.background(move || {
                    app::BackgroundResult::PreferencesSaved(
                        current.save(&preferences::Preferences::path()),
                    )
                });
                return;
            }
            persist_preferences(state)
        }
        Effect::Logout => {
            if worker.defer {
                // The session forgets the key at once; only the credential
                // store deletion waits on the worker.
                auth.forget_local();
                state.auth_generation += 1;
                let generation = state.auth_generation;
                let latest = worker.credential_generation.clone();
                latest.store(generation, std::sync::atomic::Ordering::SeqCst);
                let store_factory = worker.credential_store.clone();
                worker.background(move || {
                    use std::sync::atomic::Ordering;
                    let result = if latest.load(Ordering::SeqCst) == generation {
                        store_factory().delete()
                    } else {
                        Ok(())
                    };
                    app::BackgroundResult::CredentialDeleted { generation, result }
                });
                state.connection = connection_from(auth);
                return;
            }
            if let Err(error) = auth.logout() {
                state.notify(app::NoticeKind::Error, format!("logout error: {error}"));
            } else {
                state.notify(
                    app::NoticeKind::Info,
                    "local credential forgotten; no remote revocation attempted",
                );
            }
            state.connection = connection_from(auth);
        }
    }
}

/// Record which workspace root owns the current project id. Best effort:
/// the registry is informational and never required to chat.
fn register_current_project(state: &AppState, store: &SessionStore) {
    if state.project_root.is_empty() {
        return;
    }
    let _ = store.register_project(&state.project_id, &state.project, &state.project_root);
}

/// Reload the sidebar list for this project identity (optionally filtered).
fn refresh_sessions(state: &mut AppState, store: &SessionStore, query: &str) {
    let result = if query.trim().is_empty() {
        store.list_sessions(&state.project_id)
    } else {
        store.search_sessions(&state.project_id, query.trim())
    };
    match result {
        Ok(sessions) => {
            state.sessions = sessions;
            app::normalize_sidebar(state);
        }
        Err(error) => state.notify(app::NoticeKind::Error, format!("history error: {error}")),
    }
}

/// Save the current preferences. A failure is reported, never fatal: a
/// read-only config directory must not end the session.
fn persist_preferences(state: &mut AppState) {
    let current = preferences::Preferences {
        reduced_motion: state.reduced_motion,
        history: state.history_mode,
        startup: state.startup,
    };
    if let Err(error) = current.save(&preferences::Preferences::path()) {
        let note = format!("preference not saved: {error}");
        match &mut state.notice {
            Some(notice) => {
                notice.text.push_str(" (");
                notice.text.push_str(&note);
                notice.text.push(')');
            }
            None => state.notify(app::NoticeKind::Warning, note),
        }
    }
}

fn apply(
    event: AppEvent,
    state: &mut AppState,
    auth: &mut AuthState,
    worker: &mut Worker,
    clipboard: &mut dyn crate::tui::clipboard::Clipboard,
    store: &mut SessionStore,
) {
    // Checkpoints are conversation history: nothing is persisted when the
    // owner switched history off mid-session.
    worker.checkpoints_enabled = state.history_mode == HistoryMode::Local;
    // A credential answer from a worker updates the auth state. A stale
    // generation (a newer decision exists) is dropped, never applied.
    if let AppEvent::Background(result) = &event {
        match &**result {
            app::BackgroundResult::CredentialSaved { generation, result }
                if *generation == state.auth_generation =>
            {
                match result {
                    Ok(()) => {
                        state.auth_notice =
                            Some(format!("Credential saved via {}.", auth.store_label()))
                    }
                    Err(_) => state.notify(
                        app::NoticeKind::Warning,
                        "The OS credential store could not save the key; it is kept for this session only.",
                    ),
                }
                state.connection = connection_from(auth);
            }
            app::BackgroundResult::CredentialDeleted { generation, result }
                if *generation == state.auth_generation =>
            {
                match result {
                    Ok(()) => state.notify(
                        app::NoticeKind::Info,
                        "local credential forgotten; no remote revocation attempted",
                    ),
                    Err(error) => {
                        state.notify(app::NoticeKind::Error, format!("logout error: {error}"))
                    }
                }
                state.connection = connection_from(auth);
            }
            _ => {}
        }
    }
    // A real provider outcome is what verifies or rejects a credential; the
    // header must never keep saying "unverified" after a successful reply.
    if let AppEvent::ChatFinished { outcome, .. } = &event {
        match outcome {
            ChatOutcome::Completed => auth.record_provider_result(&Ok(())),
            ChatOutcome::Cancelled(_) => {}
            ChatOutcome::Failed { kind, .. } => {
                let error = match kind {
                    FailureKind::Unauthorized => Some(ProviderError::Unauthorized),
                    FailureKind::Throttled => Some(ProviderError::Throttled),
                    FailureKind::Timeout => Some(ProviderError::Timeout),
                    FailureKind::Network => Some(ProviderError::Network(String::new())),
                    FailureKind::Server => Some(ProviderError::ServerError(0)),
                    FailureKind::Other => None,
                };
                if let Some(error) = error {
                    auth.record_provider_result(&Err(error));
                }
            }
        }
        state.connection = connection_from(auth);
    }
    for effect in app::reduce(state, event) {
        execute(effect, state, auth, worker, clipboard, store);
    }
}

/// Launch options resolved from the command line.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct LaunchOptions {
    /// Explicit project path (positional argument or `--project`).
    pub workspace: Option<std::path::PathBuf>,
    /// Force the workspace home instead of the startup preference.
    pub home: bool,
    /// Resume the most recent conversation after opening the workspace.
    pub resume: bool,
}

/// Resolve where the workspace opens: `(target directory, open chat
/// directly)`. Explicit paths win, then `--home`/`--resume`, then the saved
/// startup preference. A missing previous workspace falls back to home.
pub fn resolve_startup(
    preference: preferences::StartupPreference,
    explicit: Option<&std::path::Path>,
    home: bool,
    resume: bool,
    current: &std::path::Path,
    previous: Option<std::path::PathBuf>,
) -> (std::path::PathBuf, bool) {
    if let Some(path) = explicit {
        return (path.to_path_buf(), true);
    }
    if home {
        return (current.to_path_buf(), false);
    }
    if resume {
        return (current.to_path_buf(), true);
    }
    match preference {
        preferences::StartupPreference::Home => (current.to_path_buf(), false),
        preferences::StartupPreference::CurrentDirectory => (current.to_path_buf(), true),
        preferences::StartupPreference::PreviousWorkspace => match previous {
            Some(path) if path.is_dir() => (path, true),
            _ => (current.to_path_buf(), false),
        },
    }
}

/// Run the terminal interface until the user quits. The terminal is restored
/// on every exit path, including panics.
pub fn run(theme: Theme, options: LaunchOptions) -> io::Result<()> {
    let (guard, mut terminal) = terminal::enter_terminal()?;
    let size = terminal.size()?;
    let mut auth = AuthState::resolve();
    // Saved preferences, overridden by explicit environment values.
    let preferences = preferences::Preferences::resolve();
    let mut state = AppState::new(preferences.reduced_motion, size.width, size.height);
    state.apply_terminal_defaults();
    state.history_mode = preferences.history;
    state.startup = preferences.startup;
    state.connection = connection_from(&auth);
    state.credential_store_label = auth.store_label().to_string();

    // History stays local. Session-only mode keeps an in-memory store so no
    // conversation text touches disk.
    state.history_db_path = Some(crate::platform::PlatformPaths::resolve().history_db());
    let mut store = match state.history_mode {
        HistoryMode::Local => {
            let path = state
                .history_db_path
                .clone()
                .expect("just assigned a history path");
            SessionStore::open(&path).unwrap_or_else(|error| {
                // Never claim local persistence when the disk store failed.
                state.history_mode = HistoryMode::SessionOnly;
                state.notify(
                    app::NoticeKind::Warning,
                    format!("history unavailable ({error}); continuing session-only"),
                );
                SessionStore::in_memory().expect("in-memory store")
            })
        }
        HistoryMode::SessionOnly => SessionStore::in_memory().expect("in-memory store"),
    };

    let current_dir = std::env::current_dir().unwrap_or_else(|_| std::path::PathBuf::from("."));
    let explicit = options.workspace.is_some();
    // The existing project registry is the only recent list.
    let previous = store
        .list_projects()
        .ok()
        .and_then(|projects| projects.into_iter().next())
        .map(|project| std::path::PathBuf::from(project.root));
    let (target, mut open_directly) = resolve_startup(
        preferences.startup,
        options.workspace.as_deref(),
        options.home,
        options.resume,
        &current_dir,
        previous,
    );

    // Discovery only: nothing is authorized or read here. Broad locations
    // (home, drive root, system directories) stay blocked.
    match crate::project::WorkspaceHandle::open(&target) {
        Ok(handle) => {
            state.project_dir = handle.root().to_path_buf();
            state.project = handle.workspace.name().to_string();
            state.project_id = handle.workspace.id().to_string();
            state.project_root = handle.workspace.identity.root.clone();
            state.project_kind = Some(handle.workspace.kind);
            state.project_blocked = None;
            state.branch = handle.branch.clone();
        }
        Err(error) => {
            let identity = crate::platform::project_identity(&target);
            state.project_dir = target.clone();
            state.project = identity.name;
            state.project_id = identity.id;
            state.project_root = identity.root;
            state.project_kind = None;
            state.project_blocked = Some(error.to_string());
            if explicit {
                state.notify(
                    app::NoticeKind::Error,
                    format!("Could not open {}: {error}", target.display()),
                );
            }
            open_directly = false;
        }
    }
    if open_directly {
        app::enter_chat(&mut state);
    }

    let (ui_sender, mut ui_receiver) = async_mpsc::channel::<AppEvent>(EVENT_QUEUE);
    let transport = AsyncSubqTransport::new(TimeoutPolicy::defaults());
    let mut worker = Worker::new(transport, ui_sender);
    // Slow OS and disk operations run on workers in the real interface.
    worker.defer = true;
    let started = Instant::now();
    let mut clipboard = crate::tui::clipboard::SystemClipboard::new();

    register_current_project(&state, &store);
    if options.resume && state.screen == app::Screen::Chat {
        // Continue the most recent conversation of the opened workspace.
        if let Some(session) = store
            .list_sessions(&state.project_id)
            .ok()
            .and_then(|sessions| sessions.into_iter().next())
        {
            if let Ok(messages) = store.load_messages(&state.project_id, &session.id) {
                for effect in
                    app::reduce(&mut state, AppEvent::SessionRestored { session, messages })
                {
                    execute(
                        effect,
                        &mut state,
                        &mut auth,
                        &mut worker,
                        &mut clipboard,
                        &mut store,
                    );
                }
            }
        } else {
            state.notify(
                app::NoticeKind::Info,
                "No saved conversation in this workspace yet.",
            );
        }
    }

    let result = event_loop(
        &mut terminal,
        &mut state,
        &mut auth,
        &mut worker,
        &mut ui_receiver,
        &theme,
        started,
        &mut clipboard,
        &mut store,
    );
    drop(worker);
    drop(guard);
    result
}

#[allow(clippy::too_many_arguments)]
fn event_loop(
    terminal: &mut ratatui::Terminal<ratatui::backend::CrosstermBackend<io::Stdout>>,
    state: &mut AppState,
    auth: &mut AuthState,
    worker: &mut Worker,
    receiver: &mut AsyncReceiver<AppEvent>,
    theme: &Theme,
    started: Instant,
    clipboard: &mut dyn crate::tui::clipboard::Clipboard,
    store: &mut SessionStore,
) -> io::Result<()> {
    use ratatui::crossterm::event;
    let mut cache = render::chat::TranscriptCache::default();
    let mut generation = state.conversation_generation;
    // When the first worker event of a batch arrived; the next frame's draw
    // completes the measured render latency.
    let mut pending_latency: Option<Instant> = None;
    // A draw is owed (state changed since the last one).
    let mut dirty = true;
    let mut last_tick = Instant::now();
    loop {
        // Identity changed (session switch, /new, /clear): the old renders no
        // longer belong to the displayed conversation.
        sync_render_cache(&mut cache, &mut generation, state);
        if dirty {
            terminal.draw(|frame| render::draw(frame, state, theme, &mut cache))?;
            if let Some(started) = pending_latency.take() {
                state.agent_render_latency_ms = Some(started.elapsed().as_millis() as u64);
            }
            // Post-render feedback: the renderer measured the transcript, and
            // the reducer needs it for exact scrolling. Shared with the tests
            // so the harness cannot drift from production behavior.
            if let Some(event) = post_render_events(&mut cache) {
                apply(event, state, auth, worker, clipboard, store);
            }
            dirty = false;
            if state.should_quit {
                return Ok(());
            }
        }
        // Drain worker events first; batching happens here, once per frame.
        while let Ok(event) = receiver.try_recv() {
            if pending_latency.is_none() {
                pending_latency = Some(Instant::now());
            }
            apply(event, state, auth, worker, clipboard, store);
            dirty = true;
        }
        if dirty {
            continue;
        }
        // Advance the clock on its own schedule, even while input is
        // continuous: a flood of key or mouse events must never starve the
        // animation and elapsed-time ticks.
        if tick_due(state.animation_interval(), last_tick.elapsed()) {
            let tick = if state.screen == Screen::Auth {
                AppEvent::Blink
            } else {
                AppEvent::Tick {
                    elapsed_ms: started.elapsed().as_millis() as u64,
                }
            };
            apply(tick, state, auth, worker, clipboard, store);
            last_tick = Instant::now();
            dirty = true;
            continue;
        }
        // Wait for input, but never indefinitely: worker events are not
        // terminal input and must still be picked up while the screen is
        // idle. While something animates the wait is the remaining interval.
        let timeout = state
            .animation_interval()
            .map(|interval| interval.saturating_sub(last_tick.elapsed()))
            .unwrap_or(IDLE_POLL);
        if !event::poll(timeout)? {
            continue;
        }
        let event = event::read()?;
        // The loop may have been idle for a long time; refresh the clock
        // before the reducer timestamps anything from this input.
        if clock_stale(last_tick.elapsed()) {
            apply(
                AppEvent::Tick {
                    elapsed_ms: started.elapsed().as_millis() as u64,
                },
                state,
                auth,
                worker,
                clipboard,
                store,
            );
            last_tick = Instant::now();
            dirty = true;
        }
        if let Some(app_event) = input::translate(event) {
            // A click on a code block's header copies its exact source. The
            // renderer owns the geometry, so the loop resolves the hit into
            // a semantic event the reducer can handle purely.
            if let AppEvent::Mouse {
                column,
                row,
                pressed: true,
            } = app_event
            {
                if state.screen == Screen::Chat {
                    if let Some((index, block)) = cache
                        .code_blocks
                        .iter()
                        .enumerate()
                        .find(|(_, (rect, _))| {
                            column >= rect.x && column < rect.x + rect.width && row == rect.y
                        })
                        .map(|(index, (_, block))| (index, block.clone()))
                    {
                        apply(
                            AppEvent::CopyCode {
                                index,
                                code: block.source,
                                language: block.language,
                            },
                            state,
                            auth,
                            worker,
                            clipboard,
                            store,
                        );
                        dirty = true;
                        continue;
                    }
                }
            }
            apply(app_event, state, auth, worker, clipboard, store);
            dirty = true;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::auth::{FakeStore, Secret};
    use crate::tui::clipboard::FakeClipboard;

    fn clipboard() -> FakeClipboard {
        FakeClipboard::default()
    }
    use std::io::{Read, Write};
    use std::net::TcpListener;
    use std::time::Duration;

    fn worker_with(endpoint: &str) -> (Worker, AsyncReceiver<AppEvent>) {
        let (ui_sender, ui_receiver) = async_mpsc::channel(EVENT_QUEUE);
        let transport = AsyncSubqTransport::with_endpoint(endpoint, TimeoutPolicy::fast());
        (Worker::new(transport, ui_sender), ui_receiver)
    }

    #[test]
    fn ticks_are_due_on_schedule_not_on_input() {
        use std::time::Duration;
        let interval = Some(Duration::from_millis(100));
        assert!(!tick_due(interval, Duration::from_millis(99)));
        assert!(tick_due(interval, Duration::from_millis(100)));
        assert!(
            tick_due(interval, Duration::from_secs(30)),
            "a long gap still ticks: the clock catches up"
        );
        assert!(!tick_due(None, Duration::from_secs(30)), "nothing animates");
        // The idle wait is bounded so worker events are never starved by a
        // blocking input read.
        assert!(IDLE_POLL <= Duration::from_millis(500));
        assert!(CLOCK_FRESHNESS <= Duration::from_millis(100));
        assert!(!clock_stale(Duration::from_millis(10)));
        assert!(clock_stale(Duration::from_secs(5)));
    }

    #[test]
    fn effects_are_executed_outside_the_reducer() {
        let mut state = AppState::new(true, 100, 30);
        let mut auth = AuthState::with_fake(FakeStore::default(), None);
        let (mut worker, _receiver) = worker_with("http://127.0.0.1:1/v1/chat/completions");
        apply(
            AppEvent::Key(app::Key::Char('q')),
            &mut state,
            &mut auth,
            &mut worker,
            &mut clipboard(),
            &mut SessionStore::in_memory().expect("store"),
        );
        assert!(state.should_quit);
    }

    #[test]
    fn session_refresh_is_scoped_by_identity_not_name() {
        let mut state = AppState::new(true, 100, 30);
        state.project = String::from("myapp");
        state.project_id = String::from("p-one");
        let mut auth = AuthState::with_fake(FakeStore::default(), None);
        let (mut worker, _receiver) = worker_with("http://127.0.0.1:1/v1/chat/completions");
        let mut store = SessionStore::in_memory().expect("store");
        store.create_session("p-one", "myapp", "Mine", "m").unwrap();
        store
            .create_session("p-two", "myapp", "Theirs", "m")
            .unwrap();
        let mut refresh = |state: &mut AppState, store: &mut SessionStore| {
            execute(
                Effect::RefreshSessions {
                    query: String::new(),
                },
                state,
                &mut auth,
                &mut worker,
                &mut clipboard(),
                store,
            );
        };
        refresh(&mut state, &mut store);
        assert_eq!(state.sessions.len(), 1);
        assert_eq!(state.sessions[0].title, "Mine");
        state.project_id = String::from("p-two");
        refresh(&mut state, &mut store);
        assert_eq!(state.sessions.len(), 1);
        assert_eq!(state.sessions[0].title, "Theirs");
    }

    #[test]
    fn switching_history_mode_swaps_the_store() {
        use crate::session_store::HistoryMode;
        let mut state = AppState::new(true, 100, 30);
        state.history_mode = HistoryMode::Local;
        let mut auth = AuthState::with_fake(FakeStore::default(), None);
        let (mut worker, _receiver) = worker_with("http://127.0.0.1:1/v1/chat/completions");
        let mut store = SessionStore::in_memory().expect("store");
        execute(
            Effect::SetHistoryMode(HistoryMode::SessionOnly),
            &mut state,
            &mut auth,
            &mut worker,
            &mut clipboard(),
            &mut store,
        );
        assert_eq!(state.history_mode, HistoryMode::SessionOnly);
        assert!(state.notice_text().unwrap_or("").contains("session only"));
    }

    #[test]
    fn connect_effect_saves_and_returns_to_welcome() {
        let mut state = AppState::new(true, 100, 30);
        state.screen = Screen::Auth;
        state.auth_input.insert("key-123");
        let mut auth = AuthState::with_fake(FakeStore::default(), None);
        let (mut worker, _receiver) = worker_with("http://127.0.0.1:1/v1/chat/completions");
        execute(
            Effect::Connect {
                key: Secret::new("key-123"),
                save: true,
            },
            &mut state,
            &mut auth,
            &mut worker,
            &mut clipboard(),
            &mut SessionStore::in_memory().expect("store"),
        );
        assert_eq!(state.screen, Screen::Home);
        assert!(state.auth_input.is_empty(), "input is cleared after use");
        assert!(state.connection.has_credential);
        assert!(state.auth_notice.as_deref().unwrap_or("").contains("saved"));
    }

    #[test]
    fn connect_effect_falls_back_to_session_only_when_store_fails() {
        let mut state = AppState::new(true, 100, 30);
        state.screen = Screen::Auth;
        let mut auth = AuthState::with_fake(FakeStore::failing(), None);
        let (mut worker, _receiver) = worker_with("http://127.0.0.1:1/v1/chat/completions");
        execute(
            Effect::Connect {
                key: Secret::new("key-123"),
                save: true,
            },
            &mut state,
            &mut auth,
            &mut worker,
            &mut clipboard(),
            &mut SessionStore::in_memory().expect("store"),
        );
        assert_eq!(state.screen, Screen::Home);
        assert!(state.connection.has_credential);
        assert!(state
            .auth_notice
            .as_deref()
            .unwrap_or("")
            .contains("session only"));
        assert_eq!(auth.key(), Some("key-123"));
    }

    #[test]
    fn connect_from_chat_returns_to_chat() {
        let mut state = AppState::new(true, 100, 30);
        state.screen = Screen::Auth;
        state.auth_return = Screen::Chat;
        state.auth_input.insert("key-123");
        let mut auth = AuthState::with_fake(FakeStore::default(), None);
        let (mut worker, _receiver) = worker_with("http://127.0.0.1:1/v1/chat/completions");
        execute(
            Effect::Connect {
                key: Secret::new("key-123"),
                save: false,
            },
            &mut state,
            &mut auth,
            &mut worker,
            &mut clipboard(),
            &mut SessionStore::in_memory().expect("store"),
        );
        assert_eq!(state.screen, Screen::Chat);
    }

    #[test]
    fn logout_forgets_the_local_credential() {
        let mut state = AppState::new(true, 100, 30);
        let mut auth = AuthState::with_fake(FakeStore::with("k"), None);
        let (mut worker, _receiver) = worker_with("http://127.0.0.1:1/v1/chat/completions");
        execute(
            Effect::Logout,
            &mut state,
            &mut auth,
            &mut worker,
            &mut clipboard(),
            &mut SessionStore::in_memory().expect("store"),
        );
        assert_eq!(auth.key(), None);
        assert!(!state.connection.has_credential);
    }

    #[test]
    fn connection_view_maps_credential_status() {
        let mut auth = AuthState::with_fake(FakeStore::with("k"), None);
        assert_eq!(connection_from(&auth), app::ConnectionView::stored());
        auth.record_provider_result(&Ok(()));
        assert_eq!(connection_from(&auth), app::ConnectionView::verified());
        auth.record_provider_result(&Err(ProviderError::Unauthorized));
        assert_eq!(connection_from(&auth), app::ConnectionView::rejected());
        let empty = AuthState::with_fake(FakeStore::default(), None);
        assert_eq!(connection_from(&empty), app::ConnectionView::offline());
    }

    #[test]
    fn reduced_motion_env_is_explicit() {
        let parsed = |value: &str| value == "1" || value.eq_ignore_ascii_case("true");
        assert!(parsed("1"));
        assert!(parsed("TRUE"));
        assert!(!parsed("0"));
    }

    /// Minimal HTTP server: one connection whose behavior the test chooses.
    fn spawn_server(
        on_connection: impl Fn(std::net::TcpStream) + Send + Sync + 'static,
    ) -> (u16, std::thread::JoinHandle<()>) {
        let listener = TcpListener::bind("127.0.0.1:0").expect("bind");
        let port = listener.local_addr().expect("addr").port();
        let handle = std::thread::spawn(move || {
            while let Ok((stream, _)) = listener.accept() {
                std::thread::scope(|scope| {
                    let behavior = &on_connection;
                    scope.spawn(move || behavior(stream));
                });
            }
        });
        (port, handle)
    }

    /// Consume one complete HTTP request (headers plus the Content-Length
    /// body) so the server never answers while the client is still writing.
    fn read_request(stream: &mut std::net::TcpStream) {
        stream
            .set_read_timeout(Some(Duration::from_secs(2)))
            .expect("timeout");
        let mut received: Vec<u8> = Vec::new();
        let mut buffer = [0u8; 8192];
        loop {
            match stream.read(&mut buffer) {
                Ok(0) | Err(_) => break,
                Ok(count) => {
                    received.extend_from_slice(&buffer[..count]);
                    if let Some(header_end) =
                        received.windows(4).position(|window| window == b"\r\n\r\n")
                    {
                        let headers = String::from_utf8_lossy(&received[..header_end]);
                        let content_length = headers
                            .lines()
                            .find_map(|line| {
                                let (name, value) = line.split_once(':')?;
                                name.eq_ignore_ascii_case("content-length")
                                    .then(|| value.trim().parse::<usize>().ok())?
                            })
                            .unwrap_or(0);
                        if received.len() >= header_end + 4 + content_length {
                            break;
                        }
                    }
                }
            }
        }
    }

    #[test]
    fn cancelled_request_does_not_block_the_next_one() {
        // Connection 1 streams one frame and then stalls forever.
        // Connection 2 answers quickly.
        let (port, _server) = spawn_server(|mut stream| {
            read_request(&mut stream);
            let _ = stream.write_all(
                b"HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\n\r\n\
                  data: {\"choices\":[{\"delta\":{\"content\":\"first \"},\"finish_reason\":null}]}\n\n",
            );
            let _ = stream.flush();
            // Stall: keep the socket open without sending anything else.
            std::thread::sleep(Duration::from_secs(6));
        });
        let (mut worker, mut receiver) =
            worker_with(&format!("http://127.0.0.1:{port}/v1/chat/completions"));
        let messages = vec![Message {
            role: crate::chat::Role::User,
            content: String::from("hello"),
        }];
        worker.dispatch(1, messages.clone(), Some(String::from("test-key")));

        // Wait briefly for the first delta to prove request A is streaming.
        let deadline = Instant::now() + Duration::from_secs(3);
        let mut saw_a_delta = false;
        while Instant::now() < deadline && !saw_a_delta {
            while let Ok(event) = receiver.try_recv() {
                if matches!(&event, AppEvent::ChatDelta { request_id: 1, .. }) {
                    saw_a_delta = true;
                }
            }
            std::thread::sleep(Duration::from_millis(10));
        }
        assert!(saw_a_delta, "request A started streaming");

        // Cancel A and immediately submit B.
        worker.cancel_active();
        let started = Instant::now();
        worker.dispatch(2, messages, Some(String::from("test-key")));

        // B must proceed; with the old blocking join this waited for A's stall.
        let deadline = Instant::now() + Duration::from_secs(3);
        let mut b_finished = false;
        while Instant::now() < deadline && !b_finished {
            while let Ok(event) = receiver.try_recv() {
                if matches!(&event, AppEvent::ChatFinished { request_id: 2, .. }) {
                    b_finished = true;
                }
            }
            std::thread::sleep(Duration::from_millis(10));
        }
        assert!(b_finished, "request B finished without waiting for A");
        assert!(
            started.elapsed() < Duration::from_secs(3),
            "B latency was bounded"
        );
    }

    #[test]
    fn cancellation_is_per_generation() {
        let (ui_sender, _receiver) = async_mpsc::channel(EVENT_QUEUE);
        let transport = AsyncSubqTransport::with_endpoint(
            "http://127.0.0.1:1/v1/chat/completions",
            TimeoutPolicy::fast(),
        );
        let mut worker = Worker::new(transport, ui_sender);
        // Recovery checkpoints live beside run records in the private data dir.
        worker.checkpoint_root = Some(
            crate::platform::PlatformPaths::resolve()
                .runs_dir()
                .join("checkpoints"),
        );
        let (first_tx, first_rx) = watch::channel(false);
        worker.cancel = Some(first_tx);
        worker.cancel_active();
        assert!(*first_rx.borrow(), "the first generation is cancelled");
        let (second_tx, second_rx) = watch::channel(false);
        worker.cancel = Some(second_tx);
        assert!(!*second_rx.borrow(), "a new generation starts uncancelled");
    }

    // ---- Conversation lifecycle through the production pipeline ----

    /// Drives real `AppEvent`s through [`apply`] (the reducer plus effect
    /// execution) against a real `SessionStore`, optionally backed by a
    /// SQLite file.
    struct Pipeline {
        state: AppState,
        auth: AuthState,
        worker: Worker,
        clipboard: FakeClipboard,
        store: SessionStore,
        path: Option<std::path::PathBuf>,
        _receiver: AsyncReceiver<AppEvent>,
    }

    impl Pipeline {
        fn new(path: Option<std::path::PathBuf>) -> Self {
            let mut state = AppState::new(true, 120, 32);
            state.project = String::from("myapp");
            state.project_id = String::from("p-pipeline");
            state.connection = app::ConnectionView::stored();
            state.history_mode = crate::session_store::HistoryMode::Local;
            app::enter_chat(&mut state);
            let auth = AuthState::with_fake(FakeStore::with("k"), None);
            let (worker, receiver) = worker_with("http://127.0.0.1:1/v1/chat/completions");
            let store = match &path {
                Some(path) => SessionStore::open(path),
                None => SessionStore::in_memory(),
            }
            .expect("store");
            Self {
                state,
                auth,
                worker,
                clipboard: clipboard(),
                store,
                path,
                _receiver: receiver,
            }
        }

        /// The production event/effect pipeline.
        fn feed(&mut self, event: AppEvent) {
            apply(
                event,
                &mut self.state,
                &mut self.auth,
                &mut self.worker,
                &mut self.clipboard,
                &mut self.store,
            );
        }

        fn send(&mut self, text: &str) {
            for character in text.chars() {
                self.feed(AppEvent::Key(app::Key::Char(character)));
            }
            self.feed(AppEvent::Key(app::Key::Enter));
        }

        /// A streamed reply followed by its terminal event.
        fn reply(&mut self, request_id: u64, text: &str) {
            self.feed(AppEvent::ChatDelta {
                request_id,
                text: text.to_string(),
            });
            self.finish(request_id, app::ChatOutcome::Completed);
        }

        fn finish(&mut self, request_id: u64, outcome: app::ChatOutcome) {
            self.feed(AppEvent::ChatFinished {
                request_id,
                outcome,
                usage: None,
                elapsed_ms: 5,
            });
        }

        fn active_id(&self) -> String {
            self.state
                .active_session
                .as_ref()
                .expect("an active session")
                .id
                .clone()
        }

        /// Open a stored conversation through the sidebar, as a user would.
        fn open_session(&mut self, id: &str) {
            if !self.state.sidebar_open {
                self.feed(AppEvent::Key(app::Key::CtrlB));
            }
            let index = self
                .state
                .filtered_sessions()
                .iter()
                .position(|session| session.id == id)
                .expect("session listed in the sidebar");
            // Focus the list row (Down from the New chat entry does this too).
            self.state.sidebar_selected = index;
            self.state.sidebar_new_selected = false;
            self.feed(AppEvent::Key(app::Key::Enter));
            assert_eq!(self.active_id(), id);
        }

        fn messages(&self, id: &str) -> Vec<(String, String)> {
            self.store
                .load_messages(&self.state.project_id, id)
                .expect("messages")
                .into_iter()
                .map(|message| (message.role, message.content))
                .collect()
        }
    }

    fn unique_db_path() -> std::path::PathBuf {
        let nanos = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|duration| duration.as_nanos())
            .unwrap_or(0);
        std::env::temp_dir().join(format!("recall-pipeline-{}-{nanos}.db", std::process::id()))
    }

    fn remove_database(path: &std::path::Path) {
        std::fs::remove_file(path).ok();
        std::fs::remove_file(format!("{}-wal", path.display())).ok();
        std::fs::remove_file(format!("{}-shm", path.display())).ok();
    }

    #[test]
    fn a_new_b_a_b_keeps_exact_message_isolation_with_real_sqlite() {
        let path = unique_db_path();
        {
            let mut pipeline = Pipeline::new(Some(path.clone()));
            // Conversation A.
            pipeline.send("A question");
            pipeline.reply(1, "A answer");
            let a_id = pipeline.active_id();

            // /new detaches A; an immediate rename must not touch it.
            pipeline.send("/new");
            assert!(pipeline.state.active_session.is_none(), "detached");
            pipeline.send("/rename AfterNew");
            assert!(pipeline
                .state
                .notice_text()
                .unwrap_or("")
                .contains("No active conversation"));
            assert_eq!(
                pipeline
                    .store
                    .get_session(&pipeline.state.project_id, &a_id)
                    .unwrap()
                    .unwrap()
                    .title,
                "A question",
                "the previous conversation was not renamed"
            );

            // Conversation B.
            pipeline.send("B question");
            pipeline.reply(2, "B answer");
            let b_id = pipeline.active_id();
            assert_ne!(a_id, b_id, "a new session, not the old one");

            // Back to A through the sidebar, add a turn, then do the same in B.
            pipeline.open_session(&a_id);
            pipeline.send("A follow-up");
            pipeline.reply(3, "A answer 2");
            pipeline.open_session(&b_id);
            pipeline.send("B follow-up");
            pipeline.reply(4, "B answer 2");

            assert_eq!(
                pipeline.messages(&a_id),
                vec![
                    (String::from("user"), String::from("A question")),
                    (String::from("assistant"), String::from("A answer")),
                    (String::from("user"), String::from("A follow-up")),
                    (String::from("assistant"), String::from("A answer 2")),
                ]
            );
            assert_eq!(
                pipeline.messages(&b_id),
                vec![
                    (String::from("user"), String::from("B question")),
                    (String::from("assistant"), String::from("B answer")),
                    (String::from("user"), String::from("B follow-up")),
                    (String::from("assistant"), String::from("B answer 2")),
                ]
            );

            // Restart: the SQLite file, not just memory, holds both.
            pipeline.store = SessionStore::open(&path).expect("reopen");
            assert_eq!(pipeline.messages(&a_id).len(), 4);
            assert_eq!(pipeline.messages(&b_id).len(), 4);
            assert_eq!(pipeline.path.as_deref(), Some(path.as_path()));
        }
        remove_database(&path);
    }

    #[test]
    fn clear_detaches_and_the_old_conversation_survives_a_restart() {
        let path = unique_db_path();
        let (a_id, b_id);
        {
            let mut pipeline = Pipeline::new(Some(path.clone()));
            pipeline.send("A question");
            pipeline.reply(1, "A answer");
            a_id = pipeline.active_id();
            // /clear detaches instead of appending to the stored session.
            pipeline.send("/clear");
            assert!(pipeline.state.active_session.is_none());
            assert!(pipeline.state.transcript.is_empty());
            pipeline.send("B question");
            pipeline.reply(2, "B answer");
            b_id = pipeline.active_id();
            assert_ne!(a_id, b_id);
            assert_eq!(
                pipeline.messages(&a_id),
                vec![
                    (String::from("user"), String::from("A question")),
                    (String::from("assistant"), String::from("A answer")),
                ],
                "the cleared conversation was not appended to"
            );
        }
        // Restart: the pre-clear conversation is still stored and restorable.
        {
            let mut pipeline = Pipeline::new(Some(path.clone()));
            pipeline.open_session(&a_id);
            assert_eq!(
                pipeline.state.transcript.len(),
                2,
                "the cleared conversation restores intact"
            );
            assert!(!pipeline.state.history_hold);
        }
        remove_database(&path);
    }

    #[test]
    fn switching_history_storage_keeps_the_transcript_and_saves_only_on_request() {
        let path = unique_db_path();
        let mut pipeline = Pipeline::new(Some(path.clone()));
        pipeline.state.history_db_path = Some(path.clone());
        pipeline.send("kept question");
        pipeline.reply(1, "kept answer");
        let saved_id = pipeline.active_id();
        // Switch to session-only: the transcript stays visible.
        pipeline.send("/history off");
        assert_eq!(
            pipeline.state.history_mode,
            crate::session_store::HistoryMode::SessionOnly
        );
        assert_eq!(pipeline.state.transcript.len(), 2, "never discarded");
        assert!(pipeline.state.active_session.is_none(), "detached");
        // Back to local: the transcript is kept but held, not silently saved.
        pipeline.send("/history on");
        assert_eq!(
            pipeline.state.history_mode,
            crate::session_store::HistoryMode::Local
        );
        assert_eq!(pipeline.state.transcript.len(), 2);
        assert!(pipeline.state.history_hold);
        let sessions_before = pipeline.store.list_sessions("p-pipeline").unwrap().len();
        // A new message is sent but not persisted while held.
        pipeline.send("held question");
        pipeline.reply(2, "held answer");
        assert_eq!(
            pipeline.store.list_sessions("p-pipeline").unwrap().len(),
            sessions_before,
            "no new conversation was persisted without explicit permission"
        );
        assert_eq!(
            pipeline.messages(&saved_id).len(),
            2,
            "the stored conversation was not appended to"
        );
        // Explicit save stores the whole visible transcript as one session.
        pipeline.send("/history save");
        let sessions = pipeline.store.list_sessions("p-pipeline").unwrap();
        assert_eq!(sessions.len(), sessions_before + 1);
        let new_id = sessions[0].id.clone();
        assert_ne!(new_id, saved_id, "a new conversation, not the old one");
        assert!(!pipeline.state.history_hold);
        assert_eq!(pipeline.messages(&new_id).len(), 4);
        // Afterwards new messages append to that session normally.
        pipeline.send("after question");
        pipeline.reply(3, "after answer");
        assert_eq!(pipeline.messages(&new_id).len(), 6);
        // The originally saved conversation was not touched by the switch.
        assert!(pipeline
            .store
            .get_session("p-pipeline", &saved_id)
            .unwrap()
            .is_some());
        remove_database(&path);
    }

    #[test]
    fn repeated_new_leaves_one_clean_conversation_and_no_empty_sessions() {
        let mut pipeline = Pipeline::new(None);
        pipeline.send("first");
        pipeline.reply(1, "one");
        assert_eq!(pipeline.store.list_sessions("p-pipeline").unwrap().len(), 1);
        for _ in 0..3 {
            pipeline.send("/new");
        }
        assert!(pipeline.state.active_session.is_none());
        assert!(pipeline.state.transcript.is_empty());
        assert_eq!(pipeline.state.chat_phase, app::ChatPhase::Idle);
        assert_eq!(
            pipeline.store.list_sessions("p-pipeline").unwrap().len(),
            1,
            "empty conversations are never persisted"
        );
        // The first real message persists the temporary conversation and the
        // sidebar is refreshed in the same step.
        let before = pipeline.state.next_request_id;
        pipeline.send("second");
        assert!(
            pipeline.state.next_request_id > before,
            "IDs stay monotonic"
        );
        let active = pipeline.active_id();
        assert!(pipeline
            .state
            .sessions
            .iter()
            .any(|session| session.id == active));
    }

    #[test]
    fn late_events_never_cross_into_a_new_conversation() {
        let mut pipeline = Pipeline::new(None);
        pipeline.send("A question");
        pipeline.feed(AppEvent::Key(app::Key::Esc));
        assert!(!pipeline.state.chat_phase.is_active());
        // Late delta and terminal event for the cancelled request are dropped.
        pipeline.feed(AppEvent::ChatDelta {
            request_id: 1,
            text: String::from("late"),
        });
        pipeline.finish(1, app::ChatOutcome::Completed);
        pipeline.send("/new");
        pipeline.feed(AppEvent::ChatDelta {
            request_id: 1,
            text: String::from("later"),
        });
        pipeline.finish(1, app::ChatOutcome::Completed);
        assert!(
            pipeline.state.transcript.is_empty(),
            "nothing crossed the boundary"
        );
    }

    #[test]
    fn switching_conversations_never_inherits_scroll_or_jump_state() {
        let mut pipeline = Pipeline::new(None);
        pipeline.send("A question");
        pipeline.reply(1, "A answer");
        let a_id = pipeline.active_id();
        // A has been scrolled up.
        pipeline.feed(AppEvent::ViewportInfo {
            total_lines: 100,
            view_height: 10,
        });
        pipeline.state.scroll_top = 40;
        pipeline.state.follow_tail = false;
        // New chat starts completely clean.
        pipeline.send("/new");
        assert_eq!(pipeline.state.scroll_top, 0);
        assert!(pipeline.state.follow_tail);
        assert_eq!(pipeline.state.max_scroll, 0);
        // Opening A restores A's own viewport, never the new chat's.
        pipeline.open_session(&a_id);
        assert_eq!(pipeline.state.scroll_top, 40);
        assert!(!pipeline.state.follow_tail);
    }

    #[test]
    fn history_command_is_visible_in_the_rendered_chat() {
        use crate::tui::theme::Theme;
        use ratatui::backend::TestBackend;
        use ratatui::Terminal;

        let mut pipeline = Pipeline::new(None);
        pipeline.send("/history");
        assert!(pipeline.state.sidebar_open, "history opens the sidebar");
        let mut terminal = Terminal::new(TestBackend::new(120, 32)).expect("terminal");
        let mut cache = render::chat::TranscriptCache::default();
        let theme = Theme::graphite();
        terminal
            .draw(|frame| render::draw(frame, &pipeline.state, &theme, &mut cache))
            .expect("draw");
        let screen: String = terminal
            .backend()
            .buffer()
            .content
            .iter()
            .map(|cell| cell.symbol())
            .collect();
        assert!(screen.contains("History:"), "storage status is visible");
        assert!(screen.contains("history:"), "sidebar footer is visible");
    }

    #[test]
    fn files_command_runs_through_the_worker_and_returns_a_bounded_listing() {
        let nanos = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|duration| duration.as_nanos())
            .unwrap_or(0);
        let dir =
            std::env::temp_dir().join(format!("recall-worker-tool-{}-{nanos}", std::process::id()));
        std::fs::create_dir_all(dir.join("src")).unwrap();
        std::fs::write(dir.join("src/main.rs"), b"fn main() {}\n").unwrap();
        std::fs::write(dir.join("README.md"), b"# demo\n").unwrap();
        std::fs::write(dir.join(".env"), b"SECRET=1\n").unwrap();

        let mut pipeline = Pipeline::new(None);
        pipeline.state.project_dir = dir.clone();
        pipeline.state.project_kind = Some(crate::project::ProjectKind::Directory);
        pipeline.state.project_blocked = None;
        pipeline.send("/project trust");
        assert_eq!(
            pipeline.state.project_access,
            crate::project::ProjectAccess::Trusted
        );
        pipeline.send("/files");

        // The operation runs on the blocking pool; drain the UI queue until
        // its terminal event arrives.
        let deadline = Instant::now() + Duration::from_secs(20);
        let mut finished = false;
        while Instant::now() < deadline && !finished {
            let mut events = Vec::new();
            while let Ok(event) = pipeline._receiver.try_recv() {
                events.push(event);
            }
            for event in events {
                if matches!(&event, AppEvent::ToolFinished { .. }) {
                    finished = true;
                }
                pipeline.feed(event);
            }
            if !finished {
                std::thread::sleep(Duration::from_millis(10));
            }
        }
        assert!(finished, "the tool finished within the deadline");
        let panel = pipeline.state.tool_output.as_ref().expect("panel");
        assert_eq!(panel.status, Some(crate::tools::ToolStatus::Succeeded));
        let text = panel.lines.join("\n");
        assert!(text.contains("src/main.rs"), "{text}");
        assert!(text.contains("README.md"), "{text}");
        assert!(
            !text.contains(".env"),
            "sensitive files are never listed: {text}"
        );
        // Displaying a tool result is not a model turn.
        assert_eq!(pipeline.state.chat_phase, app::ChatPhase::Idle);
        assert!(pipeline.state.transcript.is_empty());
        std::fs::remove_dir_all(&dir).ok();
    }

    /// Pump the UI queue until an event satisfies `done`, applying every event
    /// through the production pipeline. Bounded so a hung worker fails.
    fn pump_until(pipeline: &mut Pipeline, mut done: impl FnMut(&AppEvent) -> bool) -> bool {
        let deadline = Instant::now() + Duration::from_secs(20);
        while Instant::now() < deadline {
            let mut events = Vec::new();
            while let Ok(event) = pipeline._receiver.try_recv() {
                events.push(event);
            }
            for event in events {
                let finished = done(&event);
                pipeline.feed(event);
                if finished {
                    return true;
                }
            }
            std::thread::sleep(Duration::from_millis(5));
        }
        false
    }

    /// A credential store shared between the test and the worker thread.
    #[derive(Clone, Default)]
    struct SharedStore(std::sync::Arc<std::sync::Mutex<FakeStore>>);

    impl crate::auth::CredentialStore for SharedStore {
        fn get(&self) -> Result<Option<Secret>, String> {
            crate::auth::CredentialStore::get(&*self.0.lock().expect("not poisoned"))
        }

        fn set(&mut self, secret: &Secret) -> Result<(), String> {
            crate::auth::CredentialStore::set(&mut *self.0.lock().expect("not poisoned"), secret)
        }

        fn delete(&mut self) -> Result<(), String> {
            crate::auth::CredentialStore::delete(&mut *self.0.lock().expect("not poisoned"))
        }

        fn is_persistent(&self) -> bool {
            true
        }

        fn label(&self) -> &'static str {
            "shared fake store"
        }
    }

    #[test]
    fn a_slow_delete_runs_in_the_background_and_applies_its_answer() {
        let nanos = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|duration| duration.as_nanos())
            .unwrap_or(0);
        let dir = std::env::temp_dir().join(format!(
            "recall-worker-delete-{}-{nanos}",
            std::process::id()
        ));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("history.db");
        let mut pipeline = Pipeline::new(Some(path.clone()));
        pipeline.state.history_db_path = Some(path);
        pipeline.worker.defer = true;
        let session = pipeline
            .store
            .create_session("p-pipeline", "myapp", "Doomed", "m")
            .unwrap();
        refresh_sessions(&mut pipeline.state, &pipeline.store, "");
        assert!(pipeline.state.sessions.iter().any(|s| s.id == session.id));

        execute(
            Effect::DeleteSession {
                id: session.id.clone(),
            },
            &mut pipeline.state,
            &mut pipeline.auth,
            &mut pipeline.worker,
            &mut pipeline.clipboard,
            &mut pipeline.store,
        );
        // Dispatched, not done: the interface is free while the vacuum runs.
        assert!(pipeline.state.pending_deletes.contains(&session.id));
        assert!(pipeline.state.sessions.iter().any(|s| s.id == session.id));
        assert!(pipeline
            .state
            .notice_text()
            .unwrap_or("")
            .contains("Deleting"));

        let answered = pump_until(&mut pipeline, |event| {
            matches!(event, AppEvent::Background(result)
                if matches!(**result, app::BackgroundResult::SessionDeleted { .. }))
        });
        assert!(
            answered,
            "the background delete answered within the deadline"
        );
        assert!(pipeline.state.pending_deletes.is_empty());
        assert!(!pipeline.state.sessions.iter().any(|s| s.id == session.id));
        assert!(pipeline
            .store
            .get_session("p-pipeline", &session.id)
            .unwrap()
            .is_none());
        assert_eq!(
            pipeline.state.notice_text().unwrap_or(""),
            "Conversation deleted."
        );
        std::fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn a_failed_background_delete_is_reported_and_keeps_the_conversation() {
        let nanos = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|duration| duration.as_nanos())
            .unwrap_or(0);
        let dir = std::env::temp_dir().join(format!(
            "recall-worker-delete-fail-{}-{nanos}",
            std::process::id()
        ));
        std::fs::create_dir_all(&dir).unwrap();
        let garbage = dir.join("history.db");
        std::fs::write(&garbage, b"this is not a database").unwrap();

        let mut pipeline = Pipeline::new(None);
        pipeline.state.history_db_path = Some(garbage);
        pipeline.worker.defer = true;
        let session = pipeline
            .store
            .create_session("p-pipeline", "myapp", "Kept", "m")
            .unwrap();
        refresh_sessions(&mut pipeline.state, &pipeline.store, "");
        execute(
            Effect::DeleteSession {
                id: session.id.clone(),
            },
            &mut pipeline.state,
            &mut pipeline.auth,
            &mut pipeline.worker,
            &mut pipeline.clipboard,
            &mut pipeline.store,
        );
        let answered = pump_until(&mut pipeline, |event| {
            matches!(event, AppEvent::Background(result)
                if matches!(**result, app::BackgroundResult::SessionDeleted { .. }))
        });
        assert!(answered);
        // A failed write is never shown as a successful save.
        assert!(pipeline.state.sessions.iter().any(|s| s.id == session.id));
        let notice = pipeline.state.notice_text().unwrap_or("").to_string();
        assert!(notice.contains("not deleted"), "{notice}");
        assert!(!notice.contains("Conversation deleted."), "{notice}");
        assert!(pipeline.state.pending_deletes.is_empty());
        std::fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn a_delete_answer_from_another_workspace_is_dropped() {
        let mut pipeline = Pipeline::new(None);
        let before = pipeline.state.sessions.len();
        pipeline.feed(AppEvent::Background(Box::new(
            app::BackgroundResult::SessionDeleted {
                project_id: String::from("some-other-project"),
                id: String::from("s-elsewhere"),
                result: Ok(()),
            },
        )));
        assert_eq!(pipeline.state.sessions.len(), before, "no refresh applied");
        assert!(!pipeline
            .state
            .notice_text()
            .unwrap_or("")
            .contains("deleted"));
    }

    #[test]
    fn a_deferred_clipboard_answer_applies_through_the_same_path() {
        let mut pipeline = Pipeline::new(None);
        pipeline.feed(AppEvent::Background(Box::new(
            app::BackgroundResult::ClipboardRead(Ok(String::from("pasted text"))),
        )));
        assert_eq!(pipeline.state.composer.text(), "pasted text");
        pipeline.feed(AppEvent::Background(Box::new(
            app::BackgroundResult::ClipboardRead(Err(String::from("clipboard unavailable"))),
        )));
        assert!(pipeline
            .state
            .notice_text()
            .unwrap_or("")
            .contains("unavailable"));
        pipeline.feed(AppEvent::Background(Box::new(
            app::BackgroundResult::ClipboardWrite {
                label: String::from("code block 1 (rust)"),
                shown: 12,
                result: Err(String::from("clipboard busy")),
            },
        )));
        assert!(pipeline
            .state
            .notice_text()
            .unwrap_or("")
            .contains("clipboard busy"));
    }

    #[test]
    fn a_deferred_credential_save_uses_the_injected_store_and_adopts_at_once() {
        let mut pipeline = Pipeline::new(None);
        pipeline.worker.defer = true;
        let shared = SharedStore::default();
        let written = shared.clone();
        pipeline.worker.credential_store = std::sync::Arc::new(move || Box::new(written.clone()));
        execute(
            Effect::Connect {
                key: Secret::new("test-key"),
                save: true,
            },
            &mut pipeline.state,
            &mut pipeline.auth,
            &mut pipeline.worker,
            &mut pipeline.clipboard,
            &mut pipeline.store,
        );
        assert_eq!(
            pipeline.auth.key(),
            Some("test-key"),
            "the session adopts the key without waiting for the OS"
        );
        let answered = pump_until(&mut pipeline, |event| {
            matches!(event, AppEvent::Background(result)
                if matches!(**result, app::BackgroundResult::CredentialSaved { .. }))
        });
        assert!(answered);
        assert_eq!(
            shared
                .0
                .lock()
                .unwrap()
                .secret
                .as_ref()
                .map(|secret| secret.expose().to_string()),
            Some(String::from("test-key"))
        );
    }

    #[test]
    fn a_stale_credential_answer_is_dropped() {
        let mut pipeline = Pipeline::new(None);
        pipeline.state.auth_generation = 2;
        pipeline.feed(AppEvent::Background(Box::new(
            app::BackgroundResult::CredentialSaved {
                generation: 1,
                result: Err(String::from("locked")),
            },
        )));
        assert!(!pipeline
            .state
            .notice_text()
            .unwrap_or("")
            .contains("could not save"));
        pipeline.feed(AppEvent::Background(Box::new(
            app::BackgroundResult::CredentialSaved {
                generation: 2,
                result: Err(String::from("locked")),
            },
        )));
        assert!(pipeline
            .state
            .notice_text()
            .unwrap_or("")
            .contains("could not save"));
    }

    #[test]
    fn agent_run_through_the_worker_answers_from_real_tool_evidence() {
        use std::sync::atomic::{AtomicUsize, Ordering};
        use std::sync::Arc;

        let nanos = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|duration| duration.as_nanos())
            .unwrap_or(0);
        let dir = std::env::temp_dir().join(format!(
            "recall-worker-agent-{}-{nanos}",
            std::process::id()
        ));
        std::fs::create_dir_all(dir.join("src")).unwrap();
        std::fs::write(
            dir.join("src/main.rs"),
            b"fn main() { let entry = true; }\n",
        )
        .unwrap();

        let requests = Arc::new(AtomicUsize::new(0));
        let (port, _server) = spawn_server({
            let requests = Arc::clone(&requests);
            move |mut stream| {
                read_request(&mut stream);
                let index = requests.fetch_add(1, Ordering::SeqCst);
                let _ =
                    stream.write_all(b"HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\n\r\n");
                if index == 0 {
                    let _ = stream.write_all(
                        b"data: {\"choices\":[{\"delta\":{\"tool_calls\":[{\"index\":0,\"id\":\"call_1\",\"function\":{\"name\":\"read_project_file\",\"arguments\":\"{\\\"path\\\":\\\"src/main.rs\\\",\\\"start_line\\\":null,\\\"end_line\\\":null}\"}}]},\"finish_reason\":\"tool_calls\"}]}\n\n",
                    );
                } else {
                    let _ = stream.write_all(
                        b"data: {\"choices\":[{\"delta\":{\"content\":\"The entry point is src/main.rs [E1].\"},\"finish_reason\":null}]}\n\n",
                    );
                }
                let _ = stream.write_all(b"data: [DONE]\n\n");
                let _ = stream.flush();
            }
        });

        let mut pipeline = Pipeline::new(None);
        let (worker, receiver) =
            worker_with(&format!("http://127.0.0.1:{port}/v1/chat/completions"));
        pipeline.worker = worker;
        pipeline._receiver = receiver;
        pipeline.state.project_dir = dir.clone();
        pipeline.state.project_kind = Some(crate::project::ProjectKind::Directory);
        pipeline.state.project_blocked = None;
        pipeline.send("/project trust");
        assert_eq!(
            pipeline.state.project_access,
            crate::project::ProjectAccess::Trusted
        );
        pipeline.state.provider_consent.grant_session();
        pipeline.send("Where is the entry point?");

        let deadline = Instant::now() + Duration::from_secs(30);
        let mut finished = false;
        while Instant::now() < deadline && !finished {
            let mut events = Vec::new();
            while let Ok(event) = pipeline._receiver.try_recv() {
                events.push(event);
            }
            for event in events {
                if let AppEvent::Agent { event, .. } = &event {
                    if matches!(event.as_ref(), AgentEvent::Finished(_)) {
                        finished = true;
                    }
                }
                pipeline.feed(event);
            }
            if !finished {
                std::thread::sleep(Duration::from_millis(10));
            }
        }
        assert!(finished, "the agent run finished");
        let activity = pipeline
            .state
            .transcript
            .iter()
            .find(|entry| entry.role == app::ChatRole::Activity)
            .expect("an activity group");
        assert!(activity.text.contains("✓ read"), "{}", activity.text);
        assert!(activity.text.contains("[E1]"), "{}", activity.text);
        let answer = pipeline
            .state
            .transcript
            .iter()
            .rev()
            .find(|entry| entry.role == app::ChatRole::Assistant)
            .expect("an answer");
        assert!(answer.text.contains("src/main.rs [E1]"));
        assert!(matches!(
            pipeline.state.chat_phase,
            app::ChatPhase::Completed { .. }
        ));
        assert_eq!(requests.load(Ordering::SeqCst), 2, "two provider requests");
        std::fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn startup_resolution_honors_flags_then_preferences() {
        use crate::tui::preferences::StartupPreference;
        let current = std::path::Path::new("current");
        let previous = std::env::temp_dir();
        // An explicit path always wins and opens directly.
        assert_eq!(
            resolve_startup(
                StartupPreference::Home,
                Some(current),
                false,
                false,
                current,
                None
            ),
            (current.to_path_buf(), true)
        );
        // --home forces the home screen over any preference.
        assert_eq!(
            resolve_startup(
                StartupPreference::CurrentDirectory,
                None,
                true,
                false,
                current,
                Some(previous.clone())
            ),
            (current.to_path_buf(), false)
        );
        // --resume opens the current directory directly.
        assert_eq!(
            resolve_startup(StartupPreference::Home, None, false, true, current, None),
            (current.to_path_buf(), true)
        );
        // Saved preferences.
        assert_eq!(
            resolve_startup(StartupPreference::Home, None, false, false, current, None),
            (current.to_path_buf(), false)
        );
        assert_eq!(
            resolve_startup(
                StartupPreference::CurrentDirectory,
                None,
                false,
                false,
                current,
                None
            ),
            (current.to_path_buf(), true)
        );
        assert_eq!(
            resolve_startup(
                StartupPreference::PreviousWorkspace,
                None,
                false,
                false,
                current,
                Some(previous.clone())
            ),
            (previous, true)
        );
        // A deleted previous workspace falls back to home.
        let missing = std::env::temp_dir().join("recall-missing-workspace-xyz");
        assert_eq!(
            resolve_startup(
                StartupPreference::PreviousWorkspace,
                None,
                false,
                false,
                current,
                Some(missing)
            ),
            (current.to_path_buf(), false)
        );
    }

    #[test]
    fn the_production_verification_session_defaults_to_confinement() {
        use crate::process_runtime::{ExecutionAuthority, ExecutionGate};
        let nanos = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|duration| duration.as_nanos())
            .unwrap_or(0);
        let dir = std::env::temp_dir().join(format!(
            "recall-tui-session-{}-{nanos:x}",
            std::process::id()
        ));
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(
            dir.join("Cargo.toml"),
            "[package]\nname = \"x\"\nversion = \"0.1.0\"\n",
        )
        .unwrap();
        let session =
            verification_session_for(&dir, ExecutionAuthority::new(), ExecutionGate::new(1));
        match session.verifier {
            Some(verifier) => assert_eq!(
                verifier.profile().isolation_mode(),
                crate::verification::IsolationMode::Confined,
                "the terminal never picks trusted-host on its own"
            ),
            None => eprintln!(
                "cargo is unavailable through the process runtime; skipping: {:?}",
                session.unavailable
            ),
        }
        std::fs::remove_dir_all(&dir).ok();
        // A project without a Rust manifest requests no verification.
        let plain = std::env::temp_dir().join(format!(
            "recall-tui-session-plain-{}-{nanos:x}",
            std::process::id()
        ));
        std::fs::create_dir_all(&plain).unwrap();
        assert!(!verification_session_for(
            &plain,
            ExecutionAuthority::new(),
            ExecutionGate::new(1)
        )
        .is_enabled());
        std::fs::remove_dir_all(&plain).ok();
    }
}
