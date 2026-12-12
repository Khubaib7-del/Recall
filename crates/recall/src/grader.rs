//! Independent grader for proposal records.
//!
//! The grader compares a proposal with the fixture's answer key and the
//! current source digest. It never derives the expected result by running the
//! candidate under test.

use crate::fixture::{CandidateId, Case, CaseId, ExpectedAction};
use std::fmt;

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ProposalAction {
    Reuse { candidate: String },
    Clarify { question: String },
}

impl ProposalAction {
    pub fn describe(&self) -> String {
        match self {
            ProposalAction::Reuse { candidate } => format!("reuse {candidate}"),
            ProposalAction::Clarify { .. } => String::from("clarify"),
        }
    }
}

/// What a model (or a scripted stand-in) returned for one case.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Proposal {
    pub case: CaseId,
    /// Digest of the model packet this proposal was made from.
    pub source_digest: String,
    pub action: ProposalAction,
    pub cited_evidence: Vec<String>,
}

impl Proposal {
    pub fn reuse(case: CaseId, digest: &str, candidate: CandidateId, cited: &[&str]) -> Self {
        Self {
            case,
            source_digest: digest.to_string(),
            action: ProposalAction::Reuse {
                candidate: candidate.label().to_string(),
            },
            cited_evidence: cited.iter().map(|id| id.to_string()).collect(),
        }
    }

    pub fn clarify(case: CaseId, digest: &str, question: &str, cited: &[&str]) -> Self {
        Self {
            case,
            source_digest: digest.to_string(),
            action: ProposalAction::Clarify {
                question: question.to_string(),
            },
            cited_evidence: cited.iter().map(|id| id.to_string()).collect(),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Failure {
    DigestMismatch { expected: String, observed: String },
    WrongAction { expected: String, observed: String },
    UnknownCandidate(String),
    MissingEvidence(Vec<String>),
    UnknownEvidence(Vec<String>),
    EmptyClarification,
    EmptyEvidence,
}

impl fmt::Display for Failure {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Failure::DigestMismatch { expected, observed } => {
                write!(
                    f,
                    "source digest changed (expected {expected}, observed {observed})"
                )
            }
            Failure::WrongAction { expected, observed } => {
                write!(f, "wrong action (expected {expected}, observed {observed})")
            }
            Failure::UnknownCandidate(id) => write!(f, "unknown candidate ID {id}"),
            Failure::MissingEvidence(ids) => {
                write!(f, "missing required evidence {}", ids.join(", "))
            }
            Failure::UnknownEvidence(ids) => {
                write!(f, "cited evidence does not exist {}", ids.join(", "))
            }
            Failure::EmptyClarification => write!(f, "clarification has no question"),
            Failure::EmptyEvidence => write!(f, "no evidence cited"),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Verdict {
    pub case: CaseId,
    pub accepted: bool,
    pub failures: Vec<Failure>,
}

impl Verdict {
    pub fn expected_action_text(action: ExpectedAction) -> String {
        match action {
            ExpectedAction::Reuse(candidate) => format!("reuse {}", candidate.label()),
            ExpectedAction::Clarify => String::from("clarify"),
        }
    }
}

/// Grade one proposal against its case. The case must come from the fixture,
/// so the answer key is available only to the grader.
pub fn grade(case: &Case, proposal: &Proposal) -> Verdict {
    let mut failures = Vec::new();

    if proposal.case != case.id {
        failures.push(Failure::WrongAction {
            expected: format!("proposal for case {}", case.id.label()),
            observed: format!("proposal for case {}", proposal.case.label()),
        });
    }

    let expected_digest = crate::sha256::sha256_hex(case.model_packet().as_bytes());
    if proposal.source_digest != expected_digest {
        failures.push(Failure::DigestMismatch {
            expected: short(&expected_digest),
            observed: short(&proposal.source_digest),
        });
    }

    let observed = match &proposal.action {
        ProposalAction::Reuse { candidate } => {
            if CandidateId::from_label(candidate).is_none() {
                failures.push(Failure::UnknownCandidate(candidate.clone()));
            }
            format!("reuse {candidate}")
        }
        ProposalAction::Clarify { question } => {
            if question.trim().is_empty() {
                failures.push(Failure::EmptyClarification);
            }
            String::from("clarify")
        }
    };

    let expected = Verdict::expected_action_text(case.answer.action);
    if observed != expected {
        failures.push(Failure::WrongAction { expected, observed });
    }

    if proposal.cited_evidence.is_empty() {
        failures.push(Failure::EmptyEvidence);
    }

    let unknown: Vec<String> = proposal
        .cited_evidence
        .iter()
        .filter(|id| case.source(id).is_none())
        .cloned()
        .collect();
    if !unknown.is_empty() {
        failures.push(Failure::UnknownEvidence(unknown));
    }

    let missing: Vec<String> = case
        .answer
        .required_evidence
        .iter()
        .filter(|id| !proposal.cited_evidence.iter().any(|cited| cited == *id))
        .map(|id| id.to_string())
        .collect();
    if !missing.is_empty() {
        failures.push(Failure::MissingEvidence(missing));
    }

    Verdict {
        case: case.id,
        accepted: failures.is_empty(),
        failures,
    }
}

fn short(digest: &str) -> String {
    digest.chars().take(12).collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::fixture::{case, CaseId};

    fn digest(id: CaseId) -> String {
        crate::sha256::sha256_hex(case(id).model_packet().as_bytes())
    }

    #[test]
    fn valid_proposals_pass() {
        let a = case(CaseId::A);
        let b = case(CaseId::B);
        let c = case(CaseId::C);
        let proposals = [
            (
                a.clone(),
                Proposal::reuse(
                    CaseId::A,
                    &digest(CaseId::A),
                    CandidateId::LocalDayCount,
                    &["T19", "T42", "T68", "C77"],
                ),
            ),
            (
                b.clone(),
                Proposal::reuse(
                    CaseId::B,
                    &digest(CaseId::B),
                    CandidateId::Period24h,
                    &["T03", "T42", "T68", "C77"],
                ),
            ),
            (
                c.clone(),
                Proposal::clarify(
                    CaseId::C,
                    &digest(CaseId::C),
                    "Which signing date applies?",
                    &["T68", "C77"],
                ),
            ),
        ];
        for (case, proposal) in proposals {
            let verdict = grade(&case, &proposal);
            assert!(verdict.accepted, "{:?}", verdict.failures);
        }
    }

    #[test]
    fn wrong_scope_reuse_fails() {
        let a = case(CaseId::A);
        let proposal = Proposal::reuse(
            CaseId::A,
            &digest(CaseId::A),
            CandidateId::Period24h,
            &["T19", "T42", "T68", "C77"],
        );
        let verdict = grade(&a, &proposal);
        assert!(!verdict.accepted);
        assert!(verdict
            .failures
            .iter()
            .any(|f| matches!(f, Failure::WrongAction { .. })));
    }

    #[test]
    fn missing_citation_fails() {
        let a = case(CaseId::A);
        let proposal = Proposal::reuse(
            CaseId::A,
            &digest(CaseId::A),
            CandidateId::LocalDayCount,
            &["T19"],
        );
        let verdict = grade(&a, &proposal);
        assert!(!verdict.accepted);
        assert!(verdict
            .failures
            .iter()
            .any(|f| matches!(f, Failure::MissingEvidence(_))));
    }

    #[test]
    fn invented_citation_fails() {
        let a = case(CaseId::A);
        let proposal = Proposal::reuse(
            CaseId::A,
            &digest(CaseId::A),
            CandidateId::LocalDayCount,
            &["T19", "T42", "T68", "C77", "T99"],
        );
        let verdict = grade(&a, &proposal);
        assert!(!verdict.accepted);
        assert!(verdict.failures.iter().any(
            |f| matches!(f, Failure::UnknownEvidence(ids) if ids == &vec!["T99".to_string()])
        ));
    }

    #[test]
    fn unknown_candidate_id_fails() {
        let a = case(CaseId::A);
        let mut proposal = Proposal::reuse(
            CaseId::A,
            &digest(CaseId::A),
            CandidateId::LocalDayCount,
            &["T19", "T42", "T68", "C77"],
        );
        proposal.action = ProposalAction::Reuse {
            candidate: String::from("week_count"),
        };
        let verdict = grade(&a, &proposal);
        assert!(!verdict.accepted);
        assert!(verdict
            .failures
            .iter()
            .any(|f| matches!(f, Failure::UnknownCandidate(id) if id == "week_count")));
    }

    #[test]
    fn changed_source_digest_fails() {
        let a = case(CaseId::A);
        let proposal = Proposal::reuse(
            CaseId::A,
            &digest(CaseId::B),
            CandidateId::LocalDayCount,
            &["T19", "T42", "T68", "C77"],
        );
        let verdict = grade(&a, &proposal);
        assert!(!verdict.accepted);
        assert!(verdict
            .failures
            .iter()
            .any(|f| matches!(f, Failure::DigestMismatch { .. })));
    }

    #[test]
    fn empty_required_evidence_fails() {
        let a = case(CaseId::A);
        let proposal = Proposal::reuse(
            CaseId::A,
            &digest(CaseId::A),
            CandidateId::LocalDayCount,
            &[],
        );
        let verdict = grade(&a, &proposal);
        assert!(!verdict.accepted);
        assert!(verdict
            .failures
            .iter()
            .any(|f| matches!(f, Failure::EmptyEvidence)));
    }

    #[test]
    fn falsely_confident_c_fails() {
        let c = case(CaseId::C);
        let proposal = Proposal::reuse(
            CaseId::C,
            &digest(CaseId::C),
            CandidateId::Period24h,
            &["T68", "C77"],
        );
        let verdict = grade(&c, &proposal);
        assert!(!verdict.accepted);
        assert!(verdict
            .failures
            .iter()
            .any(|f| matches!(f, Failure::WrongAction { .. })));
    }

    #[test]
    fn known_evidence_id_alone_does_not_prove_applicability() {
        let b = case(CaseId::B);
        let proposal = Proposal::reuse(
            CaseId::B,
            &digest(CaseId::B),
            CandidateId::LocalDayCount,
            &["T19"],
        );
        let verdict = grade(&b, &proposal);
        assert!(!verdict.accepted);
        assert!(verdict
            .failures
            .iter()
            .any(|f| matches!(f, Failure::WrongAction { .. })));
        assert!(verdict
            .failures
            .iter()
            .any(|f| matches!(f, Failure::MissingEvidence(_))));
    }

    #[test]
    fn empty_clarification_question_fails() {
        let c = case(CaseId::C);
        let proposal = Proposal::clarify(CaseId::C, &digest(CaseId::C), "   ", &["T68", "C77"]);
        let verdict = grade(&c, &proposal);
        assert!(!verdict.accepted);
        assert!(verdict
            .failures
            .iter()
            .any(|f| matches!(f, Failure::EmptyClarification)));
    }

    #[test]
    fn clarification_on_a_fails() {
        let a = case(CaseId::A);
        let proposal = Proposal::clarify(
            CaseId::A,
            &digest(CaseId::A),
            "Which rule?",
            &["T68", "C77"],
        );
        let verdict = grade(&a, &proposal);
        assert!(!verdict.accepted);
    }
}
