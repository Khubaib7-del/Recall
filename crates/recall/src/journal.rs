//! Durable operation journal.
//!
//! Intent is persisted *before* dispatch. A completed external effect is
//! recovered from the worker's receipt store by operation ID and arguments
//! digest - never by repeating the execution. An outcome that cannot be
//! established is surfaced as uncertain and is not retried.

use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum OperationState {
    Proposed,
    Authorized,
    Running,
    Succeeded,
    Failed,
    OutcomeUnknown,
}

impl OperationState {
    pub fn label(self) -> &'static str {
        match self {
            OperationState::Proposed => "proposed",
            OperationState::Authorized => "authorized",
            OperationState::Running => "running",
            OperationState::Succeeded => "succeeded",
            OperationState::Failed => "failed",
            OperationState::OutcomeUnknown => "outcome-unknown",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Operation {
    pub id: String,
    pub attempt: u32,
    pub args_digest: String,
    pub state: OperationState,
    pub receipt: Option<String>,
}

/// Append-oriented journal persisted as JSON after every state change.
#[derive(Debug, Clone)]
pub struct Journal {
    path: std::path::PathBuf,
    operations: Vec<Operation>,
}

impl Journal {
    /// Open (or create) a journal file, recovering prior state from disk.
    pub fn open(path: impl Into<std::path::PathBuf>) -> Result<Self, String> {
        let path = path.into();
        let operations = if path.exists() {
            let text = std::fs::read_to_string(&path).map_err(|error| error.to_string())?;
            if text.trim().is_empty() {
                Vec::new()
            } else {
                serde_json::from_str(&text).map_err(|error| error.to_string())?
            }
        } else {
            Vec::new()
        };
        Ok(Self { path, operations })
    }

    fn persist(&self) -> Result<(), String> {
        if let Some(parent) = self.path.parent() {
            std::fs::create_dir_all(parent).map_err(|error| error.to_string())?;
        }
        let text = serde_json::to_string_pretty(&self.operations).map_err(|e| e.to_string())?;
        std::fs::write(&self.path, text).map_err(|error| error.to_string())
    }

    pub fn operations(&self) -> &[Operation] {
        &self.operations
    }

    pub fn get(&self, id: &str) -> Option<&Operation> {
        self.operations.iter().find(|operation| operation.id == id)
    }

    /// Persist intent before anything is dispatched.
    pub fn record_intent(&mut self, id: &str, args_digest: &str) -> Result<(), String> {
        if self.get(id).is_some() {
            return Err(format!("operation {id} already recorded"));
        }
        self.operations.push(Operation {
            id: id.to_string(),
            attempt: 1,
            args_digest: args_digest.to_string(),
            state: OperationState::Authorized,
            receipt: None,
        });
        self.persist()
    }

    pub fn mark_running(&mut self, id: &str) -> Result<(), String> {
        self.update(id, |operation| operation.state = OperationState::Running)
    }

    pub fn record_result(
        &mut self,
        id: &str,
        state: OperationState,
        receipt: Option<String>,
    ) -> Result<(), String> {
        self.update(id, |operation| {
            operation.state = state;
            operation.receipt = receipt;
        })
    }

    fn update(&mut self, id: &str, change: impl FnOnce(&mut Operation)) -> Result<(), String> {
        let operation = self
            .operations
            .iter_mut()
            .find(|operation| operation.id == id)
            .ok_or_else(|| format!("operation {id} not found"))?;
        change(operation);
        self.persist()
    }

    /// Recover what actually happened. A completed result is restored from
    /// the worker without re-executing; an unestablished outcome is marked
    /// uncertain.
    pub fn recover(&mut self, id: &str, worker: &MockWorker) -> Recovery {
        let Some(operation) = self.get(id).cloned() else {
            return Recovery::NothingToRecover;
        };
        if let Some(receipt) = &operation.receipt {
            return Recovery::Completed(receipt.clone());
        }
        match operation.state {
            OperationState::Running | OperationState::OutcomeUnknown => {
                match worker.lookup(&operation.id, &operation.args_digest) {
                    Some(receipt) => {
                        let _ = self.record_result(
                            id,
                            OperationState::Succeeded,
                            Some(receipt.clone()),
                        );
                        Recovery::Completed(receipt)
                    }
                    None => {
                        let _ = self.record_result(id, OperationState::OutcomeUnknown, None);
                        Recovery::NeedsReconciliation
                    }
                }
            }
            _ => Recovery::NothingToRecover,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Recovery {
    Completed(String),
    NeedsReconciliation,
    NothingToRecover,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum WorkerOutcome {
    Success,
    /// The effect happened, but the process died before the receipt was saved.
    CrashBeforeReceipt,
    /// The effect may or may not have happened.
    Unknown,
}

/// Stand-in for an external worker with its own durable receipt store.
#[derive(Debug)]
pub struct MockWorker {
    pub outcome: WorkerOutcome,
    executions: std::cell::Cell<u32>,
    receipts: std::cell::RefCell<std::collections::HashMap<String, String>>,
}

impl MockWorker {
    pub fn new(outcome: WorkerOutcome) -> Self {
        Self {
            outcome,
            executions: std::cell::Cell::new(0),
            receipts: std::cell::RefCell::new(std::collections::HashMap::new()),
        }
    }

    /// Number of times the effect was actually executed.
    pub fn executions(&self) -> u32 {
        self.executions.get()
    }

    fn key(id: &str, args_digest: &str) -> String {
        format!("{id}:{args_digest}")
    }

    /// Read-only receipt lookup, idempotent.
    pub fn lookup(&self, id: &str, args_digest: &str) -> Option<String> {
        self.receipts
            .borrow()
            .get(&Self::key(id, args_digest))
            .cloned()
    }

    /// Dispatch once. Intent must already be in the journal.
    pub fn dispatch(&self, journal: &mut Journal, id: &str) -> Result<(), String> {
        let args_digest = journal
            .get(id)
            .ok_or_else(|| format!("operation {id} has no recorded intent"))?
            .args_digest
            .clone();
        journal.mark_running(id)?;
        self.executions.set(self.executions.get() + 1);
        match self.outcome {
            WorkerOutcome::Success => {
                let receipt = format!("receipt-{id}-{}", self.executions.get());
                self.receipts
                    .borrow_mut()
                    .insert(Self::key(id, &args_digest), receipt.clone());
                journal.record_result(id, OperationState::Succeeded, Some(receipt))
            }
            WorkerOutcome::CrashBeforeReceipt => {
                // The effect completed, but the observer died before saving it.
                let receipt = format!("receipt-{id}-{}", self.executions.get());
                self.receipts
                    .borrow_mut()
                    .insert(Self::key(id, &args_digest), receipt);
                Ok(())
            }
            WorkerOutcome::Unknown => {
                journal.record_result(id, OperationState::OutcomeUnknown, None)
            }
        }
    }
}

/// Evidence about one patch. It is only valid for the exact patch it tested.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TestEvidence {
    pub patch_digest: String,
    pub checks: Vec<(String, bool)>,
}

impl TestEvidence {
    pub fn is_valid_for(&self, current_patch_digest: &str) -> bool {
        self.patch_digest == current_patch_digest && self.checks.iter().all(|(_, passed)| *passed)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn temp_journal(name: &str) -> Journal {
        let path =
            std::env::temp_dir().join(format!("recall-journal-{}-{name}.json", std::process::id()));
        std::fs::remove_file(&path).ok();
        Journal::open(path).expect("journal opens")
    }

    #[test]
    fn intent_is_persisted_before_dispatch() {
        let mut journal = temp_journal("intent");
        journal.record_intent("op-1", "args-1").expect("recorded");
        let reopened = Journal::open(journal.path.clone()).expect("reopen");
        assert_eq!(
            reopened.get("op-1").unwrap().state,
            OperationState::Authorized
        );
    }

    #[test]
    fn crashed_observer_recovers_the_completed_result_without_reexecuting() {
        let mut journal = temp_journal("crash");
        let worker = MockWorker::new(WorkerOutcome::CrashBeforeReceipt);
        journal.record_intent("op-2", "args-2").expect("intent");
        worker.dispatch(&mut journal, "op-2").expect("dispatch");
        assert_eq!(worker.executions(), 1);
        assert_eq!(journal.get("op-2").unwrap().state, OperationState::Running);

        // A new process reopens the journal and recovers.
        let mut reopened = Journal::open(journal.path.clone()).expect("reopen");
        let recovery = reopened.recover("op-2", &worker);
        assert!(matches!(recovery, Recovery::Completed(_)));
        assert_eq!(worker.executions(), 1, "recovery must not re-execute");
        assert_eq!(
            reopened.get("op-2").unwrap().state,
            OperationState::Succeeded
        );
    }

    #[test]
    fn unknown_outcome_is_surfaced_and_never_retried() {
        let mut journal = temp_journal("unknown");
        let worker = MockWorker::new(WorkerOutcome::Unknown);
        journal.record_intent("op-3", "args-3").expect("intent");
        worker.dispatch(&mut journal, "op-3").expect("dispatch");
        assert_eq!(
            journal.get("op-3").unwrap().state,
            OperationState::OutcomeUnknown
        );
        let recovery = journal.recover("op-3", &worker);
        assert_eq!(recovery, Recovery::NeedsReconciliation);
        assert_eq!(worker.executions(), 1);
    }

    #[test]
    fn successful_operation_recovers_its_receipt() {
        let mut journal = temp_journal("success");
        let worker = MockWorker::new(WorkerOutcome::Success);
        journal.record_intent("op-4", "args-4").expect("intent");
        worker.dispatch(&mut journal, "op-4").expect("dispatch");
        let receipt = journal.get("op-4").unwrap().receipt.clone();
        assert!(receipt.is_some());
        assert_eq!(
            journal.recover("op-4", &worker),
            Recovery::Completed(receipt.unwrap())
        );
        assert_eq!(worker.executions(), 1);
    }

    #[test]
    fn duplicate_intent_is_rejected() {
        let mut journal = temp_journal("duplicate");
        journal.record_intent("op-5", "args-5").expect("intent");
        assert!(journal.record_intent("op-5", "args-5").is_err());
    }

    #[test]
    fn changed_patch_invalidates_old_evidence() {
        let evidence = TestEvidence {
            patch_digest: String::from("patch-v1"),
            checks: vec![(String::from("orion spring-forward"), true)],
        };
        assert!(evidence.is_valid_for("patch-v1"));
        assert!(!evidence.is_valid_for("patch-v2"));
        let failing = TestEvidence {
            patch_digest: String::from("patch-v1"),
            checks: vec![(String::from("orion spring-forward"), false)],
        };
        assert!(!failing.is_valid_for("patch-v1"));
    }
}
