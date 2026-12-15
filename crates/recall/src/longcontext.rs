//! Reproducible long-context demonstration.
//!
//! One real project, one question, two ways of supplying evidence to the
//! model, and an honest ledger of what was actually sent:
//!
//! - **Graph arm** - Atlas answers structural questions about the project
//!   (definition, callers, references, dependencies, tests, impact, reuse and
//!   duplicate candidates). Bounded, classified, citing file and line spans.
//! - **Full arm** - the eligible source files are packed verbatim into one
//!   request, bounded by an explicit byte budget. Every included file is
//!   listed; every omitted one is named. It is never called "the whole
//!   repository" unless the counts actually agree.
//! - **Scripted checks** - ground-truth fragments are checked against what
//!   each arm really contains. This tests the machinery and context
//!   sufficiency, not a model's reasoning.
//! - **Live arm** (`--live`, owner-run) - the exact full-arm request is sent
//!   to SubQ Savant and the provider-reported usage is recorded next to the
//!   bytes Recall measured. Anything not run is reported as not run.
//!
//! The record is written under `runs/` so an owner can replay the numbers.

use crate::chat::{ChatTransport, Message, Role, SubqChatTransport};
use crate::project::{ProjectAccess, ProjectWorkspace};
use crate::source_graph::query::{self, AtlasQuery, AtlasQueryLimits, AtlasResult};
use crate::source_graph::{AtlasSession, SourceIndexLimits};
use crate::tools::{AuthorizedScope, Cancellation};
use std::io::Read;

/// Default question: a cross-file constraint in Recall itself.
pub const DEFAULT_QUESTION: &str = "Before a project tool runs, which component decides whether project content may be sent to the provider, and where is that consent enforced? Name the files.";

/// Options for one demonstration.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LongContextOptions {
    pub project_dir: std::path::PathBuf,
    pub question: String,
    pub symbol: Option<String>,
    /// Ground-truth fragments the evidence should contain.
    pub expect: Vec<String>,
    /// Byte budget for the full-context packet.
    pub full_budget: u64,
    /// Send the full packet to the live provider (owner-run only).
    pub live: bool,
    /// Keep the full packet in the printed report.
    pub show_packet: bool,
}

impl LongContextOptions {
    pub fn new(project_dir: impl Into<std::path::PathBuf>) -> Self {
        Self {
            project_dir: project_dir.into(),
            question: DEFAULT_QUESTION.to_string(),
            symbol: Some(String::from("ProviderConsent")),
            expect: vec![String::from("ProviderConsent"), String::from("consent.rs")],
            full_budget: 2 * 1024 * 1024,
            live: false,
            show_packet: false,
        }
    }
}

/// The Atlas arm: the exact bounded answers the graph tools would return.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct GraphArm {
    pub target: String,
    pub text: String,
    pub bytes: usize,
    /// Files the evidence cites.
    pub cited_files: Vec<String>,
    pub resolution: crate::source_graph::Resolution,
}

/// The full-context arm: every byte of the packet, accounted.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FullArm {
    pub packet: String,
    pub bytes: u64,
    /// The byte budget this packet was assembled under.
    pub budget: u64,
    /// Included files with their content byte counts.
    pub files: Vec<(String, u64)>,
    /// Indexed files the budget left out.
    pub omitted: Vec<String>,
    /// Files the Atlas walk skipped (unsupported, binary, ...).
    pub skipped: usize,
    pub indexed_files: usize,
    pub truncated: bool,
}

impl FullArm {
    /// Whether every indexed file made it into the packet.
    pub fn is_complete(&self) -> bool {
        !self.truncated && self.omitted.is_empty()
    }
}

/// One ground-truth fragment and where it was actually found.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct GroundCheck {
    pub fragment: String,
    pub in_full_packet: bool,
    /// The graph's own text contains it.
    pub in_graph_text: bool,
    /// A file the graph cites contains it.
    pub in_graph_cited_file: bool,
}

impl GroundCheck {
    pub fn supported_by_graph(&self) -> bool {
        self.in_graph_text || self.in_graph_cited_file
    }
}

/// The live provider measurement, when the owner ran it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LiveArm {
    /// Bytes of the serialized request body actually sent.
    pub request_bytes: u64,
    /// Provider-reported usage; `None` when it reported none.
    pub usage: Option<crate::provider::Usage>,
    pub answer: String,
}

/// Everything one demonstration established.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LongContextReport {
    pub workspace: String,
    pub root: String,
    pub question: String,
    pub index_summary: String,
    pub graph: Option<GraphArm>,
    pub full: FullArm,
    pub checks: Vec<GroundCheck>,
    pub live: Option<LiveArm>,
    /// Why the live arm did not run, if it was requested but impossible.
    pub live_note: Option<String>,
}

impl LongContextReport {
    /// One-line honesty statement about the full arm.
    pub fn coverage_line(&self) -> String {
        if self.full.is_complete() {
            format!(
                "the full arm carries all {} indexed source file(s) ({} bytes); {} file(s) were skipped by the index",
                self.full.indexed_files, self.full.bytes, self.full.skipped
            )
        } else {
            format!(
                "the full arm carries {} of {} indexed source file(s) ({} bytes, budget {}); {} file(s) were left out by the budget",
                self.full.files.len(),
                self.full.indexed_files,
                self.full.bytes,
                self.full.budget,
                self.full.omitted.len()
            )
        }
    }
}

fn scope_for(dir: &std::path::Path) -> Result<(ProjectWorkspace, AuthorizedScope), String> {
    let workspace = ProjectWorkspace::discover(dir).map_err(|error| error.to_string())?;
    let authorized = workspace
        .authorize(ProjectAccess::Trusted)
        .map_err(|error| error.to_string())?;
    let scope = AuthorizedScope::open(&authorized).map_err(|failure| failure.to_string())?;
    Ok((workspace, scope))
}

/// Read one whole indexed file through the authorized scope.
fn read_whole(scope: &AuthorizedScope, path: &str, limit: u64) -> Option<String> {
    let relative = std::path::Path::new(path);
    let (file, _metadata) = scope.open_file(relative).ok()?;
    let mut bytes = Vec::new();
    file.take(limit).read_to_end(&mut bytes).ok()?;
    String::from_utf8(bytes).ok()
}

fn graph_arm(session: &AtlasSession, target: &str) -> GraphArm {
    let limits = AtlasQueryLimits::defaults();
    let index = session.index();
    let queries = [
        AtlasQuery::Inspect {
            target: target.to_string(),
            limit: 10,
        },
        AtlasQuery::Reuse {
            hint: target.to_string(),
            limit: 10,
        },
        AtlasQuery::Duplicates {
            hint: Some(target.to_string()),
            limit: 10,
        },
    ];
    let mut text = String::new();
    let mut cited: std::collections::BTreeSet<String> = std::collections::BTreeSet::new();
    let mut resolution = crate::source_graph::Resolution::None;
    for question in &queries {
        let result: AtlasResult = query::run(index, question, &limits);
        text.push_str(&result.model_text());
        // The arm is as strong as its strongest answer, never its last one.
        resolution = resolution.max(result.resolution);
        for symbol in &result.symbols {
            cited.insert(symbol.file.clone());
        }
        for relation in result
            .callers
            .iter()
            .chain(&result.references)
            .chain(&result.dependencies)
            .chain(&result.tests)
        {
            cited.insert(relation.file.clone());
        }
        for duplicate in &result.duplicates {
            cited.insert(duplicate.left_file.clone());
            cited.insert(duplicate.right_file.clone());
        }
        cited.extend(result.impact_files.iter().cloned());
    }
    cited.remove("");
    GraphArm {
        target: target.to_string(),
        bytes: text.len(),
        text,
        cited_files: cited.into_iter().collect(),
        resolution,
    }
}

fn full_arm(
    session: &AtlasSession,
    scope: &AuthorizedScope,
    budget: u64,
    skipped: usize,
) -> FullArm {
    let index = session.index();
    let indexed_files = index.files().count();
    let mut packet = String::new();
    packet.push_str(
        "# Recall long-context demonstration\n\
         # This packet is bounded and explicitly accounted: it is not a claim of the whole repository.\n",
    );
    let mut files = Vec::new();
    let mut omitted = Vec::new();
    let mut truncated = false;
    for record in index.files() {
        let header = format!("\n==== {} (sha256 {}) ====\n", record.path, record.digest);
        let remaining = budget.saturating_sub(packet.len() as u64);
        if remaining <= header.len() as u64 {
            truncated = true;
            omitted.push(record.path.clone());
            continue;
        }
        let Some(content) = read_whole(scope, &record.path, remaining - header.len() as u64) else {
            omitted.push(record.path.clone());
            truncated = true;
            continue;
        };
        // The exact bytes this file would add, including the closing newline.
        let trailing = u64::from(!content.ends_with('\n'));
        if content.len() as u64 + trailing + header.len() as u64 > remaining {
            // The file did not fit whole: leave it out rather than send a
            // silently cut file.
            truncated = true;
            omitted.push(record.path.clone());
            continue;
        }
        packet.push_str(&header);
        packet.push_str(&content);
        if !content.ends_with('\n') {
            packet.push('\n');
        }
        files.push((record.path.clone(), content.len() as u64));
    }
    FullArm {
        bytes: packet.len() as u64,
        budget,
        packet,
        files,
        omitted,
        skipped,
        indexed_files,
        truncated,
    }
}

/// Run the demonstration. Offline by default; `live` needs `SUBQ_API_KEY`.
pub fn run(options: &LongContextOptions) -> Result<LongContextReport, String> {
    let (workspace, scope) = scope_for(&options.project_dir)?;
    let mut session = AtlasSession::new(scope.workspace_id());
    let report = session
        .sync(&scope, &SourceIndexLimits::defaults(), &Cancellation::new())
        .map_err(|error| error.to_string())?;

    let graph = options
        .symbol
        .as_deref()
        .map(|target| graph_arm(&session, target));
    let full = full_arm(&session, &scope, options.full_budget, report.files_skipped);

    // Ground truth: checked against what each arm really contains.
    let checks: Vec<GroundCheck> = options
        .expect
        .iter()
        .map(|fragment| {
            let in_graph_text = graph
                .as_ref()
                .is_some_and(|arm| arm.text.contains(fragment));
            let in_graph_cited_file = graph.as_ref().is_some_and(|arm| {
                arm.cited_files.iter().any(|path| {
                    read_whole(&scope, path, 512 * 1024)
                        .is_some_and(|content| content.contains(fragment))
                })
            });
            GroundCheck {
                fragment: fragment.clone(),
                in_full_packet: full.packet.contains(fragment),
                in_graph_text,
                in_graph_cited_file,
            }
        })
        .collect();

    let mut live = None;
    let mut live_note = None;
    if options.live {
        match std::env::var("SUBQ_API_KEY") {
            Ok(key) if !key.trim().is_empty() => {
                let mut transport = SubqChatTransport::default_timeout();
                let messages = live_messages(&full.packet, &options.question);
                let request_bytes = serde_json::to_string(&transport.body_json(&messages))
                    .map(|body| body.len() as u64)
                    .unwrap_or(0);
                let cancel = std::sync::atomic::AtomicBool::new(false);
                let mut sink = std::io::sink();
                match transport.send(&messages, Some(&key), &cancel, &mut sink) {
                    Ok(reply) => {
                        live = Some(LiveArm {
                            request_bytes,
                            usage: reply.usage_nonempty(),
                            answer: reply.text,
                        });
                    }
                    Err(error) => live_note = Some(format!("the live request failed: {error}")),
                }
            }
            _ => {
                live_note = Some(String::from(
                    "live arm not run: SUBQ_API_KEY is not set (the command never reads the owner's stored credential)",
                ))
            }
        }
    }

    Ok(LongContextReport {
        workspace: workspace.name().to_string(),
        root: scope.root().display().to_string(),
        question: options.question.clone(),
        index_summary: report.summary(),
        graph,
        full,
        checks,
        live,
        live_note,
    })
}

/// The exact messages of the live full-context request.
pub fn live_messages(packet: &str, question: &str) -> Vec<Message> {
    // The chat transport carries user and assistant turns only, so the
    // instruction is part of the one user message.
    vec![Message {
        role: Role::User,
        content: format!(
            "You are a coding assistant. Answer only from the project context below and cite file paths for every claim. If the context is insufficient, say exactly what is missing.\n\nQuestion: {question}\n\nProject context (bounded, explicitly accounted):\n{packet}"
        ),
    }]
}

/// A terminal-ready report. Sections are labeled by what produced them.
pub fn render(report: &LongContextReport, show_packet: bool) -> String {
    let mut out = String::new();
    out.push_str(&format!(
        "long-context demonstration · {} · {}\n",
        report.workspace, report.root
    ));
    out.push_str(&format!("question: {}\n", report.question));
    out.push_str(&format!("index: {}\n", report.index_summary));
    out.push_str("\n[graph-derived evidence · Atlas, no model]\n");
    match &report.graph {
        Some(graph) => {
            out.push_str(&format!(
                "target {} · classification {} · {} bytes · cites {} file(s)\n",
                graph.target,
                graph.resolution.label(),
                graph.bytes,
                graph.cited_files.len()
            ));
            out.push_str(&graph.text);
        }
        None => out.push_str("no symbol given (--symbol): the graph arm did not run\n"),
    }
    out.push_str("\n[full-context arm · assembled locally, sent only with --live]\n");
    out.push_str(&format!(
        "{} bytes · {} of {} indexed file(s) · {} skipped by the index\n",
        report.full.bytes,
        report.full.files.len(),
        report.full.indexed_files,
        report.full.skipped
    ));
    out.push_str(&format!("coverage: {}\n", report.coverage_line()));
    out.push_str(
        "claim: bounded, accounted context - not a claim of the whole repository unless the counts agree.\n",
    );
    if !report.full.omitted.is_empty() {
        let shown: Vec<&str> = report
            .full
            .omitted
            .iter()
            .take(12)
            .map(String::as_str)
            .collect();
        out.push_str(&format!(
            "left out by the budget: {}{}\n",
            shown.join(", "),
            if report.full.omitted.len() > shown.len() {
                format!(" … and {} more", report.full.omitted.len() - shown.len())
            } else {
                String::new()
            }
        ));
    }
    out.push_str("\n[scripted checks · machinery and context sufficiency, not model quality]\n");
    for check in &report.checks {
        out.push_str(&format!(
            "  {} {:?} · full packet: {} · graph text: {} · graph-cited file: {}\n",
            if check.in_full_packet && check.supported_by_graph() {
                "ok "
            } else {
                "gap"
            },
            check.fragment,
            if check.in_full_packet { "yes" } else { "no" },
            if check.in_graph_text { "yes" } else { "no" },
            if check.in_graph_cited_file {
                "yes"
            } else {
                "no"
            }
        ));
    }
    out.push_str("\n[live provider measurement]\n");
    match &report.live {
        Some(live) => {
            out.push_str(&format!(
                "request body {} bytes (measured before sending)\n",
                live.request_bytes
            ));
            match &live.usage {
                Some(usage) => out.push_str(&format!(
                    "provider-reported usage: prompt {} · completion {} · total {}\n",
                    usage
                        .prompt_tokens
                        .map(|value| value.to_string())
                        .unwrap_or_else(|| String::from("?")),
                    usage
                        .completion_tokens
                        .map(|value| value.to_string())
                        .unwrap_or_else(|| String::from("?")),
                    usage
                        .total_tokens
                        .map(|value| value.to_string())
                        .unwrap_or_else(|| String::from("?"))
                )),
                None => out.push_str("provider-reported usage: none\n"),
            }
            out.push_str(&format!("answer:\n{}\n", live.answer));
        }
        None => {
            out.push_str(
                report
                    .live_note
                    .as_deref()
                    .unwrap_or("not run: pass --live with SUBQ_API_KEY to send the full arm"),
            );
            out.push('\n');
        }
    }
    if show_packet {
        out.push_str("\n[full-context packet]\n");
        out.push_str(&report.full.packet);
    }
    out
}

/// The saved record: the numbers and the answer, never the packet itself.
pub fn record_json(report: &LongContextReport) -> String {
    serde_json::json!({
        "kind": "longcontext-demonstration",
        "workspace": report.workspace,
        "root": report.root,
        "question": report.question,
        "index": report.index_summary,
        "graph": report.graph.as_ref().map(|arm| serde_json::json!({
            "target": arm.target,
            "classification": arm.resolution.label(),
            "bytes": arm.bytes,
            "cited_files": arm.cited_files,
        })),
        "full": {
            "bytes": report.full.bytes,
            "files": report.full.files,
            "omitted": report.full.omitted,
            "skipped": report.full.skipped,
            "indexed_files": report.full.indexed_files,
            "truncated": report.full.truncated,
            "coverage": report.coverage_line(),
        },
        "checks": report.checks.iter().map(|check| serde_json::json!({
            "fragment": check.fragment,
            "in_full_packet": check.in_full_packet,
            "in_graph_text": check.in_graph_text,
            "in_graph_cited_file": check.in_graph_cited_file,
        })).collect::<Vec<_>>(),
        "live": report.live.as_ref().map(|live| serde_json::json!({
            "request_bytes": live.request_bytes,
            "usage": live.usage,
            "answer": live.answer,
        })),
        "live_note": report.live_note,
    })
    .to_string()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn temp_project(tag: &str) -> std::path::PathBuf {
        let nanos = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|duration| duration.as_nanos())
            .unwrap_or(0);
        let dir = std::env::temp_dir().join(format!(
            "recall-longcontext-{tag}-{}-{nanos}",
            std::process::id()
        ));
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    fn write(dir: &std::path::Path, relative: &str, content: &str) {
        let path = dir.join(relative);
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent).unwrap();
        }
        std::fs::write(path, content).unwrap();
    }

    /// A small project whose constraint spans three files.
    fn project(tag: &str) -> std::path::PathBuf {
        let dir = temp_project(tag);
        write(
            &dir,
            "src/lib.rs",
            "pub mod consent;\npub mod agent;\npub mod export;\n",
        );
        write(
            &dir,
            "src/consent.rs",
            "pub struct ProviderConsent { granted: bool }\n\nimpl ProviderConsent {\n    pub fn new() -> Self { Self { granted: false } }\n    pub fn is_authorized(&self) -> bool { self.granted }\n}\n",
        );
        write(
            &dir,
            "src/agent.rs",
            "use crate::consent::ProviderConsent;\n\npub fn run(consent: &ProviderConsent) -> bool {\n    consent.is_authorized()\n}\n",
        );
        write(
            &dir,
            "src/export.rs",
            "pub fn escape_column(value: &str) -> String { value.replace(',', \"\\\\,\") }\n\npub fn legacy_export(row: &[&str]) -> String {\n    row.iter().map(|cell| escape_column(cell)).collect::<Vec<_>>().join(\",\")\n}\n",
        );
        dir
    }

    #[test]
    fn both_arms_are_measured_and_ground_truth_is_checked_honestly() {
        let dir = project("measured");
        let mut options = LongContextOptions::new(&dir);
        options.expect = vec![String::from("ProviderConsent"), String::from("consent.rs")];
        let report = run(&options).unwrap();
        // The graph cites real files and spans.
        let graph = report.graph.as_ref().expect("graph arm");
        assert_ne!(
            graph.resolution,
            crate::source_graph::Resolution::None,
            "{graph:?}"
        );
        assert!(graph
            .cited_files
            .iter()
            .any(|path| path == "src/consent.rs"));
        assert!(!graph.text.is_empty());
        // The full arm includes every eligible file here.
        assert!(report.full.is_complete());
        assert_eq!(report.full.indexed_files, report.full.files.len());
        assert!(report.full.packet.contains("pub struct ProviderConsent"));
        assert!(report.full.packet.contains("escape_column"));
        // Ground truth: present in both arms.
        for check in &report.checks {
            assert!(check.in_full_packet, "{check:?}");
            assert!(check.supported_by_graph(), "{check:?}");
        }
        // The record contains the measurement, never the packet.
        let record = record_json(&report);
        assert!(record.contains("\"bytes\""));
        assert!(!record.contains("legacy_export"));
        let rendered = render(&report, false);
        assert!(rendered.contains("graph-derived evidence"));
        assert!(rendered.contains("scripted checks"));
        assert!(rendered.contains("not a claim of the whole repository"));
        assert!(!rendered.contains("[full-context packet]"));
        std::fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn a_budget_leaves_files_out_explicitly_and_never_claims_completeness() {
        let dir = project("budget");
        let mut options = LongContextOptions::new(&dir);
        options.full_budget = 120;
        let report = run(&options).unwrap();
        assert!(report.full.truncated, "{report:?}");
        assert!(!report.full.omitted.is_empty());
        assert!(!report.full.is_complete());
        assert!(report.full.bytes <= 200, "the packet stays near budget");
        let coverage = report.coverage_line();
        assert!(coverage.contains("of"), "{coverage}");
        assert!(coverage.contains("left out"), "{coverage}");
        std::fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn a_missing_fragment_is_reported_as_a_gap_not_hidden() {
        let dir = project("gap");
        let mut options = LongContextOptions::new(&dir);
        options.expect = vec![String::from("no_such_fragment_anywhere")];
        let report = run(&options).unwrap();
        let check = &report.checks[0];
        assert!(!check.in_full_packet);
        assert!(!check.supported_by_graph());
        let rendered = render(&report, false);
        assert!(rendered.contains("gap"), "{rendered}");
        std::fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn the_live_request_is_exactly_the_measured_messages() {
        let messages = live_messages("PACKET", "QUESTION");
        assert_eq!(messages.len(), 1);
        assert!(messages[0].content.contains("QUESTION"));
        assert!(messages[0].content.contains("PACKET"));
        assert!(messages[0].content.contains("cite file paths"));
    }
}
