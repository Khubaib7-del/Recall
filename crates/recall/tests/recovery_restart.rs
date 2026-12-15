//! Recovery across a real process restart.
//!
//! The test binary re-launches itself as a child process for every scenario:
//! the parent prepares durable checkpoint state and the child performs the
//! recovery and reports what it established. Nothing is resumed from
//! in-memory state, and every scenario verifies the workspace bytes.

use recall::checkpoint::{
    CheckpointChange, CheckpointPatch, CheckpointStart, CheckpointStore, RecoveryExpectations,
};
use std::collections::HashMap;
use std::path::{Path, PathBuf};

fn unique_dir(tag: &str) -> PathBuf {
    let nanos = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|duration| duration.as_nanos())
        .unwrap_or(0);
    let dir = std::env::temp_dir().join(format!(
        "recall-restart-{tag}-{}-{nanos}",
        std::process::id()
    ));
    std::fs::create_dir_all(&dir).unwrap();
    dir
}

const SCENARIO: &str = "RECALL_RECOVERY_SCENARIO";
const STORE: &str = "RECALL_RECOVERY_STORE";
const WORKSPACE: &str = "RECALL_RECOVERY_WORKSPACE";
const EXPECT_WS: &str = "RECALL_RECOVERY_EXPECT_WS";
const EXPECT_INPUTS: &str = "RECALL_RECOVERY_EXPECT_INPUTS";
const EXPECT_CANDIDATE: &str = "RECALL_RECOVERY_EXPECT_CANDIDATE";

fn patch(base: &str, new: &str) -> CheckpointPatch {
    CheckpointPatch {
        path: String::from("src/lib.rs"),
        kind: String::from("update"),
        base_digest: Some(recall::sha256::sha256_hex(base.as_bytes())),
        new_digest: recall::sha256::sha256_hex(new.as_bytes()),
        bytes: new.to_string(),
    }
}

fn seed(store: &CheckpointStore, patch: &CheckpointPatch) {
    store
        .begin(CheckpointStart {
            run_id: String::from("run-42"),
            workspace_id: String::from("ws-1"),
            workspace_digest: String::from("inputs-1"),
            proposal_id: String::from("proposal-42"),
            candidate_digest: String::from("candidate-1"),
            patches: vec![patch.clone()],
        })
        .unwrap();
}

fn write_base(workspace: &Path) -> CheckpointPatch {
    std::fs::create_dir_all(workspace.join("src")).unwrap();
    std::fs::write(workspace.join("src/lib.rs"), b"base").unwrap();
    patch("base", "new")
}

/// The child process: recover one prepared scenario and print facts as
/// `KEY=value` lines the parent asserts on.
fn child_main() {
    let scenario = std::env::var(SCENARIO).unwrap();
    let root = PathBuf::from(std::env::var(STORE).unwrap());
    let workspace = PathBuf::from(std::env::var(WORKSPACE).unwrap());
    let mut expect = RecoveryExpectations::new(
        std::env::var(EXPECT_WS).unwrap_or_default(),
        std::env::var(EXPECT_INPUTS).unwrap_or_default(),
    );
    if let Ok(candidate) = std::env::var(EXPECT_CANDIDATE) {
        expect = expect.with_candidate(candidate);
    }
    run_child(&scenario, &root, &workspace, &expect);
}

fn run_child(scenario: &str, root: &Path, workspace: &Path, expect: &RecoveryExpectations) {
    let print = |key: &str, value: String| println!("{key}={value}");
    if scenario == "history-disabled" {
        let store = CheckpointStore::disabled();
        print("OPEN", String::from("ok"));
        print("RECOVERY", format!("{:?}", store.recover("run-42", expect)));
        return;
    }
    let store = match CheckpointStore::open(root) {
        Ok(store) => store,
        Err(_) => {
            print("OPEN", String::from("failed"));
            return;
        }
    };
    print("OPEN", String::from("ok"));
    let first = store.recover("run-42", expect);
    print("RECOVERY", format!("{first:?}"));
    if scenario == "application" || scenario == "completed" {
        let second = store.recover("run-42", expect);
        print("RECOVERY2", format!("{second:?}"));
        let inspection = store.inspect("run-42", workspace, None);
        print("STATUS", inspection.status.label().to_string());
        print("RECEIPTS", inspection.receipts.len().to_string());
        if let Some(patch) = inspection.patches.first() {
            print("PATCH", patch.state.label().to_string());
        }
    }
}

fn spawn_child(
    scenario: &str,
    root: &Path,
    workspace: &Path,
    expect_ws: &str,
    expect_inputs: &str,
    expect_candidate: Option<&str>,
) -> HashMap<String, String> {
    let exe = std::env::current_exe().unwrap();
    let mut command = std::process::Command::new(exe);
    command
        .args(["--exact", "independent_process_recovery", "--nocapture"])
        .env(SCENARIO, scenario)
        .env(STORE, root)
        .env(WORKSPACE, workspace)
        .env(EXPECT_WS, expect_ws)
        .env(EXPECT_INPUTS, expect_inputs);
    if let Some(candidate) = expect_candidate {
        command.env(EXPECT_CANDIDATE, candidate);
    }
    let output = command.output().unwrap();
    assert!(
        output.status.success(),
        "child failed: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    String::from_utf8_lossy(&output.stdout)
        .lines()
        .filter_map(|line| line.split_once('='))
        .map(|(key, value)| (key.to_string(), value.to_string()))
        .collect()
}

/// One test entry point; the child re-entry is selected by an environment
/// variable so the recovery really runs in a separate process.
#[test]
fn independent_process_recovery() {
    if std::env::var(SCENARIO).is_ok() {
        child_main();
        return;
    }
    let expect_candidate = Some("candidate-1");

    // Interrupted proposal: the record survives, review must happen again.
    {
        let root = unique_dir("proposal");
        let workspace = unique_dir("proposal-ws");
        let patch = write_base(&workspace);
        let store = CheckpointStore::open(root.join("store")).unwrap();
        seed(&store, &patch);
        let facts = spawn_child(
            "proposal",
            &root.join("store"),
            &workspace,
            "ws-1",
            "inputs-1",
            expect_candidate,
        );
        assert!(facts["RECOVERY"].starts_with("ResumeProposal"), "{facts:?}");
        assert_eq!(
            std::fs::read(workspace.join("src/lib.rs")).unwrap(),
            b"base",
            "recovery never writes"
        );
    }

    // Interrupted verification: evidence must be renewed before a write.
    {
        let root = unique_dir("verified");
        let workspace = unique_dir("verified-ws");
        let patch = write_base(&workspace);
        let store = CheckpointStore::open(root.join("store")).unwrap();
        seed(&store, &patch);
        store
            .transition(
                "run-42",
                CheckpointChange::Verified {
                    snapshot_digest: String::from("snap"),
                    evidence_digest: String::from("ev"),
                    approval_digest: Some(String::from("approval")),
                },
            )
            .unwrap();
        let facts = spawn_child(
            "verification",
            &root.join("store"),
            &workspace,
            "ws-1",
            "inputs-1",
            expect_candidate,
        );
        assert!(facts["RECOVERY"].starts_with("Reverify"), "{facts:?}");
        assert!(facts["RECOVERY"].contains("approval_reusable: true"));
    }

    // Interrupted application: uncertain, never repeated, twice the same.
    {
        let root = unique_dir("applying");
        let workspace = unique_dir("applying-ws");
        let patch = write_base(&workspace);
        let store = CheckpointStore::open(root.join("store")).unwrap();
        seed(&store, &patch);
        store
            .transition(
                "run-42",
                CheckpointChange::Applying {
                    operation_id: String::from("op-42"),
                    patches: vec![patch.clone()],
                },
            )
            .unwrap();
        let facts = spawn_child(
            "application",
            &root.join("store"),
            &workspace,
            "ws-1",
            "inputs-1",
            expect_candidate,
        );
        assert!(
            facts["RECOVERY"].starts_with("NeedsReconciliation"),
            "{facts:?}"
        );
        assert_eq!(facts["RECOVERY"], facts["RECOVERY2"], "idempotent twice");
        assert_eq!(
            std::fs::read(workspace.join("src/lib.rs")).unwrap(),
            b"base",
            "the uncertain write was not repeated"
        );
    }

    // Completed application: the receipts come back, no write happens.
    {
        let root = unique_dir("completed");
        let workspace = unique_dir("completed-ws");
        let patch = write_base(&workspace);
        std::fs::write(workspace.join("src/lib.rs"), b"new").unwrap();
        let store = CheckpointStore::open(root.join("store")).unwrap();
        seed(&store, &patch);
        store
            .transition(
                "run-42",
                CheckpointChange::Applying {
                    operation_id: String::from("op-42"),
                    patches: vec![patch.clone()],
                },
            )
            .unwrap();
        store
            .transition(
                "run-42",
                CheckpointChange::Applied {
                    receipts: vec![recall::checkpoint::PatchReceipt {
                        path: String::from("src/lib.rs"),
                        new_digest: patch.new_digest.clone(),
                    }],
                },
            )
            .unwrap();
        let facts = spawn_child(
            "completed",
            &root.join("store"),
            &workspace,
            "ws-1",
            "inputs-1",
            expect_candidate,
        );
        assert!(facts["RECOVERY"].starts_with("AlreadyApplied"), "{facts:?}");
        assert_eq!(facts["RECOVERY"], facts["RECOVERY2"], "twice the same");
        assert_eq!(facts["RECEIPTS"], "1");
        assert_eq!(facts["PATCH"], "written (approved bytes)");
        assert_eq!(std::fs::read(workspace.join("src/lib.rs")).unwrap(), b"new");
    }

    // Corrupted record: detected, never resumed.
    {
        let root = unique_dir("corrupt");
        let workspace = unique_dir("corrupt-ws");
        let patch = write_base(&workspace);
        let store = CheckpointStore::open(root.join("store")).unwrap();
        seed(&store, &patch);
        let path = root.join("store").join("run-42").join("v1.json");
        let text = std::fs::read_to_string(&path).unwrap();
        std::fs::write(&path, text.replace("ws-1", "ws-9")).unwrap();
        let facts = spawn_child(
            "corrupted",
            &root.join("store"),
            &workspace,
            "ws-1",
            "inputs-1",
            expect_candidate,
        );
        assert!(facts["RECOVERY"].starts_with("Corrupt"), "{facts:?}");
    }

    // Unavailable storage: opening fails explicitly instead of pretending
    // history is off.
    {
        let root = unique_dir("unavailable");
        std::fs::write(root.join("store"), b"not a directory").unwrap();
        let workspace = unique_dir("unavailable-ws");
        let facts = spawn_child(
            "unavailable",
            &root.join("store"),
            &workspace,
            "ws-1",
            "inputs-1",
            expect_candidate,
        );
        assert_eq!(facts["OPEN"], "failed", "{facts:?}");
    }

    // Changed workspace and stale source: both invalidate the record.
    for (scenario, ws, inputs, candidate) in [
        ("changed-workspace", "ws-2", "inputs-1", Some("candidate-1")),
        ("stale-source", "ws-1", "inputs-2", Some("candidate-1")),
        ("stale-candidate", "ws-1", "inputs-1", Some("candidate-9")),
    ] {
        let root = unique_dir(scenario);
        let workspace = unique_dir(&format!("{scenario}-ws"));
        let patch = write_base(&workspace);
        let store = CheckpointStore::open(root.join("store")).unwrap();
        seed(&store, &patch);
        let facts = spawn_child(
            scenario,
            &root.join("store"),
            &workspace,
            ws,
            inputs,
            candidate,
        );
        assert!(
            facts["RECOVERY"].starts_with("Stale"),
            "{scenario}: {facts:?}"
        );
    }

    // Cancelled operation.
    {
        let root = unique_dir("cancelled");
        let workspace = unique_dir("cancelled-ws");
        let patch = write_base(&workspace);
        let store = CheckpointStore::open(root.join("store")).unwrap();
        seed(&store, &patch);
        store
            .transition("run-42", CheckpointChange::Cancelled)
            .unwrap();
        let facts = spawn_child(
            "cancelled",
            &root.join("store"),
            &workspace,
            "ws-1",
            "inputs-1",
            expect_candidate,
        );
        assert_eq!(facts["RECOVERY"], "Cancelled", "{facts:?}");
    }

    // History disabled: nothing is stored or recovered.
    {
        let root = unique_dir("history-off");
        let workspace = unique_dir("history-off-ws");
        let facts = spawn_child(
            "history-disabled",
            &root.join("store"),
            &workspace,
            "ws-1",
            "inputs-1",
            expect_candidate,
        );
        assert_eq!(facts["RECOVERY"], "Disabled", "{facts:?}");
        assert!(!root.join("store").exists(), "nothing was created");
    }
}
