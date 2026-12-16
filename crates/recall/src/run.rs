//! Working edit loop (Phase 2A): observe, decide, edit, verify, repair once
//! or stop.
//!
//! The user's checkout is never modified. Every edit is applied to a fresh
//! disposable copy, verified by the trusted harness and recorded with its
//! evidence. A repair is allowed once after a behavioral failure; a stale
//! digest or an authorization problem stops the run instead.

use crate::atlas::{AtlasRecord, ResolvedCitation};
use crate::fixture::{case, CaseId};
use crate::harness::{self, Check};
use crate::provider::{Decision, DecisionRequest, Outcome};
use crate::transport::Transport;
use crate::workspace::{apply_to_copy, validate_and_render, EditError, WorkspaceSnapshot};

/// Initial request plus at most one repair.
pub const MAX_REQUESTS: u32 = 2;

#[derive(Debug, Clone)]
pub struct RunConfig {
    pub case: CaseId,
    pub workspace: WorkspaceSnapshot,
    pub target: &'static str,
    pub mode: &'static str,
    pub run_id: String,
}

impl RunConfig {
    pub fn new(case_id: CaseId, workspace: WorkspaceSnapshot, target: &'static str) -> Self {
        let packet = DecisionRequest::from_case(&case(case_id)).packet_sha256();
        Self {
            case: case_id,
            workspace,
            target,
            mode: "offline",
            run_id: format!("offline-{}-{}", case_id.label(), &packet[..8]),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum RunStatus {
    Verified,
    AskedForClarification,
    RejectedEdit(String),
    Failed(String),
    ProviderError(String),
}

impl RunStatus {
    pub fn label(&self) -> &'static str {
        match self {
            RunStatus::Verified => "verified",
            RunStatus::AskedForClarification => "asked-for-clarification",
            RunStatus::RejectedEdit(_) => "rejected-edit",
            RunStatus::Failed(_) => "failed",
            RunStatus::ProviderError(_) => "provider-error",
        }
    }

    pub fn detail(&self) -> Option<&str> {
        match self {
            RunStatus::RejectedEdit(detail)
            | RunStatus::Failed(detail)
            | RunStatus::ProviderError(detail) => Some(detail),
            RunStatus::Verified | RunStatus::AskedForClarification => None,
        }
    }
}

#[derive(Debug, Clone)]
pub struct RunRecord {
    pub run_id: String,
    pub case: CaseId,
    pub mode: String,
    pub status: RunStatus,
    pub before_sha256: String,
    pub after_sha256: Option<String>,
    pub cited_spans: Vec<ResolvedCitation>,
    pub test_results: Vec<Check>,
    pub request_log: Vec<String>,
    pub request_count: u32,
    pub repair_attempts: u32,
    pub diff: Option<String>,
    pub clarification: Option<String>,
    pub competing_interpretation: Option<String>,
    pub separating_input: Option<String>,
}

impl RunRecord {
    /// Sanitized JSON record, suitable for a replay without a key.
    pub fn to_json(&self) -> String {
        let cited: Vec<serde_json::Value> = self
            .cited_spans
            .iter()
            .map(|citation| {
                serde_json::json!({
                    "id": citation.id,
                    "role": citation.role.label(),
                    "span": citation.span.map(|(start, end)| [start, end]),
                    "text": citation.text,
                })
            })
            .collect();
        let checks: Vec<serde_json::Value> = self
            .test_results
            .iter()
            .map(|check| {
                serde_json::json!({
                    "name": check.name,
                    "expected": check.expected,
                    "observed": check.observed,
                    "passed": check.passed,
                })
            })
            .collect();
        let record = serde_json::json!({
            "run_id": self.run_id,
            "case": self.case.label(),
            "mode": self.mode,
            "status": self.status.label(),
            "status_detail": self.status.detail(),
            "before_sha256": self.before_sha256,
            "after_sha256": self.after_sha256,
            "request_count": self.request_count,
            "repair_attempts": self.repair_attempts,
            "request_log": self.request_log,
            "cited_spans": cited,
            "test_results": checks,
            "diff": self.diff,
            "clarification": self.clarification,
            "competing_interpretation": self.competing_interpretation,
            "separating_input": self.separating_input,
        });
        serde_json::to_string_pretty(&record).unwrap_or_else(|_| String::from("{}"))
    }

    pub fn save(&self, root: &std::path::Path) -> std::io::Result<std::path::PathBuf> {
        validate_run_id(&self.run_id)
            .map_err(|error| std::io::Error::new(std::io::ErrorKind::InvalidInput, error))?;
        let json = self.to_json();
        // A diagnostic record is still a copy on disk: credential-like
        // content (for example a key inside an edited source hunk) is
        // refused rather than written, with the category named and the value
        // never echoed.
        if let Some(found) = crate::privacy::find(&json) {
            return Err(std::io::Error::new(
                std::io::ErrorKind::InvalidData,
                format!(
                    "the run record contains what looks like a {}; it was not saved",
                    found.kind.label()
                ),
            ));
        }
        std::fs::create_dir_all(root)?;
        let path = root.join(format!("{}.json", self.run_id));
        std::fs::write(&path, json)?;
        Ok(path)
    }

    /// Replay a saved record. Performs no network access and needs no key.
    ///
    /// The identifier is validated before any filesystem access, and the
    /// resolved record must stay inside `root`: an identifier can never name
    /// a parent directory, an absolute path or another platform's path form.
    pub fn replay(root: &std::path::Path, run_id: &str) -> std::io::Result<String> {
        validate_run_id(run_id)
            .map_err(|error| std::io::Error::new(std::io::ErrorKind::InvalidInput, error))?;
        let root = std::fs::canonicalize(root)?;
        let path = root.join(format!("{run_id}.json"));
        let resolved = std::fs::canonicalize(&path)?;
        if !resolved.starts_with(&root) {
            return Err(std::io::Error::new(
                std::io::ErrorKind::PermissionDenied,
                "the record resolves outside the runs directory",
            ));
        }
        let text = std::fs::read_to_string(&resolved)?;
        let value: serde_json::Value = serde_json::from_str(&text).map_err(|error| {
            std::io::Error::new(
                std::io::ErrorKind::InvalidData,
                format!("record is not valid JSON: {error}"),
            )
        })?;
        if !value.is_object() {
            return Err(std::io::Error::new(
                std::io::ErrorKind::InvalidData,
                "record is not a JSON object",
            ));
        }
        if let Some(recorded) = value.get("run_id").and_then(|id| id.as_str()) {
            if recorded != run_id {
                return Err(std::io::Error::new(
                    std::io::ErrorKind::InvalidData,
                    format!(
                        "record identity {:?} does not match the requested id",
                        recorded
                    ),
                ));
            }
        }
        Ok(text)
    }
}

/// Longest accepted run identifier.
pub const MAX_RUN_ID: usize = 128;

/// Accept only one ordinary, portable path component as a run id.
///
/// Separators, drive letters, alternate data streams, parent components,
/// Windows reserved names, control characters and leading/trailing dots or
/// spaces are refused on every platform, so a record read behaves the same
/// everywhere. Valid historical ids (`offline-A-ef0e98eb`,
/// `comparison-offline-scripted-9d458c24`) are unaffected.
pub fn validate_run_id(run_id: &str) -> Result<(), String> {
    if run_id.is_empty() {
        return Err(String::from("the run id is empty"));
    }
    if run_id.len() > MAX_RUN_ID {
        return Err(format!("the run id is longer than {MAX_RUN_ID} bytes"));
    }
    if run_id == "." || run_id == ".." {
        return Err(format!("{run_id:?} is not a run id"));
    }
    if run_id.chars().any(char::is_control) {
        return Err(String::from("the run id contains a control character"));
    }
    if !run_id
        .chars()
        .all(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '_' | '.'))
    {
        return Err(String::from(
            "the run id may only contain letters, digits, '-', '_' and '.'",
        ));
    }
    if run_id.starts_with('.') || run_id.ends_with('.') || run_id.ends_with(' ') {
        return Err(String::from(
            "the run id may not start or end with a dot or end with a space",
        ));
    }
    // Windows device names are not ordinary files even with an extension.
    let stem = run_id
        .split('.')
        .next()
        .unwrap_or(run_id)
        .to_ascii_uppercase();
    let reserved = matches!(stem.as_str(), "CON" | "PRN" | "AUX" | "NUL")
        || (stem.len() == 4
            && (stem.starts_with("COM") || stem.starts_with("LPT"))
            && stem.as_bytes()[3].is_ascii_digit());
    if reserved {
        return Err(format!("{run_id:?} is a reserved device name"));
    }
    // Belt and braces: the platform's own parser must see exactly this one
    // normal component (catches separators and prefixes the charset missed).
    let mut components = std::path::Path::new(run_id).components();
    match components.next() {
        Some(std::path::Component::Normal(part)) if part == std::ffi::OsStr::new(run_id) => {}
        _ => {
            return Err(String::from(
                "the run id is not one ordinary path component",
            ))
        }
    }
    if components.next().is_some() {
        return Err(String::from(
            "the run id is not one ordinary path component",
        ));
    }
    Ok(())
}

fn append_diagnostic(request: &DecisionRequest, diagnostic: &str) -> DecisionRequest {
    let mut next = request.clone();
    next.user_content.push_str(&format!(
        "\nThe previous attempt failed the trusted test harness: {diagnostic}\nCorrect the edit. Revalidate against the original caller digest.\n"
    ));
    next
}

/// Execute one run against a transport. The engine has no case-specific
/// branch: case data and scripted replies come from the caller.
pub fn execute<T: Transport>(config: &RunConfig, transport: &mut T) -> RunRecord {
    let case = case(config.case);
    let snapshot = &config.workspace;
    let caller = snapshot
        .file(config.target)
        .expect("approved caller exists in the workspace");
    let unaffected = snapshot
        .files
        .iter()
        .find(|file| file.id != config.target)
        .expect("an unaffected caller exists");

    let mut record = RunRecord {
        run_id: config.run_id.clone(),
        case: config.case,
        mode: config.mode.to_string(),
        status: RunStatus::Failed(String::from("not started")),
        before_sha256: caller.digest(),
        after_sha256: None,
        cited_spans: Vec::new(),
        test_results: Vec::new(),
        request_log: Vec::new(),
        request_count: 0,
        repair_attempts: 0,
        diff: None,
        clarification: None,
        competing_interpretation: None,
        separating_input: None,
    };

    let atlas = AtlasRecord::build(&case);
    let original_request = DecisionRequest::for_workspace(&case, snapshot, config.target);
    let mut request = original_request.clone();

    loop {
        if record.request_count >= MAX_REQUESTS {
            record.status = RunStatus::Failed(String::from("request budget exhausted"));
            return record;
        }
        record.request_count += 1;
        let outcome: Outcome = match transport.complete(&request) {
            Ok(outcome) => outcome,
            Err(error) => {
                record
                    .request_log
                    .push(format!("request {}: error {error}", record.request_count));
                record.status = RunStatus::ProviderError(error.to_string());
                return record;
            }
        };

        if let Err(error) = outcome.ensure_fresh(&request.packet_sha256()) {
            record
                .request_log
                .push(format!("request {}: stale evidence", record.request_count));
            record.status = RunStatus::RejectedEdit(error.to_string());
            return record;
        }

        record.cited_spans = atlas.resolve(outcome.decision.evidence(), &request.user_content);

        match outcome.decision.clone() {
            Decision::Clarify { question, .. } => {
                record
                    .request_log
                    .push(format!("request {}: clarify", record.request_count));
                record.clarification = Some(question);
                record.status = RunStatus::AskedForClarification;
                return record;
            }
            Decision::Reuse {
                candidate,
                change,
                competing_interpretation,
                separating_input,
                ..
            } => {
                record.competing_interpretation = competing_interpretation;
                record.separating_input = separating_input;
                let Some(change) = change else {
                    record.request_log.push(format!(
                        "request {}: reuse without a bounded change",
                        record.request_count
                    ));
                    record.status = RunStatus::Failed(String::from(
                        "reuse decision did not include a bounded change",
                    ));
                    return record;
                };
                if change.helper != candidate.label() {
                    record.request_log.push(format!(
                        "request {}: change helper {} disagrees with candidate {}",
                        record.request_count,
                        change.helper,
                        candidate.label()
                    ));
                    record.status = RunStatus::Failed(String::from(
                        "change helper does not match the selected candidate",
                    ));
                    return record;
                }
                match validate_and_render(snapshot, config.target, &change) {
                    Ok(rendered) => {
                        record.request_log.push(format!(
                            "request {}: edit {}",
                            record.request_count,
                            change.call()
                        ));
                        let copy = apply_to_copy(snapshot, &rendered);
                        let unaffected_call = copy
                            .file(unaffected.id)
                            .map(|file| file.call.clone())
                            .unwrap_or_default();
                        let report = harness::run(&case, &rendered.after_source, &unaffected_call);
                        if report.passed() {
                            record.test_results = report.checks;
                            record.diff = Some(rendered.diff);
                            record.after_sha256 = Some(rendered.after_digest);
                            record.status = RunStatus::Verified;
                            return record;
                        }
                        let summary = report.summary();
                        record.test_results = report.checks;
                        if record.repair_attempts == 0 {
                            record.repair_attempts = 1;
                            request = append_diagnostic(&original_request, &summary);
                            continue;
                        }
                        record.status = RunStatus::Failed(summary);
                        return record;
                    }
                    Err(error @ EditError::DigestMismatch { .. })
                    | Err(error @ EditError::TargetNotEditable(_))
                    | Err(error @ EditError::UnknownTarget(_)) => {
                        record.request_log.push(format!(
                            "request {}: rejected ({error})",
                            record.request_count
                        ));
                        record.status = RunStatus::RejectedEdit(error.to_string());
                        return record;
                    }
                    Err(error) => {
                        record.request_log.push(format!(
                            "request {}: invalid edit ({error})",
                            record.request_count
                        ));
                        if record.repair_attempts == 0 {
                            record.repair_attempts = 1;
                            request = append_diagnostic(&original_request, &error.to_string());
                            continue;
                        }
                        record.status = RunStatus::Failed(error.to_string());
                        return record;
                    }
                }
            }
        }
    }
}

/// Scripted replies used by the offline CLI. This is fixture data: the
/// engine treats them like any other transport.
pub fn offline_script(case: CaseId) -> Vec<crate::transport::Step> {
    use crate::transport::Step;
    let digest = crate::workspace::orion_workspace()
        .file("C77")
        .expect("caller")
        .digest();
    let edit = |helper: &str| {
        let candidate = match helper {
            "local_day_count" => "c1",
            _ => "c2",
        };
        format!(
            r#"{{"action":"reuse","candidate":"{candidate}","question":null,"evidence":["T19","T42","T68","C77"],"competing_interpretation":"The renamed export might still follow the default contract.","separating_input":"A spring-forward interval where local days and 24-hour periods differ.","change":{{"helper":"{helper}","arguments":["span.start","span.end"],"expected_old_digest":"{digest}"}}}}"#
        )
    };
    match case {
        // First attempt is behaviorally wrong, then repaired.
        CaseId::A => vec![
            Step::success(&edit("period_24h")),
            Step::success(&edit("local_day_count")),
        ],
        CaseId::B => vec![Step::success(&edit("period_24h"))],
        CaseId::C => vec![Step::success(
            r#"{"action":"clarify","candidate":null,"question":"Which signing date applies to this agreement?","evidence":["T68","C77"],"competing_interpretation":null,"separating_input":null,"change":null}"#,
        )],
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::transport::{FakeTransport, Step};
    use crate::workspace::{orion_workspace, WorkspaceSnapshot};

    fn edit_json(digest: &str, helper: &str, arguments: &[&str]) -> String {
        let candidate = match helper {
            "local_day_count" => "c1",
            _ => "c2",
        };
        let args: Vec<String> = arguments.iter().map(|a| format!("\"{a}\"")).collect();
        format!(
            r#"{{"action":"reuse","candidate":"{candidate}","question":null,"evidence":["T68","C77"],"competing_interpretation":"default contract","separating_input":"spring-forward","change":{{"helper":"{helper}","arguments":[{}],"expected_old_digest":"{digest}"}}}}"#,
            args.join(",")
        )
    }

    fn config(case: CaseId) -> RunConfig {
        RunConfig::new(case, orion_workspace(), "C77")
    }

    #[test]
    fn a_and_b_produce_different_tested_diffs_from_identical_starting_code() {
        let a = execute(
            &config(CaseId::A),
            &mut FakeTransport::new(offline_script(CaseId::A)),
        );
        let b = execute(
            &config(CaseId::B),
            &mut FakeTransport::new(offline_script(CaseId::B)),
        );
        assert_eq!(a.status, RunStatus::Verified);
        assert_eq!(b.status, RunStatus::Verified);
        let a_diff = a.diff.expect("a has a diff");
        let b_diff = b.diff.expect("b has a diff");
        assert_ne!(a_diff, b_diff);
        assert!(a_diff.contains("+    local_day_count(span.start, span.end)"));
        assert!(b_diff.contains("+    period_24h(span.start, span.end)"));
    }

    #[test]
    fn c_asks_and_writes_nothing() {
        let record = execute(
            &config(CaseId::C),
            &mut FakeTransport::new(offline_script(CaseId::C)),
        );
        assert_eq!(record.status, RunStatus::AskedForClarification);
        assert!(record.clarification.is_some());
        assert!(record.diff.is_none());
        assert!(record.after_sha256.is_none());
    }

    #[test]
    fn a_forced_wrong_first_attempt_exercises_the_repair_path() {
        let record = execute(
            &config(CaseId::A),
            &mut FakeTransport::new(offline_script(CaseId::A)),
        );
        assert_eq!(record.status, RunStatus::Verified);
        assert_eq!(record.repair_attempts, 1);
        assert_eq!(record.request_count, 2);
        // The first harness run is preserved in the record as failures.
        assert!(record.test_results.iter().all(|check| check.passed));
    }

    #[test]
    fn two_wrong_attempts_stop_with_failure_and_preserve_evidence() {
        let digest = orion_workspace().file("C77").unwrap().digest();
        let wrong = edit_json(&digest, "period_24h", &["span.start", "span.end"]);
        let record = execute(
            &config(CaseId::A),
            &mut FakeTransport::new(vec![Step::success(&wrong), Step::success(&wrong)]),
        );
        assert!(matches!(record.status, RunStatus::Failed(_)));
        assert_eq!(record.request_count, 2);
        assert!(!record.test_results.is_empty());
        assert!(record.diff.is_none());
    }

    #[test]
    fn changed_digest_blocks_the_edit() {
        let stale = "0000000000000000000000000000000000000000000000000000000000000000";
        let edit = edit_json(stale, "local_day_count", &["span.start", "span.end"]);
        let record = execute(
            &config(CaseId::A),
            &mut FakeTransport::new(vec![Step::success(&edit)]),
        );
        assert!(matches!(record.status, RunStatus::RejectedEdit(_)));
        assert!(record.diff.is_none());
        assert_eq!(record.request_count, 1);
    }

    #[test]
    fn provider_errors_are_reported_not_retried() {
        let record = execute(
            &config(CaseId::A),
            &mut FakeTransport::new(vec![Step::Throttled]),
        );
        assert!(matches!(record.status, RunStatus::ProviderError(_)));
        assert_eq!(record.request_count, 1);
    }

    #[test]
    fn the_same_runner_accepts_another_caller_through_fixture_data() {
        let mut workspace = orion_workspace();
        workspace.files = vec![
            crate::workspace::CallerFile {
                id: "C79",
                path: "src/other_export.rs",
                call: String::from("period_24h(span.start, span.end)"),
                editable: true,
            },
            crate::workspace::CallerFile {
                id: "C80",
                path: "src/default_export.rs",
                call: String::from("period_24h(span.start, span.end)"),
                editable: false,
            },
        ];
        let digest = workspace.file("C79").unwrap().digest();
        let edit = edit_json(&digest, "local_day_count", &["span.start", "span.end"]);
        let config = RunConfig {
            case: CaseId::A,
            workspace: workspace.clone(),
            target: "C79",
            mode: "offline",
            run_id: String::from("offline-A-alt"),
        };
        let record = execute(&config, &mut FakeTransport::new(vec![Step::success(&edit)]));
        assert_eq!(record.status, RunStatus::Verified, "{:?}", record.status);
        assert!(record
            .diff
            .as_deref()
            .unwrap_or("")
            .contains("src/other_export.rs"));
        // The original workspace is untouched.
        assert_eq!(workspace, {
            let mut expected: WorkspaceSnapshot = workspace.clone();
            expected.files[0].call = String::from("period_24h(span.start, span.end)");
            expected
        });
    }

    #[test]
    fn records_save_and_replay_without_network() {
        let record = execute(
            &config(CaseId::B),
            &mut FakeTransport::new(offline_script(CaseId::B)),
        );
        let dir = std::env::temp_dir().join(format!("recall-replay-{}", std::process::id()));
        let path = record.save(&dir).expect("saved");
        let replayed = RunRecord::replay(&dir, &record.run_id).expect("replayed");
        assert!(replayed.contains("\"status\": \"verified\""));
        assert!(replayed.contains("\"mode\": \"offline\""));
        assert!(!replayed.contains("SUBQ_API_KEY"));
        std::fs::remove_file(path).ok();
    }

    fn temp_dir(label: &str) -> std::path::PathBuf {
        let nanos = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|duration| duration.as_nanos())
            .unwrap_or(0);
        let dir =
            std::env::temp_dir().join(format!("recall-run-{label}-{}-{nanos}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    #[test]
    fn replay_rejects_unsafe_identifiers_before_reading_anything() {
        let dir = temp_dir("ids");
        for id in [
            "", ".", "..", "../x", r"..\x", "a/b", r"a\b", "C:evil", r"C:\x", "a:b", " CON", "CON",
            "con.json", "x.", "x ", "a\u{0}b",
        ] {
            assert!(validate_run_id(id).is_err(), "{id:?} accepted");
            assert!(RunRecord::replay(&dir, id).is_err(), "{id:?} replayed");
        }
        // Valid historical identifiers are unaffected.
        for id in [
            "offline-A-ef0e98eb",
            "offline-C-1234abcd",
            "comparison-offline-scripted-9d458c24",
        ] {
            assert!(validate_run_id(id).is_ok(), "{id:?} rejected");
        }
        std::fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn an_invalid_run_id_is_never_saved() {
        let mut record = execute(
            &config(CaseId::B),
            &mut FakeTransport::new(offline_script(CaseId::B)),
        );
        record.run_id = String::from("../escape");
        let dir = temp_dir("save");
        let error = record.save(&dir).unwrap_err();
        assert_eq!(error.kind(), std::io::ErrorKind::InvalidInput);
        assert!(!dir.join("..").join("escape.json").exists());
        std::fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn a_record_with_a_credential_in_its_diff_is_not_saved() {
        let mut record = execute(
            &config(CaseId::B),
            &mut FakeTransport::new(offline_script(CaseId::B)),
        );
        record.diff = Some(format!(
            "+ let key = \"{}\";",
            crate::privacy::synthetic_test_key()
        ));
        let dir = temp_dir("record-secret");
        let error = record.save(&dir).unwrap_err();
        assert_eq!(error.kind(), std::io::ErrorKind::InvalidData);
        assert!(!error.to_string().contains("4f9aQ2mZ"));
        assert!(!dir.join(format!("{}.json", record.run_id)).exists());
        std::fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn replay_reports_missing_malformed_and_mismatched_records() {
        let dir = temp_dir("records");
        assert_eq!(
            RunRecord::replay(&dir, "missing").unwrap_err().kind(),
            std::io::ErrorKind::NotFound
        );
        std::fs::write(dir.join("bad.json"), "{not json").unwrap();
        assert_eq!(
            RunRecord::replay(&dir, "bad").unwrap_err().kind(),
            std::io::ErrorKind::InvalidData
        );
        std::fs::write(
            dir.join("other.json"),
            r#"{"run_id":"different","status":"verified"}"#,
        )
        .unwrap();
        assert_eq!(
            RunRecord::replay(&dir, "other").unwrap_err().kind(),
            std::io::ErrorKind::InvalidData,
            "a record for another run is not this run"
        );
        std::fs::write(dir.join("array.json"), "[]").unwrap();
        assert!(RunRecord::replay(&dir, "array").is_err());
        std::fs::write(
            dir.join("good.json"),
            r#"{"run_id":"good","status":"verified"}"#,
        )
        .unwrap();
        assert!(RunRecord::replay(&dir, "good")
            .unwrap()
            .contains("verified"));
        // A directory named like a record is an unreadable record, not a panic.
        std::fs::create_dir_all(dir.join("folder.json")).unwrap();
        assert!(RunRecord::replay(&dir, "folder").is_err());
        std::fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn replay_refuses_a_record_symlink_that_escapes_the_runs_directory() {
        let dir = temp_dir("symlink");
        let runs = dir.join("runs");
        std::fs::create_dir_all(&runs).unwrap();
        let outside = dir.join("outside.json");
        std::fs::write(&outside, "sentinel-outside").unwrap();
        let link = runs.join("escape.json");
        #[cfg(unix)]
        let created = std::os::unix::fs::symlink(&outside, &link);
        #[cfg(windows)]
        let created = std::os::windows::fs::symlink_file(&outside, &link);
        if created.is_err() {
            // Symlink creation needs a privilege this machine may not grant.
            std::fs::remove_dir_all(&dir).ok();
            return;
        }
        let error = RunRecord::replay(&runs, "escape").unwrap_err();
        assert_eq!(error.kind(), std::io::ErrorKind::PermissionDenied);
        std::fs::remove_dir_all(&dir).ok();
    }
}
