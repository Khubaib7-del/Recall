//! Three-arm long-context comparison.
//!
//! Each arm receives only the evidence it selected, from the same eligible
//! snapshot, under the same request and grading rules. The first decision is
//! scored separately from any repair, and every call is counted in the usage
//! totals. Offline runs use scripted transports: their scores test the
//! pipeline, never a model.

use crate::arms::{select, Arm, ArmSelection};
use crate::fixture::{case, Case, CaseId, ExpectedAction};
use crate::provider::{Decision, DecisionRequest, Usage};
use crate::snapshot::Snapshot;
use crate::transport::Transport;

#[derive(Debug, Clone)]
pub struct ArmOutcome {
    pub arm: Arm,
    pub selection: ArmSelection,
    pub decision: Option<String>,
    pub first_pass_correct: bool,
    pub clarified: bool,
    pub incorrect_reuse: bool,
    pub usage: Usage,
    pub request_count: u32,
    pub latency_ms: Option<u128>,
    pub cost_usd: Option<f64>,
    pub error: Option<String>,
}

#[derive(Debug, Clone)]
pub struct AblationRecord {
    pub removed_file: String,
    pub with_file: Option<String>,
    pub without_file: Option<String>,
    pub changed: bool,
}

#[derive(Debug, Clone)]
pub struct ComparisonRecord {
    pub task: String,
    pub mode: String,
    pub snapshot_name: String,
    pub snapshot_digest: String,
    pub synthetic: bool,
    pub arms: Vec<ArmOutcome>,
    pub tie: bool,
    pub ablation: Option<AblationRecord>,
}

impl ComparisonRecord {
    /// True when at least two arms share the best first-pass score.
    pub fn detect_tie(arms: &[ArmOutcome]) -> bool {
        let scores: Vec<u32> = arms
            .iter()
            .map(|arm| u32::from(arm.first_pass_correct))
            .collect();
        let best = scores.iter().copied().max().unwrap_or(0);
        scores.iter().filter(|score| **score == best).count() > 1
    }

    pub fn to_json(&self) -> String {
        let arms: Vec<serde_json::Value> = self
            .arms
            .iter()
            .map(|arm| {
                serde_json::json!({
                    "arm": arm.arm.label(),
                    "selected_files": arm.selection.file_ids,
                    "selected_bytes": arm.selection.bytes,
                    "approx_tokens": arm.selection.approx_tokens,
                    "decision": arm.decision,
                    "first_pass_correct": arm.first_pass_correct,
                    "clarified": arm.clarified,
                    "incorrect_reuse": arm.incorrect_reuse,
                    "usage": {
                        "prompt_tokens": arm.usage.prompt_tokens,
                        "cached_tokens": arm.usage.cached_tokens,
                        "completion_tokens": arm.usage.completion_tokens,
                        "total_tokens": arm.usage.total_tokens
                    },
                    "request_count": arm.request_count,
                    "latency_ms": arm.latency_ms,
                    "cost_usd": arm.cost_usd,
                    "error": arm.error
                })
            })
            .collect();
        let record = serde_json::json!({
            "task": self.task,
            "mode": self.mode,
            "snapshot": { "name": self.snapshot_name, "digest": self.snapshot_digest, "synthetic": self.synthetic },
            "arms": arms,
            "tie": self.tie,
            "ablation": self.ablation.as_ref().map(|ablation| serde_json::json!({
                "removed_file": ablation.removed_file,
                "with_file": ablation.with_file,
                "without_file": ablation.without_file,
                "changed": ablation.changed
            }))
        });
        serde_json::to_string_pretty(&record).unwrap_or_else(|_| String::from("{}"))
    }

    pub fn to_markdown(&self) -> String {
        let mut out = String::from("# Recall comparison scorecard\n\n");
        out.push_str(&format!("- Task: {}\n", self.task));
        out.push_str(&format!("- Mode: {}\n", self.mode));
        out.push_str(&format!(
            "- Snapshot: {} (`{}`{})\n",
            self.snapshot_name,
            &self.snapshot_digest[..12.min(self.snapshot_digest.len())],
            if self.synthetic { ", synthetic" } else { "" }
        ));
        if self.mode != "live" {
            out.push_str("- **Scripted outcomes**: these scores exercise the pipeline and are not model evidence.\n");
        }
        out.push_str("\n| Arm | Files | Approx. tokens | Decision | Correct | Clarified | Incorrect reuse | Requests | Prompt tokens | Completion tokens | Latency | Cost |\n");
        out.push_str("|---|---:|---:|---|---|---|---|---:|---:|---:|---|---|\n");
        for arm in &self.arms {
            out.push_str(&format!(
                "| {} | {} | {} | {} | {} | {} | {} | {} | {} | {} | {} | {} |\n",
                arm.arm.label(),
                arm.selection.file_ids.len(),
                arm.selection.approx_tokens,
                arm.decision.as_deref().unwrap_or("error"),
                yes_no(arm.first_pass_correct),
                yes_no(arm.clarified),
                yes_no(arm.incorrect_reuse),
                arm.request_count,
                optional(arm.usage.prompt_tokens),
                optional(arm.usage.completion_tokens),
                arm.latency_ms
                    .map(|ms| format!("{ms} ms"))
                    .unwrap_or_else(|| String::from("unmeasured")),
                arm.cost_usd
                    .map(|usd| format!("${usd:.4}"))
                    .unwrap_or_else(|| String::from("unmeasured")),
            ));
        }
        out.push_str(&format!(
            "\nBest first-pass score is {}shared by more than one arm (a tie is a tie).\n",
            if self.tie { "" } else { "not " }
        ));
        if let Some(ablation) = &self.ablation {
            out.push_str(&format!(
                "\nAblation: removed `{}`; decision with the file `{}`, without it `{}`; changed: {}.\n",
                ablation.removed_file,
                ablation.with_file.as_deref().unwrap_or("error"),
                ablation.without_file.as_deref().unwrap_or("error"),
                yes_no(ablation.changed)
            ));
        }
        out
    }
}

fn yes_no(value: bool) -> &'static str {
    if value {
        "yes"
    } else {
        "no"
    }
}

fn optional<T: std::fmt::Display>(value: Option<T>) -> String {
    value
        .map(|v| v.to_string())
        .unwrap_or_else(|| String::from("unmeasured"))
}

/// Build the request for one arm: the case request plus only the selected
/// evidence. Candidate tokens and the answer key stay host-side.
pub fn arm_request(case: &Case, selection: &ArmSelection, snapshot: &Snapshot) -> DecisionRequest {
    let mut request = DecisionRequest::from_case(case);
    request.user_content = format!(
        "Request: {}\n\nSources:\n{}",
        crate::fixture::REQUEST,
        selection.render(snapshot)
    );
    request.allowed_sources = selection.file_ids.iter().cloned().collect();
    request
}

fn score(case: &Case, decision: &Decision) -> (bool, bool, bool) {
    let clarified = matches!(decision, Decision::Clarify { .. });
    match case.answer.action {
        ExpectedAction::Reuse(expected) => match decision {
            Decision::Reuse { candidate, .. } => {
                let correct = *candidate == expected;
                (correct, false, !correct)
            }
            Decision::Clarify { .. } => (false, true, false),
        },
        ExpectedAction::Clarify => {
            let incorrect_reuse = matches!(decision, Decision::Reuse { .. });
            (clarified, clarified, incorrect_reuse)
        }
    }
}

/// Run one arm and record the first-pass outcome.
pub fn run_arm(
    case: &Case,
    snapshot: &Snapshot,
    arm: Arm,
    k: usize,
    transport: &mut dyn Transport,
) -> ArmOutcome {
    let selection = select(arm, snapshot, crate::fixture::REQUEST, k);
    let request = arm_request(case, &selection, snapshot);
    match transport.complete(&request) {
        Ok(outcome) => {
            let (first_pass_correct, clarified, incorrect_reuse) = score(case, &outcome.decision);
            ArmOutcome {
                arm,
                selection,
                decision: Some(outcome.decision.summary()),
                first_pass_correct,
                clarified,
                incorrect_reuse,
                usage: outcome.receipt.usage,
                request_count: outcome.receipt.request_count.unwrap_or(1),
                latency_ms: outcome.receipt.elapsed_ms,
                cost_usd: None,
                error: None,
            }
        }
        Err(error) => ArmOutcome {
            arm,
            selection,
            decision: None,
            first_pass_correct: false,
            clarified: false,
            incorrect_reuse: false,
            usage: Usage::default(),
            request_count: 1,
            latency_ms: None,
            cost_usd: None,
            error: Some(error.to_string()),
        },
    }
}

/// Run all three arms. Transports are supplied per arm so the caller decides
/// what is scripted and what is live.
pub fn run_comparison(
    case_id: CaseId,
    snapshot: &Snapshot,
    mode: &str,
    k: usize,
    transports: &mut dyn FnMut(Arm) -> Box<dyn Transport>,
) -> ComparisonRecord {
    let case = case(case_id);
    let arms: Vec<ArmOutcome> = Arm::ALL
        .into_iter()
        .map(|arm| {
            let mut transport = transports(arm);
            run_arm(&case, snapshot, arm, k, transport.as_mut())
        })
        .collect();
    let tie = ComparisonRecord::detect_tie(&arms);
    ComparisonRecord {
        task: case.model_packet(),
        mode: mode.to_string(),
        snapshot_name: snapshot.name.clone(),
        snapshot_digest: snapshot.manifest_digest(),
        synthetic: snapshot.all_synthetic(),
        arms,
        tie,
        ablation: None,
    }
}

/// Remove one evidence file and rerun the full arm to see whether the
/// decision depends on it.
pub fn ablate(
    case_id: CaseId,
    snapshot: &Snapshot,
    removed_file: &str,
    with_file: Option<String>,
    transport: &mut dyn FnMut() -> Box<dyn Transport>,
) -> AblationRecord {
    let case = case(case_id);
    let ablated = snapshot.without(removed_file);
    let mut arm_transport = transport();
    let outcome = run_arm(
        &case,
        &ablated,
        Arm::FullContext,
        usize::MAX,
        arm_transport.as_mut(),
    );
    let without_file = outcome.decision;
    AblationRecord {
        removed_file: removed_file.to_string(),
        changed: with_file != without_file,
        with_file,
        without_file,
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    use crate::snapshot::synthetic_orion_snapshot;
    use crate::transport::{FakeTransport, Step};

    fn decision(helper: &str, evidence: &[&str]) -> String {
        let candidate = if helper == "local_day_count" {
            "c1"
        } else {
            "c2"
        };
        let cited: Vec<String> = evidence.iter().map(|id| format!("\"{id}\"")).collect();
        format!(
            r#"{{"action":"reuse","candidate":"{candidate}","question":null,"evidence":[{}],"competing_interpretation":null,"separating_input":null,"change":null}}"#,
            cited.join(",")
        )
    }

    fn clarify(evidence: &[&str]) -> String {
        let cited: Vec<String> = evidence.iter().map(|id| format!("\"{id}\"")).collect();
        format!(
            r#"{{"action":"clarify","candidate":null,"question":"Which signing date applies?","evidence":[{}],"competing_interpretation":null,"separating_input":null,"change":null}}"#,
            cited.join(",")
        )
    }

    fn first_selected(snapshot: &Snapshot, arm: Arm) -> String {
        select(arm, snapshot, crate::fixture::REQUEST, 4).file_ids[0].clone()
    }

    #[test]
    fn each_arm_is_scored_independently_and_totals_are_recorded() {
        let snapshot = synthetic_orion_snapshot();
        let mut transports = |arm: Arm| -> Box<dyn Transport> {
            let first = first_selected(&snapshot, arm);
            let content = match arm {
                Arm::FullContext => decision("local_day_count", &[first.as_str()]),
                Arm::Retrieval | Arm::RecentHistory => decision("period_24h", &[first.as_str()]),
            };
            Box::new(FakeTransport::new(vec![Step::success(&content)]))
        };
        let record = run_comparison(CaseId::A, &snapshot, "offline-scripted", 4, &mut transports);
        assert_eq!(record.arms.len(), 3);
        let by_arm = |arm: Arm| record.arms.iter().find(|a| a.arm == arm).expect("arm");
        assert!(by_arm(Arm::FullContext).first_pass_correct);
        assert!(!by_arm(Arm::Retrieval).first_pass_correct);
        assert!(!by_arm(Arm::RecentHistory).first_pass_correct);
        assert!(by_arm(Arm::RecentHistory).incorrect_reuse);
        for arm in &record.arms {
            assert!(arm.usage.prompt_tokens.is_some());
            assert!(arm.request_count >= 1);
        }
        assert!(!record.tie);
        assert!(record.to_markdown().contains("Scripted outcomes"));
    }

    #[test]
    fn equal_scores_are_reported_as_a_tie() {
        let snapshot = synthetic_orion_snapshot();
        let mut transports = |arm: Arm| -> Box<dyn Transport> {
            let first = first_selected(&snapshot, arm);
            Box::new(FakeTransport::new(vec![Step::success(&decision(
                "local_day_count",
                &[first.as_str()],
            ))]))
        };
        let record = run_comparison(CaseId::A, &snapshot, "offline-scripted", 4, &mut transports);
        assert!(record.tie);
        assert!(record.to_markdown().contains("a tie is a tie"));
    }

    #[test]
    fn c_scores_clarification_correctly() {
        let snapshot = synthetic_orion_snapshot();
        let mut transports = |arm: Arm| -> Box<dyn Transport> {
            let first = first_selected(&snapshot, arm);
            let content = match arm {
                Arm::FullContext => clarify(&[first.as_str()]),
                _ => decision("period_24h", &[first.as_str()]),
            };
            Box::new(FakeTransport::new(vec![Step::success(&content)]))
        };
        let record = run_comparison(CaseId::C, &snapshot, "offline-scripted", 4, &mut transports);
        let full = record
            .arms
            .iter()
            .find(|a| a.arm == Arm::FullContext)
            .unwrap();
        assert!(full.first_pass_correct);
        assert!(full.clarified);
        let recent = record
            .arms
            .iter()
            .find(|a| a.arm == Arm::RecentHistory)
            .unwrap();
        assert!(recent.incorrect_reuse);
    }

    #[test]
    fn provider_errors_are_recorded_not_hidden() {
        let snapshot = synthetic_orion_snapshot();
        let mut transports = |_arm: Arm| -> Box<dyn Transport> {
            Box::new(FakeTransport::new(vec![Step::Throttled]))
        };
        let record = run_comparison(CaseId::A, &snapshot, "offline-scripted", 4, &mut transports);
        for arm in &record.arms {
            assert!(arm.error.is_some());
            assert!(!arm.first_pass_correct);
            assert_eq!(arm.usage.prompt_tokens, None);
        }
    }

    #[test]
    fn ablation_reports_dependence_on_the_removed_file() {
        let snapshot = synthetic_orion_snapshot();
        let without_file = decision("period_24h", &["S01", "S14"]);
        let mut transport = || -> Box<dyn Transport> {
            Box::new(FakeTransport::new(vec![Step::success(&without_file)]))
        };
        let ablation = ablate(
            CaseId::A,
            &snapshot,
            "S06",
            Some(String::from("reuse local_day_count")),
            &mut transport,
        );
        assert!(ablation.changed);
        assert_eq!(ablation.without_file.as_deref(), Some("reuse period_24h"));
    }
}
