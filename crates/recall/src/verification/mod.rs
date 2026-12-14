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
            VerificationError::UnsupportedProject(_) => VerificationOutcome::Unsupported,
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
                "environment: allowlisted host variables plus [{}]",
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

/// A verification ready to run: the staged snapshot, the exact plan and the
/// identities they were prepared from.
#[derive(Debug)]
pub struct PreparedVerification {
    pub snapshot: ProjectSnapshot,
    pub plan: VerificationPlan,
    pub inputs: VerificationInputs,
    pub toolchain: ToolchainIdentity,
    pub limits: ProcessLimits,
}

/// The evidence one verification produced.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct VerificationEvidence {
    pub outcome: VerificationOutcome,
    pub stages: Vec<StageResult>,
    /// Requested stages that were not attempted.
    pub skipped: Vec<VerificationCapability>,
    pub inputs: VerificationInputs,
    pub snapshot_files: usize,
    pub snapshot_bytes: u64,
    pub duration_ms: u64,
    pub cleanup: Option<CleanupReport>,
    pub isolation: IsolationCapabilities,
    pub toolchain: String,
    pub request_fingerprints: Vec<String>,
    pub receipt_identities: Vec<String>,
    pub notes: Vec<String>,
}

impl VerificationEvidence {
    /// A verified result: `Passed`, every attempted stage passed, and at least
    /// one stage ran.
    pub fn is_verified(&self) -> bool {
        self.outcome.is_verified()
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
        let mut text = format!("verification outcome: {}", self.outcome.label());
        if let Some(failure) = self.failure {
            text.push_str(&format!(" ({})", failure.label()));
        }
        if let Some(evidence) = &self.evidence {
            for stage in &evidence.stages {
                text.push_str(&format!(
                    "\n- {}: {} in {:.1}s",
                    stage.capability.label(),
                    stage.outcome.label(),
                    stage.duration_ms as f64 / 1000.0
                ));
                for diagnostic in stage.diagnostics.items.iter().take(12) {
                    text.push_str(&format!("\n  {}", diagnostic.line()));
                }
            }
            if !evidence.skipped.is_empty() {
                text.push_str(&format!(
                    "\n- not run: {}",
                    evidence
                        .skipped
                        .iter()
                        .map(|capability| capability.name())
                        .collect::<Vec<_>>()
                        .join(", ")
                ));
            }
        }
        for note in &self.notes {
            text.push_str(&format!("\nnote: {note}"));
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

    /// Stage the snapshot and build the exact plan. No program runs here.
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
        })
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
    ) -> VerificationEvidence {
        let started = Instant::now();
        let PreparedVerification {
            snapshot,
            plan,
            inputs,
            toolchain,
            ..
        } = prepared;
        let mut stages: Vec<StageResult> = Vec::new();
        let mut skipped: Vec<VerificationCapability> = Vec::new();
        let mut notes: Vec<String> = Vec::new();
        let mut request_fingerprints = Vec::new();
        let mut receipt_identities = Vec::new();
        let mut cancelled = false;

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
                snapshot_files: 0,
                snapshot_bytes: 0,
                duration_ms: started.elapsed().as_millis() as u64,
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
                isolation_capabilities: plan.isolation_capabilities,
                snapshot_digest: inputs.snapshot_digest.clone(),
                snapshot_files,
                snapshot_bytes,
                selected: selected.clone(),
                request_fingerprint: request.fingerprint(),
            };
            on_event(VerificationStageEvent::ApprovalNeeded(Box::new(
                approval.clone(),
            )));
            let decision = tokio::select! {
                biased;
                _ = cancel.changed() => {
                    cancelled = true;
                    skipped.extend(plan.stages[index..].iter().map(|stage| stage.capability));
                    break;
                }
                decision = gate.ask(&approval) => decision,
            };
            if decision == VerificationDecision::Skip {
                skipped.extend(plan.stages[index..].iter().map(|stage| stage.capability));
                break;
            }
            let execution = decision.execution().unwrap_or(ExecutionDecision::Deny);
            let mut grant = self.authority.decide(&request, execution);
            if grant.is_none() {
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
        let outcome = aggregate(&stages, cancelled, cleanup_ok);
        VerificationEvidence {
            outcome,
            stages,
            skipped,
            inputs,
            snapshot_files,
            snapshot_bytes,
            duration_ms: started.elapsed().as_millis() as u64,
            cleanup: Some(cleanup),
            isolation: plan.isolation_capabilities,
            toolchain: toolchain.describe(),
            request_fingerprints,
            receipt_identities,
            notes,
        }
    }
}

fn aggregate(stages: &[StageResult], cancelled: bool, cleanup_ok: bool) -> VerificationOutcome {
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
            Some(summary) if summary.failed == 0 => {}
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
    /// Capabilities the profile defaults to when the model does not ask.
    pub default_capabilities: Vec<VerificationCapability>,
}

impl std::fmt::Debug for VerificationSession {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("VerificationSession")
            .field("enabled", &self.verifier.is_some())
            .field("policy", &self.policy)
            .field("unavailable", &self.unavailable)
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
            default_capabilities: Vec::new(),
        }
    }

    pub fn enabled(verifier: Verifier) -> Self {
        Self {
            verifier: Some(verifier),
            policy: VerificationPolicy::required(),
            unavailable: None,
            default_capabilities: vec![VerificationCapability::Build, VerificationCapability::Test],
        }
    }

    pub fn unavailable(reason: impl Into<String>) -> Self {
        Self {
            verifier: None,
            policy: VerificationPolicy::required(),
            unavailable: Some(reason.into()),
            default_capabilities: Vec::new(),
        }
    }

    pub fn is_enabled(&self) -> bool {
        self.verifier.is_some()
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
            aggregate(std::slice::from_ref(&passed), false, true),
            VerificationOutcome::Passed
        );
        assert_eq!(
            aggregate(&[], false, true),
            VerificationOutcome::NotRequested
        );
        assert_eq!(
            aggregate(
                &[
                    passed.clone(),
                    stage(VerificationCapability::Test, VerificationOutcome::Failed)
                ],
                false,
                true
            ),
            VerificationOutcome::Failed
        );
        // Incomplete cleanup spoils an otherwise passing result.
        assert_eq!(
            aggregate(&[passed], false, false),
            VerificationOutcome::Incomplete
        );
        assert_eq!(
            aggregate(
                &[stage(
                    VerificationCapability::Build,
                    VerificationOutcome::Unsupported
                )],
                false,
                true
            ),
            VerificationOutcome::Unsupported
        );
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
                    },
                    PatchArgs {
                        path: String::from("b.txt"),
                        content: String::from("TWO\n"),
                        expected_sha256: Some(sha256_hex(b"two\n")),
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
