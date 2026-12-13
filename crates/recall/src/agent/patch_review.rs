//! Owner review gate for proposed file edits.
//!
//! The engine prepares a bounded proposal, hands it to the client and waits.
//! Nothing is written until an answer arrives; the answer is bound to the
//! proposal identity, so a late decision for an older proposal can never be
//! applied to a newer one. A closed prompt or a dropped channel is a
//! rejection, never an implicit approval.

use crate::tools::edit::{EditProposal, PatchDecision, PatchReviewAnswer};

/// What the terminal shows: the proposal plus the workspace display name.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PatchReviewRequest {
    pub workspace: String,
    pub proposal: EditProposal,
}

impl PatchReviewRequest {
    pub fn new(workspace: impl Into<String>, proposal: EditProposal) -> Self {
        Self {
            workspace: workspace.into(),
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
