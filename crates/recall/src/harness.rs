//! Trusted test harness for edited callers.
//!
//! The harness interprets the rendered call site (helper plus ordered
//! arguments) on the fixed intervals and compares the result with the
//! expected table. Expected values come from the documented interval table
//! and the case's governing rule - never from evaluating the candidate under
//! test. A negative control must fail when the wrong helper is used.

use crate::civil::LocalStamp;
use crate::fixture::{interval_span, intervals, CandidateId, Case, ExpectedAction};
use crate::workspace::parse_call;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Check {
    pub name: String,
    pub expected: u32,
    pub observed: u32,
    pub passed: bool,
}

impl Check {
    fn new(name: &str, expected: u32, observed: u32) -> Self {
        Self {
            name: name.to_string(),
            expected,
            observed,
            passed: expected == observed,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HarnessReport {
    pub checks: Vec<Check>,
}

impl HarnessReport {
    pub fn passed(&self) -> bool {
        self.checks.iter().all(|check| check.passed)
    }

    pub fn failures(&self) -> Vec<&Check> {
        self.checks.iter().filter(|check| !check.passed).collect()
    }

    pub fn summary(&self) -> String {
        let failed: Vec<String> = self
            .failures()
            .iter()
            .map(|check| {
                format!(
                    "{}: expected {}, observed {}",
                    check.name, check.expected, check.observed
                )
            })
            .collect();
        if failed.is_empty() {
            format!("{} checks passed", self.checks.len())
        } else {
            format!(
                "{} of {} checks failed: {}",
                failed.len(),
                self.checks.len(),
                failed.join("; ")
            )
        }
    }
}

/// Interpret one call expression against one interval.
///
/// Only the two approved helpers are understood; arguments must be the
/// caller's own parameters. Anything else yields `None`.
pub fn eval_call(call: &str, span: (LocalStamp, LocalStamp)) -> Option<u32> {
    let call = call.trim();
    let open = call.find('(')?;
    let close = call.rfind(')')?;
    if close != call.len() - 1 {
        return None;
    }
    let helper = &call[..open];
    let args: Vec<&str> = call[open + 1..close]
        .split(',')
        .map(str::trim)
        .filter(|arg| !arg.is_empty())
        .collect();
    if args.len() != 2 {
        return None;
    }
    let resolve = |arg: &str| match arg {
        "span.start" => Some(span.0),
        "span.end" => Some(span.1),
        _ => None,
    };
    let start = resolve(args[0])?;
    let end = resolve(args[1])?;
    match helper {
        "local_day_count" => Some(CandidateId::LocalDayCount.evaluate(start, end)),
        "period_24h" => Some(CandidateId::Period24h.evaluate(start, end)),
        _ => None,
    }
}

/// Run the fixed harness against a rendered caller source.
///
/// - ordinary interval: both helpers agree, so the expected value is fixed;
/// - clock-change intervals: expected values follow the case's governing
///   helper taken from the answer key, which the model never saw;
/// - unaffected caller: unchanged behavior is asserted independently.
pub fn run(case: &Case, caller_source: &str, unaffected_call: &str) -> HarnessReport {
    let call = parse_call(caller_source);
    let mut checks = Vec::new();
    let table = intervals();
    let ordinary = table[0];
    let spring = table[1];
    let fall = table[2];

    let governing = match case.answer.action {
        ExpectedAction::Reuse(candidate) => candidate,
        ExpectedAction::Clarify => {
            return HarnessReport {
                checks: vec![Check::new(
                    "no edit should be verified for a clarification",
                    0,
                    1,
                )],
            }
        }
    };

    let observed = eval_call(&call, interval_span(&ordinary));
    checks.push(Check::new(
        "orion ordinary interval",
        ordinary.local_days,
        observed.unwrap_or(u32::MAX),
    ));
    let observed = eval_call(&call, interval_span(&spring));
    checks.push(Check::new(
        "orion spring-forward interval",
        spring.expected(governing),
        observed.unwrap_or(u32::MAX),
    ));
    let observed = eval_call(&call, interval_span(&fall));
    checks.push(Check::new(
        "orion fall-back interval",
        fall.expected(governing),
        observed.unwrap_or(u32::MAX),
    ));
    let observed = eval_call(unaffected_call, interval_span(&ordinary));
    checks.push(Check::new(
        "unaffected caller ordinary interval",
        ordinary.periods_24h,
        observed.unwrap_or(u32::MAX),
    ));

    HarnessReport { checks }
}

/// Negative control: with the helper the decision did *not* choose, at least
/// one clock-change check must fail. Guards against a harness that passes
/// everything.
pub fn negative_control_fails(case: &Case, wrong_caller_source: &str) -> bool {
    let report = run(
        case,
        wrong_caller_source,
        "period_24h(span.start, span.end)",
    );
    !report.checks[1].passed || !report.checks[2].passed
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::fixture::{case, CaseId};
    use crate::workspace::orion_workspace;

    fn source_with(call: &str) -> String {
        format!(
            "// src/orion_export.rs\nuse crate::day_count::{{local_day_count, period_24h}};\nuse crate::TimeSpan;\n\n/// C77\npub fn export_days(span: TimeSpan) -> u32 {{\n    {call}\n}}\n"
        )
    }

    #[test]
    fn swapped_arguments_fail_the_ordinary_interval() {
        let a = case(CaseId::A);
        let report = run(
            &a,
            &source_with("local_day_count(span.end, span.start)"),
            "period_24h(span.start, span.end)",
        );
        assert!(!report.passed());
        assert!(report
            .failures()
            .iter()
            .any(|c| c.name == "orion ordinary interval"));
    }

    #[test]
    fn case_a_accepts_local_days_and_rejects_periods() {
        let a = case(CaseId::A);
        let good = run(
            &a,
            &source_with("local_day_count(span.start, span.end)"),
            "period_24h(span.start, span.end)",
        );
        assert!(good.passed(), "{}", good.summary());
        let wrong = run(
            &a,
            &source_with("period_24h(span.start, span.end)"),
            "period_24h(span.start, span.end)",
        );
        assert!(!wrong.passed());
    }

    #[test]
    fn case_b_accepts_periods_and_rejects_local_days() {
        let b = case(CaseId::B);
        let good = run(
            &b,
            &source_with("period_24h(span.start, span.end)"),
            "period_24h(span.start, span.end)",
        );
        assert!(good.passed(), "{}", good.summary());
        let wrong = run(
            &b,
            &source_with("local_day_count(span.start, span.end)"),
            "period_24h(span.start, span.end)",
        );
        assert!(!wrong.passed());
    }

    #[test]
    fn unaffected_caller_is_checked_independently() {
        let a = case(CaseId::A);
        let report = run(
            &a,
            &source_with("local_day_count(span.start, span.end)"),
            "period_24h(span.end, span.start)",
        );
        assert!(!report.passed());
        assert!(report
            .failures()
            .iter()
            .any(|c| c.name == "unaffected caller ordinary interval"));
    }

    #[test]
    fn negative_control_fails_on_the_wrong_helper() {
        let a = case(CaseId::A);
        assert!(negative_control_fails(
            &a,
            &source_with("period_24h(span.start, span.end)")
        ));
        assert!(!negative_control_fails(
            &a,
            &source_with("local_day_count(span.start, span.end)")
        ));
    }

    #[test]
    fn workspace_fixture_digest_is_stable() {
        let snapshot = orion_workspace();
        assert_eq!(snapshot.digest(), orion_workspace().digest());
        assert_ne!(snapshot.digest(), String::new());
    }
}
