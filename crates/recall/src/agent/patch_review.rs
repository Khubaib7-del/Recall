//! Owner review gate for proposed file edits.
//!
//! The engine prepares a bounded proposal, hands it to the client and waits.
//! Nothing is written until an answer arrives; the answer is bound to the
//! proposal identity, so a late decision for an older proposal can never be
//! applied to a newer one. A closed prompt or a dropped channel is a
//! rejection, never an implicit approval.

use crate::sha256::sha256_hex;
use crate::tools::edit::{EditProposal, PatchDecision, PatchReviewAnswer};
use crate::verification::{VerificationFailureKind, VerificationOutcome};

/// Which decision this review is: the first selection of a candidate, or the
/// final write approval after verification.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ReviewStage {
    /// Which patches of a fresh proposal should be verified at all.
    Candidate,
    /// Whether the exact verified bytes may be written.
    Final,
}

impl ReviewStage {
    pub fn label(self) -> &'static str {
        match self {
            ReviewStage::Candidate => "select for verification",
            ReviewStage::Final => "final write approval",
        }
    }
}

/// What the final approval is bound to: the actual stages, results,
/// diagnostics and attempt history, never an optimistic label.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FinalReviewContext {
    pub outcome: VerificationOutcome,
    pub failure: Option<VerificationFailureKind>,
    /// True only when the full evidence is verified.
    pub verified: bool,
    /// True when the owner is being asked to apply an explicitly unverified
    /// change (the policy allows it only after an owner skip).
    pub unverified: bool,
    /// Digest of the evidence inputs (workspace, proposal, patches, snapshot,
    /// toolchain, plan).
    pub evidence_digest: String,
    /// The subset that produced the evidence.
    pub verified_selection: Vec<usize>,
    /// One line per stage with its measured result.
    pub stage_lines: Vec<String>,
    /// Bounded, sanitized diagnostics.
    pub diagnostic_lines: Vec<String>,
    /// The repair attempt history (content-free summaries).
    pub attempt_lines: Vec<String>,
    /// Policy observations the owner must see before deciding.
    pub warnings: Vec<String>,
}

impl FinalReviewContext {
    /// The part of the binding that covers the evidence.
    pub fn binding_text(&self) -> String {
        format!(
            "outcome={} failure={} verified={} unverified={} evidence={} selection={:?} warnings={}",
            self.outcome.label(),
            self.failure.map(|failure| failure.label()).unwrap_or("-"),
            self.verified,
            self.unverified,
            self.evidence_digest,
            self.verified_selection,
            sha256_hex(self.warnings.join("\n").as_bytes())
        )
    }

    /// Header the terminal shows.
    pub fn title(&self) -> String {
        if self.verified {
            String::from("Final review · VERIFIED")
        } else if self.unverified {
            String::from("Final review · UNVERIFIED (explicitly permitted)")
        } else {
            String::from("Final review")
        }
    }
}

/// One final approval request: the exact proposal, the exact evidence and the
/// history that led here.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FinalReviewRequest {
    pub workspace: String,
    pub proposal: EditProposal,
    pub context: FinalReviewContext,
}

impl FinalReviewRequest {
    pub fn proposal_id(&self) -> &str {
        &self.proposal.proposal_id
    }

    /// Identity of everything the owner is approving: the proposal's bytes,
    /// the selected subset and the verification evidence.
    pub fn binding(&self) -> String {
        let mut text = self.proposal.binding();
        text.push('\n');
        text.push_str(&self.context.binding_text());
        sha256_hex(text.as_bytes())
    }
}

/// The owner's final answer. It is accepted only when it names the same
/// proposal and the same binding it was shown.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FinalReviewAnswer {
    pub proposal_id: String,
    pub binding: String,
    pub decisions: Vec<PatchDecision>,
}

impl FinalReviewAnswer {
    /// All-reject answer for a closed prompt or a cancellation.
    pub fn reject_all(proposal_id: impl Into<String>, count: usize) -> Self {
        Self {
            proposal_id: proposal_id.into(),
            binding: String::new(),
            decisions: vec![PatchDecision::Reject; count],
        }
    }

    /// Indices the owner approved.
    pub fn selected(&self) -> Vec<usize> {
        self.decisions
            .iter()
            .enumerate()
            .filter(|(_, decision)| **decision == PatchDecision::Apply)
            .map(|(index, _)| index)
            .collect()
    }
}

/// A scripted test answer. It is bound to the actual request when asked, so a
/// test proves the same binding check a terminal answer goes through.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ScriptedFinalAnswer {
    pub decisions: Vec<PatchDecision>,
    /// When false, the answer carries a deliberately wrong binding.
    pub bind: bool,
}

impl ScriptedFinalAnswer {
    pub fn decisions(decisions: Vec<PatchDecision>) -> Self {
        Self {
            decisions,
            bind: true,
        }
    }

    /// An answer that claims a different binding: the engine must refuse it.
    pub fn unbound(decisions: Vec<PatchDecision>) -> Self {
        Self {
            decisions,
            bind: false,
        }
    }
}

/// Where the final write decisions come from. A closed or dropped prompt is a
/// rejection, never an approval.
pub enum FinalGate {
    Scripted(std::collections::VecDeque<ScriptedFinalAnswer>),
    Channel(tokio::sync::oneshot::Receiver<FinalReviewAnswer>),
}

impl std::fmt::Debug for FinalGate {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            FinalGate::Scripted(queue) => f.debug_tuple("Scripted").field(queue).finish(),
            FinalGate::Channel(_) => f.write_str("Channel(..)"),
        }
    }
}

impl FinalGate {
    /// Ask for the final decision. Never blocks forever by itself: the caller
    /// races it against cancellation and the deadline.
    pub async fn ask(&mut self, request: &FinalReviewRequest) -> FinalReviewAnswer {
        match self {
            FinalGate::Scripted(queue) => match queue.pop_front() {
                Some(scripted) => FinalReviewAnswer {
                    proposal_id: request.proposal.proposal_id.clone(),
                    binding: if scripted.bind {
                        request.binding()
                    } else {
                        String::from("not-the-reviewed-binding")
                    },
                    decisions: scripted.decisions,
                },
                None => FinalReviewAnswer::reject_all(
                    request.proposal.proposal_id.clone(),
                    request.proposal.patch_count(),
                ),
            },
            FinalGate::Channel(receiver) => {
                match std::mem::replace(receiver, {
                    let (_, empty) = tokio::sync::oneshot::channel();
                    empty
                })
                .await
                {
                    Ok(answer) => answer,
                    Err(_) => FinalReviewAnswer::reject_all(
                        request.proposal.proposal_id.clone(),
                        request.proposal.patch_count(),
                    ),
                }
            }
        }
    }
}

/// What the terminal shows: the proposal plus the workspace display name.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PatchReviewRequest {
    pub workspace: String,
    pub stage: ReviewStage,
    pub proposal: EditProposal,
}

impl PatchReviewRequest {
    pub fn new(workspace: impl Into<String>, proposal: EditProposal) -> Self {
        Self {
            workspace: workspace.into(),
            stage: ReviewStage::Candidate,
            proposal,
        }
    }

    pub fn proposal_id(&self) -> &str {
        &self.proposal.proposal_id
    }
}

/// Where review decisions come from: the terminal channel, or a scripted
/// queue in tests. Awaiting is asynchronous so the run stays cancellable.
pub enum PatchGate {
    /// One entry of decisions per proposal; the gate binds them to the
    /// proposal it is answering.
    Scripted(std::collections::VecDeque<Vec<PatchDecision>>),
    Channel(tokio::sync::oneshot::Receiver<PatchReviewAnswer>),
}

impl std::fmt::Debug for PatchGate {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            PatchGate::Scripted(queue) => f.debug_tuple("Scripted").field(queue).finish(),
            PatchGate::Channel(_) => f.write_str("Channel(..)"),
        }
    }
}

impl PatchGate {
    /// Ask for decisions on one proposal. Never blocks forever by itself: the
    /// caller races this against cancellation and the run deadline.
    pub async fn ask(&mut self, proposal: &EditProposal) -> PatchReviewAnswer {
        match self {
            PatchGate::Scripted(queue) => match queue.pop_front() {
                Some(decisions) => PatchReviewAnswer {
                    proposal_id: proposal.proposal_id.clone(),
                    decisions,
                },
                None => {
                    PatchReviewAnswer::reject_all(&proposal.proposal_id, proposal.patch_count())
                }
            },
            PatchGate::Channel(receiver) => {
                // One proposal per channel, like the consent gate.
                match std::mem::replace(receiver, {
                    let (_, empty) = tokio::sync::oneshot::channel();
                    empty
                })
                .await
                {
                    Ok(answer) => answer,
                    Err(_) => {
                        PatchReviewAnswer::reject_all(&proposal.proposal_id, proposal.patch_count())
                    }
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::tools::edit::{apply, prepare, EditArgs, EditLimits, PatchArgs};
    use crate::tools::{AuthorizedScope, Cancellation};

    fn scope_and_dir(tag: &str) -> (std::path::PathBuf, AuthorizedScope) {
        let nanos = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|duration| duration.as_nanos())
            .unwrap_or(0);
        let dir = std::env::temp_dir().join(format!(
            "recall-patch-gate-{tag}-{}-{nanos}",
            std::process::id()
        ));
        std::fs::create_dir_all(&dir).unwrap();
        let workspace = crate::project::ProjectWorkspace::discover(&dir).unwrap();
        let authorized = workspace
            .authorize(crate::project::ProjectAccess::Trusted)
            .unwrap();
        let scope = AuthorizedScope::open(&authorized).unwrap();
        (dir, scope)
    }

    fn proposal(scope: &AuthorizedScope, path: &str) -> EditProposal {
        prepare(
            scope,
            &EditArgs {
                patches: vec![PatchArgs {
                    path: path.to_string(),
                    content: String::from("hello\n"),
                    expected_sha256: None,
                    expected_observation: None,
                }],
            },
            &EditLimits::defaults(),
            &Cancellation::new(),
        )
        .unwrap()
    }

    #[tokio::test]
    async fn a_scripted_gate_answers_in_order_and_defaults_to_reject() {
        let (dir, scope) = scope_and_dir("scripted");
        let proposal = proposal(&scope, "a.txt");
        let mut gate = PatchGate::Scripted(vec![vec![PatchDecision::Apply]].into());
        let answer = gate.ask(&proposal).await;
        assert_eq!(answer.proposal_id, proposal.proposal_id);
        assert_eq!(answer.decisions, vec![PatchDecision::Apply]);
        let fallback = gate.ask(&proposal).await;
        assert_eq!(fallback.decisions, vec![PatchDecision::Reject]);
        std::fs::remove_dir_all(&dir).ok();
    }

    #[tokio::test]
    async fn a_channel_answer_for_another_proposal_is_refused_at_apply() {
        let (dir, scope) = scope_and_dir("mismatch");
        let proposal = proposal(&scope, "a.txt");
        let (sender, receiver) = tokio::sync::oneshot::channel();
        let mut gate = PatchGate::Channel(receiver);
        sender
            .send(PatchReviewAnswer::reject_all("patch-other", 1))
            .unwrap();
        let answer = gate.ask(&proposal).await;
        let report = apply(&scope, &proposal, &answer, &Cancellation::new());
        assert!(!report.is_success());
        assert!(!dir.join("a.txt").exists());
        std::fs::remove_dir_all(&dir).ok();
    }

    #[tokio::test]
    async fn a_dropped_channel_rejects_and_writes_nothing() {
        let (dir, scope) = scope_and_dir("dropped");
        let proposal = proposal(&scope, "a.txt");
        let (sender, receiver) = tokio::sync::oneshot::channel();
        let mut gate = PatchGate::Channel(receiver);
        drop(sender);
        let answer = gate.ask(&proposal).await;
        assert_eq!(
            answer.decisions,
            vec![crate::tools::edit::PatchDecision::Reject]
        );
        let report = apply(&scope, &proposal, &answer, &Cancellation::new());
        assert!(report.is_success());
        assert!(!dir.join("a.txt").exists());
        std::fs::remove_dir_all(&dir).ok();
    }
}
