//! Bounded autonomous repair: a separate, fully accounted budget for revising
//! a proposed edit after an actionable compiler or test failure.
//!
//! Protocol-format retries (a malformed decision) are a different budget owned
//! by the agent loop. A repair revision is a *new* proposal with a new
//! identity; the failed candidate's verification evidence is never reused for
//! it. Nothing here writes to the checkout - revisions are only ever verified
//! in disposable snapshots until a final, owner-approved application.

use crate::sha256::sha256_hex;
use crate::tools::edit::EditProposal;
use crate::verification::{
    LaunchBudget, VerificationCapability, VerificationFailureKind, VerificationOutcome,
    VerificationReport,
};
use std::collections::HashSet;
use std::time::{Duration, Instant};

/// Defaults chosen so a repair cycle is useful but cannot run away.
pub const DEFAULT_MAX_REVISIONS: usize = 2;

/// Every bound of the repair budget. Counts are cumulative across turns and
/// retries for the whole run, not per attempt.
///
/// These bounds cover *repair work only*: what happens after an actionable
/// failure engaged a repair cycle - the revision requests, the tool calls,
/// prepared edit patches, diagnostics sent back and the verification program
/// launches of the revision (including a changed-subset re-verification).
/// The original candidate's tool calls and verification are ordinary run work,
/// bounded by [`crate::agent::AgentLimits`], and are never charged here.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RepairLimits {
    /// Revised proposals per original task. Zero disables repair entirely.
    pub max_revisions: usize,
    /// Cumulative wall time spent in repair cycles.
    pub max_wall_time: Option<Duration>,
    /// Provider requests made while repairing (including retries).
    pub max_model_requests: usize,
    /// Provider-reported tokens while repairing, when the provider reports
    /// them. `None` means the bound is not applied (never an invented count).
    pub max_tokens: Option<u64>,
    /// Diagnostic bytes sent back to the provider across repair turns.
    pub max_diagnostic_bytes: u64,
    /// Tool executions made while repairing.
    pub max_tool_calls: usize,
    /// Verification program launches made while repairing.
    pub max_process_launches: usize,
    /// Edit patches prepared while repairing.
    pub max_edits: usize,
}

impl RepairLimits {
    pub fn defaults() -> Self {
        Self {
            max_revisions: DEFAULT_MAX_REVISIONS,
            max_wall_time: Some(Duration::from_secs(300)),
            max_model_requests: 4,
            max_tokens: None,
            max_diagnostic_bytes: 32 * 1024,
            max_tool_calls: 4,
            max_process_launches: 16,
            max_edits: 8,
        }
    }

    /// No repair at all.
    pub fn disabled() -> Self {
        Self {
            max_revisions: 0,
            ..Self::defaults()
        }
    }

    pub fn is_enabled(&self) -> bool {
        self.max_revisions > 0
    }
}

impl Default for RepairLimits {
    fn default() -> Self {
        Self::defaults()
    }
}

/// Why a repair cycle ended.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum RepairStop {
    /// Repair is disabled by policy (`max_revisions == 0`).
    Disabled,
    RevisionsExhausted,
    WallTime,
    ModelRequests,
    Tokens,
    DiagnosticBytes,
    ToolCalls,
    ProcessLaunches,
    Edits,
    /// The model proposed exactly the same candidate again.
    IdenticalProposal,
    /// The same failure came back with no progress.
    RepeatedFailure,
    /// A proposal from an earlier attempt reappeared.
    Cycle,
    /// The outcome is not something a model may repair (refusal, unavailable
    /// tooling, unsupported isolation, incomplete evidence, timeout, stale
    /// state, ...).
    NonActionable(String),
    Cancelled,
}

impl RepairStop {
    pub fn label(&self) -> String {
        match self {
            RepairStop::Disabled => String::from("code repair is disabled"),
            RepairStop::RevisionsExhausted => {
                String::from("repair budget: revised proposals exhausted")
            }
            RepairStop::WallTime => String::from("repair budget: wall time exhausted"),
            RepairStop::ModelRequests => String::from("repair budget: model requests exhausted"),
            RepairStop::Tokens => String::from("repair budget: token budget exhausted"),
            RepairStop::DiagnosticBytes => {
                String::from("repair budget: diagnostic byte budget exhausted")
            }
            RepairStop::ToolCalls => String::from("repair budget: tool call budget exhausted"),
            RepairStop::ProcessLaunches => {
                String::from("repair budget: verification program budget exhausted")
            }
            RepairStop::Edits => String::from("repair budget: edit budget exhausted"),
            RepairStop::IdenticalProposal => {
                String::from("the revision is identical to the failed proposal")
            }
            RepairStop::RepeatedFailure => {
                String::from("the same failure repeated without progress")
            }
            RepairStop::Cycle => String::from("the revision repeated an earlier proposal"),
            RepairStop::NonActionable(reason) => {
                format!("verification outcome is not repairable: {reason}")
            }
            RepairStop::Cancelled => String::from("cancelled"),
        }
    }

    /// Whether this stop is a budget exhaustion (as opposed to no progress).
    pub fn is_budget(&self) -> bool {
        matches!(
            self,
            RepairStop::RevisionsExhausted
                | RepairStop::WallTime
                | RepairStop::ModelRequests
                | RepairStop::Tokens
                | RepairStop::DiagnosticBytes
                | RepairStop::ToolCalls
                | RepairStop::ProcessLaunches
                | RepairStop::Edits
        )
    }
}

/// One repair turn's consumption. Every field is charged to the cumulative
/// budget; nothing is estimated.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct RepairCost {
    pub model_requests: usize,
    pub tokens: Option<u64>,
    pub diagnostic_bytes: u64,
    pub tool_calls: usize,
    pub process_launches: usize,
    pub edits: usize,
}

impl RepairCost {
    fn add(&mut self, other: RepairCost) {
        self.model_requests += other.model_requests;
        if let Some(tokens) = other.tokens {
            self.tokens = Some(self.tokens.unwrap_or(0) + tokens);
        }
        self.diagnostic_bytes += other.diagnostic_bytes;
        self.tool_calls += other.tool_calls;
        self.process_launches += other.process_launches;
        self.edits += other.edits;
    }
}

/// One failed, verified candidate in the attempt history. Content-free except
/// for the bounded diagnostic digest and stage labels.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RepairAttempt {
    pub revision: usize,
    pub proposal_id: String,
    pub outcome: VerificationOutcome,
    pub failure: Option<VerificationFailureKind>,
    pub diagnostic_digest: String,
    pub diagnostic_bytes: u64,
    pub stages: Vec<String>,
}

impl RepairAttempt {
    /// One line for the final review and the TUI.
    pub fn summary_line(&self) -> String {
        let mut line = format!(
            "attempt {} · {} · {}",
            self.revision,
            self.proposal_id,
            self.outcome.label()
        );
        if let Some(failure) = self.failure {
            line.push_str(&format!(" ({})", failure.label()));
        }
        if !self.stages.is_empty() {
            line.push_str(&format!(" · {}", self.stages.join(", ")));
        }
        line
    }
}

/// The coordinator's answer after an actionable failure.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum RepairDecision {
    /// Ask the model for the numbered revision.
    Repair {
        revision: usize,
        max_revisions: usize,
    },
    /// Do not ask for another revision.
    Stop(RepairStop),
}

/// The cumulative repair state of one agent run.
#[derive(Debug)]
pub struct RepairCoordinator {
    limits: RepairLimits,
    started: Option<Instant>,
    spent: RepairCost,
    attempts: Vec<RepairAttempt>,
    seen_proposals: HashSet<String>,
    last_proposal: Option<String>,
    last_failure_digest: Option<String>,
    /// The first bound that stopped the cycle during a reservation.
    stopped: Option<RepairStop>,
}

impl RepairCoordinator {
    pub fn new(limits: RepairLimits) -> Self {
        Self {
            limits,
            started: None,
            spent: RepairCost::default(),
            attempts: Vec::new(),
            seen_proposals: HashSet::new(),
            last_proposal: None,
            last_failure_digest: None,
            stopped: None,
        }
    }

    pub fn limits(&self) -> &RepairLimits {
        &self.limits
    }

    pub fn attempts(&self) -> &[RepairAttempt] {
        &self.attempts
    }

    /// Whether a repair cycle has started (at least one bound was engaged).
    pub fn is_active(&self) -> bool {
        self.started.is_some()
    }

    pub fn spent(&self) -> RepairCost {
        self.spent
    }

    /// The attempt-history lines shown at the final review.
    pub fn attempt_lines(&self) -> Vec<String> {
        self.attempts
            .iter()
            .map(RepairAttempt::summary_line)
            .collect()
    }

    fn wall_time_exceeded(&self) -> bool {
        match (self.started, self.limits.max_wall_time) {
            (Some(started), Some(budget)) => started.elapsed() >= budget,
            _ => false,
        }
    }

    /// Charge one repair turn's cost. Returns the first exhausted bound.
    pub fn charge(&mut self, cost: RepairCost) -> Result<(), RepairStop> {
        if !self.limits.is_enabled() {
            return Err(RepairStop::Disabled);
        }
        if self.started.is_none() {
            self.started = Some(Instant::now());
        }
        self.spent.add(cost);
        if self.wall_time_exceeded() {
            return Err(RepairStop::WallTime);
        }
        if self.spent.model_requests > self.limits.max_model_requests {
            return Err(RepairStop::ModelRequests);
        }
        if let (Some(spent), Some(max)) = (self.spent.tokens, self.limits.max_tokens) {
            if spent > max {
                return Err(RepairStop::Tokens);
            }
        }
        if self.spent.diagnostic_bytes > self.limits.max_diagnostic_bytes {
            return Err(RepairStop::DiagnosticBytes);
        }
        if self.spent.tool_calls > self.limits.max_tool_calls {
            return Err(RepairStop::ToolCalls);
        }
        if self.spent.process_launches > self.limits.max_process_launches {
            return Err(RepairStop::ProcessLaunches);
        }
        if self.spent.edits > self.limits.max_edits {
            return Err(RepairStop::Edits);
        }
        Ok(())
    }

    /// Charge an operation only when a repair cycle is active, so ordinary run
    /// work is never counted against the repair budget.
    fn charge_if_active(&mut self, cost: RepairCost) -> Result<(), RepairStop> {
        if !self.is_active() {
            return Ok(());
        }
        self.charge(cost)
    }

    /// One tool execution inside the repair cycle (charged before it runs).
    pub fn charge_tool_call(&mut self) -> Result<(), RepairStop> {
        self.charge_if_active(RepairCost {
            tool_calls: 1,
            ..RepairCost::default()
        })
    }

    /// The edit patches a revision prepared (charged before they are reviewed).
    pub fn charge_edits(&mut self, patches: usize) -> Result<(), RepairStop> {
        self.charge_if_active(RepairCost {
            edits: patches,
            ..RepairCost::default()
        })
    }

    /// The structured diagnostics sent back with the repair note (charged
    /// before the note enters the observation).
    pub fn charge_diagnostic_bytes(&mut self, bytes: u64) -> Result<(), RepairStop> {
        self.charge_if_active(RepairCost {
            diagnostic_bytes: bytes,
            ..RepairCost::default()
        })
    }

    /// The first bound that stopped the cycle during a launch reservation.
    pub fn take_stop(&mut self) -> Option<RepairStop> {
        self.stopped.take()
    }

    /// The repair cycle ended (the revised candidate was applied): later work
    /// belongs to the task, not to the repair budget.
    pub fn end_cycle(&mut self) {
        self.started = None;
    }

    /// Whether a failed verification is something the model may repair: only
    /// an actual compiler or test failure. A refusal, an unavailable
    /// toolchain, unsupported isolation, incomplete evidence, a timeout or a
    /// cancellation is never turned into another request.
    pub fn actionable(report: &VerificationReport) -> bool {
        report.outcome == VerificationOutcome::Failed
            && matches!(
                report.failure,
                Some(VerificationFailureKind::Compilation) | Some(VerificationFailureKind::Test)
            )
    }

    /// Whether a revised proposal repeats something already tried, checked
    /// before any review or verification of it.
    pub fn precheck(&self, proposal: &EditProposal) -> Option<RepairStop> {
        if !self.limits.is_enabled() {
            return None;
        }
        let binding = proposal.content_binding();
        if self.last_proposal.as_deref() == Some(binding.as_str()) {
            return Some(RepairStop::IdenticalProposal);
        }
        if self.seen_proposals.contains(&binding) {
            return Some(RepairStop::Cycle);
        }
        None
    }

    /// Decide after a verification result. On `Repair`, the attempt is
    /// recorded with a new identity and the failed candidate's evidence is
    /// superseded.
    pub fn after_verification(
        &mut self,
        proposal: &EditProposal,
        report: &VerificationReport,
        diagnostics: &str,
    ) -> RepairDecision {
        if !self.limits.is_enabled() {
            return RepairDecision::Stop(RepairStop::Disabled);
        }
        if !Self::actionable(report) {
            let reason = match report.failure {
                Some(failure) => failure.label().to_string(),
                None => report.outcome.label().to_string(),
            };
            return RepairDecision::Stop(RepairStop::NonActionable(reason));
        }
        if self.started.is_none() {
            self.started = Some(Instant::now());
        }
        if self.wall_time_exceeded() {
            return RepairDecision::Stop(RepairStop::WallTime);
        }
        if self.attempts.len() >= self.limits.max_revisions {
            return RepairDecision::Stop(RepairStop::RevisionsExhausted);
        }
        let binding = proposal.content_binding();
        if self.last_proposal.as_deref() == Some(binding.as_str()) {
            return RepairDecision::Stop(RepairStop::IdenticalProposal);
        }
        if self.seen_proposals.contains(&binding) {
            return RepairDecision::Stop(RepairStop::Cycle);
        }
        let digest = sha256_hex(diagnostics.as_bytes());
        if self.last_failure_digest.as_deref() == Some(digest.as_str()) {
            return RepairDecision::Stop(RepairStop::RepeatedFailure);
        }
        let revision = self.attempts.len() + 1;
        self.attempts.push(RepairAttempt {
            revision,
            proposal_id: proposal.proposal_id.clone(),
            outcome: report.outcome,
            failure: report.failure,
            diagnostic_digest: digest.clone(),
            diagnostic_bytes: diagnostics.len() as u64,
            stages: report
                .evidence
                .as_ref()
                .map(|evidence| {
                    evidence
                        .stages
                        .iter()
                        .map(|stage| {
                            format!("{}: {}", stage.capability.name(), stage.outcome.label())
                        })
                        .collect()
                })
                .unwrap_or_default(),
        });
        self.seen_proposals.insert(binding.clone());
        self.last_proposal = Some(binding);
        self.last_failure_digest = Some(digest);
        RepairDecision::Repair {
            revision,
            max_revisions: self.limits.max_revisions,
        }
    }
}

impl LaunchBudget for RepairCoordinator {
    fn reserve(&mut self, _capability: VerificationCapability) -> Result<(), String> {
        match self.charge_if_active(RepairCost {
            process_launches: 1,
            ..RepairCost::default()
        }) {
            Ok(()) => Ok(()),
            Err(stop) => {
                let label = stop.label();
                self.stopped.get_or_insert(stop);
                Err(label)
            }
        }
    }

    fn release(&mut self, _capability: VerificationCapability) {
        if self.is_active() {
            self.spent.process_launches = self.spent.process_launches.saturating_sub(1);
        }
    }
}

/// What a revision may not do. The final review stays mandatory regardless;
/// this only keeps a repair from silently widening its own authority.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RevisionGuard {
    /// A hard refusal: the revision is not reviewed or verified.
    pub refusal: Option<String>,
    /// Points the owner must see at the final review.
    pub warnings: Vec<String>,
}

impl RevisionGuard {
    pub fn is_allowed(&self) -> bool {
        self.refusal.is_none()
    }
}

/// Check a revision against the proposal it is meant to repair.
///
/// A repair may not touch files outside the original proposal, may not introduce
/// dependency changes, and may not reduce test evidence. The last one is a
/// warning rather than a refusal because a legitimate requested test change
/// must still be possible - but it is always shown to the owner before the
/// final application.
pub fn check_revision(baseline: &EditProposal, revision: &EditProposal) -> RevisionGuard {
    let baseline_paths: HashSet<&str> = baseline
        .patches
        .iter()
        .map(|patch| patch.path.as_str())
        .collect();
    for patch in &revision.patches {
        if !baseline_paths.contains(patch.path.as_str()) {
            return RevisionGuard {
                refusal: Some(format!(
                    "{} is outside the original proposal; a repair may not widen its scope",
                    patch.path
                )),
                warnings: Vec::new(),
            };
        }
    }
    let mut warnings = Vec::new();
    for patch in &revision.patches {
        if matches!(patch.path.as_str(), "Cargo.toml" | "Cargo.lock")
            && !baseline.patches.iter().any(|base| base.path == patch.path)
        {
            return RevisionGuard {
                refusal: Some(format!(
                    "{} may not be changed by a repair; dependencies are never installed to obtain a pass",
                    patch.path
                )),
                warnings: Vec::new(),
            };
        }
    }
    for patch in &revision.patches {
        let base = baseline
            .patches
            .iter()
            .position(|candidate| candidate.path == patch.path)
            .and_then(|index| baseline.proposed_bytes(index));
        let Some(base) = base else {
            continue;
        };
        let Some(revised) = revision.proposed_bytes(
            revision
                .patches
                .iter()
                .position(|candidate| candidate.path == patch.path)
                .unwrap_or(usize::MAX),
        ) else {
            continue;
        };
        let before = test_markers(base);
        let after = test_markers(revised);
        if after < before {
            warnings.push(format!(
                "{}: test evidence reduced ({} → {} markers); review the final diff carefully",
                patch.path, before, after
            ));
        }
    }
    RevisionGuard {
        refusal: None,
        warnings,
    }
}

/// A conservative count of test-evidence markers in proposed bytes.
fn test_markers(bytes: &[u8]) -> usize {
    let text = String::from_utf8_lossy(bytes);
    [
        "#[test]",
        "#[cfg(test)]",
        "#[tokio::test]",
        "#[rstest]",
        "assert!",
        "assert_eq!",
        "assert_ne!",
        "assert_matches!",
        "should_panic",
        "unwrap_err",
        "expect_err",
    ]
    .iter()
    .map(|marker| text.matches(marker).count())
    .sum()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::tools::edit::{prepare, EditArgs, EditLimits, PatchArgs};
    use crate::tools::{AuthorizedScope, Cancellation};
    use crate::verification::{VerificationEvidence, VerificationInputs, VerificationPolicy};

    fn scope_and_dir(tag: &str) -> (std::path::PathBuf, AuthorizedScope) {
        let nanos = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|duration| duration.as_nanos())
            .unwrap_or(0);
        let dir = std::env::temp_dir().join(format!(
            "recall-repair-{tag}-{}-{nanos}",
            std::process::id()
        ));
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("lib.rs"), "pub fn value() -> u8 { 1 }\n").unwrap();
        let workspace = crate::project::ProjectWorkspace::discover(&dir).unwrap();
        let authorized = workspace
            .authorize(crate::project::ProjectAccess::Trusted)
            .unwrap();
        (dir, AuthorizedScope::open(&authorized).unwrap())
    }

    fn proposal(scope: &AuthorizedScope, content: &str) -> EditProposal {
        let expected = std::fs::read(scope.root().join("lib.rs"))
            .ok()
            .map(|bytes| crate::sha256::sha256_hex(&bytes));
        prepare(
            scope,
            &EditArgs {
                patches: vec![PatchArgs {
                    path: String::from("lib.rs"),
                    content: content.to_string(),
                    expected_sha256: expected,
                    expected_observation: None,
                }],
            },
            &EditLimits::defaults(),
            &Cancellation::new(),
        )
        .unwrap()
    }

    fn failed_report(diagnostics: &str) -> VerificationReport {
        let inputs = VerificationInputs {
            workspace_id: String::from("w"),
            proposal_id: String::from("p"),
            patch_binding: String::from("b"),
            snapshot_digest: String::from("s"),
            toolchain_digest: String::from("t"),
            plan_digest: String::from("l"),
        };
        let evidence = VerificationEvidence {
            outcome: VerificationOutcome::Failed,
            stages: Vec::new(),
            skipped: Vec::new(),
            inputs,
            capabilities: vec![crate::verification::VerificationCapability::Build],
            policy: VerificationPolicy::required(),
            isolation_mode: crate::verification::IsolationMode::TrustedHost,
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
            notes: vec![diagnostics.to_string()],
        };
        let mut report = VerificationReport::from_evidence(evidence);
        report.failure = Some(VerificationFailureKind::Compilation);
        report
    }

    fn failed_report_with_kind(
        outcome: VerificationOutcome,
        failure: Option<VerificationFailureKind>,
    ) -> VerificationReport {
        let mut report = failed_report("diag");
        report.outcome = outcome;
        report.failure = failure;
        report
    }

    #[test]
    fn zero_revisions_disables_repair() {
        let (dir, scope) = scope_and_dir("disabled");
        let proposal = proposal(&scope, "pub fn value() -> u8 { 2 }\n");
        let mut repair = RepairCoordinator::new(RepairLimits::disabled());
        assert_eq!(
            repair.after_verification(&proposal, &failed_report("e"), "e"),
            RepairDecision::Stop(RepairStop::Disabled)
        );
        std::fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn only_compiler_and_test_failures_are_actionable() {
        let (dir, scope) = scope_and_dir("actionable");
        let proposal = proposal(&scope, "pub fn value() -> u8 { 2 }\n");
        let mut repair = RepairCoordinator::new(RepairLimits::defaults());
        for (outcome, failure) in [
            (
                VerificationOutcome::PermissionDenied,
                Some(VerificationFailureKind::PermissionDenied),
            ),
            (
                VerificationOutcome::Unsupported,
                Some(VerificationFailureKind::Infrastructure),
            ),
            (
                VerificationOutcome::ToolchainUnavailable,
                Some(VerificationFailureKind::MissingToolchain),
            ),
            (
                VerificationOutcome::Incomplete,
                Some(VerificationFailureKind::Incomplete),
            ),
            (
                VerificationOutcome::TimedOut,
                Some(VerificationFailureKind::TimedOut),
            ),
            (
                VerificationOutcome::Cancelled,
                Some(VerificationFailureKind::Cancelled),
            ),
        ] {
            let decision = repair.after_verification(
                &proposal,
                &failed_report_with_kind(outcome, failure),
                "e",
            );
            assert!(
                matches!(decision, RepairDecision::Stop(RepairStop::NonActionable(_))),
                "{outcome:?}: {decision:?}"
            );
        }
        assert!(RepairCoordinator::actionable(&failed_report_with_kind(
            VerificationOutcome::Failed,
            Some(VerificationFailureKind::Compilation)
        )));
        assert!(RepairCoordinator::actionable(&failed_report_with_kind(
            VerificationOutcome::Failed,
            Some(VerificationFailureKind::Test)
        )));
        std::fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn revisions_are_bounded_and_repeats_stop() {
        let (dir, scope) = scope_and_dir("bounded");
        let first = proposal(&scope, "pub fn value() -> u8 { 2 }\n");
        let second = proposal(&scope, "pub fn value() -> u8 { 3 }\n");
        let mut repair = RepairCoordinator::new(RepairLimits {
            max_revisions: 2,
            ..RepairLimits::defaults()
        });
        assert_eq!(
            repair.after_verification(&first, &failed_report("one"), "one"),
            RepairDecision::Repair {
                revision: 1,
                max_revisions: 2
            }
        );
        // Identical proposal again: no progress.
        assert_eq!(
            repair.after_verification(&first, &failed_report("two"), "two"),
            RepairDecision::Stop(RepairStop::IdenticalProposal)
        );
        assert_eq!(
            repair.after_verification(&second, &failed_report("three"), "three"),
            RepairDecision::Repair {
                revision: 2,
                max_revisions: 2
            }
        );
        let third = proposal(&scope, "pub fn value() -> u8 { 4 }\n");
        assert_eq!(
            repair.after_verification(&third, &failed_report("four"), "four"),
            RepairDecision::Stop(RepairStop::RevisionsExhausted)
        );
        assert_eq!(repair.attempts().len(), 2);
        std::fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn the_same_failure_without_progress_stops_repair() {
        let (dir, scope) = scope_and_dir("repeat");
        let first = proposal(&scope, "pub fn value() -> u8 { 2 }\n");
        let second = proposal(&scope, "pub fn value() -> u8 { 3 }\n");
        let mut repair = RepairCoordinator::new(RepairLimits::defaults());
        assert!(matches!(
            repair.after_verification(&first, &failed_report("same"), "same"),
            RepairDecision::Repair { .. }
        ));
        assert_eq!(
            repair.after_verification(&second, &failed_report("same"), "same"),
            RepairDecision::Stop(RepairStop::RepeatedFailure)
        );
        std::fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn every_bound_is_enforced_and_accumulates() {
        for (cost, limit, expected) in [
            (
                RepairCost {
                    model_requests: 2,
                    ..RepairCost::default()
                },
                RepairLimits {
                    max_model_requests: 1,
                    ..RepairLimits::defaults()
                },
                RepairStop::ModelRequests,
            ),
            (
                RepairCost {
                    diagnostic_bytes: 11,
                    ..RepairCost::default()
                },
                RepairLimits {
                    max_diagnostic_bytes: 10,
                    ..RepairLimits::defaults()
                },
                RepairStop::DiagnosticBytes,
            ),
            (
                RepairCost {
                    tool_calls: 2,
                    ..RepairCost::default()
                },
                RepairLimits {
                    max_tool_calls: 1,
                    ..RepairLimits::defaults()
                },
                RepairStop::ToolCalls,
            ),
            (
                RepairCost {
                    process_launches: 2,
                    ..RepairCost::default()
                },
                RepairLimits {
                    max_process_launches: 1,
                    ..RepairLimits::defaults()
                },
                RepairStop::ProcessLaunches,
            ),
            (
                RepairCost {
                    edits: 2,
                    ..RepairCost::default()
                },
                RepairLimits {
                    max_edits: 1,
                    ..RepairLimits::defaults()
                },
                RepairStop::Edits,
            ),
            (
                RepairCost {
                    tokens: Some(11),
                    ..RepairCost::default()
                },
                RepairLimits {
                    max_tokens: Some(10),
                    ..RepairLimits::defaults()
                },
                RepairStop::Tokens,
            ),
            (
                RepairCost {
                    model_requests: 1,
                    ..RepairCost::default()
                },
                RepairLimits {
                    max_wall_time: Some(Duration::ZERO),
                    ..RepairLimits::defaults()
                },
                RepairStop::WallTime,
            ),
        ] {
            let mut repair = RepairCoordinator::new(limit);
            assert_eq!(repair.charge(cost), Err(expected));
        }
        // Two small charges exhaust a bound the same way one large one does.
        let mut repair = RepairCoordinator::new(RepairLimits {
            max_model_requests: 2,
            ..RepairLimits::defaults()
        });
        assert!(repair
            .charge(RepairCost {
                model_requests: 1,
                ..RepairCost::default()
            })
            .is_ok());
        assert!(repair
            .charge(RepairCost {
                model_requests: 1,
                ..RepairCost::default()
            })
            .is_ok());
        assert_eq!(
            repair.charge(RepairCost {
                model_requests: 1,
                ..RepairCost::default()
            }),
            Err(RepairStop::ModelRequests)
        );
    }

    fn engaged_repair(limits: RepairLimits) -> RepairCoordinator {
        let mut repair = RepairCoordinator::new(limits);
        let (dir, scope) = scope_and_dir("engaged");
        let proposal = proposal(&scope, "pub fn value() -> u8 { 2 }\n");
        assert!(matches!(
            repair.after_verification(&proposal, &failed_report("e"), "e"),
            RepairDecision::Repair { .. }
        ));
        std::fs::remove_dir_all(&dir).ok();
        repair
    }

    #[test]
    fn repair_only_charges_apply_after_the_cycle_starts() {
        let mut repair = RepairCoordinator::new(RepairLimits::defaults());
        assert!(repair.charge_tool_call().is_ok());
        assert!(repair.charge_edits(3).is_ok());
        assert!(repair.charge_diagnostic_bytes(100).is_ok());
        assert_eq!(
            repair.spent(),
            RepairCost::default(),
            "nothing before repair"
        );
        let mut repair = engaged_repair(RepairLimits::defaults());
        assert!(repair.charge_tool_call().is_ok());
        assert_eq!(repair.spent().tool_calls, 1);
    }

    #[test]
    fn each_repair_charge_stops_at_its_own_bound() {
        let mut tool = engaged_repair(RepairLimits {
            max_tool_calls: 1,
            ..RepairLimits::defaults()
        });
        assert!(tool.charge_tool_call().is_ok());
        assert_eq!(tool.charge_tool_call(), Err(RepairStop::ToolCalls));

        let mut edits = engaged_repair(RepairLimits {
            max_edits: 1,
            ..RepairLimits::defaults()
        });
        assert!(edits.charge_edits(1).is_ok());
        assert_eq!(edits.charge_edits(1), Err(RepairStop::Edits));

        let mut diagnostics = engaged_repair(RepairLimits {
            max_diagnostic_bytes: 4,
            ..RepairLimits::defaults()
        });
        assert!(diagnostics.charge_diagnostic_bytes(4).is_ok());
        assert_eq!(
            diagnostics.charge_diagnostic_bytes(1),
            Err(RepairStop::DiagnosticBytes)
        );
    }

    #[test]
    fn a_reserved_launch_is_kept_on_dispatch_and_released_otherwise() {
        let mut repair = engaged_repair(RepairLimits {
            max_process_launches: 1,
            ..RepairLimits::defaults()
        });
        assert!(repair.reserve(VerificationCapability::Build).is_ok());
        assert_eq!(
            repair.reserve(VerificationCapability::Test),
            Err(String::from(
                "repair budget: verification program budget exhausted"
            ))
        );
        assert_eq!(
            repair.take_stop(),
            Some(RepairStop::ProcessLaunches),
            "the stop reason is preserved for the caller"
        );
        assert_eq!(repair.take_stop(), None);
        repair.release(VerificationCapability::Test);
        assert_eq!(
            repair.spent().process_launches,
            1,
            "the release returned it"
        );
        // Ending the cycle stops further charging; history is preserved.
        repair.end_cycle();
        assert!(repair.charge_tool_call().is_ok());
        assert_eq!(repair.attempts().len(), 1);
    }
    #[test]
    fn a_revision_may_not_widen_scope_add_dependencies_or_weaken_tests() {
        let (dir, scope) = scope_and_dir("guard");
        let baseline = proposal(
            &scope,
            "pub fn value() -> u8 { 1 }\n#[cfg(test)]\nmod tests { #[test] fn t() { assert_eq!(1, 1); } }\n",
        );
        let same = proposal(
            &scope,
            "pub fn value() -> u8 { 2 }\n#[cfg(test)]\nmod tests { #[test] fn t() { assert_eq!(1, 1); } }\n",
        );
        assert!(check_revision(&baseline, &same).is_allowed());
        let weakened = proposal(&scope, "pub fn value() -> u8 { 2 }\n");
        let guard = check_revision(&baseline, &weakened);
        assert!(guard.is_allowed());
        assert!(!guard.warnings.is_empty(), "{guard:?}");
        std::fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn attempt_lines_are_content_free() {
        let (dir, scope) = scope_and_dir("lines");
        let proposal = proposal(&scope, "pub fn value() -> u8 { 2 }\n");
        let mut repair = RepairCoordinator::new(RepairLimits::defaults());
        let _ = repair.after_verification(&proposal, &failed_report("boom"), "boom");
        let lines = repair.attempt_lines();
        assert_eq!(lines.len(), 1);
        assert!(lines[0].contains("attempt 1"), "{lines:?}");
        assert!(!lines[0].contains("boom"), "{lines:?}");
        std::fs::remove_dir_all(&dir).ok();
    }
}
