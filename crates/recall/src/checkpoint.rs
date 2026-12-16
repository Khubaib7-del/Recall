//! Engine-owned, versioned checkpoints with explicit recovery.
//!
//! A checkpoint is a durable record of one run's prepared work at a phase
//! boundary: the workspace identity and inputs digest, the verification
//! snapshot and evidence digests, the exact candidate patches, the write
//! operation identity and the approval binding. Every transition appends an
//! immutable version whose digest chains to the previous one, so a missing,
//! reordered or edited record is detected rather than trusted.
//!
//! Two rules govern recovery:
//!
//! 1. **Revalidate every binding.** A record whose workspace or candidate no
//!    longer matches is stale: its approval is invalid and nothing is written.
//! 2. **Never repeat a write.** A completed application is reported with its
//!    receipts (idempotent, no new version); a write whose completion cannot
//!    be established is surfaced as needing reconciliation and is never
//!    retried automatically.
//!
//! Checkpoints hold identities, digests and the candidate's own bytes - never
//! provider payloads, environment values or credentials. A payload containing
//! a secret-like pattern is refused, and a store opened with history off
//! persists nothing.

use serde::{Deserialize, Serialize};
use std::path::{Component, Path, PathBuf};

/// On-disk schema version. Older records are rejected rather than guessed at.
pub const CHECKPOINT_SCHEMA: u32 = 1;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum CheckpointPhase {
    /// A candidate proposal exists; nothing was verified or approved.
    Proposed,
    /// Verification evidence and an approval are bound to the candidate.
    Verified,
    /// The approved write started. No completion record exists yet.
    Applying,
    /// The write completed; the receipts are the evidence.
    Applied,
    /// The owner cancelled before the write completed.
    Cancelled,
    /// The write failed.
    Failed,
}

impl CheckpointPhase {
    pub fn label(self) -> &'static str {
        match self {
            CheckpointPhase::Proposed => "proposed",
            CheckpointPhase::Verified => "verified",
            CheckpointPhase::Applying => "applying",
            CheckpointPhase::Applied => "applied",
            CheckpointPhase::Cancelled => "cancelled",
            CheckpointPhase::Failed => "failed",
        }
    }
}

/// One exact candidate patch: enough to resume an approved application
/// without asking the model again, and enough to re-check the base it expects.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CheckpointPatch {
    pub path: String,
    /// `create` or `update`.
    pub kind: String,
    /// The digest of the content the patch was prepared from (`None` for create).
    pub base_digest: Option<String>,
    /// The digest of the exact bytes this patch writes.
    pub new_digest: String,
    /// The exact approved bytes (UTF-8, as the edit engine requires).
    pub bytes: String,
}

/// One written patch, recorded only after the bytes landed.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PatchReceipt {
    pub path: String,
    pub new_digest: String,
}

/// Everything a checkpoint binds at its first version.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CheckpointStart {
    pub run_id: String,
    pub workspace_id: String,
    /// Digest of the workspace inputs the candidate was prepared against.
    pub workspace_digest: String,
    pub proposal_id: String,
    pub candidate_digest: String,
    pub patches: Vec<CheckpointPatch>,
}

/// One phase transition.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum CheckpointChange {
    Verified {
        snapshot_digest: String,
        evidence_digest: String,
        /// The approval binding the owner confirmed, when one exists.
        approval_digest: Option<String>,
    },
    /// Record the owner's approval without touching the evidence binding.
    Approved {
        approval_digest: String,
    },
    Applying {
        operation_id: String,
        /// The exact approved subset about to be written; replaces the
        /// proposal-wide patch list so recovery holds only what was approved.
        patches: Vec<CheckpointPatch>,
    },
    Applied {
        receipts: Vec<PatchReceipt>,
    },
    Cancelled,
    Failed {
        detail: String,
    },
}

/// One immutable checkpoint version.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Checkpoint {
    pub schema: u32,
    pub run_id: String,
    pub version: u32,
    /// Digest of the previous version; `None` for version 1.
    pub previous: Option<String>,
    pub phase: CheckpointPhase,
    pub workspace_id: String,
    pub workspace_digest: String,
    pub snapshot_digest: Option<String>,
    pub evidence_digest: Option<String>,
    pub proposal_id: String,
    pub candidate_digest: String,
    pub operation_id: Option<String>,
    pub approval_digest: Option<String>,
    pub patches: Vec<CheckpointPatch>,
    pub receipts: Vec<PatchReceipt>,
    pub detail: Option<String>,
    /// Digest over every other field of this record.
    pub digest: String,
}

impl Checkpoint {
    fn compute_digest(&mut self) {
        self.digest.clear();
        let text = serde_json::to_string(&self).expect("a checkpoint always serializes");
        self.digest = crate::sha256::sha256_hex(text.as_bytes());
    }

    /// Whether the stored digest matches the record's content.
    fn is_intact(&self) -> bool {
        let mut copy = self.clone();
        copy.compute_digest();
        copy.digest == self.digest
    }

    /// Whether an approval recorded at this version still applies to the
    /// given current inputs. Every binding must match.
    pub fn approval_is_valid(&self, expectations: &RecoveryExpectations) -> bool {
        self.approval_digest.is_some()
            && self.workspace_id == expectations.workspace_id
            && self.workspace_digest == expectations.workspace_digest
            && expectations
                .candidate_digest
                .as_ref()
                .map(|digest| digest == &self.candidate_digest)
                .unwrap_or(true)
    }
}

/// The current facts a recovery is checked against.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RecoveryExpectations {
    pub workspace_id: String,
    pub workspace_digest: String,
    /// The candidate digest when the caller still holds one.
    pub candidate_digest: Option<String>,
}

impl RecoveryExpectations {
    pub fn new(workspace_id: impl Into<String>, workspace_digest: impl Into<String>) -> Self {
        Self {
            workspace_id: workspace_id.into(),
            workspace_digest: workspace_digest.into(),
            candidate_digest: None,
        }
    }

    pub fn with_candidate(mut self, digest: impl Into<String>) -> Self {
        self.candidate_digest = Some(digest.into());
        self
    }
}

/// What a recovery established. Every variant is a fact about the durable
/// record, not a guess about what the process was doing when it stopped.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Recovery {
    /// History is off: nothing was persisted and nothing is recovered.
    Disabled,
    /// No checkpoint exists for this run.
    NothingToRecover,
    /// The record is unreadable, tampered with or from an unknown schema.
    /// Nothing is resumed from it.
    Corrupt {
        reason: String,
    },
    /// The workspace or candidate changed since the checkpoint. The approval
    /// is invalidated and nothing may be written.
    Stale {
        reason: String,
    },
    /// The proposal survived intact but was never verified or approved:
    /// the owner must review it again.
    ResumeProposal {
        proposal_id: String,
        candidate_digest: String,
        patches: Vec<CheckpointPatch>,
    },
    /// Verification and approval existed, but evidence is only valid for the
    /// exact inputs it ran on: revalidate and ask again before writing.
    Reverify {
        proposal_id: String,
        candidate_digest: String,
        snapshot_digest: String,
        patches: Vec<CheckpointPatch>,
        approval_reusable: bool,
    },
    /// A write started and its completion is unknown. It is never repeated
    /// automatically; a human must reconcile it with the workspace.
    NeedsReconciliation {
        operation_id: String,
        proposal_id: String,
    },
    /// The write completed. The receipts are returned again on every recovery;
    /// nothing is executed.
    AlreadyApplied {
        proposal_id: String,
        receipts: Vec<PatchReceipt>,
    },
    Cancelled,
    Failed {
        detail: String,
    },
}

/// Current on-disk state of one patch.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PatchState {
    /// The file still holds the content the patch was prepared from.
    AtBase,
    /// The approved bytes are present.
    AtNew,
    /// Confirmed absent: a patch that expects to create a new file, and the
    /// target does not exist. This is the only absence that proves nothing
    /// was written.
    Absent,
    /// The file the patch expected to update no longer exists. A file that
    /// existed before cannot prove that an approved write never happened.
    MissingTarget,
    /// Neither the base nor the approved content: someone else changed it.
    Other,
    /// The path could not be inspected (permission denied, I/O error): its
    /// state is unknown.
    Unreadable,
}

impl PatchState {
    pub fn label(self) -> &'static str {
        match self {
            PatchState::AtBase => "unchanged (base)",
            PatchState::AtNew => "written (approved bytes)",
            PatchState::Absent => "not created",
            PatchState::MissingTarget => "update target missing - outcome unknown",
            PatchState::Other => "different content",
            PatchState::Unreadable => "unreadable - outcome unknown",
        }
    }

    /// Whether this state is positive evidence that no approved byte was
    /// written. Absence of an expected creation and unchanged base content
    /// qualify; a vanished update target or an unreadable path do not.
    pub fn proves_unwritten(self) -> bool {
        matches!(self, PatchState::AtBase | PatchState::Absent)
    }
}

/// One patch checked against the live workspace.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PatchInspection {
    pub path: String,
    pub state: PatchState,
}

/// The owner-facing disposition of one checkpoint.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RecoveryStatus {
    Disabled,
    NothingToRecover,
    Corrupt,
    Stale,
    /// The proposal survived; it must be reviewed again.
    ResumeProposal,
    /// Verification existed; evidence and approval must be renewed.
    Reverify,
    /// A write started and its outcome is not established.
    NeedsReconciliation,
    AlreadyApplied,
    Cancelled,
    Failed,
}

impl RecoveryStatus {
    pub fn label(self) -> &'static str {
        match self {
            RecoveryStatus::Disabled => "history off",
            RecoveryStatus::NothingToRecover => "nothing to recover",
            RecoveryStatus::Corrupt => "corrupted record",
            RecoveryStatus::Stale => "stale - approval invalid",
            RecoveryStatus::ResumeProposal => "proposal - review again",
            RecoveryStatus::Reverify => "re-verify before writing",
            RecoveryStatus::NeedsReconciliation => "write uncertain - reconcile",
            RecoveryStatus::AlreadyApplied => "write completed",
            RecoveryStatus::Cancelled => "cancelled",
            RecoveryStatus::Failed => "failed",
        }
    }
}

/// Everything the recovery prompt shows for one checkpoint. It is a report,
/// never an action.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RecoveryInspection {
    pub run_id: String,
    pub proposal_id: String,
    pub phase: CheckpointPhase,
    pub status: RecoveryStatus,
    /// The last stage the record proves happened.
    pub last_completed: String,
    pub patches: Vec<PatchInspection>,
    pub receipts: Vec<PatchReceipt>,
    /// Plain-language next step and its limits.
    pub note: String,
}

impl RecoveryInspection {
    /// A listing entry for a run that could not be inspected at all.
    pub fn error(run_id: &str, note: String) -> Self {
        Self {
            run_id: run_id.to_string(),
            proposal_id: run_id.to_string(),
            phase: CheckpointPhase::Failed,
            status: RecoveryStatus::Corrupt,
            last_completed: String::from("unknown"),
            patches: Vec::new(),
            receipts: Vec::new(),
            note,
        }
    }

    /// A short one-line identity for lists.
    pub fn summary(&self) -> String {
        format!("{} · {}", self.proposal_id, self.status.label())
    }

    /// Whether the Resume action has real work to do (reconcile or report).
    pub fn can_resume(&self) -> bool {
        matches!(
            self.status,
            RecoveryStatus::NeedsReconciliation | RecoveryStatus::AlreadyApplied
        )
    }
}

fn phase_stage(phase: CheckpointPhase) -> &'static str {
    match phase {
        CheckpointPhase::Proposed => "proposal prepared; nothing verified",
        CheckpointPhase::Verified => "verification finished; write not approved",
        CheckpointPhase::Applying => "write started; completion unknown",
        CheckpointPhase::Applied => "write completed",
        CheckpointPhase::Cancelled => "cancelled before completion",
        CheckpointPhase::Failed => "run failed",
    }
}

/// Only plain relative paths are read during recovery. The bytes on disk are
/// untrusted input even though the original proposal validated them.
fn safe_relative(path: &str) -> Option<PathBuf> {
    let path = Path::new(path);
    if path.is_absolute() {
        return None;
    }
    let mut out = PathBuf::new();
    for component in path.components() {
        match component {
            Component::Normal(part) => out.push(part),
            _ => return None,
        }
    }
    (!out.as_os_str().is_empty()).then_some(out)
}

fn inspect_patch(root: &Path, patch: &CheckpointPatch) -> PatchInspection {
    let state = match safe_relative(&patch.path) {
        None => PatchState::Other,
        Some(relative) => {
            let full = root.join(relative);
            match std::fs::symlink_metadata(&full) {
                // Only a confirmed NotFound for an expected creation is
                // genuine absence. An update whose target vanished preserves
                // uncertainty: the write may have happened and lost the file.
                Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
                    if patch.base_digest.is_none() {
                        PatchState::Absent
                    } else {
                        PatchState::MissingTarget
                    }
                }
                // Permission errors and every other metadata failure say
                // nothing about the file's content.
                Err(_) => PatchState::Unreadable,
                Ok(metadata) if !metadata.is_file() || metadata.is_symlink() => PatchState::Other,
                Ok(_) => match std::fs::read(&full) {
                    Err(_) => PatchState::Unreadable,
                    Ok(bytes) => {
                        let digest = crate::sha256::sha256_hex(&bytes);
                        if digest == patch.new_digest {
                            PatchState::AtNew
                        } else if patch.base_digest.as_deref() == Some(digest.as_str()) {
                            PatchState::AtBase
                        } else {
                            PatchState::Other
                        }
                    }
                },
            }
        }
    };
    PatchInspection {
        path: patch.path.clone(),
        state,
    }
}

/// One discovered run: its id and either its latest record or why it is
/// unreadable.
pub type DiscoveredRun = (String, Result<Checkpoint, String>);

/// A durable checkpoint store rooted in one directory.#[derive(Debug, Clone)]
pub struct CheckpointStore {
    root: std::path::PathBuf,
    enabled: bool,
}

impl CheckpointStore {
    /// Open (or create) a store. `root` is a private application data
    /// directory, never the user's project.
    pub fn open(root: impl Into<std::path::PathBuf>) -> Result<Self, String> {
        let root = root.into();
        std::fs::create_dir_all(&root).map_err(|error| error.to_string())?;
        Ok(Self {
            root,
            enabled: true,
        })
    }

    /// A store that persists nothing, for history-off sessions.
    pub fn disabled() -> Self {
        Self {
            root: std::path::PathBuf::new(),
            enabled: false,
        }
    }

    /// Respect the session's history mode: checkpoints are conversation
    /// history and follow the same rule.
    pub fn from_history(
        root: impl Into<std::path::PathBuf>,
        mode: crate::session_store::HistoryMode,
    ) -> Result<Self, String> {
        match mode {
            crate::session_store::HistoryMode::Local => Self::open(root),
            crate::session_store::HistoryMode::SessionOnly => Ok(Self::disabled()),
        }
    }

    pub fn is_enabled(&self) -> bool {
        self.enabled
    }

    fn run_dir(&self, run_id: &str) -> Result<std::path::PathBuf, String> {
        let safe = !run_id.is_empty()
            && run_id
                .chars()
                .all(|character| character.is_ascii_alphanumeric() || "-_.".contains(character));
        if !safe {
            return Err(format!("run id {run_id:?} is not a safe directory name"));
        }
        Ok(self.root.join(run_id))
    }

    fn version_path(&self, run_id: &str, version: u32) -> Result<std::path::PathBuf, String> {
        Ok(self.run_dir(run_id)?.join(format!("v{version}.json")))
    }

    /// Persist version 1 for a run. A second begin for the same run is an
    /// error: versions are appended with [`Self::transition`].
    pub fn begin(&self, start: CheckpointStart) -> Result<Option<Checkpoint>, String> {
        if !self.enabled {
            return Ok(None);
        }
        if self.load_latest(&start.run_id)?.is_some() {
            return Err(format!("run {} already has a checkpoint", start.run_id));
        }
        for patch in &start.patches {
            crate::provider::check_for_secrets(&patch.bytes).map_err(|_| {
                String::from(
                    "the candidate patch contains a secret-like pattern; refusing to persist it",
                )
            })?;
        }
        let mut checkpoint = Checkpoint {
            schema: CHECKPOINT_SCHEMA,
            run_id: start.run_id,
            version: 1,
            previous: None,
            phase: CheckpointPhase::Proposed,
            workspace_id: start.workspace_id,
            workspace_digest: start.workspace_digest,
            snapshot_digest: None,
            evidence_digest: None,
            proposal_id: start.proposal_id,
            candidate_digest: start.candidate_digest,
            operation_id: None,
            approval_digest: None,
            patches: start.patches,
            receipts: Vec::new(),
            detail: None,
            digest: String::new(),
        };
        checkpoint.compute_digest();
        self.write(&checkpoint)?;
        Ok(Some(checkpoint))
    }

    /// Append one phase transition as the next version.
    pub fn transition(
        &self,
        run_id: &str,
        change: CheckpointChange,
    ) -> Result<Option<Checkpoint>, String> {
        if !self.enabled {
            return Ok(None);
        }
        let Some(latest) = self.load_latest(run_id)? else {
            return Err(format!("run {run_id} has no checkpoint to advance"));
        };
        let mut next = latest.clone();
        next.version = latest.version + 1;
        next.previous = Some(latest.digest);
        next.digest.clear();
        match change {
            CheckpointChange::Verified {
                snapshot_digest,
                evidence_digest,
                approval_digest,
            } => {
                next.phase = CheckpointPhase::Verified;
                next.snapshot_digest = Some(snapshot_digest);
                next.evidence_digest = Some(evidence_digest);
                next.approval_digest = approval_digest;
            }
            CheckpointChange::Approved { approval_digest } => {
                next.approval_digest = Some(approval_digest);
            }
            CheckpointChange::Applying {
                operation_id,
                patches,
            } => {
                next.phase = CheckpointPhase::Applying;
                next.operation_id = Some(operation_id);
                next.patches = patches;
            }
            CheckpointChange::Applied { receipts } => {
                next.phase = CheckpointPhase::Applied;
                next.receipts = receipts;
            }
            CheckpointChange::Cancelled => {
                next.phase = CheckpointPhase::Cancelled;
            }
            CheckpointChange::Failed { detail } => {
                crate::provider::check_for_secrets(&detail).map_err(|_| {
                    String::from("the failure detail contains a secret-like pattern")
                })?;
                next.phase = CheckpointPhase::Failed;
                next.detail = Some(detail);
            }
        }
        next.compute_digest();
        self.write(&next)?;
        Ok(Some(next))
    }

    fn write(&self, checkpoint: &Checkpoint) -> Result<(), String> {
        let path = self.version_path(&checkpoint.run_id, checkpoint.version)?;
        let parent = path.parent().ok_or("checkpoint path has no parent")?;
        std::fs::create_dir_all(parent).map_err(|error| error.to_string())?;
        let text = serde_json::to_string_pretty(checkpoint).map_err(|error| error.to_string())?;
        // Write beside the target and rename: a crash never leaves a
        // half-written version that could be mistaken for a complete one.
        let temp = path.with_extension("json.tmp");
        std::fs::write(&temp, text).map_err(|error| error.to_string())?;
        std::fs::rename(&temp, &path).map_err(|error| {
            std::fs::remove_file(&temp).ok();
            error.to_string()
        })
    }

    /// Read and validate the whole chain, returning the latest version.
    ///
    /// Any unreadable file, schema mismatch, digest mismatch, gap or reorder
    /// is an error - the chain is evidence, so a broken chain is never
    /// partially trusted.
    pub fn load_latest(&self, run_id: &str) -> Result<Option<Checkpoint>, String> {
        if !self.enabled {
            return Ok(None);
        }
        let dir = self.run_dir(run_id)?;
        if !dir.exists() {
            return Ok(None);
        }
        let mut versions: Vec<u32> = Vec::new();
        for entry in std::fs::read_dir(&dir).map_err(|error| error.to_string())? {
            let entry = entry.map_err(|error| error.to_string())?;
            let name = entry.file_name().to_string_lossy().into_owned();
            if let Some(number) = name
                .strip_prefix('v')
                .and_then(|rest| rest.strip_suffix(".json"))
                .and_then(|number| number.parse::<u32>().ok())
            {
                versions.push(number);
            }
        }
        versions.sort_unstable();
        if versions.is_empty() {
            return Ok(None);
        }
        let mut previous: Option<String> = None;
        let mut latest: Option<Checkpoint> = None;
        for (index, version) in versions.iter().enumerate() {
            if *version as usize != index + 1 {
                return Err(format!(
                    "checkpoint chain is broken: expected version {}, found {version}",
                    index + 1
                ));
            }
            let path = self.version_path(run_id, *version)?;
            let text = std::fs::read_to_string(&path).map_err(|error| error.to_string())?;
            let checkpoint: Checkpoint = serde_json::from_str(&text)
                .map_err(|error| format!("version {version} is unreadable: {error}"))?;
            if checkpoint.schema != CHECKPOINT_SCHEMA {
                return Err(format!(
                    "version {version} uses schema {}, not {CHECKPOINT_SCHEMA}",
                    checkpoint.schema
                ));
            }
            if checkpoint.run_id != run_id || checkpoint.version != *version {
                return Err(format!("version {version} does not belong to this run"));
            }
            if checkpoint.previous != previous {
                return Err(format!(
                    "version {version} does not chain to its predecessor"
                ));
            }
            if !checkpoint.is_intact() {
                return Err(format!(
                    "version {version} was modified after it was written"
                ));
            }
            previous = Some(checkpoint.digest.clone());
            latest = Some(checkpoint);
        }
        Ok(latest)
    }

    /// List every run with a checkpoint, newest first is left to the caller:
    /// the order is the directory order, which is deterministic on each host.
    pub fn runs(&self) -> Result<Vec<String>, String> {
        if !self.enabled {
            return Ok(Vec::new());
        }
        let mut runs = Vec::new();
        if !self.root.exists() {
            return Ok(runs);
        }
        for entry in std::fs::read_dir(&self.root).map_err(|error| error.to_string())? {
            let entry = entry.map_err(|error| error.to_string())?;
            if entry.path().is_dir() {
                runs.push(entry.file_name().to_string_lossy().into_owned());
            }
        }
        runs.sort();
        Ok(runs)
    }

    /// Latest record of every run that belongs to this workspace identity.
    /// Unreadable runs are returned as errors instead of disappearing.
    pub fn for_workspace(&self, workspace_id: &str) -> Result<Vec<DiscoveredRun>, String> {
        let mut out = Vec::new();
        for run in self.runs()? {
            match self.load_latest(&run) {
                Ok(Some(checkpoint)) if checkpoint.workspace_id == workspace_id => {
                    out.push((run, Ok(checkpoint)));
                }
                Ok(_) => {}
                Err(error) => out.push((run, Err(error))),
            }
        }
        Ok(out)
    }

    /// Inspect one checkpoint against the live workspace: re-reads the patches
    /// and reports the real state. Read-only; it never writes to the workspace.
    pub fn inspect(
        &self,
        run_id: &str,
        workspace_root: &Path,
        expect: Option<&RecoveryExpectations>,
    ) -> RecoveryInspection {
        if !self.enabled {
            return RecoveryInspection {
                run_id: run_id.to_string(),
                proposal_id: String::new(),
                phase: CheckpointPhase::Proposed,
                status: RecoveryStatus::Disabled,
                last_completed: String::from("nothing (history is off)"),
                patches: Vec::new(),
                receipts: Vec::new(),
                note: String::from("History is off; nothing was persisted or is recovered."),
            };
        }
        let checkpoint = match self.load_latest(run_id) {
            Ok(Some(checkpoint)) => checkpoint,
            Ok(None) => {
                return RecoveryInspection {
                    run_id: run_id.to_string(),
                    proposal_id: String::new(),
                    phase: CheckpointPhase::Proposed,
                    status: RecoveryStatus::NothingToRecover,
                    last_completed: String::from("nothing"),
                    patches: Vec::new(),
                    receipts: Vec::new(),
                    note: String::from("No checkpoint exists for this run."),
                }
            }
            Err(reason) => {
                return RecoveryInspection {
                    run_id: run_id.to_string(),
                    proposal_id: String::new(),
                    phase: CheckpointPhase::Proposed,
                    status: RecoveryStatus::Corrupt,
                    last_completed: String::from("unknown"),
                    patches: Vec::new(),
                    receipts: Vec::new(),
                    note: format!("Nothing is resumed from a damaged record: {reason}"),
                }
            }
        };
        let patches: Vec<PatchInspection> = checkpoint
            .patches
            .iter()
            .map(|patch| inspect_patch(workspace_root, patch))
            .collect();
        let stale = expect.is_some_and(|expect| {
            expect.workspace_id != checkpoint.workspace_id
                || (matches!(
                    checkpoint.phase,
                    CheckpointPhase::Proposed | CheckpointPhase::Verified
                ) && (expect.workspace_digest != checkpoint.workspace_digest
                    || expect
                        .candidate_digest
                        .as_ref()
                        .is_some_and(|digest| digest != &checkpoint.candidate_digest)))
        });
        let (status, note) = if stale {
            (
                RecoveryStatus::Stale,
                String::from(
                    "The workspace or candidate changed since this record; its approval is invalid. Dismiss it and re-run the request.",
                ),
            )
        } else {
            match checkpoint.phase {
                CheckpointPhase::Proposed => (
                    RecoveryStatus::ResumeProposal,
                    String::from(
                        "The proposal was never verified or approved. Its conversation is gone, so it cannot be resumed here; re-run the request.",
                    ),
                ),
                CheckpointPhase::Verified => (
                    RecoveryStatus::Reverify,
                    String::from(
                        "Verification evidence is only valid for the exact inputs it ran on. Re-run the request so it is verified and approved again.",
                    ),
                ),
                CheckpointPhase::Applying => {
                    let all_new = !patches.is_empty()
                        && patches
                            .iter()
                            .all(|patch| patch.state == PatchState::AtNew);
                    let none_written = !patches.is_empty()
                        && patches.iter().all(|patch| patch.state.proves_unwritten());
                    let uncertain: Vec<&str> = patches
                        .iter()
                        .filter(|patch| {
                            matches!(
                                patch.state,
                                PatchState::MissingTarget | PatchState::Unreadable
                            )
                        })
                        .map(|patch| patch.path.as_str())
                        .collect();
                    let note = if all_new {
                        String::from(
                            "Every approved byte is already on disk. Resume records the existing receipts; it writes nothing.",
                        )
                    } else if none_written {
                        String::from(
                            "No approved byte was written. Resume records that the write never took effect; nothing is repeated.",
                        )
                    } else if !uncertain.is_empty() {
                        format!(
                            "The outcome is unknown for {}: a file could not be read or an update target is gone. Resume records nothing and repeats nothing; reconcile the listed files by hand.",
                            uncertain.join(", ")
                        )
                    } else {
                        String::from(
                            "The workspace is neither fully written nor fully unchanged. Resume cannot decide this; reconcile the listed files by hand.",
                        )
                    };
                    (RecoveryStatus::NeedsReconciliation, note)
                }
                CheckpointPhase::Applied => (
                    RecoveryStatus::AlreadyApplied,
                    String::from(
                        "The write completed. Resume returns the recorded receipts; nothing is executed.",
                    ),
                ),
                CheckpointPhase::Cancelled => (
                    RecoveryStatus::Cancelled,
                    String::from("The run was cancelled; there is nothing to resume."),
                ),
                CheckpointPhase::Failed => (
                    RecoveryStatus::Failed,
                    String::from("The run failed; there is nothing to resume."),
                ),
            }
        };
        RecoveryInspection {
            run_id: run_id.to_string(),
            proposal_id: checkpoint.proposal_id.clone(),
            phase: checkpoint.phase,
            status,
            last_completed: phase_stage(checkpoint.phase).to_string(),
            patches,
            receipts: checkpoint.receipts.clone(),
            note,
        }
    }

    /// The receipts for a write that is already fully on disk, taken from the
    /// durable record itself. A stored patch without a digest is an error, not
    /// an empty receipt.
    fn existing_receipts(
        &self,
        run_id: &str,
        inspection: &RecoveryInspection,
    ) -> Result<Vec<PatchReceipt>, String> {
        let checkpoint = self
            .load_latest(run_id)?
            .ok_or_else(|| format!("run {run_id} has no checkpoint"))?;
        inspection
            .patches
            .iter()
            .map(|patch| {
                checkpoint
                    .patches
                    .iter()
                    .find(|stored| stored.path == patch.path)
                    .map(|stored| PatchReceipt {
                        path: patch.path.clone(),
                        new_digest: stored.new_digest.clone(),
                    })
                    .ok_or_else(|| {
                        format!("the checkpoint has no recorded digest for {}", patch.path)
                    })
            })
            .collect()
    }

    /// Establish the truth of an interrupted write from the files themselves
    /// and record it. Never writes to the workspace and never repeats a patch:
    /// only the checkpoint's own record changes.
    pub fn reconcile(&self, run_id: &str, workspace_root: &Path) -> RecoveryInspection {
        let inspection = self.inspect(run_id, workspace_root, None);
        if inspection.phase != CheckpointPhase::Applying {
            return inspection;
        }
        let all_new = !inspection.patches.is_empty()
            && inspection
                .patches
                .iter()
                .all(|patch| patch.state == PatchState::AtNew);
        // Only positive evidence counts: a missing update target or an
        // unreadable path cannot prove that the write never happened.
        let none_written = !inspection.patches.is_empty()
            && inspection
                .patches
                .iter()
                .all(|patch| patch.state.proves_unwritten());
        let recorded = if all_new {
            self.existing_receipts(run_id, &inspection)
                .and_then(|receipts| {
                    self.transition(run_id, CheckpointChange::Applied { receipts })
                        .map(|_| ())
                })
        } else if none_written {
            self.transition(
                run_id,
                CheckpointChange::Failed {
                    detail: String::from(
                        "reconciled after restart: no approved bytes were written; nothing was repeated",
                    ),
                },
            )
            .map(|_| ())
        } else {
            // A mixed or unknown state records nothing: only the owner can
            // decide it.
            return inspection;
        };
        // Report what the durable record actually says now - never what the
        // failed transition intended.
        let mut after = self.inspect(run_id, workspace_root, None);
        if let Err(error) = recorded {
            after.note = format!(
                "{} The checkpoint could not record this reconciliation: {error}. Nothing in the workspace was repeated; inspect it again before dismissing.",
                after.note
            );
        }
        after
    }

    /// Establish what may be resumed. Read-only: calling it twice returns the
    /// same result and never executes anything.
    pub fn recover(&self, run_id: &str, expect: &RecoveryExpectations) -> Recovery {
        if !self.enabled {
            return Recovery::Disabled;
        }
        let checkpoint = match self.load_latest(run_id) {
            Ok(Some(checkpoint)) => checkpoint,
            Ok(None) => return Recovery::NothingToRecover,
            Err(reason) => return Recovery::Corrupt { reason },
        };
        if checkpoint.workspace_id != expect.workspace_id {
            return Recovery::Stale {
                reason: String::from("the checkpoint belongs to a different workspace identity"),
            };
        }
        // A finished, cancelled or uncertain write is reported as it is: a
        // changed workspace must never hide a write that may have happened.
        match checkpoint.phase {
            CheckpointPhase::Applied => {
                return Recovery::AlreadyApplied {
                    proposal_id: checkpoint.proposal_id.clone(),
                    receipts: checkpoint.receipts.clone(),
                }
            }
            CheckpointPhase::Cancelled => return Recovery::Cancelled,
            CheckpointPhase::Failed => {
                return Recovery::Failed {
                    detail: checkpoint
                        .detail
                        .clone()
                        .unwrap_or_else(|| String::from("the run failed")),
                }
            }
            CheckpointPhase::Applying => {
                return Recovery::NeedsReconciliation {
                    operation_id: checkpoint
                        .operation_id
                        .clone()
                        .unwrap_or_else(|| String::from("unknown")),
                    proposal_id: checkpoint.proposal_id.clone(),
                }
            }
            CheckpointPhase::Proposed | CheckpointPhase::Verified => {}
        }
        let inputs_match = checkpoint.workspace_digest == expect.workspace_digest;
        let candidate_match = expect
            .candidate_digest
            .as_ref()
            .map(|digest| digest == &checkpoint.candidate_digest)
            .unwrap_or(true);
        if !inputs_match || !candidate_match {
            return Recovery::Stale {
                reason: String::from(
                    "the workspace inputs or the candidate changed since the checkpoint; the recorded approval is invalid",
                ),
            };
        }
        match checkpoint.phase {
            CheckpointPhase::Proposed => Recovery::ResumeProposal {
                proposal_id: checkpoint.proposal_id.clone(),
                candidate_digest: checkpoint.candidate_digest.clone(),
                patches: checkpoint.patches.clone(),
            },
            CheckpointPhase::Verified => Recovery::Reverify {
                proposal_id: checkpoint.proposal_id.clone(),
                candidate_digest: checkpoint.candidate_digest.clone(),
                snapshot_digest: checkpoint.snapshot_digest.clone().unwrap_or_default(),
                patches: checkpoint.patches.clone(),
                approval_reusable: checkpoint.approval_is_valid(expect),
            },
            // Handled above.
            CheckpointPhase::Applying
            | CheckpointPhase::Applied
            | CheckpointPhase::Cancelled
            | CheckpointPhase::Failed => unreachable!("terminal phases return early"),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn temp_root(name: &str) -> std::path::PathBuf {
        let root =
            std::env::temp_dir().join(format!("recall-checkpoint-{}-{name}", std::process::id()));
        std::fs::remove_dir_all(&root).ok();
        root
    }

    fn patch() -> CheckpointPatch {
        CheckpointPatch {
            path: String::from("src/lib.rs"),
            kind: String::from("update"),
            base_digest: Some(String::from("base-digest")),
            new_digest: String::from("new-digest"),
            bytes: String::from("pub fn answer() -> u32 { 42 }\n"),
        }
    }

    fn start() -> CheckpointStart {
        CheckpointStart {
            run_id: String::from("run-7"),
            workspace_id: String::from("workspace-1"),
            workspace_digest: String::from("inputs-1"),
            proposal_id: String::from("proposal-1"),
            candidate_digest: String::from("candidate-1"),
            patches: vec![patch()],
        }
    }

    fn expect() -> RecoveryExpectations {
        RecoveryExpectations::new("workspace-1", "inputs-1").with_candidate("candidate-1")
    }

    #[test]
    fn a_restart_resumes_from_the_latest_valid_version() {
        let root = temp_root("restart");
        let store = CheckpointStore::open(&root).unwrap();
        store.begin(start()).unwrap().unwrap();
        store
            .transition(
                "run-7",
                CheckpointChange::Verified {
                    snapshot_digest: String::from("snapshot-1"),
                    evidence_digest: String::from("evidence-1"),
                    approval_digest: Some(String::from("approval-1")),
                },
            )
            .unwrap();
        // A new process opens the same directory.
        let reopened = CheckpointStore::open(&root).unwrap();
        assert_eq!(reopened.load_latest("run-7").unwrap().unwrap().version, 2);
        match reopened.recover("run-7", &expect()) {
            Recovery::Reverify {
                snapshot_digest,
                approval_reusable,
                ..
            } => {
                assert_eq!(snapshot_digest, "snapshot-1");
                assert!(approval_reusable, "every binding still matches");
            }
            other => panic!("unexpected recovery: {other:?}"),
        }
        std::fs::remove_dir_all(&root).ok();
    }

    #[test]
    fn a_proposal_without_verification_resumes_as_a_proposal() {
        let root = temp_root("proposal");
        let store = CheckpointStore::open(&root).unwrap();
        store.begin(start()).unwrap();
        match store.recover("run-7", &expect()) {
            Recovery::ResumeProposal {
                proposal_id,
                patches,
                ..
            } => {
                assert_eq!(proposal_id, "proposal-1");
                assert_eq!(patches, vec![patch()]);
            }
            other => panic!("unexpected recovery: {other:?}"),
        }
        std::fs::remove_dir_all(&root).ok();
    }

    #[test]
    fn a_changed_workspace_or_candidate_is_stale_and_invalidates_the_approval() {
        let root = temp_root("stale");
        let store = CheckpointStore::open(&root).unwrap();
        store.begin(start()).unwrap();
        store
            .transition(
                "run-7",
                CheckpointChange::Verified {
                    snapshot_digest: String::from("snapshot-1"),
                    evidence_digest: String::from("evidence-1"),
                    approval_digest: Some(String::from("approval-1")),
                },
            )
            .unwrap();
        for changed in [
            RecoveryExpectations::new("workspace-1", "inputs-2").with_candidate("candidate-1"),
            RecoveryExpectations::new("workspace-1", "inputs-1").with_candidate("candidate-2"),
            RecoveryExpectations::new("workspace-2", "inputs-1"),
        ] {
            match store.recover("run-7", &changed) {
                Recovery::Stale { .. } => {}
                other => panic!("expected stale, got {other:?}"),
            }
        }
        // The recorded approval itself reports invalid for changed inputs.
        let latest = store.load_latest("run-7").unwrap().unwrap();
        assert!(!latest.approval_is_valid(&RecoveryExpectations::new("workspace-1", "inputs-2")));
        std::fs::remove_dir_all(&root).ok();
    }

    #[test]
    fn corruption_is_detected_and_never_resumed() {
        let root = temp_root("corrupt");
        let store = CheckpointStore::open(&root).unwrap();
        store.begin(start()).unwrap();
        store
            .transition(
                "run-7",
                CheckpointChange::Applying {
                    operation_id: String::from("op-1"),
                    patches: vec![patch()],
                },
            )
            .unwrap();
        // Edit the middle version in place.
        let path = root.join("run-7").join("v1.json");
        let text = std::fs::read_to_string(&path).unwrap();
        std::fs::write(&path, text.replace("candidate-1", "candidate-9")).unwrap();
        match store.recover("run-7", &expect()) {
            Recovery::Corrupt { reason } => assert!(reason.contains("version 1"), "{reason}"),
            other => panic!("expected corruption, got {other:?}"),
        }
        // A missing version breaks the chain just as clearly.
        let root = temp_root("gap");
        let store = CheckpointStore::open(&root).unwrap();
        store.begin(start()).unwrap();
        store
            .transition(
                "run-7",
                CheckpointChange::Applying {
                    operation_id: String::from("op-1"),
                    patches: vec![patch()],
                },
            )
            .unwrap();
        std::fs::remove_file(root.join("run-7").join("v1.json")).unwrap();
        assert!(matches!(
            store.recover("run-7", &expect()),
            Recovery::Corrupt { .. }
        ));
        std::fs::remove_dir_all(&root).ok();
    }

    #[test]
    fn an_interrupted_write_needs_reconciliation_and_is_never_repeated() {
        let root = temp_root("uncertain");
        let store = CheckpointStore::open(&root).unwrap();
        store.begin(start()).unwrap();
        store
            .transition(
                "run-7",
                CheckpointChange::Applying {
                    operation_id: String::from("op-1"),
                    patches: vec![patch()],
                },
            )
            .unwrap();
        let reopened = CheckpointStore::open(&root).unwrap();
        let first = reopened.recover("run-7", &expect());
        let second = reopened.recover("run-7", &expect());
        assert_eq!(first, second, "recovery is read-only and idempotent");
        assert!(matches!(
            first,
            Recovery::NeedsReconciliation { ref operation_id, .. } if operation_id == "op-1"
        ));
        assert_eq!(
            reopened.load_latest("run-7").unwrap().unwrap().version,
            2,
            "recovery never wrote a version"
        );
        std::fs::remove_dir_all(&root).ok();
    }

    #[test]
    fn applied_recovery_returns_the_same_receipts_twice() {
        let root = temp_root("applied");
        let store = CheckpointStore::open(&root).unwrap();
        store.begin(start()).unwrap();
        let receipts = vec![PatchReceipt {
            path: String::from("src/lib.rs"),
            new_digest: String::from("new-digest"),
        }];
        store
            .transition(
                "run-7",
                CheckpointChange::Applied {
                    receipts: receipts.clone(),
                },
            )
            .unwrap();
        let reopened = CheckpointStore::open(&root).unwrap();
        for _ in 0..2 {
            match reopened.recover("run-7", &expect()) {
                Recovery::AlreadyApplied {
                    receipts: found, ..
                } => assert_eq!(found, receipts),
                other => panic!("unexpected recovery: {other:?}"),
            }
        }
        std::fs::remove_dir_all(&root).ok();
    }

    #[test]
    fn cancellation_and_failure_recover_their_real_state() {
        let root = temp_root("cancelled");
        let store = CheckpointStore::open(&root).unwrap();
        store.begin(start()).unwrap();
        store
            .transition("run-7", CheckpointChange::Cancelled)
            .unwrap();
        assert_eq!(store.recover("run-7", &expect()), Recovery::Cancelled);

        let root = temp_root("failed");
        let store = CheckpointStore::open(&root).unwrap();
        store.begin(start()).unwrap();
        store
            .transition(
                "run-7",
                CheckpointChange::Failed {
                    detail: String::from("the disk was full"),
                },
            )
            .unwrap();
        assert_eq!(
            store.recover("run-7", &expect()),
            Recovery::Failed {
                detail: String::from("the disk was full")
            }
        );
        std::fs::remove_dir_all(&root).ok();
    }

    #[test]
    fn history_off_persists_nothing() {
        let root = temp_root("history-off");
        let store =
            CheckpointStore::from_history(&root, crate::session_store::HistoryMode::SessionOnly)
                .unwrap();
        assert!(store.begin(start()).unwrap().is_none());
        assert!(!root.exists(), "no directory was created");
        assert_eq!(store.recover("run-7", &expect()), Recovery::Disabled);
        assert_eq!(store.runs().unwrap(), Vec::<String>::new());
    }

    #[test]
    fn a_secret_like_payload_is_never_persisted() {
        let root = temp_root("secret");
        let store = CheckpointStore::open(&root).unwrap();
        let mut leaking = start();
        // Synthetic key with a real key's shape (short examples are allowed
        // by the shared policy, so the test uses a full-length one).
        leaking.patches[0].bytes =
            format!("let key = \"{}\";\n", crate::privacy::synthetic_test_key());
        assert!(store.begin(leaking).is_err());
        assert!(store.load_latest("run-7").unwrap().is_none());
        // The stored record contains no provider payload fields at all.
        store.begin(start()).unwrap();
        let text = std::fs::read_to_string(root.join("run-7").join("v1.json")).unwrap();
        for forbidden in ["api_key", "authorization", "messages", "system_prompt"] {
            assert!(!text.contains(forbidden), "{forbidden} in {text}");
        }
        std::fs::remove_dir_all(&root).ok();
    }

    #[test]
    fn duplicate_begin_and_unknown_runs_are_errors() {
        let root = temp_root("duplicate");
        let store = CheckpointStore::open(&root).unwrap();
        store.begin(start()).unwrap();
        assert!(store.begin(start()).is_err());
        assert!(store
            .transition("run-other", CheckpointChange::Cancelled)
            .is_err());
        assert_eq!(
            store.recover("run-other", &expect()),
            Recovery::NothingToRecover
        );
        std::fs::remove_dir_all(&root).ok();
    }
}

#[cfg(test)]
mod recovery_tests {
    use super::*;

    fn world(tag: &str) -> (PathBuf, PathBuf, CheckpointStore, CheckpointPatch) {
        let root =
            std::env::temp_dir().join(format!("recall-recovery-{}-{tag}", std::process::id()));
        std::fs::remove_dir_all(&root).ok();
        let workspace = root.join("workspace");
        std::fs::create_dir_all(&workspace).unwrap();
        std::fs::write(workspace.join("lib.rs"), b"base").unwrap();
        let store = CheckpointStore::open(root.join("store")).unwrap();
        let patch = CheckpointPatch {
            path: String::from("lib.rs"),
            kind: String::from("update"),
            base_digest: Some(crate::sha256::sha256_hex(b"base")),
            new_digest: crate::sha256::sha256_hex(b"new"),
            bytes: String::from("new"),
        };
        (root, workspace, store, patch)
    }

    fn begin_applying(store: &CheckpointStore, patch: &CheckpointPatch) {
        store
            .begin(CheckpointStart {
                run_id: String::from("run-9"),
                workspace_id: String::from("ws"),
                workspace_digest: String::from("inputs"),
                proposal_id: String::from("proposal-9"),
                candidate_digest: String::from("candidate"),
                patches: vec![patch.clone()],
            })
            .unwrap();
        store
            .transition(
                "run-9",
                CheckpointChange::Applying {
                    operation_id: String::from("op-9"),
                    patches: vec![patch.clone()],
                },
            )
            .unwrap();
    }

    #[test]
    fn an_interrupted_write_is_reconciled_from_the_real_file_state() {
        let (root, workspace, store, patch) = world("at-base");
        begin_applying(&store, &patch);
        let inspection = store.inspect("run-9", &workspace, None);
        assert_eq!(inspection.status, RecoveryStatus::NeedsReconciliation);
        assert_eq!(inspection.patches[0].state, PatchState::AtBase);
        let reconciled = store.reconcile("run-9", &workspace);
        assert_eq!(reconciled.status, RecoveryStatus::Failed);
        assert_eq!(
            std::fs::read(workspace.join("lib.rs")).unwrap(),
            b"base",
            "reconciliation never wrote"
        );
        std::fs::remove_dir_all(&root).ok();
    }

    #[test]
    fn a_write_that_landed_reconciles_to_its_receipts_without_repeating() {
        let (root, workspace, store, patch) = world("at-new");
        begin_applying(&store, &patch);
        std::fs::write(workspace.join("lib.rs"), b"new").unwrap();
        let reconciled = store.reconcile("run-9", &workspace);
        assert_eq!(reconciled.status, RecoveryStatus::AlreadyApplied);
        assert_eq!(reconciled.receipts.len(), 1);
        assert_eq!(reconciled.receipts[0].new_digest, patch.new_digest);
        // Repeating the reconciliation returns the same receipts.
        let again = store.reconcile("run-9", &workspace);
        assert_eq!(again, reconciled);
        std::fs::remove_dir_all(&root).ok();
    }

    #[test]
    fn a_mixed_workspace_state_is_never_decided_automatically() {
        let (root, workspace, store, patch) = world("mixed");
        let second = CheckpointPatch {
            path: String::from("other.rs"),
            kind: String::from("create"),
            base_digest: None,
            new_digest: crate::sha256::sha256_hex(b"other"),
            bytes: String::from("other"),
        };
        store
            .begin(CheckpointStart {
                run_id: String::from("run-9"),
                workspace_id: String::from("ws"),
                workspace_digest: String::from("inputs"),
                proposal_id: String::from("proposal-9"),
                candidate_digest: String::from("candidate"),
                patches: vec![patch.clone(), second.clone()],
            })
            .unwrap();
        store
            .transition(
                "run-9",
                CheckpointChange::Applying {
                    operation_id: String::from("op-9"),
                    patches: vec![patch, second],
                },
            )
            .unwrap();
        std::fs::write(workspace.join("lib.rs"), b"new").unwrap();
        let reconciled = store.reconcile("run-9", &workspace);
        assert_eq!(reconciled.status, RecoveryStatus::NeedsReconciliation);
        assert_eq!(
            reconciled.phase,
            CheckpointPhase::Applying,
            "nothing was recorded for a state only the owner can decide"
        );
        std::fs::remove_dir_all(&root).ok();
    }

    #[test]
    fn inspection_never_reads_outside_the_workspace() {
        let (root, workspace, store, mut patch) = world("escape");
        patch.path = String::from("../outside.txt");
        begin_applying(&store, &patch);
        let inspection = store.inspect("run-9", &workspace, None);
        assert_eq!(inspection.patches[0].state, PatchState::Other);
        std::fs::remove_dir_all(&root).ok();
    }

    #[test]
    fn a_missing_update_target_cannot_prove_the_write_never_happened() {
        let (root, workspace, store, patch) = world("missing-target");
        begin_applying(&store, &patch);
        // The file the patch was prepared from disappears after the record.
        std::fs::remove_file(workspace.join("lib.rs")).unwrap();
        let inspection = store.inspect("run-9", &workspace, None);
        assert_eq!(inspection.patches[0].state, PatchState::MissingTarget);
        assert!(inspection.note.contains("unknown"), "{}", inspection.note);
        let reconciled = store.reconcile("run-9", &workspace);
        assert_eq!(reconciled.status, RecoveryStatus::NeedsReconciliation);
        assert_eq!(
            reconciled.phase,
            CheckpointPhase::Applying,
            "a vanished update target is not evidence that nothing was written"
        );
        assert!(
            !workspace.join("lib.rs").exists(),
            "reconciliation never wrote or recreated anything"
        );
        std::fs::remove_dir_all(&root).ok();
    }

    #[test]
    fn an_absent_expected_creation_is_genuine_absence() {
        let (root, workspace, store, _patch) = world("absent-create");
        let create = CheckpointPatch {
            path: String::from("new.rs"),
            kind: String::from("create"),
            base_digest: None,
            new_digest: crate::sha256::sha256_hex(b"created"),
            bytes: String::from("created"),
        };
        begin_applying(&store, &create);
        let inspection = store.inspect("run-9", &workspace, None);
        assert_eq!(inspection.patches[0].state, PatchState::Absent);
        let reconciled = store.reconcile("run-9", &workspace);
        assert_eq!(reconciled.status, RecoveryStatus::Failed);
        assert!(!workspace.join("new.rs").exists());
        std::fs::remove_dir_all(&root).ok();
    }

    #[test]
    fn a_metadata_error_is_not_absence() {
        let (root, workspace, store, mut patch) = world("metadata-error");
        // An interior NUL makes the OS reject the path on every platform:
        // that is an inspection failure, not proof the file is gone.
        patch.path = String::from("bad\u{0}name.rs");
        begin_applying(&store, &patch);
        let inspection = store.inspect("run-9", &workspace, None);
        assert_eq!(inspection.patches[0].state, PatchState::Unreadable);
        let reconciled = store.reconcile("run-9", &workspace);
        assert_eq!(reconciled.status, RecoveryStatus::NeedsReconciliation);
        assert_eq!(reconciled.phase, CheckpointPhase::Applying);
        std::fs::remove_dir_all(&root).ok();
    }

    #[test]
    fn a_reconciliation_that_cannot_be_persisted_says_so() {
        let (root, workspace, store, patch) = world("persist-failure");
        begin_applying(&store, &patch);
        // A directory where the next version's temporary file belongs makes
        // only the transition's write fail, deterministically on every
        // platform; the chain itself still reads cleanly.
        std::fs::create_dir(root.join("store").join("run-9").join("v3.json.tmp")).unwrap();
        let reconciled = store.reconcile("run-9", &workspace);
        assert!(
            reconciled
                .note
                .contains("could not record this reconciliation"),
            "{}",
            reconciled.note
        );
        assert_eq!(
            reconciled.status,
            RecoveryStatus::NeedsReconciliation,
            "an unrecorded reconciliation is never reported as recorded"
        );
        assert_eq!(reconciled.phase, CheckpointPhase::Applying);
        assert_eq!(
            std::fs::read(workspace.join("lib.rs")).unwrap(),
            b"base",
            "nothing was written to the workspace"
        );
        std::fs::remove_dir_all(&root).ok();
    }
}
