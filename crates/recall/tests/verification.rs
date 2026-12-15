//! End-to-end verification: disposable snapshots, authorization and real
//! compilers.
//!
//! The fixtures are tiny Cargo projects authored here - never project code -
//! and every program is the host-selected `cargo` from [`VerificationProfile`].
//! A machine without a discoverable toolchain skips the real-toolchain tests
//! with an explicit message; a missing toolchain is never reported as success.

use recall::process_runtime::{ExecutionAuthority, ExecutionGate, ProcessLimits};
use recall::project::{ProjectAccess, ProjectWorkspace};
use recall::sha256::sha256_hex;
use recall::tools::edit::{self, EditArgs, EditLimits, PatchArgs};
use recall::tools::{AuthorizedScope, Cancellation};
use recall::verification::{
    IsolationMode, ProjectSnapshot, SnapshotError, SnapshotLimits, VerificationCapability,
    VerificationDecision, VerificationEvidence, VerificationGate, VerificationOutcome,
    VerificationProfile, Verifier,
};
use std::path::{Path, PathBuf};
use std::time::Duration;

fn unique_dir(tag: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!(
        "recall-verify-{tag}-{}-{:x}",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|duration| duration.as_nanos())
            .unwrap_or(0)
    ));
    std::fs::create_dir_all(&dir).unwrap();
    dir
}

fn write(dir: &Path, relative: &str, content: &str) {
    let path = dir.join(relative);
    std::fs::create_dir_all(path.parent().unwrap()).unwrap();
    std::fs::write(path, content).unwrap();
}

fn scope_for(dir: &Path) -> AuthorizedScope {
    let workspace = ProjectWorkspace::discover(dir).unwrap();
    let authorized = workspace.authorize(ProjectAccess::Trusted).unwrap();
    AuthorizedScope::open(&authorized).unwrap()
}

/// A minimal Cargo project: one library with the given source.
fn rust_project(dir: &Path, source: &str) {
    write(
        dir,
        "Cargo.toml",
        "[package]\nname = \"fixture\"\nversion = \"0.1.0\"\nedition = \"2021\"\n",
    );
    write(dir, "src/lib.rs", source);
}

/// One update patch for `path`, bound to the current bytes.
fn update_patch(scope: &AuthorizedScope, path: &str, content: &str) -> PatchArgs {
    let (mut file, _) = scope.open_file(Path::new(path)).unwrap();
    use std::io::Read;
    let mut current = Vec::new();
    file.read_to_end(&mut current).unwrap();
    PatchArgs {
        path: path.to_string(),
        content: content.to_string(),
        expected_sha256: Some(sha256_hex(&current)),
        expected_observation: None,
    }
}

/// A proposal that exists only to give verification an identity: one patch
/// that is never selected and therefore never applied to the snapshot.
fn identity_only_proposal(scope: &AuthorizedScope) -> edit::EditProposal {
    propose(
        scope,
        vec![PatchArgs {
            path: String::from("verification-note.txt"),
            content: String::from("not applied\n"),
            expected_sha256: None,
            expected_observation: None,
        }],
    )
}

fn propose(scope: &AuthorizedScope, patches: Vec<PatchArgs>) -> edit::EditProposal {
    edit::prepare(
        scope,
        &EditArgs { patches },
        &EditLimits::defaults(),
        &Cancellation::new(),
    )
    .unwrap()
}

fn profile() -> Option<VerificationProfile> {
    match VerificationProfile::discover_rust(IsolationMode::TrustedHost) {
        Ok(profile) => Some(profile),
        Err(error) => {
            eprintln!("cargo is unavailable through the process runtime ({error}); skipping");
            None
        }
    }
}

fn verifier(profile: VerificationProfile) -> Verifier {
    Verifier::new(profile, ExecutionAuthority::new(), ExecutionGate::new(1))
}

fn scripted(decisions: Vec<VerificationDecision>) -> VerificationGate {
    VerificationGate::Scripted(decisions.into())
}

async fn run_prepared(
    verifier: &Verifier,
    prepared: recall::verification::PreparedVerification,
    gate: &mut VerificationGate,
) -> (VerificationEvidence, Vec<String>) {
    let (_cancel_tx, cancel_rx) = tokio::sync::watch::channel(false);
    let mut events: Vec<String> = Vec::new();
    let mut on_event = |event: recall::verification::VerificationStageEvent| {
        events.push(format!("{event:?}").chars().take(120).collect());
    };
    let evidence = verifier
        .run(prepared, gate, cancel_rx, &mut on_event, None)
        .await;
    (evidence, events)
}

const PASSING: &str = r#"
pub fn add(left: i64, right: i64) -> i64 {
    left + right
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn adds() {
        assert_eq!(add(2, 3), 5);
    }

    #[test]
    fn adds_negatives() {
        assert_eq!(add(-2, -3), -5);
    }
}
"#;

#[tokio::test]
async fn a_real_lint_stage_runs_a_valid_cargo_invocation() {
    use recall::verification::VerificationFailureKind;
    let Some(profile) = profile() else {
        return;
    };
    // Clean code: the exact host-built clippy vector must exit 0.
    let dir = unique_dir("lint-clean");
    rust_project(&dir, PASSING);
    let scope = scope_for(&dir);
    let proposal = identity_only_proposal(&scope);
    let verifier = verifier(profile);
    let prepared = verifier
        .prepare(
            &scope,
            &proposal,
            &[],
            &[VerificationCapability::Lint],
            &SnapshotLimits::defaults(),
            &Cancellation::new(),
        )
        .unwrap();
    let mut gate = scripted(vec![VerificationDecision::AllowOnce]);
    let (evidence, _) = run_prepared(&verifier, prepared, &mut gate).await;
    if evidence.outcome != VerificationOutcome::Passed {
        let text = evidence
            .stages
            .iter()
            .flat_map(|stage| {
                stage.diagnostics.items.iter().flat_map(|item| {
                    std::iter::once(item.message.clone()).chain(item.notes.iter().cloned())
                })
            })
            .chain(evidence.notes.iter().cloned())
            .collect::<Vec<_>>()
            .join("\n");
        if text.contains("no such command") || text.contains("is not installed") {
            eprintln!("clippy is unavailable in this toolchain; skipping the real lint run");
            std::fs::remove_dir_all(&dir).ok();
            return;
        }
        panic!("a clean fixture failed lint: {evidence:#?}");
    }

    // A denied clippy warning is a source failure, not an infrastructure one.
    let warning_dir = unique_dir("lint-warning");
    rust_project(
        &warning_dir,
        "pub fn unused() -> u8 {\n    let x = 1;\n    2\n}\n",
    );
    let warning_scope = scope_for(&warning_dir);
    let warning_proposal = identity_only_proposal(&warning_scope);
    let prepared = verifier
        .prepare(
            &warning_scope,
            &warning_proposal,
            &[],
            &[VerificationCapability::Lint],
            &SnapshotLimits::defaults(),
            &Cancellation::new(),
        )
        .unwrap();
    let mut gate = scripted(vec![VerificationDecision::AllowOnce]);
    let (evidence, _) = run_prepared(&verifier, prepared, &mut gate).await;
    assert_eq!(
        evidence.outcome,
        VerificationOutcome::Failed,
        "{evidence:#?}"
    );
    assert_eq!(
        evidence.stages[0].failure,
        Some(VerificationFailureKind::Compilation),
        "a lint finding is a source diagnostic"
    );
    std::fs::remove_dir_all(&dir).ok();
    std::fs::remove_dir_all(&warning_dir).ok();
}

#[test]
fn a_snapshot_preserves_the_working_tree_and_applies_only_selected_patches() {
    let dir = unique_dir("snapshot");
    write(&dir, "Cargo.toml", "[package]\nname = \"x\"\n");
    write(&dir, "src/lib.rs", "pub fn one() -> u8 { 1 }\n");
    write(&dir, "notes.txt", "uncommitted notes\n");
    write(&dir, "target/debug/junk.bin", "generated");
    write(&dir, ".env", "SECRET=1\n");
    let scope = scope_for(&dir);
    let proposal = propose(
        &scope,
        vec![
            update_patch(&scope, "src/lib.rs", "pub fn one() -> u8 { 2 }\n"),
            update_patch(&scope, "notes.txt", "changed notes\n"),
        ],
    );
    let before: Vec<(String, Vec<u8>)> = ["Cargo.toml", "src/lib.rs", "notes.txt"]
        .iter()
        .map(|path| (path.to_string(), std::fs::read(dir.join(path)).unwrap()))
        .collect();

    let snapshot = ProjectSnapshot::prepare(
        &scope,
        &proposal,
        &[0],
        &SnapshotLimits::compact(),
        &Cancellation::new(),
    )
    .unwrap();
    assert_eq!(
        std::fs::read_to_string(snapshot.work().join("src/lib.rs")).unwrap(),
        "pub fn one() -> u8 { 2 }\n",
        "the selected patch is applied"
    );
    assert_eq!(
        std::fs::read_to_string(snapshot.work().join("notes.txt")).unwrap(),
        "uncommitted notes\n",
        "unselected patches are not applied, but the working tree is preserved"
    );
    assert!(
        !snapshot.work().join("target").exists(),
        "generated output is excluded"
    );
    assert!(
        !snapshot.work().join(".env").exists(),
        "credentials are excluded"
    );
    assert_eq!(snapshot.applied().len(), 1);
    assert!(snapshot.manifest().entry("Cargo.toml").is_some());
    assert!(snapshot.verify_integrity().is_intact());

    // The original workspace is byte-identical.
    for (path, bytes) in &before {
        assert_eq!(&std::fs::read(dir.join(path)).unwrap(), bytes, "{path}");
    }
    let report = snapshot.cleanup(Duration::from_secs(1));
    assert!(report.is_complete());
    std::fs::remove_dir_all(&dir).ok();
}

#[test]
fn two_snapshots_of_the_same_inputs_have_the_same_manifest() {
    let dir = unique_dir("deterministic");
    write(&dir, "Cargo.toml", "[package]\nname = \"x\"\n");
    write(&dir, "a.txt", "alpha\n");
    write(&dir, "nested/b.txt", "beta\n");
    let scope = scope_for(&dir);
    let proposal = propose(&scope, vec![update_patch(&scope, "a.txt", "ALPHA\n")]);
    let first = ProjectSnapshot::prepare(
        &scope,
        &proposal,
        &[0],
        &SnapshotLimits::compact(),
        &Cancellation::new(),
    )
    .unwrap();
    let second = ProjectSnapshot::prepare(
        &scope,
        &proposal,
        &[0],
        &SnapshotLimits::compact(),
        &Cancellation::new(),
    )
    .unwrap();
    assert_eq!(first.manifest(), second.manifest());
    assert_ne!(first.id(), second.id(), "concurrent identities stay unique");
    drop(first);
    drop(second);
    std::fs::remove_dir_all(&dir).ok();
}

#[test]
fn a_stale_proposal_is_refused() {
    let dir = unique_dir("stale");
    write(&dir, "Cargo.toml", "[package]\nname = \"x\"\n");
    write(&dir, "a.txt", "original\n");
    let scope = scope_for(&dir);
    let proposal = propose(&scope, vec![update_patch(&scope, "a.txt", "proposed\n")]);
    // The owner edits the file after the proposal was prepared.
    std::fs::write(dir.join("a.txt"), "owner changed it\n").unwrap();
    let error = ProjectSnapshot::prepare(
        &scope,
        &proposal,
        &[0],
        &SnapshotLimits::compact(),
        &Cancellation::new(),
    )
    .unwrap_err();
    assert!(
        matches!(error, SnapshotError::StaleProposal(_)),
        "{error:?}"
    );
    std::fs::remove_dir_all(&dir).ok();
}

#[test]
fn snapshot_bounds_and_cancellation_are_refusals() {
    let dir = unique_dir("bounded");
    write(&dir, "Cargo.toml", "[package]\nname = \"x\"\n");
    for index in 0..5 {
        write(&dir, &format!("file-{index}.txt"), "content\n");
    }
    let scope = scope_for(&dir);
    let proposal = identity_only_proposal(&scope);
    let limits = SnapshotLimits {
        max_files: 2,
        ..SnapshotLimits::compact()
    };
    assert!(matches!(
        ProjectSnapshot::prepare(&scope, &proposal, &[], &limits, &Cancellation::new()),
        Err(SnapshotError::Limit(_))
    ));
    let cancel = Cancellation::new();
    cancel.cancel();
    assert_eq!(
        ProjectSnapshot::prepare(&scope, &proposal, &[], &SnapshotLimits::compact(), &cancel)
            .unwrap_err(),
        SnapshotError::Cancelled
    );
    std::fs::remove_dir_all(&dir).ok();
}

#[tokio::test]
async fn a_valid_change_compiles_and_its_tests_pass() {
    let Some(profile) = profile() else {
        return;
    };
    let dir = unique_dir("passing");
    rust_project(
        &dir,
        "pub fn add(left: i64, right: i64) -> i64 { left - right }\n",
    );
    let scope = scope_for(&dir);
    let proposal = propose(&scope, vec![update_patch(&scope, "src/lib.rs", PASSING)]);
    let verifier = verifier(profile);
    let prepared = verifier
        .prepare(
            &scope,
            &proposal,
            &[0],
            &[VerificationCapability::Build, VerificationCapability::Test],
            &SnapshotLimits::defaults(),
            &Cancellation::new(),
        )
        .unwrap();
    let mut gate = scripted(vec![
        VerificationDecision::AllowOnce,
        VerificationDecision::AllowOnce,
    ]);
    let (evidence, events) = run_prepared(&verifier, prepared, &mut gate).await;
    assert_eq!(
        evidence.outcome,
        VerificationOutcome::Passed,
        "{evidence:#?}"
    );
    assert!(evidence.is_verified());
    assert_eq!(evidence.stages.len(), 2);
    let tests = evidence
        .stages
        .iter()
        .find(|stage| stage.capability == VerificationCapability::Test)
        .unwrap();
    assert_eq!(tests.outcome, VerificationOutcome::Passed);
    assert_eq!(tests.diagnostics.test_summary.unwrap().passed, 2);
    assert!(tests.receipt.is_some());
    assert!(evidence.cleanup.as_ref().unwrap().is_complete());
    assert!(!evidence.inputs.snapshot_digest.is_empty());
    assert!(!evidence.receipt_identities.is_empty());
    assert!(events.iter().any(|event| event.contains("ApprovalNeeded")));
    // The verified change was never written to the checkout.
    assert!(std::fs::read_to_string(dir.join("src/lib.rs"))
        .unwrap()
        .contains("left - right"));
    std::fs::remove_dir_all(&dir).ok();
}

#[tokio::test]
async fn a_compilation_failure_keeps_structured_diagnostics() {
    let Some(profile) = profile() else {
        return;
    };
    let dir = unique_dir("compile-failure");
    rust_project(&dir, "pub fn value() -> u32 { 1 }\n");
    let scope = scope_for(&dir);
    let proposal = propose(
        &scope,
        vec![update_patch(
            &scope,
            "src/lib.rs",
            "pub fn value() -> u32 { \"not a number\" }\n",
        )],
    );
    let verifier = verifier(profile);
    let prepared = verifier
        .prepare(
            &scope,
            &proposal,
            &[0],
            &[VerificationCapability::Build],
            &SnapshotLimits::defaults(),
            &Cancellation::new(),
        )
        .unwrap();
    let mut gate = scripted(vec![VerificationDecision::AllowOnce]);
    let (evidence, _) = run_prepared(&verifier, prepared, &mut gate).await;
    assert_eq!(
        evidence.outcome,
        VerificationOutcome::Failed,
        "{evidence:#?}"
    );
    assert!(!evidence.is_verified());
    let stage = &evidence.stages[0];
    assert_eq!(stage.outcome, VerificationOutcome::Failed);
    assert!(stage.diagnostics.errors >= 1);
    let first = &stage.diagnostics.items[0];
    assert_eq!(first.path.as_deref(), Some("src/lib.rs"), "{first:?}");
    assert!(first.line.is_some());
    std::fs::remove_dir_all(&dir).ok();
}

#[tokio::test]
async fn a_failing_test_is_a_test_failure_not_a_compile_failure() {
    let Some(profile) = profile() else {
        return;
    };
    let dir = unique_dir("test-failure");
    rust_project(
        &dir,
        "pub fn add(a: i64, b: i64) -> i64 { a + b }\n#[test]\nfn wrong() { assert_eq!(add(2, 2), 5); }\n",
    );
    let scope = scope_for(&dir);
    let proposal = identity_only_proposal(&scope);
    let verifier = verifier(profile);
    let prepared = verifier
        .prepare(
            &scope,
            &proposal,
            &[],
            &[VerificationCapability::Test],
            &SnapshotLimits::defaults(),
            &Cancellation::new(),
        )
        .unwrap();
    let mut gate = scripted(vec![VerificationDecision::AllowOnce]);
    let (evidence, _) = run_prepared(&verifier, prepared, &mut gate).await;
    assert_eq!(
        evidence.outcome,
        VerificationOutcome::Failed,
        "{evidence:#?}"
    );
    let stage = &evidence.stages[0];
    assert_eq!(
        stage.failure,
        Some(recall::verification::VerificationFailureKind::Test),
        "{stage:#?}"
    );
    assert_eq!(stage.diagnostics.test_summary.unwrap().failed, 1);
    assert!(stage
        .diagnostics
        .items
        .iter()
        .any(|item| item.category == recall::verification::DiagnosticCategory::Test));
    std::fs::remove_dir_all(&dir).ok();
}

#[tokio::test]
async fn a_denied_approval_runs_nothing() {
    let Some(profile) = profile() else {
        return;
    };
    let dir = unique_dir("denied");
    rust_project(&dir, PASSING);
    let scope = scope_for(&dir);
    let proposal = identity_only_proposal(&scope);
    let verifier = verifier(profile);
    let prepared = verifier
        .prepare(
            &scope,
            &proposal,
            &[],
            &[VerificationCapability::Build],
            &SnapshotLimits::defaults(),
            &Cancellation::new(),
        )
        .unwrap();
    let mut gate = scripted(vec![VerificationDecision::Deny]);
    let (evidence, _) = run_prepared(&verifier, prepared, &mut gate).await;
    assert_eq!(
        evidence.outcome,
        VerificationOutcome::PermissionDenied,
        "{evidence:#?}"
    );
    assert!(evidence.stages[0].receipt.is_none(), "nothing ran");
    std::fs::remove_dir_all(&dir).ok();
}

#[tokio::test]
async fn skipping_verification_is_not_requested_and_never_verified() {
    let Some(profile) = profile() else {
        return;
    };
    let dir = unique_dir("skipped");
    rust_project(&dir, PASSING);
    let scope = scope_for(&dir);
    let proposal = identity_only_proposal(&scope);
    let verifier = verifier(profile);
    let prepared = verifier
        .prepare(
            &scope,
            &proposal,
            &[],
            &[VerificationCapability::Build],
            &SnapshotLimits::defaults(),
            &Cancellation::new(),
        )
        .unwrap();
    let mut gate = scripted(vec![VerificationDecision::Skip]);
    let (evidence, _) = run_prepared(&verifier, prepared, &mut gate).await;
    assert_eq!(evidence.outcome, VerificationOutcome::NotRequested);
    assert!(!evidence.is_verified());
    assert!(evidence.stages.is_empty());
    std::fs::remove_dir_all(&dir).ok();
}

#[tokio::test]
async fn truncated_output_is_incomplete_never_success() {
    let Some(profile) = profile() else {
        return;
    };
    let dir = unique_dir("truncated");
    rust_project(&dir, PASSING);
    let scope = scope_for(&dir);
    let proposal = identity_only_proposal(&scope);
    let limits = ProcessLimits::defaults()
        .with_stream_bytes(1)
        .with_timeout(Duration::from_secs(120));
    let verifier = verifier(profile.with_limits(limits));
    let prepared = verifier
        .prepare(
            &scope,
            &proposal,
            &[],
            &[VerificationCapability::Build],
            &SnapshotLimits::defaults(),
            &Cancellation::new(),
        )
        .unwrap();
    let mut gate = scripted(vec![VerificationDecision::AllowOnce]);
    let (evidence, _) = run_prepared(&verifier, prepared, &mut gate).await;
    assert_eq!(
        evidence.outcome,
        VerificationOutcome::Incomplete,
        "{evidence:#?}"
    );
    assert!(!evidence.is_verified());
    std::fs::remove_dir_all(&dir).ok();
}

#[test]
fn an_unsupported_project_is_typed() {
    let Some(profile) = profile() else {
        return;
    };
    let dir = unique_dir("unsupported");
    write(&dir, "readme.txt", "not a rust project\n");
    let scope = scope_for(&dir);
    let proposal = propose(
        &scope,
        vec![update_patch(&scope, "readme.txt", "changed\n")],
    );
    let verifier = verifier(profile);
    let error = verifier
        .prepare(
            &scope,
            &proposal,
            &[0],
            &[VerificationCapability::Build],
            &SnapshotLimits::defaults(),
            &Cancellation::new(),
        )
        .unwrap_err();
    assert!(
        matches!(
            error,
            recall::verification::VerificationError::UnsupportedProject(_)
        ),
        "{error:?}"
    );
    assert_eq!(error.outcome(), VerificationOutcome::Unsupported);
    std::fs::remove_dir_all(&dir).ok();
}

#[tokio::test]
async fn a_pre_cancelled_verification_runs_nothing_and_cleans_up() {
    let Some(profile) = profile() else {
        return;
    };
    let dir = unique_dir("cancelled");
    rust_project(&dir, PASSING);
    let scope = scope_for(&dir);
    let proposal = identity_only_proposal(&scope);
    let verifier = verifier(profile);
    let prepared = verifier
        .prepare(
            &scope,
            &proposal,
            &[],
            &[VerificationCapability::Build],
            &SnapshotLimits::defaults(),
            &Cancellation::new(),
        )
        .unwrap();
    let (_cancel_tx, cancel_rx) = tokio::sync::watch::channel(true);
    let mut gate = scripted(vec![VerificationDecision::AllowOnce]);
    let mut on_event = |_event: recall::verification::VerificationStageEvent| {};
    let evidence = verifier
        .run(prepared, &mut gate, cancel_rx, &mut on_event, None)
        .await;
    assert_eq!(evidence.outcome, VerificationOutcome::Cancelled);
    assert!(!evidence.is_verified());
    assert!(evidence.stages.is_empty(), "no program ran");
    assert!(evidence.cleanup.as_ref().unwrap().is_complete());
    std::fs::remove_dir_all(&dir).ok();
}

#[tokio::test]
async fn a_deadline_expiry_is_timed_out_not_passed() {
    let Some(profile) = profile() else {
        return;
    };
    let dir = unique_dir("deadline");
    rust_project(&dir, PASSING);
    let scope = scope_for(&dir);
    let proposal = identity_only_proposal(&scope);
    let limits = ProcessLimits::defaults()
        .with_timeout(Duration::from_millis(1))
        .with_cleanup_deadline(Duration::from_secs(10));
    let verifier = verifier(profile.with_limits(limits));
    let prepared = verifier
        .prepare(
            &scope,
            &proposal,
            &[],
            &[VerificationCapability::Build],
            &SnapshotLimits::defaults(),
            &Cancellation::new(),
        )
        .unwrap();
    let mut gate = scripted(vec![VerificationDecision::AllowOnce]);
    let (evidence, _) = run_prepared(&verifier, prepared, &mut gate).await;
    assert_eq!(
        evidence.outcome,
        VerificationOutcome::TimedOut,
        "{evidence:#?}"
    );
    assert!(!evidence.is_verified());
    std::fs::remove_dir_all(&dir).ok();
}

#[cfg(windows)]
#[tokio::test]
async fn windows_filesystem_isolation_is_refused_with_a_typed_outcome() {
    // The isolation gap is documented and reproducible: a confined policy on a
    // host without a backend is an `Unsupported` outcome, never an
    // unrestricted run. If a Windows backend is ever implemented, this test
    // changes with it.
    let Some(_profile) = profile() else {
        return;
    };
    let capabilities = recall::process_runtime::isolation_capabilities();
    if capabilities.filesystem.is_available() && capabilities.network.is_available() {
        eprintln!("a Windows isolation backend now exists; update this acceptance test");
        return;
    }
    let dir = unique_dir("isolation");
    rust_project(&dir, PASSING);
    let scope = scope_for(&dir);
    let proposal = identity_only_proposal(&scope);
    let profile = VerificationProfile::discover_rust(IsolationMode::Confined).unwrap();
    let verifier = verifier(profile);
    let error = verifier
        .prepare(
            &scope,
            &proposal,
            &[],
            &[VerificationCapability::Build],
            &SnapshotLimits::defaults(),
            &Cancellation::new(),
        )
        .unwrap_err();
    assert!(
        matches!(
            error,
            recall::verification::VerificationError::UnsupportedIsolation(_)
        ),
        "{error:?}"
    );
    assert_eq!(error.outcome(), VerificationOutcome::Unsupported);
    // Nothing ran: the refusal happens before any execution approval.
    std::fs::remove_dir_all(&dir).ok();
}

/// Real confined compilation when the host can enforce the guarantees; an
/// explicit skip with a message otherwise. This is the confined counterpart
/// of the trusted-host fixtures above.
#[tokio::test]
async fn a_confined_real_build_runs_when_the_host_can_enforce_it() {
    let Some(_profile) = profile() else {
        return;
    };
    if !VerificationProfile::host_supports_confined() {
        eprintln!(
            "this host cannot enforce filesystem/network confinement ({}); skipping the confined build",
            recall::process_runtime::isolation_capabilities().summary()
        );
        return;
    }
    let dir = unique_dir("confined");
    rust_project(&dir, PASSING);
    let scope = scope_for(&dir);
    let proposal = identity_only_proposal(&scope);
    let profile = VerificationProfile::discover_rust(IsolationMode::Confined).unwrap();
    let verifier = verifier(profile);
    let prepared = verifier
        .prepare(
            &scope,
            &proposal,
            &[],
            &[VerificationCapability::Build],
            &SnapshotLimits::defaults(),
            &Cancellation::new(),
        )
        .unwrap();
    let mut gate = scripted(vec![VerificationDecision::AllowOnce]);
    let (evidence, _) = run_prepared(&verifier, prepared, &mut gate).await;
    assert_eq!(
        evidence.outcome,
        VerificationOutcome::Passed,
        "{evidence:#?}"
    );
    assert_eq!(evidence.isolation_mode, IsolationMode::Confined);
    assert!(!evidence.unconfined_opt_in);
    std::fs::remove_dir_all(&dir).ok();
}

/// A test command that exits 0 after discovering no tests is not a pass.
#[tokio::test]
async fn a_test_run_that_discovers_no_tests_is_not_a_pass() {
    let Some(profile) = profile() else {
        return;
    };
    let dir = unique_dir("zero-tests");
    rust_project(&dir, "pub fn value() -> u8 { 1 }\n");
    let scope = scope_for(&dir);
    let proposal = identity_only_proposal(&scope);
    let verifier = verifier(profile);
    let prepared = verifier
        .prepare(
            &scope,
            &proposal,
            &[],
            &[VerificationCapability::Test],
            &SnapshotLimits::defaults(),
            &Cancellation::new(),
        )
        .unwrap();
    let mut gate = scripted(vec![VerificationDecision::AllowOnce]);
    let (evidence, _) = run_prepared(&verifier, prepared, &mut gate).await;
    assert_eq!(
        evidence.outcome,
        VerificationOutcome::Incomplete,
        "{evidence:#?}"
    );
    assert!(!evidence.is_verified());
    assert_eq!(
        evidence.stages[0].diagnostics.test_summary.unwrap().passed,
        0
    );
    assert!(
        evidence.notes.iter().any(|note| note.contains("no tests")),
        "{:?}",
        evidence.notes
    );
    std::fs::remove_dir_all(&dir).ok();
}

/// Evidence is invalidated by a live workspace change, even in a file the
/// selected patches never touched.
#[tokio::test]
async fn revalidation_detects_a_changed_workspace_input() {
    let Some(profile) = profile() else {
        return;
    };
    let dir = unique_dir("revalidate");
    rust_project(&dir, PASSING);
    write(&dir, "notes.txt", "one\n");
    let scope = scope_for(&dir);
    let proposal = identity_only_proposal(&scope);
    let verifier = verifier(profile);
    let prepared = verifier
        .prepare(
            &scope,
            &proposal,
            &[],
            &[VerificationCapability::Build],
            &SnapshotLimits::defaults(),
            &Cancellation::new(),
        )
        .unwrap();
    let mut gate = scripted(vec![VerificationDecision::AllowOnce]);
    let (evidence, _) = run_prepared(&verifier, prepared, &mut gate).await;
    assert_eq!(evidence.outcome, VerificationOutcome::Passed);
    let unchanged = verifier.revalidate(
        &scope,
        &proposal,
        &[],
        &evidence,
        recall::verification::VerificationPolicy::required(),
        &Cancellation::new(),
    );
    assert!(unchanged.is_valid(), "{}", unchanged.summary());
    // An unrelated file changes after verification.
    std::fs::write(dir.join("notes.txt"), "two\n").unwrap();
    let changed = verifier.revalidate(
        &scope,
        &proposal,
        &[],
        &evidence,
        recall::verification::VerificationPolicy::required(),
        &Cancellation::new(),
    );
    assert!(!changed.is_valid());
    assert_eq!(changed.invalidated_by.as_deref(), Some("snapshot"));
    std::fs::remove_dir_all(&dir).ok();
}
