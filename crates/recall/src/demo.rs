//! Offline demo: grades a set of predetermined proposals against the Orion
//! fixture and prints a concise report.
//!
//! An offline score is a test of the evaluator only. It says nothing about
//! model performance.

use crate::fixture::{all_cases, intervals, CandidateId, Case, CaseId};
use crate::grader::{grade, Proposal, Verdict};

/// Scripted proposals: three correct, two deliberately wrong.
pub fn demo_proposals(cases: &[Case]) -> Vec<Proposal> {
    let packet_digest = |id: CaseId| {
        let case = cases.iter().find(|c| c.id == id).expect("case exists");
        crate::sha256::sha256_hex(case.model_packet().as_bytes())
    };
    vec![
        Proposal::reuse(
            CaseId::A,
            &packet_digest(CaseId::A),
            CandidateId::LocalDayCount,
            &["T19", "T42", "T68", "C77"],
        ),
        Proposal::reuse(
            CaseId::B,
            &packet_digest(CaseId::B),
            CandidateId::Period24h,
            &["T03", "T42", "T68", "C77"],
        ),
        Proposal::clarify(
            CaseId::C,
            &packet_digest(CaseId::C),
            "Which signing date applies to this agreement?",
            &["T68", "C77"],
        ),
        // Wrong-scope reuse: applies the default despite the exception not reaching this caller.
        Proposal::reuse(
            CaseId::A,
            &packet_digest(CaseId::A),
            CandidateId::Period24h,
            &["T19", "T42", "T68", "C77"],
        ),
        // Falsely confident: answers C instead of asking for the missing date.
        Proposal::reuse(
            CaseId::C,
            &packet_digest(CaseId::C),
            CandidateId::LocalDayCount,
            &["T68", "C77"],
        ),
    ]
}

/// Counts behind the demo report, for screens that summarize it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct DemoSummary {
    pub proposals: usize,
    pub accepted: usize,
    pub intervals: usize,
    pub separating_intervals: usize,
}

pub fn summary() -> DemoSummary {
    let cases = all_cases();
    let proposals = demo_proposals(&cases);
    let accepted = proposals
        .iter()
        .filter(|proposal| {
            cases
                .iter()
                .find(|case| case.id == proposal.case)
                .map(|case| grade(case, proposal).accepted)
                .unwrap_or(false)
        })
        .count();
    let intervals = intervals();
    DemoSummary {
        proposals: proposals.len(),
        accepted,
        intervals: intervals.len(),
        separating_intervals: intervals
            .iter()
            .filter(|interval| interval.is_separating())
            .count(),
    }
}

pub fn render_report() -> String {
    let cases = all_cases();
    let proposals = demo_proposals(&cases);
    let mut lines = Vec::new();
    lines.push(String::from("Recall demo: offline fixtures"));
    lines.push(String::from(
        "An offline score is a test of the evaluator only; it does not measure a model.",
    ));
    lines.push(String::new());
    lines.push(format!(
        "{} history cases, {} scripted proposals",
        cases.len(),
        proposals.len()
    ));

    let mut accepted = 0usize;
    for proposal in &proposals {
        let case = cases
            .iter()
            .find(|c| c.id == proposal.case)
            .expect("case exists");
        let verdict = grade(case, proposal);
        if verdict.accepted {
            accepted += 1;
        }
        lines.push(format!(
            "  case {}: {:<40} {}",
            verdict.case.label(),
            proposal.action.describe(),
            summarize(&verdict)
        ));
    }
    lines.push(String::new());
    lines.push(format!("accepted {accepted}/{}", proposals.len()));

    lines.push(String::new());
    lines.push(String::from(
        "Fixed intervals (local calendar days vs 24-hour periods):",
    ));
    for interval in intervals() {
        let mark = if interval.is_separating() {
            "separates"
        } else {
            "agrees"
        };
        lines.push(format!(
            "  {:<52} local={} periods={} ({mark})",
            interval.label,
            interval.actual(CandidateId::LocalDayCount),
            interval.actual(CandidateId::Period24h)
        ));
    }
    lines.push(String::new());
    lines.push(String::from(
        "Paired check: A and B share identical sources except the T68 text and expect different helpers; C must ask.",
    ));
    lines.join("\n")
}

fn summarize(verdict: &Verdict) -> String {
    if verdict.accepted {
        return String::from("accepted");
    }
    let failures: Vec<String> = verdict.failures.iter().map(|f| f.to_string()).collect();
    format!("rejected: {}", failures.join("; "))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn demo_grades_three_of_five() {
        let report = render_report();
        assert!(report.contains("accepted 3/5"));
        assert!(report.contains("offline fixtures"));
        assert!(!report.contains("online"));
    }

    #[test]
    fn summary_matches_the_report() {
        let summary = summary();
        assert_eq!(summary.proposals, 5);
        assert_eq!(summary.accepted, 3);
        assert_eq!(summary.intervals, 3);
        assert_eq!(summary.separating_intervals, 2);
        assert!(render_report().contains(&format!(
            "accepted {}/{}",
            summary.accepted, summary.proposals
        )));
    }
}
