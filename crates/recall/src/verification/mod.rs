//! The verified coding loop: bind compile and test evidence to a proposal.
//!
//! ADR 0020 fixes the lifecycle this module implements:
//!
//! ```text
//! proposed edits → selected patches → disposable project snapshot
//! → host-owned verification plan → explicit execution approval
//! → compilation and tests (contained process runtime)
//! → structured diagnostics → typed evidence
//! → separate final application approval (tools::edit::apply)
//! ```
//!
//! Nothing here writes to the checkout. The snapshot ([`snapshot`]) is a copy;
//! the programs are host-selected ([`profile`]); every execution is authorized
//! through [`crate::process_runtime::run_authorized`]; and a result is only
//! `Passed` when every requested stage completed with complete output, no error
//! diagnostics, valid receipts, matching identities and acceptable cleanup.
//!
//! Evidence is bound to the exact tuple it was produced from: workspace,
//! proposal, selected patch digests, snapshot manifest, toolchain, program
//! identities and execution policy. [`VerificationEvidence::invalidated_by`]
//! names the first fact that changed, so a stale "verified" label can never be
//! attached to a different change set.

pub mod diagnostics;
pub mod profile;
pub mod snapshot;

pub use diagnostics::{
    DiagnosticCategory, DiagnosticLimits, DiagnosticSet, DiagnosticSeverity, StructuredDiagnostic,
    TestSummary,
};
pub use profile::{
    IsolationMode, PlannedStage, ToolchainError, ToolchainIdentity, VerificationCapability,
    VerificationPlan, VerificationProfile,
};
pub use snapshot::{
    AppliedSnapshotPatch, CleanupReport, ManifestCheck, ManifestEntry, ProjectSnapshot,
    SnapshotError, SnapshotLimits, SnapshotManifest,
};

use crate::process_runtime::{
    run_authorized, ApprovalScope, DenialReason, DisposableDir, EnvironmentPolicy,
    ExecutionAuthority, ExecutionDecision, ExecutionGate, ExecutionOperation, ExecutionRequest,
    IsolationCapabilities, IsolationPolicy, ProcessError, ProcessLimits, ProcessOutcome,
    ProcessReceipt, ProcessStatus,
};
use crate::sha256::sha256_hex;
use crate::tools::edit::EditProposal;
use crate::tools::{AuthorizedScope, Cancellation};
use std::sync::Arc;
use std::time::Instant;
use tokio::sync::watch;

/// Default byte cap for the model-facing verification summary.
pub const DEFAULT_OBSERVATION_BYTES: usize = 16 * 1024;

/// ADR 0020's outcome vocabulary. Only `Passed` is a verified result.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum VerificationOutcome {
    /// Every requested stage completed, with complete output and no errors.
    Passed,
    /// A stage failed (non-zero exit or error diagnostics).
    Failed,
    /// The owner or the run cancelled.
    Cancelled,
    /// A stage deadline elapsed and its process was killed.
    TimedOut,
    /// The compiler or runner could not be found or started.
    ToolchainUnavailable,
    /// No registered verification program exists for this project.
    Unsupported,
    /// The owner declined verification; application needs a labeled decision.
    NotRequested,
    /// The owner or the workspace policy refused execution.
    PermissionDenied,
    /// A receipt is missing or its output was truncated: indeterminate.
    Incomplete,
}

impl VerificationOutcome {
    pub fn label(self) -> &'static str {
        match self {
            VerificationOutcome::Passed => "passed",
            VerificationOutcome::Failed => "failed",
            VerificationOutcome::Cancelled => "cancelled",
            VerificationOutcome::TimedOut => "timed out",
            VerificationOutcome::ToolchainUnavailable => "toolchain unavailable",
            VerificationOutcome::Unsupported => "unsupported",
            VerificationOutcome::NotRequested => "not requested",
            VerificationOutcome::PermissionDenied => "permission denied",
            VerificationOutcome::Incomplete => "incomplete",
        }
    }

    /// Whether this result may carry the verified label. Exactly one variant.
    pub fn is_verified(self) -> bool {
        self == VerificationOutcome::Passed
    }

    /// Map a process error to the ADR 0020 vocabulary (ADR 0022's table).
    pub fn from_process_error(error: &ProcessError) -> Self {
        match error {
            ProcessError::Spawn { .. } => VerificationOutcome::ToolchainUnavailable,
            ProcessError::Unsupported { .. } => VerificationOutcome::Unsupported,
            ProcessError::Denied(_) => VerificationOutcome::PermissionDenied,
            ProcessError::Cancelled => VerificationOutcome::Cancelled,
            ProcessError::Containment { .. }
            | ProcessError::Io { .. }
            | ProcessError::WorkingDirectory { .. }
            | ProcessError::InvalidSpec { .. } => VerificationOutcome::Incomplete,
        }
    }
}

/// The reason behind a non-passing stage, for the owner and for later repair.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum VerificationFailureKind {
    Compilation,
    Test,
    MissingToolchain,
    MissingDependency,
    UnsupportedProject,
    Infrastructure,
    PermissionDenied,
    Cancelled,
    TimedOut,
    Incomplete,
}

impl VerificationFailureKind {
    pub fn label(self) -> &'static str {
        match self {
            VerificationFailureKind::Compilation => "compilation failure",
            VerificationFailureKind::Test => "test failure",
            VerificationFailureKind::MissingToolchain => "missing toolchain",
            VerificationFailureKind::MissingDependency => "missing dependency",
            VerificationFailureKind::UnsupportedProject => "unsupported project",
            VerificationFailureKind::Infrastructure => "infrastructure failure",
            VerificationFailureKind::PermissionDenied => "permission denied",
            VerificationFailureKind::Cancelled => "cancelled",
            VerificationFailureKind::TimedOut => "timed out",
            VerificationFailureKind::Incomplete => "incomplete",
        }
    }
}

/// Why preparation failed. A preparation failure never yields a verified
/// result; the caller records it as an `Incomplete`/`Unsupported` evidence.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum VerificationError {
    Cancelled,
    Snapshot(SnapshotError),
    Toolchain(ToolchainError),
    UnsupportedCapability(String),
    /// A required isolation guarantee has no backend on this host.
    UnsupportedIsolation(String),
    NoCapabilities,
    UnsupportedProject(String),
    Limit(String),
}

impl VerificationError {
    pub fn label(&self) -> &'static str {
        match self {
            VerificationError::Cancelled => "cancelled",
            VerificationError::Snapshot(_) => "snapshot",
            VerificationError::Toolchain(_) => "toolchain",
            VerificationError::UnsupportedCapability(_) => "unsupported capability",
            VerificationError::UnsupportedIsolation(_) => "unsupported isolation",
            VerificationError::NoCapabilities => "no capabilities",
            VerificationError::UnsupportedProject(_) => "unsupported project",
            VerificationError::Limit(_) => "limit",
        }
    }

    /// The ADR 0020 outcome a preparation failure maps to.
    pub fn outcome(&self) -> VerificationOutcome {
        match self {
            VerificationError::Cancelled => VerificationOutcome::Cancelled,
            VerificationError::Toolchain(_) => VerificationOutcome::ToolchainUnavailable,
            VerificationError::UnsupportedProject(_)
            | VerificationError::UnsupportedIsolation(_) => VerificationOutcome::Unsupported,
            VerificationError::NoCapabilities => VerificationOutcome::NotRequested,
            VerificationError::UnsupportedCapability(_)
            | VerificationError::Snapshot(_)
            | VerificationError::Limit(_) => VerificationOutcome::Incomplete,
        }
    }
}

impl std::fmt::Display for VerificationError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            VerificationError::Cancelled => write!(f, "verification was cancelled"),
            VerificationError::Snapshot(error) => write!(f, "{error}"),
            VerificationError::Toolchain(error) => write!(f, "{error}"),
            VerificationError::UnsupportedCapability(name) => {
                write!(f, "verification capability {name:?} is not registered")
            }
            VerificationError::UnsupportedIsolation(reason) => {
                write!(f, "the required isolation is not enforceable: {reason}")
            }
            VerificationError::NoCapabilities => {
                write!(f, "no verification capability was requested")
            }
            VerificationError::UnsupportedProject(reason) => {
                write!(f, "unsupported project: {reason}")
            }
            VerificationError::Limit(reason) => write!(f, "verification limit: {reason}"),
        }
    }
}

impl std::error::Error for VerificationError {}

impl From<SnapshotError> for VerificationError {
    fn from(error: SnapshotError) -> Self {
        match error {
            SnapshotError::Cancelled => VerificationError::Cancelled,
            other => VerificationError::Snapshot(other),
        }
    }
}

/// What the run may do with the verification result.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct VerificationPolicy {
    /// The final application is refused unless verification passed.
    pub require_pass: bool,
    /// An owner who explicitly skipped verification may still apply, with a
    /// clearly labeled unverified result.
    pub allow_unverified_apply: bool,
}

impl VerificationPolicy {
    pub fn required() -> Self {
        Self {
            require_pass: true,
            allow_unverified_apply: true,
        }
    }

    pub fn optional() -> Self {
        Self {
            require_pass: false,
            allow_unverified_apply: true,
        }
    }

    /// Whether an application may follow this outcome.
    pub fn permits_apply(self, outcome: VerificationOutcome) -> bool {
        match outcome {
            VerificationOutcome::Passed => true,
            VerificationOutcome::NotRequested => self.allow_unverified_apply && !self.require_pass,
            _ => false,
        }
    }

    /// Stable text for an approval binding.
    pub fn binding_text(self) -> String {
        format!(
            "require_pass={} allow_unverified_apply={}",
            self.require_pass, self.allow_unverified_apply
        )
    }
}

impl Default for VerificationPolicy {
    fn default() -> Self {
        Self::required()
    }
}

/// The exact inputs one verification was produced from.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct VerificationInputs {
    pub workspace_id: String,
    pub proposal_id: String,
    /// Canonical selected-patch identity: index, path and both digests.
    pub patch_binding: String,
    pub snapshot_digest: String,
    pub toolchain_digest: String,
    pub plan_digest: String,
}

impl VerificationInputs {
    /// Canonical text of the selected patch subset.
    pub fn patch_binding(proposal: &EditProposal, selected: &[usize]) -> String {
        let mut indices: Vec<usize> = selected.to_vec();
        indices.sort_unstable();
        let mut text = format!("proposal={}", proposal.proposal_id);
        for index in indices {
            if let Some(patch) = proposal.patches.get(index) {
                text.push_str(&format!(
                    "|{}:{}:{}:{}",
                    index,
                    patch.path,
                    patch.base_digest.as_deref().unwrap_or("-"),
                    patch.new_digest
                ));
            } else {
                text.push_str(&format!("|{index}:missing"));
            }
        }
        text
    }

    /// One digest over every input identity.
    pub fn digest(&self) -> String {
        let text = format!(
            "workspace={}\nproposal={}\npatches={}\nsnapshot={}\ntoolchain={}\nplan={}\n",
            self.workspace_id,
            self.proposal_id,
            self.patch_binding,
            self.snapshot_digest,
            self.toolchain_digest,
            self.plan_digest
        );
        sha256_hex(text.as_bytes())
    }

    /// The first identity that differs, if any. Used to invalidate evidence
    /// when the proposal, patch selection, snapshot, toolchain or plan moves.
    pub fn invalidated_by(&self, current: &VerificationInputs) -> Option<&'static str> {
        if self.workspace_id != current.workspace_id {
            Some("workspace")
        } else if self.proposal_id != current.proposal_id {
            Some("proposal")
        } else if self.patch_binding != current.patch_binding {
            Some("selected patches")
        } else if self.snapshot_digest != current.snapshot_digest {
            Some("snapshot")
        } else if self.toolchain_digest != current.toolchain_digest {
            Some("toolchain")
        } else if self.plan_digest != current.plan_digest {
            Some("verification plan")
        } else {
            None
        }
    }

    pub fn matches(&self, current: &VerificationInputs) -> bool {
        self.invalidated_by(current).is_none()
    }
}

/// One stage's measured result.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StageResult {
    pub capability: VerificationCapability,
    pub outcome: VerificationOutcome,
    pub failure: Option<VerificationFailureKind>,
    pub duration_ms: u64,
    pub receipt: Option<ProcessReceipt>,
    pub diagnostics: DiagnosticSet,
    pub program_identity: String,
    pub summary: String,
}

/// Progress the terminal renders while a verification runs.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum VerificationStageEvent {
    Preparing,
    /// The owner is asked to approve one exact program.
    ApprovalNeeded(Box<VerificationApproval>),
    StageStarted {
        capability: VerificationCapability,
    },
    StageFinished(Box<StageResult>),
    CleaningUp,
}

/// A launch budget the verification run consults *before* dispatching a
/// program and reconciles when the reserved launch does not happen.
///
/// The engine does not know who counts the launches (the agent's repair
/// coordinator today); it only guarantees that every reservation is either
/// consumed by a dispatch or released by exactly one non-dispatch path.
pub trait LaunchBudget: Send {
    /// Reserve one program launch. `Err` is the exhausted bound's label; the
    /// stage is not started and neither is any later stage.
    fn reserve(&mut self, capability: VerificationCapability) -> Result<(), String>;
    /// The reserved launch did not happen (skipped, denied or cancelled before
    /// dispatch): return it to the budget.
    fn release(&mut self, capability: VerificationCapability);
}

/// Everything the owner sees before approving one program.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct VerificationApproval {
    pub workspace: String,
    pub profile: String,
    pub stage: VerificationCapability,
    pub program: std::path::PathBuf,
    pub arguments: Vec<String>,
    pub environment_names: Vec<String>,
    pub limits: ProcessLimits,
    pub isolation: IsolationPolicy,
    pub isolation_mode: IsolationMode,
    /// True when the owner separately opted into unconfined execution.
    pub unconfined: bool,
    pub isolation_capabilities: IsolationCapabilities,
    pub snapshot_digest: String,
    pub snapshot_files: usize,
    pub snapshot_bytes: u64,
    pub selected: Vec<(String, String)>,
    pub request_fingerprint: String,
}

impl VerificationApproval {
    /// Owner-facing lines: everything bound to the approval, no secrets.
    pub fn describe(&self) -> Vec<String> {
        let mut lines = vec![
            format!("project: {}", self.workspace),
            format!("profile: {} · stage: {}", self.profile, self.stage.label()),
            format!("program: {}", self.program.display()),
            format!("arguments: {:?}", self.arguments),
            format!(
                "environment (frozen at approval): [{}]",
                self.environment_names.join(", ")
            ),
            format!(
                "filesystem: {} · network: {}",
                if self.isolation.requires_filesystem_isolation() {
                    "confined to the snapshot and read-only toolchain inputs"
                } else {
                    "unrestricted (no confinement requested)"
                },
                if self.isolation.requires_network_isolation() {
                    "denied"
                } else {
                    "inherited"
                }
            ),
            format!(
                "isolation mode: {}{}",
                self.isolation_mode.label(),
                if self.unconfined {
                    " · EXPLICITLY OPTED IN, NOT CONFINED"
                } else {
                    ""
                }
            ),
            format!(
                "enforceable here: {}",
                self.isolation_capabilities.summary()
            ),
            format!(
                "limits: {}s wall clock · {} KiB per stream · cleanup {}s",
                self.limits
                    .timeout
                    .map(|timeout| timeout.as_secs())
                    .unwrap_or(0),
                self.limits.max_stream_bytes / 1024,
                self.limits.cleanup_deadline.as_secs()
            ),
            format!(
                "snapshot: {} file(s), {} byte(s), digest {}",
                self.snapshot_files,
                self.snapshot_bytes,
                short(&self.snapshot_digest)
            ),
        ];
        for (path, digest) in &self.selected {
            lines.push(format!("change: {path} → {}", short(digest)));
        }
        lines.push(format!("request: {}", short(&self.request_fingerprint)));
        lines
    }
}

fn short(digest: &str) -> String {
    digest.chars().take(12).collect()
}

/// The owner's answer to one verification execution prompt.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum VerificationDecision {
    AllowOnce,
    AllowSession,
    /// Decline verification; the change may still be applied, labeled
    /// unverified, when the policy permits it.
    Skip,
    Deny,
}

impl VerificationDecision {
    pub fn label(self) -> &'static str {
        match self {
            VerificationDecision::AllowOnce => "allow once",
            VerificationDecision::AllowSession => "allow for session",
            VerificationDecision::Skip => "skip verification",
            VerificationDecision::Deny => "deny",
        }
    }

    /// The execution approval this answer implies, if any.
    pub fn execution(self) -> Option<ExecutionDecision> {
        match self {
            VerificationDecision::AllowOnce => Some(ExecutionDecision::AllowOnce),
            VerificationDecision::AllowSession => Some(ExecutionDecision::AllowSession),
            VerificationDecision::Skip | VerificationDecision::Deny => None,
        }
    }
}

/// Where execution approvals come from: the terminal channel or a scripted
/// queue in tests. A closed channel is a denial, never an approval.
pub enum VerificationGate {
    Scripted(std::collections::VecDeque<VerificationDecision>),
    Channel(tokio::sync::mpsc::Receiver<VerificationDecision>),
}

impl std::fmt::Debug for VerificationGate {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            VerificationGate::Scripted(queue) => f.debug_tuple("Scripted").field(queue).finish(),
            VerificationGate::Channel(_) => f.write_str("Channel(..)"),
        }
    }
}

impl VerificationGate {
    /// Ask for one decision. The caller races this against cancellation.
    pub async fn ask(&mut self, _approval: &VerificationApproval) -> VerificationDecision {
        match self {
            VerificationGate::Scripted(queue) => {
                queue.pop_front().unwrap_or(VerificationDecision::Deny)
            }
            VerificationGate::Channel(receiver) => {
                receiver.recv().await.unwrap_or(VerificationDecision::Deny)
            }
        }
    }
}

/// The separate, informed decision that agent-generated code may run without
/// filesystem or network confinement on this host.
///
/// It is deliberately not implied by project trust, by reviewing an edit, or by
/// approving a verification stage: it is its own question, asked before any
/// plan exists, and it is only ever offered when confined execution is
/// unavailable - never as a retry after a confined run failed.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct UnconfinedOptIn {
    pub workspace: String,
    pub profile: String,
    /// What confinement would have guaranteed.
    pub requested_isolation: String,
    /// What this host can actually enforce.
    pub enforceable: String,
    /// The checks that would run unconfined.
    pub stages: Vec<VerificationCapability>,
}

impl UnconfinedOptIn {
    /// Owner-facing lines: what is missing, what would run, what it means.
    pub fn describe(&self) -> Vec<String> {
        vec![
            format!("project: {}", self.workspace),
            format!("profile: {}", self.profile),
            format!("requested isolation: {}", self.requested_isolation),
            format!("enforceable on this host: {}", self.enforceable),
            format!(
                "stages that would run WITHOUT confinement: {}",
                self.stages
                    .iter()
                    .map(|stage| stage.label())
                    .collect::<Vec<_>>()
                    .join(", ")
            ),
            String::from(
                "Compiler, build scripts, procedural macros and tests are executable code.",
            ),
            String::from(
                "Unconfined execution can read and write your files and reach the network.",
            ),
            String::from(
                "This decision is separate from project trust, from the edit review and from",
            ),
            String::from("each stage approval. It never follows a failed confined run."),
        ]
    }
}

/// Where the unconfined opt-in comes from. `Denied` is the default: the
/// question is not offered and unconfined execution never happens.
pub enum IsolationGate {
    Denied,
    Scripted(std::collections::VecDeque<bool>),
    Channel(tokio::sync::mpsc::Receiver<bool>),
}

impl std::fmt::Debug for IsolationGate {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            IsolationGate::Denied => f.write_str("Denied"),
            IsolationGate::Scripted(queue) => f.debug_tuple("Scripted").field(queue).finish(),
            IsolationGate::Channel(_) => f.write_str("Channel(..)"),
        }
    }
}

impl IsolationGate {
    /// Ask whether unconfined execution is allowed. Anything but an explicit
    /// yes - closed channel, cancellation, no answer - is a no.
    pub async fn ask(&mut self, _request: &UnconfinedOptIn) -> bool {
        match self {
            IsolationGate::Denied => false,
            IsolationGate::Scripted(queue) => queue.pop_front().unwrap_or(false),
            IsolationGate::Channel(receiver) => receiver.recv().await.unwrap_or(false),
        }
    }
}

/// A verification ready to run: the staged snapshot, the exact plan and the
/// identities they were prepared from.
#[derive(Debug)]
pub struct PreparedVerification {
    pub snapshot: ProjectSnapshot,
    pub plan: VerificationPlan,
    pub inputs: VerificationInputs,
    pub toolchain: ToolchainIdentity,
    pub limits: ProcessLimits,
    /// The exact capabilities this plan covers (host-required plus the
    /// model's permitted additions).
    pub capabilities: Vec<VerificationCapability>,
}

/// The result of re-checking an earlier verification's live inputs.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Revalidation {
    /// The first input that changed, or `None` when every input still matches.
    pub invalidated_by: Option<String>,
    pub cleanup: Option<CleanupReport>,
}

impl Revalidation {
    pub fn invalid(reason: impl Into<String>) -> Self {
        Self {
            invalidated_by: Some(reason.into()),
            cleanup: None,
        }
    }

    /// Evidence is still valid only when every input matches and the fresh
    /// snapshot was removed completely.
    pub fn is_valid(&self) -> bool {
        self.invalidated_by.is_none() && self.cleanup_complete()
    }

    pub fn cleanup_complete(&self) -> bool {
        self.cleanup
            .as_ref()
            .is_some_and(CleanupReport::is_complete)
    }

    pub fn summary(&self) -> String {
        match (&self.invalidated_by, self.cleanup_complete()) {
            (Some(reason), _) => format!("invalidated: {reason} changed"),
            (None, true) => String::from("all inputs unchanged"),
            (None, false) => String::from("inputs unchanged, but snapshot cleanup was incomplete"),
        }
    }
}

/// The evidence one verification produced.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct VerificationEvidence {
    pub outcome: VerificationOutcome,
    pub stages: Vec<StageResult>,
    /// Requested stages that were not attempted.
    pub skipped: Vec<VerificationCapability>,
    pub inputs: VerificationInputs,
    /// The exact capabilities the plan covered.
    pub capabilities: Vec<VerificationCapability>,
    /// The policy in force when the result was produced.
    pub policy: VerificationPolicy,
    /// The isolation the plan actually requested.
    pub isolation_mode: IsolationMode,
    /// True when the owner explicitly opted into unconfined execution.
    pub unconfined_opt_in: bool,
    pub snapshot_files: usize,
    pub snapshot_bytes: u64,
    pub duration_ms: u64,
    /// Time the owner spent deciding on the per-stage execution approvals.
    /// Separate from active work: the agent extends its run deadline by it.
    pub approval_ms: u64,
    pub cleanup: Option<CleanupReport>,
    pub isolation: IsolationCapabilities,
    pub toolchain: String,
    pub request_fingerprints: Vec<String>,
    pub receipt_identities: Vec<String>,
    pub notes: Vec<String>,
}

impl VerificationEvidence {
    /// A verified result: `Passed`, every requested stage attempted and passed,
    /// and at least one stage ran. A skipped check or empty plan is never
    /// verified, even when the stages that did run succeeded.
    pub fn is_verified(&self) -> bool {
        self.outcome.is_verified()
            && !self.capabilities.is_empty()
            && self.skipped.is_empty()
            && !self.stages.is_empty()
            && self.stages.iter().all(|stage| stage.outcome.is_verified())
    }

    /// Whether this evidence still describes the given proposal and subset.
    pub fn matches_proposal(&self, proposal: &EditProposal, selected: &[usize]) -> bool {
        self.inputs.proposal_id == proposal.proposal_id
            && self.inputs.patch_binding == VerificationInputs::patch_binding(proposal, selected)
    }

    /// The first identity that changed since this evidence was produced.
    pub fn invalidated_by(&self, current: &VerificationInputs) -> Option<&'static str> {
        self.inputs.invalidated_by(current)
    }

    /// Concise, measured lines for the transcript.
    pub fn summary_lines(&self) -> Vec<String> {
        let mut lines = vec![format!("Verification · {}", self.outcome.label())];
        for stage in &self.stages {
            let marker = if stage.outcome.is_verified() {
                "✓"
            } else {
                "✗"
            };
            lines.push(format!(
                "{marker} {} · {} · {:.1}s",
                stage.capability.label(),
                stage.summary,
                stage.duration_ms as f64 / 1000.0
            ));
            for item in stage.diagnostics.preview(3) {
                lines.push(format!("   {item}"));
            }
        }
        lines.push(format!(
            "  completed in {:.1}s · snapshot {} · cleanup {}",
            self.duration_ms as f64 / 1000.0,
            short(&self.inputs.snapshot_digest),
            self.cleanup
                .as_ref()
                .map(CleanupReport::summary)
                .unwrap_or_else(|| String::from("not reported"))
        ));
        lines
    }
}

/// The verification result as the agent and its clients see it: the typed
/// outcome plus the full evidence when a run happened.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct VerificationReport {
    pub outcome: VerificationOutcome,
    pub failure: Option<VerificationFailureKind>,
    pub evidence: Option<VerificationEvidence>,
    pub notes: Vec<String>,
}

impl VerificationReport {
    pub fn from_evidence(evidence: VerificationEvidence) -> Self {
        let failure = evidence.stages.iter().find_map(|stage| stage.failure);
        Self {
            outcome: evidence.outcome,
            failure,
            notes: evidence.notes.clone(),
            evidence: Some(evidence),
        }
    }

    /// A result for a verification that could not run at all.
    pub fn unavailable(
        outcome: VerificationOutcome,
        failure: Option<VerificationFailureKind>,
        note: impl Into<String>,
    ) -> Self {
        Self {
            outcome,
            failure,
            evidence: None,
            notes: vec![note.into()],
        }
    }

    /// Verified only when the outcome is `Passed` and the full evidence agrees.
    pub fn is_verified(&self) -> bool {
        self.outcome.is_verified() && self.evidence.as_ref().is_some_and(|e| e.is_verified())
    }

    /// Concise lines for the transcript.
    pub fn summary_lines(&self) -> Vec<String> {
        match &self.evidence {
            Some(evidence) => evidence.summary_lines(),
            None => {
                let mut lines = vec![format!("Verification · {}", self.outcome.label())];
                for note in &self.notes {
                    lines.push(format!("  {note}"));
                }
                lines
            }
        }
    }

    /// Bounded diagnostics for the model's next turn. Never the raw stream.
    pub fn observation_text(&self) -> String {
        self.observation_text_bounded(DEFAULT_OBSERVATION_BYTES)
    }

    /// The same structured text, hard-bounded to `max_bytes` of UTF-8 with an
    /// explicit truncation marker. The final serialized observation is what
    /// counts against the agent's byte budget, so callers budget this string,
    /// not the pieces it was built from.
    pub fn observation_text_bounded(&self, max_bytes: usize) -> String {
        let mut text = format!("verification outcome: {}", self.outcome.label());
        if let Some(failure) = self.failure {
            text.push_str(&format!(" ({})", failure.label()));
        }
        let mut truncated = false;
        let push = |text: &mut String, line: String| -> bool {
            if text.len() + line.len() + 1 > max_bytes {
                return false;
            }
            text.push_str(&line);
            true
        };
        if let Some(evidence) = &self.evidence {
            for stage in &evidence.stages {
                if !push(
                    &mut text,
                    format!(
                        "\n- {}: {} in {:.1}s",
                        stage.capability.label(),
                        stage.outcome.label(),
                        stage.duration_ms as f64 / 1000.0
                    ),
                ) {
                    truncated = true;
                    break;
                }
                for diagnostic in stage.diagnostics.items.iter().take(12) {
                    if !push(&mut text, format!("\n  {}", diagnostic.line())) {
                        truncated = true;
                        break;
                    }
                }
                if truncated {
                    break;
                }
            }
            if !truncated && !evidence.skipped.is_empty() {
                truncated = !push(
                    &mut text,
                    format!(
                        "\n- not run: {}",
                        evidence
                            .skipped
                            .iter()
                            .map(|capability| capability.name())
                            .collect::<Vec<_>>()
                            .join(", ")
                    ),
                );
            }
        }
        if !truncated {
            for note in &self.notes {
                if !push(&mut text, format!("\nnote: {note}")) {
                    truncated = true;
                    break;
                }
            }
        }
        if truncated {
            let marker = "\n[diagnostics truncated to the byte budget]";
            if text.len() + marker.len() <= max_bytes {
                text.push_str(marker);
            }
        }
        text
    }
}

/// The verification engine. Holds the host-owned profile, the shared execution
/// authority and the concurrency gate; carries no terminal or provider types.
#[derive(Clone)]
pub struct Verifier {
    profile: VerificationProfile,
    authority: ExecutionAuthority,
    gate: ExecutionGate,
}

impl std::fmt::Debug for Verifier {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Verifier")
            .field("profile", &self.profile.name())
            .field("isolation", &self.profile.isolation_mode())
            .finish_non_exhaustive()
    }
}

impl Verifier {
    pub fn new(
        profile: VerificationProfile,
        authority: ExecutionAuthority,
        gate: ExecutionGate,
    ) -> Self {
        Self {
            profile,
            authority,
            gate,
        }
    }

    pub fn profile(&self) -> &VerificationProfile {
        &self.profile
    }

    /// The same verifier (authority and gate) with a different isolation mode.
    /// Only an explicit owner opt-in may select the trusted-host mode.
    pub fn with_isolation(&self, mode: IsolationMode) -> Self {
        Self {
            profile: self.profile.with_isolation_mode(mode),
            authority: self.authority.clone(),
            gate: self.gate.clone(),
        }
    }

    /// Stage the snapshot and build the exact plan. No program runs here.
    ///
    /// A plan whose isolation this host cannot enforce is refused here with a
    /// typed `Unsupported` outcome - never silently relaxed to an
    /// unconfined run.
    #[allow(clippy::too_many_arguments)]
    pub fn prepare(
        &self,
        scope: &AuthorizedScope,
        proposal: &EditProposal,
        selected: &[usize],
        requested: &[VerificationCapability],
        snapshot_limits: &SnapshotLimits,
        cancel: &Cancellation,
    ) -> Result<PreparedVerification, VerificationError> {
        let snapshot =
            ProjectSnapshot::prepare(scope, proposal, selected, snapshot_limits, cancel)?;
        let has_manifest = snapshot.manifest().entry("Cargo.toml").is_some();
        if !self.profile.supports_project(has_manifest) {
            return Err(VerificationError::UnsupportedProject(String::from(
                "no Cargo.toml at the project root",
            )));
        }
        let has_lockfile = snapshot.manifest().entry("Cargo.lock").is_some();
        let plan = self.profile.plan(requested, has_lockfile)?;
        if plan.stages.is_empty() {
            return Err(VerificationError::NoCapabilities);
        }
        let capabilities = plan.capabilities();
        if self.profile.isolation_mode() == IsolationMode::Confined
            && !(plan.isolation_capabilities.filesystem.is_available()
                && plan.isolation_capabilities.network.is_available())
        {
            return Err(VerificationError::UnsupportedIsolation(format!(
                "{} requested confined execution, but this host enforces: {}",
                self.profile.name(),
                plan.isolation_capabilities.summary()
            )));
        }
        let inputs = VerificationInputs {
            workspace_id: snapshot.workspace_id().to_string(),
            proposal_id: snapshot.proposal_id().to_string(),
            patch_binding: VerificationInputs::patch_binding(proposal, selected),
            snapshot_digest: snapshot.manifest().digest().to_string(),
            toolchain_digest: self.profile.toolchain().digest(),
            plan_digest: plan.digest(),
        };
        Ok(PreparedVerification {
            snapshot,
            plan,
            inputs,
            toolchain: self.profile.toolchain().clone(),
            limits: self.profile.limits().clone(),
            capabilities,
        })
    }

    /// Recompute every live input an earlier verification depended on and
    /// report the first one that changed.
    ///
    /// The toolchain is rediscovered (a different compiler invalidates the
    /// evidence), a fresh full-project snapshot of the current working tree is
    /// measured (any changed file - including an unchanged dependency the
    /// change did not touch - moves the manifest digest), the plan is rebuilt
    /// from the same capabilities (programs, arguments, limits, frozen
    /// environment and isolation), and the policy is compared. The checkout is
    /// never written; the fresh snapshot is discarded with a measured cleanup.
    pub fn revalidate(
        &self,
        scope: &AuthorizedScope,
        proposal: &EditProposal,
        selected: &[usize],
        evidence: &VerificationEvidence,
        policy: VerificationPolicy,
        cancel: &Cancellation,
    ) -> Revalidation {
        if evidence.inputs.workspace_id != scope.workspace_id() {
            return Revalidation::invalid("workspace");
        }
        if policy != evidence.policy {
            return Revalidation::invalid("verification policy");
        }
        let toolchain = match ToolchainIdentity::discover() {
            Ok(toolchain) => toolchain,
            Err(error) => return Revalidation::invalid(format!("toolchain ({error})")),
        };
        if toolchain.digest() != evidence.inputs.toolchain_digest {
            return Revalidation::invalid("toolchain");
        }
        let snapshot = match ProjectSnapshot::prepare(
            scope,
            proposal,
            selected,
            &SnapshotLimits::defaults(),
            cancel,
        ) {
            Ok(snapshot) => snapshot,
            Err(SnapshotError::StaleProposal(_)) => {
                return Revalidation::invalid("workspace files")
            }
            Err(SnapshotError::Cancelled) => return Revalidation::invalid("cancelled"),
            Err(error) => return Revalidation::invalid(format!("snapshot ({error})")),
        };
        let has_lockfile = snapshot.manifest().entry("Cargo.lock").is_some();
        // Rebuild the plan in the isolation mode the evidence was produced
        // under: an explicit opt-in is part of the recorded inputs, and the
        // plan digest still covers the exact policy text.
        let plan_profile = self.profile.with_isolation_mode(evidence.isolation_mode);
        let plan = plan_profile.plan(&evidence.capabilities, has_lockfile);
        let current = match plan {
            Ok(plan) => {
                if plan.isolation_mode != evidence.isolation_mode {
                    Some(String::from("isolation mode"))
                } else {
                    let inputs = VerificationInputs {
                        workspace_id: snapshot.workspace_id().to_string(),
                        proposal_id: snapshot.proposal_id().to_string(),
                        patch_binding: VerificationInputs::patch_binding(proposal, selected),
                        snapshot_digest: snapshot.manifest().digest().to_string(),
                        toolchain_digest: toolchain.digest(),
                        plan_digest: plan.digest(),
                    };
                    inputs.invalidated_by(&evidence.inputs).map(str::to_string)
                }
            }
            Err(error) => Some(format!("verification plan ({error})")),
        };
        let cleanup = snapshot.cleanup(self.profile.limits().cleanup_deadline);
        Revalidation {
            invalidated_by: current,
            cleanup: Some(cleanup),
        }
    }

    /// Execute the plan after the owner's per-program approvals.
    ///
    /// Every stage is an independent authorized execution. A denial, a
    /// cancellation or a timeout stops the plan; nothing is ever written to
    /// the checkout, and the snapshot is removed with a measured outcome.
    pub async fn run(
        &self,
        prepared: PreparedVerification,
        gate: &mut VerificationGate,
        mut cancel: watch::Receiver<bool>,
        on_event: &mut (dyn FnMut(VerificationStageEvent) + Send),
        mut budget: Option<&mut dyn LaunchBudget>,
    ) -> VerificationEvidence {
        let started = Instant::now();
        let PreparedVerification {
            snapshot,
            plan,
            inputs,
            toolchain,
            capabilities,
            ..
        } = prepared;
        let unconfined_opt_in = plan.isolation_mode == IsolationMode::TrustedHost;
        let mut stages: Vec<StageResult> = Vec::new();
        let mut skipped: Vec<VerificationCapability> = Vec::new();
        let mut notes: Vec<String> = Vec::new();
        let mut request_fingerprints = Vec::new();
        let mut receipt_identities = Vec::new();
        let mut cancelled = false;
        let mut approval_wait_ms = 0u64;

        on_event(VerificationStageEvent::Preparing);
        // The staged bytes must still be the approved ones before any program
        // runs.
        let integrity = snapshot.verify_integrity();
        if !integrity.is_intact() {
            notes.push(format!(
                "the staged snapshot changed before execution ({})",
                integrity.summary()
            ));
            let cleanup = snapshot.cleanup(self.profile.limits().cleanup_deadline);
            return VerificationEvidence {
                outcome: VerificationOutcome::Incomplete,
                stages,
                skipped: plan.capabilities(),
                inputs,
                capabilities,
                policy: VerificationPolicy::required(),
                isolation_mode: plan.isolation_mode,
                unconfined_opt_in,
                snapshot_files: 0,
                snapshot_bytes: 0,
                duration_ms: started.elapsed().as_millis() as u64,
                approval_ms: approval_wait_ms,
                cleanup: Some(cleanup),
                isolation: plan.isolation_capabilities,
                toolchain: toolchain.describe(),
                request_fingerprints,
                receipt_identities,
                notes,
            };
        }
        let snapshot_files = snapshot.manifest().file_count();
        let snapshot_bytes = snapshot.manifest().total_bytes();
        let selected: Vec<(String, String)> = snapshot
            .applied()
            .iter()
            .map(|patch| (patch.path.clone(), patch.new_digest.clone()))
            .collect();

        let _permit = self.gate.acquire();
        let mut index = 0;
        while index < plan.stages.len() {
            let stage = &plan.stages[index];
            if *cancel.borrow() {
                cancelled = true;
                skipped.extend(plan.stages[index..].iter().map(|stage| stage.capability));
                break;
            }
            let request = ExecutionRequest::for_spec(
                &inputs.workspace_id,
                &inputs.snapshot_digest,
                &stage.spec,
                snapshot.disposable(),
                stage.capability.operation(),
            );
            let approval = VerificationApproval {
                workspace: inputs.workspace_id.clone(),
                profile: plan.profile.clone(),
                stage: stage.capability,
                program: stage.spec.program().to_path_buf(),
                arguments: stage.spec.arguments().to_vec(),
                environment_names: request.environment().names().map(str::to_string).collect(),
                limits: stage.spec.process_limits().clone(),
                isolation: plan.isolation.clone(),
                isolation_mode: plan.isolation_mode,
                unconfined: plan.isolation_mode == IsolationMode::TrustedHost,
                isolation_capabilities: plan.isolation_capabilities,
                snapshot_digest: inputs.snapshot_digest.clone(),
                snapshot_files,
                snapshot_bytes,
                selected: selected.clone(),
                request_fingerprint: request.fingerprint(),
            };
            // Reserve the launch before the owner is asked: an exhausted
            // budget never produces a pointless approval prompt.
            if let Some(budget) = budget.as_mut() {
                if let Err(reason) = budget.reserve(stage.capability) {
                    notes.push(format!("{reason}; the remaining stages were not started"));
                    skipped.extend(plan.stages[index..].iter().map(|stage| stage.capability));
                    break;
                }
            }
            on_event(VerificationStageEvent::ApprovalNeeded(Box::new(
                approval.clone(),
            )));
            let approval_started = Instant::now();
            let decision = tokio::select! {
                biased;
                _ = cancel.changed() => {
                    cancelled = true;
                    if let Some(budget) = budget.as_mut() {
                        budget.release(stage.capability);
                    }
                    skipped.extend(plan.stages[index..].iter().map(|stage| stage.capability));
                    break;
                }
                decision = gate.ask(&approval) => decision,
            };
            approval_wait_ms += approval_started.elapsed().as_millis() as u64;
            if decision == VerificationDecision::Skip {
                if let Some(budget) = budget.as_mut() {
                    budget.release(stage.capability);
                }
                skipped.extend(plan.stages[index..].iter().map(|stage| stage.capability));
                break;
            }
            let execution = decision.execution().unwrap_or(ExecutionDecision::Deny);
            let mut grant = self.authority.decide(&request, execution);
            if grant.is_none() {
                if let Some(budget) = budget.as_mut() {
                    budget.release(stage.capability);
                }
                stages.push(StageResult {
                    capability: stage.capability,
                    outcome: VerificationOutcome::PermissionDenied,
                    failure: Some(VerificationFailureKind::PermissionDenied),
                    duration_ms: 0,
                    receipt: None,
                    diagnostics: DiagnosticSet::default(),
                    program_identity: stage.program_identity.clone(),
                    summary: String::from("execution was not approved"),
                });
                skipped.extend(
                    plan.stages[index + 1..]
                        .iter()
                        .map(|stage| stage.capability),
                );
                break;
            }
            on_event(VerificationStageEvent::StageStarted {
                capability: stage.capability,
            });
            request_fingerprints.push(request.fingerprint());

            let spec = stage.spec.clone();
            let work = snapshot.work().to_path_buf();
            let authority = self.authority.clone();
            let request_for_task = request.clone();
            let token = Cancellation::new();
            let token_for_task = token.clone();
            let stage_started = Instant::now();
            let mut handle = tokio::task::spawn_blocking(move || {
                let mut grant = grant.take();
                run_authorized(
                    &authority,
                    &request_for_task,
                    grant.as_mut(),
                    &spec,
                    &work,
                    &token_for_task,
                )
            });
            let result = tokio::select! {
                biased;
                _ = cancel.changed() => {
                    cancelled = true;
                    token.cancel();
                    (&mut handle).await
                }
                result = &mut handle => result,
            };
            let duration_ms = stage_started.elapsed().as_millis() as u64;
            let outcome = match result {
                Ok(result) => result,
                Err(error) => Err(ProcessError::Io {
                    message: format!("verification task failed: {error}"),
                }),
            };
            let diagnostics = match &outcome {
                Ok(outcome) => diagnostics::parse_output(
                    &outcome.stdout.text(),
                    &outcome.stderr.text(),
                    snapshot.work(),
                    &DiagnosticLimits::defaults(),
                ),
                Err(_) => DiagnosticSet::default(),
            };
            let (stage_outcome, failure) = evaluate(stage.capability, &outcome, &diagnostics);
            if stage.capability == VerificationCapability::Test
                && stage_outcome == VerificationOutcome::Incomplete
                && diagnostics
                    .test_summary
                    .is_some_and(|summary| summary.discovered() == 0)
            {
                notes.push(String::from(
                    "the test harness ran but discovered no tests; a vacuous run is not a pass",
                ));
            }
            if let Ok(outcome) = &outcome {
                receipt_identities.push(receipt_identity(&outcome.receipt));
            }
            let summary = stage_summary(stage.capability, stage_outcome, &diagnostics);
            stages.push(StageResult {
                capability: stage.capability,
                outcome: stage_outcome,
                failure,
                duration_ms,
                receipt: outcome.as_ref().ok().map(|outcome| outcome.receipt.clone()),
                diagnostics,
                program_identity: stage.program_identity.clone(),
                summary,
            });
            // The result is attached only if the staged inputs are unchanged.
            let integrity = snapshot.verify_integrity();
            if !integrity.is_intact() {
                notes.push(format!(
                    "the snapshot changed during verification ({})",
                    integrity.summary()
                ));
                if let Some(last) = stages.last_mut() {
                    last.outcome = VerificationOutcome::Incomplete;
                    last.failure = Some(VerificationFailureKind::Incomplete);
                    last.summary = String::from("inputs changed during execution");
                }
                skipped.extend(
                    plan.stages[index + 1..]
                        .iter()
                        .map(|stage| stage.capability),
                );
                break;
            }
            if cancelled || !stage_outcome.is_verified() {
                skipped.extend(
                    plan.stages[index + 1..]
                        .iter()
                        .map(|stage| stage.capability),
                );
                break;
            }
            index += 1;
        }

        on_event(VerificationStageEvent::CleaningUp);
        let cleanup = snapshot.cleanup(self.profile.limits().cleanup_deadline);
        let cleanup_ok = cleanup.is_complete();
        if !cleanup_ok {
            notes.push(cleanup.summary());
        }
        let outcome = aggregate(&stages, &skipped, cancelled, cleanup_ok);
        VerificationEvidence {
            outcome,
            stages,
            skipped,
            inputs,
            capabilities,
            policy: VerificationPolicy::required(),
            isolation_mode: plan.isolation_mode,
            unconfined_opt_in,
            snapshot_files,
            snapshot_bytes,
            duration_ms: started.elapsed().as_millis() as u64,
            approval_ms: approval_wait_ms,
            cleanup: Some(cleanup),
            isolation: plan.isolation_capabilities,
            toolchain: toolchain.describe(),
            request_fingerprints,
            receipt_identities,
            notes,
        }
    }
}

fn aggregate(
    stages: &[StageResult],
    skipped: &[VerificationCapability],
    cancelled: bool,
    cleanup_ok: bool,
) -> VerificationOutcome {
    let has = |outcome: VerificationOutcome| stages.iter().any(|stage| stage.outcome == outcome);
    if cancelled || has(VerificationOutcome::Cancelled) {
        return VerificationOutcome::Cancelled;
    }
    if has(VerificationOutcome::TimedOut) {
        return VerificationOutcome::TimedOut;
    }
    if has(VerificationOutcome::PermissionDenied) {
        return VerificationOutcome::PermissionDenied;
    }
    if has(VerificationOutcome::Unsupported) {
        return VerificationOutcome::Unsupported;
    }
    if has(VerificationOutcome::ToolchainUnavailable) {
        return VerificationOutcome::ToolchainUnavailable;
    }
    if !cleanup_ok || has(VerificationOutcome::Incomplete) {
        return VerificationOutcome::Incomplete;
    }
    if has(VerificationOutcome::Failed) {
        return VerificationOutcome::Failed;
    }
    if stages.is_empty() {
        return VerificationOutcome::NotRequested;
    }
    // A run that skipped a requested check is partial evidence, never a pass.
    if !skipped.is_empty() {
        return VerificationOutcome::Incomplete;
    }
    if stages.iter().all(|stage| stage.outcome.is_verified()) {
        VerificationOutcome::Passed
    } else {
        VerificationOutcome::Incomplete
    }
}

/// Turn one process result into an outcome and a failure kind.
fn evaluate(
    capability: VerificationCapability,
    result: &Result<ProcessOutcome, ProcessError>,
    diagnostics: &DiagnosticSet,
) -> (VerificationOutcome, Option<VerificationFailureKind>) {
    let outcome = match result {
        Err(error) => {
            let outcome = VerificationOutcome::from_process_error(error);
            let failure = match outcome {
                VerificationOutcome::ToolchainUnavailable => {
                    VerificationFailureKind::MissingToolchain
                }
                VerificationOutcome::Unsupported => VerificationFailureKind::Infrastructure,
                VerificationOutcome::PermissionDenied => VerificationFailureKind::PermissionDenied,
                VerificationOutcome::Cancelled => VerificationFailureKind::Cancelled,
                _ => VerificationFailureKind::Infrastructure,
            };
            return (outcome, Some(failure));
        }
        Ok(outcome) => outcome,
    };
    match outcome.status {
        ProcessStatus::TimedOut => {
            return (
                VerificationOutcome::TimedOut,
                Some(VerificationFailureKind::TimedOut),
            )
        }
        ProcessStatus::Cancelled => {
            return (
                VerificationOutcome::Cancelled,
                Some(VerificationFailureKind::Cancelled),
            )
        }
        ProcessStatus::Failed => {
            // A rejected command line is the host's defect, not the source's:
            // it is never forwarded as something to repair.
            if diagnostics.cargo_problem == Some(diagnostics::CargoProblem::Invocation) {
                return (
                    VerificationOutcome::Failed,
                    Some(VerificationFailureKind::Infrastructure),
                );
            }
            let failure = if capability == VerificationCapability::Test
                && diagnostics.test_summary.is_some()
                && diagnostics
                    .test_summary
                    .is_some_and(|summary| summary.failed > 0)
            {
                VerificationFailureKind::Test
            } else {
                match diagnostics.cargo_problem {
                    Some(diagnostics::CargoProblem::MissingDependency) => {
                        VerificationFailureKind::MissingDependency
                    }
                    Some(diagnostics::CargoProblem::UnsupportedProject)
                    | Some(diagnostics::CargoProblem::Manifest) => {
                        VerificationFailureKind::UnsupportedProject
                    }
                    _ => VerificationFailureKind::Compilation,
                }
            };
            return (VerificationOutcome::Failed, Some(failure));
        }
        ProcessStatus::Succeeded => {}
    }
    // A zero exit is necessary, never sufficient.
    if !outcome.is_success() {
        return (
            VerificationOutcome::Incomplete,
            Some(VerificationFailureKind::Incomplete),
        );
    }
    if diagnostics.has_errors() {
        let failure = if diagnostics
            .test_summary
            .is_some_and(|summary| summary.failed > 0)
        {
            VerificationFailureKind::Test
        } else if diagnostics.cargo_problem == Some(diagnostics::CargoProblem::MissingDependency) {
            VerificationFailureKind::MissingDependency
        } else {
            VerificationFailureKind::Compilation
        };
        return (VerificationOutcome::Failed, Some(failure));
    }
    if capability.emits_cargo_json() {
        match diagnostics.build_finished {
            Some(true) => {}
            Some(false) => {
                return (
                    VerificationOutcome::Failed,
                    Some(VerificationFailureKind::Compilation),
                )
            }
            // No verdict marker means the output was cut short or unusable.
            None => {
                return (
                    VerificationOutcome::Incomplete,
                    Some(VerificationFailureKind::Incomplete),
                )
            }
        }
    }
    if capability == VerificationCapability::Test {
        match diagnostics.test_summary {
            Some(summary) if summary.failed == 0 && summary.discovered() > 0 => {}
            // A harness that discovered nothing proves nothing.
            Some(summary) if summary.failed == 0 && summary.discovered() == 0 => {
                return (
                    VerificationOutcome::Incomplete,
                    Some(VerificationFailureKind::Incomplete),
                )
            }
            Some(_) => {
                return (
                    VerificationOutcome::Failed,
                    Some(VerificationFailureKind::Test),
                )
            }
            None => {
                return (
                    VerificationOutcome::Incomplete,
                    Some(VerificationFailureKind::Incomplete),
                )
            }
        }
    }
    (VerificationOutcome::Passed, None)
}

fn stage_summary(
    capability: VerificationCapability,
    outcome: VerificationOutcome,
    diagnostics: &DiagnosticSet,
) -> String {
    if outcome.is_verified() {
        match (capability, diagnostics.test_summary) {
            (VerificationCapability::Test, Some(summary)) => {
                format!("{} test(s) passed", summary.passed)
            }
            _ => format!("{} passed", capability.label()),
        }
    } else {
        format!("{}: {}", capability.label(), outcome.label())
    }
}

fn receipt_identity(receipt: &ProcessReceipt) -> String {
    let text = format!(
        "{}|{}|{}|{}|{}",
        receipt.operation_id,
        receipt.status.label(),
        receipt.exit.label(),
        receipt.stdout_digest,
        receipt.stderr_digest
    );
    sha256_hex(text.as_bytes())
}

/// The per-run verification configuration handed to the agent.
#[derive(Clone)]
pub struct VerificationSession {
    pub verifier: Option<Verifier>,
    pub policy: VerificationPolicy,
    /// Why no verifier exists, when discovery failed.
    pub unavailable: Option<String>,
    /// Checks the host requires for every verification. A model request can
    /// add capabilities but can never remove these.
    pub required_capabilities: Vec<VerificationCapability>,
    /// Capabilities used when the model does not ask for any.
    pub default_capabilities: Vec<VerificationCapability>,
}

impl std::fmt::Debug for VerificationSession {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("VerificationSession")
            .field("enabled", &self.verifier.is_some())
            .field("policy", &self.policy)
            .field("unavailable", &self.unavailable)
            .field("required", &self.required_capabilities)
            .finish_non_exhaustive()
    }
}

impl VerificationSession {
    /// No verification for this run (the pre-#31 behavior).
    pub fn disabled() -> Self {
        Self {
            verifier: None,
            policy: VerificationPolicy::optional(),
            unavailable: None,
            required_capabilities: Vec::new(),
            default_capabilities: Vec::new(),
        }
    }

    pub fn enabled(verifier: Verifier) -> Self {
        Self {
            verifier: Some(verifier),
            policy: VerificationPolicy::required(),
            unavailable: None,
            required_capabilities: vec![
                VerificationCapability::Build,
                VerificationCapability::Test,
            ],
            default_capabilities: vec![VerificationCapability::Build, VerificationCapability::Test],
        }
    }

    pub fn unavailable(reason: impl Into<String>) -> Self {
        Self {
            verifier: None,
            policy: VerificationPolicy::required(),
            unavailable: Some(reason.into()),
            required_capabilities: Vec::new(),
            default_capabilities: Vec::new(),
        }
    }

    pub fn is_enabled(&self) -> bool {
        self.verifier.is_some()
    }

    /// The exact capability set a request produces: the host-required checks
    /// always, plus the model's permitted additions (or the defaults when it
    /// asked for none). Unknown names never reach this point - the decision
    /// validator rejects them.
    pub fn effective_capabilities(
        &self,
        requested: &[VerificationCapability],
    ) -> Vec<VerificationCapability> {
        let mut wanted: std::collections::BTreeSet<VerificationCapability> =
            self.required_capabilities.iter().copied().collect();
        if requested.is_empty() {
            wanted.extend(self.default_capabilities.iter().copied());
        } else {
            wanted.extend(requested.iter().copied());
        }
        VerificationCapability::ALL
            .into_iter()
            .filter(|capability| wanted.contains(capability))
            .collect()
    }
}

/// Snapshot of the environment facts an approval shows, kept here so a
/// frontend does not need to reach into the process runtime.
pub fn environment_names(policy: &EnvironmentPolicy) -> Vec<String> {
    policy.names().map(str::to_string).collect()
}

/// Human label for an approval scope in a transcript.
pub fn scope_label(scope: ApprovalScope) -> &'static str {
    scope.label()
}

/// Human label for a denial reason in a transcript.
pub fn denial_label(reason: &DenialReason) -> String {
    reason.label()
}

/// A shared execution authority for one terminal session, so a session
/// approval outlives a single run.
pub fn shared_authority() -> Arc<ExecutionAuthority> {
    Arc::new(ExecutionAuthority::new())
}

/// The working directory a prepared snapshot exposes to callers that need a
/// [`DisposableDir`] (the process runtime's convenience entry points).
pub fn snapshot_directory(snapshot: &ProjectSnapshot) -> &DisposableDir {
    snapshot.disposable()
}

/// The default operation for a capability.
pub fn operation_for(capability: VerificationCapability) -> ExecutionOperation {
    capability.operation()
}

/// Re-index exactly the paths an approved application wrote.
///
/// Verification never modifies the checkout, so it never invalidates Atlas.
/// Application does: the written file digests changed, and the symbols and
/// edges derived from the old bytes are stale. When a session holds an Atlas
/// index, this targeted update re-reads only those paths (removing deleted
/// ones), so affected nodes are dropped rather than silently kept.
///
/// The chat session does not hold an index yet (full Atlas chat integration is
/// PR #35), so this is a tested engine API rather than a wired UI step.
pub fn invalidate_after_application(
    index: &mut crate::source_graph::SourceIndex,
    scope: &AuthorizedScope,
    applied: &[String],
    limits: &crate::source_graph::SourceIndexLimits,
) -> Result<crate::source_graph::IndexReport, crate::source_graph::SourceGraphError> {
    index.update_paths(scope, applied, limits, &Cancellation::new())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::tools::edit::PatchKind;

    fn inputs(proposal: &str, patch: &str, snapshot: &str) -> VerificationInputs {
        VerificationInputs {
            workspace_id: String::from("workspace-1"),
            proposal_id: proposal.into(),
            patch_binding: patch.into(),
            snapshot_digest: snapshot.into(),
            toolchain_digest: String::from("toolchain-1"),
            plan_digest: String::from("plan-1"),
        }
    }

    fn stage(capability: VerificationCapability, outcome: VerificationOutcome) -> StageResult {
        StageResult {
            capability,
            outcome,
            failure: None,
            duration_ms: 1,
            receipt: None,
            diagnostics: DiagnosticSet::default(),
            program_identity: String::from("cargo:0"),
            summary: outcome.label().to_string(),
        }
    }

    #[test]
    fn only_passed_is_verified() {
        for outcome in [
            VerificationOutcome::Failed,
            VerificationOutcome::Cancelled,
            VerificationOutcome::TimedOut,
            VerificationOutcome::ToolchainUnavailable,
            VerificationOutcome::Unsupported,
            VerificationOutcome::NotRequested,
            VerificationOutcome::PermissionDenied,
            VerificationOutcome::Incomplete,
        ] {
            assert!(!outcome.is_verified(), "{outcome:?}");
        }
        assert!(VerificationOutcome::Passed.is_verified());
    }

    #[test]
    fn evidence_is_invalidated_by_any_changed_identity() {
        let base = inputs("proposal-1", "patch-1", "snapshot-1");
        assert_eq!(base.invalidated_by(&base.clone()), None);
        for (changed, field) in [
            (inputs("proposal-2", "patch-1", "snapshot-1"), "proposal"),
            (
                inputs("proposal-1", "patch-2", "snapshot-1"),
                "selected patches",
            ),
            (inputs("proposal-1", "patch-1", "snapshot-2"), "snapshot"),
        ] {
            assert_eq!(base.invalidated_by(&changed), Some(field));
        }
        let mut toolchain = base.clone();
        toolchain.toolchain_digest = String::from("other");
        assert_eq!(base.invalidated_by(&toolchain), Some("toolchain"));
        let mut plan = base.clone();
        plan.plan_digest = String::from("other");
        assert_eq!(base.invalidated_by(&plan), Some("verification plan"));
    }

    #[test]
    fn aggregation_never_maps_a_skip_to_success() {
        let passed = stage(VerificationCapability::Build, VerificationOutcome::Passed);
        assert_eq!(
            aggregate(std::slice::from_ref(&passed), &[], false, true),
            VerificationOutcome::Passed
        );
        assert_eq!(
            aggregate(&[], &[], false, true),
            VerificationOutcome::NotRequested
        );
        assert_eq!(
            aggregate(
                &[
                    passed.clone(),
                    stage(VerificationCapability::Test, VerificationOutcome::Failed)
                ],
                &[],
                false,
                true
            ),
            VerificationOutcome::Failed
        );
        // Incomplete cleanup spoils an otherwise passing result.
        assert_eq!(
            aggregate(std::slice::from_ref(&passed), &[], false, false),
            VerificationOutcome::Incomplete
        );
        assert_eq!(
            aggregate(
                &[stage(
                    VerificationCapability::Build,
                    VerificationOutcome::Unsupported
                )],
                &[],
                false,
                true
            ),
            VerificationOutcome::Unsupported
        );
        // A requested check that was never attempted is partial evidence.
        assert_eq!(
            aggregate(
                std::slice::from_ref(&passed),
                &[VerificationCapability::Test],
                false,
                true
            ),
            VerificationOutcome::Incomplete
        );
        // Everything skipped with nothing run is NotRequested, never passed.
        assert_eq!(
            aggregate(&[], &[VerificationCapability::Build], false, true),
            VerificationOutcome::NotRequested
        );
    }

    #[test]
    fn host_required_capabilities_cannot_be_removed_by_a_narrow_request() {
        let verifier = VerificationProfile::discover_rust(IsolationMode::TrustedHost).ok();
        let Some(profile) = verifier else {
            return;
        };
        let session = VerificationSession::enabled(Verifier::new(
            profile,
            ExecutionAuthority::new(),
            ExecutionGate::new(1),
        ));
        let effective = session.effective_capabilities(&[VerificationCapability::Check]);
        assert!(
            effective.contains(&VerificationCapability::Build),
            "{effective:?}"
        );
        assert!(
            effective.contains(&VerificationCapability::Test),
            "{effective:?}"
        );
        assert!(
            effective.contains(&VerificationCapability::Check),
            "{effective:?}"
        );
        // No request at all still yields the host-required set.
        let defaults = session.effective_capabilities(&[]);
        assert!(defaults.contains(&VerificationCapability::Build));
        assert!(defaults.contains(&VerificationCapability::Test));
    }

    #[test]
    fn isolation_defaults_to_confined_and_trusted_host_must_be_explicit() {
        assert_eq!(
            VerificationProfile::default_isolation_mode(),
            IsolationMode::Confined
        );
        let Ok(profile) = VerificationProfile::discover_rust(IsolationMode::Confined) else {
            return;
        };
        assert_eq!(profile.isolation_mode(), IsolationMode::Confined);
        let opted_in = profile.with_isolation_mode(IsolationMode::TrustedHost);
        assert_eq!(opted_in.isolation_mode(), IsolationMode::TrustedHost);
        assert_eq!(opted_in.name(), profile.name());
        assert_eq!(opted_in.limits(), profile.limits());
    }

    #[test]
    fn observation_text_is_hard_bounded() {
        let mut diagnostics = DiagnosticSet::default();
        for index in 0..50 {
            diagnostics.items.push(StructuredDiagnostic {
                severity: DiagnosticSeverity::Error,
                code: Some(String::from("E0001")),
                path: Some(String::from("src/lib.rs")),
                line: Some(index),
                column: Some(1),
                message: "x".repeat(200),
                notes: Vec::new(),
                test_name: None,
                category: DiagnosticCategory::Compiler,
            });
        }
        diagnostics.errors = 50;
        let evidence = VerificationEvidence {
            outcome: VerificationOutcome::Failed,
            stages: vec![StageResult {
                capability: VerificationCapability::Build,
                outcome: VerificationOutcome::Failed,
                failure: Some(VerificationFailureKind::Compilation),
                duration_ms: 1,
                receipt: None,
                diagnostics,
                program_identity: String::from("cargo:0"),
                summary: String::from("build: failed"),
            }],
            skipped: Vec::new(),
            inputs: inputs("p", "s", "d"),
            capabilities: vec![VerificationCapability::Build],
            policy: VerificationPolicy::required(),
            isolation_mode: IsolationMode::TrustedHost,
            unconfined_opt_in: false,
            snapshot_files: 1,
            snapshot_bytes: 1,
            duration_ms: 1,
            approval_ms: 0,
            cleanup: None,
            isolation: crate::process_runtime::isolation_capabilities(),
            toolchain: String::new(),
            request_fingerprints: Vec::new(),
            receipt_identities: Vec::new(),
            notes: Vec::new(),
        };
        let report = VerificationReport::from_evidence(evidence);
        let text = report.observation_text_bounded(1_000);
        assert!(text.len() <= 1_000, "{} bytes", text.len());
        assert!(text.contains("truncated"), "{text}");
        let unbounded = report.observation_text();
        assert!(unbounded.len() > text.len());
    }

    #[test]
    fn policy_permits_only_verified_or_explicitly_unverified_application() {
        let required = VerificationPolicy::required();
        assert!(required.permits_apply(VerificationOutcome::Passed));
        assert!(!required.permits_apply(VerificationOutcome::NotRequested));
        assert!(!required.permits_apply(VerificationOutcome::Failed));
        let optional = VerificationPolicy::optional();
        assert!(optional.permits_apply(VerificationOutcome::NotRequested));
        assert!(!optional.permits_apply(VerificationOutcome::Failed));
        assert!(!optional.permits_apply(VerificationOutcome::PermissionDenied));
    }

    #[test]
    fn an_applied_change_invalidates_its_atlas_records() {
        use crate::project::{ProjectAccess, ProjectWorkspace};
        use crate::source_graph::{SourceIndex, SourceIndexLimits};
        use crate::tools::edit::{
            apply, prepare, EditArgs, EditLimits, PatchArgs, PatchDecision, PatchReviewAnswer,
        };

        let dir = std::env::temp_dir().join(format!(
            "recall-verif-atlas-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map(|duration| duration.as_nanos())
                .unwrap_or(0)
        ));
        std::fs::create_dir_all(dir.join("src")).unwrap();
        let old = b"pub fn old_name() -> u8 { 1 }\n";
        std::fs::write(dir.join("src/lib.rs"), old).unwrap();
        let workspace = ProjectWorkspace::discover(&dir).unwrap();
        let authorized = workspace.authorize(ProjectAccess::Trusted).unwrap();
        let scope = AuthorizedScope::open(&authorized).unwrap();
        let mut index = SourceIndex::new(scope.workspace_id());
        index
            .index_scope(&scope, &SourceIndexLimits::defaults(), &Cancellation::new())
            .unwrap();
        assert!(index.graph().nodes().any(|node| node.name == "old_name"));

        let proposal = prepare(
            &scope,
            &EditArgs {
                patches: vec![PatchArgs {
                    path: String::from("src/lib.rs"),
                    content: String::from("pub fn new_name() -> u8 { 2 }\n"),
                    expected_sha256: Some(sha256_hex(old)),
                    expected_observation: None,
                }],
            },
            &EditLimits::defaults(),
            &Cancellation::new(),
        )
        .unwrap();
        let answer = PatchReviewAnswer {
            proposal_id: proposal.proposal_id.clone(),
            decisions: vec![PatchDecision::Apply],
        };
        let report = apply(&scope, &proposal, &answer, &Cancellation::new());
        assert!(report.is_success(), "{report:?}");
        let paths: Vec<String> = report
            .applied
            .iter()
            .map(|patch| patch.path.clone())
            .collect();
        let updated = invalidate_after_application(
            &mut index,
            &scope,
            &paths,
            &SourceIndexLimits::defaults(),
        )
        .unwrap();
        assert_eq!(updated.files_indexed, 1, "{updated:?}");
        let names: Vec<&str> = index
            .graph()
            .nodes()
            .map(|node| node.name.as_str())
            .collect();
        assert!(names.contains(&"new_name"), "{names:?}");
        assert!(!names.contains(&"old_name"), "the stale symbol is gone");
        std::fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn patch_binding_is_order_independent_but_content_bound() {
        use crate::tools::edit::{EditLimits, PatchArgs};
        use crate::tools::scope::tests::scope_for;

        let dir = std::env::temp_dir().join(format!(
            "recall-verif-binding-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map(|duration| duration.as_nanos())
                .unwrap_or(0)
        ));
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("a.txt"), b"one\n").unwrap();
        std::fs::write(dir.join("b.txt"), b"two\n").unwrap();
        let scope = scope_for(&dir);
        let proposal = crate::tools::edit::prepare(
            &scope,
            &crate::tools::edit::EditArgs {
                patches: vec![
                    PatchArgs {
                        path: String::from("a.txt"),
                        content: String::from("ONE\n"),
                        expected_sha256: Some(sha256_hex(b"one\n")),
                        expected_observation: None,
                    },
                    PatchArgs {
                        path: String::from("b.txt"),
                        content: String::from("TWO\n"),
                        expected_sha256: Some(sha256_hex(b"two\n")),
                        expected_observation: None,
                    },
                ],
            },
            &EditLimits::defaults(),
            &Cancellation::new(),
        )
        .unwrap();
        assert_eq!(
            VerificationInputs::patch_binding(&proposal, &[0, 1]),
            VerificationInputs::patch_binding(&proposal, &[1, 0])
        );
        assert_ne!(
            VerificationInputs::patch_binding(&proposal, &[0]),
            VerificationInputs::patch_binding(&proposal, &[0, 1])
        );
        assert_eq!(proposal.patches[0].kind, PatchKind::Update);
        std::fs::remove_dir_all(&dir).ok();
    }
}
