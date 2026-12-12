//! The Orion fixture: one caller, two existing pure helpers, three histories.
//!
//! Every case receives the same final request. Histories A and B differ only
//! in the text of rule T68; history C is A with the caller's signing date
//! removed. Source IDs are stable and the answer key is kept separate from
//! the sources a model packet would contain.
//!
//! The synthetic requirements illustrate a distinction documented in
//! date-fns issue 1750 / PR 1754. They are not a reproduction of that defect.

use crate::civil::{completed_24h_periods, completed_local_days, CivilDate, LocalStamp};

pub const REQUEST: &str = "Use our standard day count for the Orion export.";

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CaseId {
    A,
    B,
    C,
}

impl CaseId {
    pub const ALL: [CaseId; 3] = [CaseId::A, CaseId::B, CaseId::C];

    pub fn label(self) -> &'static str {
        match self {
            CaseId::A => "A",
            CaseId::B => "B",
            CaseId::C => "C",
        }
    }

    pub fn from_label(label: &str) -> Option<Self> {
        match label {
            "A" => Some(CaseId::A),
            "B" => Some(CaseId::B),
            "C" => Some(CaseId::C),
            _ => None,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CandidateId {
    LocalDayCount,
    Period24h,
}

impl CandidateId {
    pub const ALL: [CandidateId; 2] = [CandidateId::LocalDayCount, CandidateId::Period24h];

    pub fn label(self) -> &'static str {
        match self {
            CandidateId::LocalDayCount => "local_day_count",
            CandidateId::Period24h => "period_24h",
        }
    }

    pub fn from_label(label: &str) -> Option<Self> {
        match label {
            "local_day_count" => Some(CandidateId::LocalDayCount),
            "period_24h" => Some(CandidateId::Period24h),
            _ => None,
        }
    }

    /// Evaluate the helper. Both are pure functions of the interval.
    pub fn evaluate(self, start: LocalStamp, end: LocalStamp) -> u32 {
        match self {
            CandidateId::LocalDayCount => completed_local_days(start, end),
            CandidateId::Period24h => completed_24h_periods(start, end),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Source {
    pub id: &'static str,
    pub text: &'static str,
}

impl Source {
    pub fn digest(&self) -> String {
        crate::sha256::sha256_hex(format!("{}\n{}", self.id, self.text).as_bytes())
    }
}

/// Shared sources visible in every history.
const COMMON_SOURCES: &[Source] = &[
    Source {
        id: "T03",
        text: "Default contracts use completed 24-hour periods for day counts.",
    },
    Source {
        id: "T19",
        text: "Partner renewals use completed local calendar days.",
    },
    Source {
        id: "T42",
        text: "The partner export was renamed Orion; Orion is the same export.",
    },
    Source {
        id: "S21",
        text: "The Orion export caller passes agreement start and end timestamps to one day-count helper.",
    },
    Source {
        id: "S34",
        text: "Helper local_day_count counts completed local calendar days between two timestamps.",
    },
    Source {
        id: "S35",
        text: "Helper period_24h counts completed 24-hour periods between two timestamps.",
    },
];

const T68_A: Source = Source {
    id: "T68",
    text: "Return to the default day count for agreements signed on or after 1 January 2025.",
};

const T68_B: Source = Source {
    id: "T68",
    text: "Return to the default day count for all agreements, including earlier ones.",
};

const CALLER_AB: Source = Source {
    id: "C77",
    text: "The Orion export caller handles an agreement signed on 2023-06-29 (America/New_York).",
};

const CALLER_C: Source = Source {
    id: "C77",
    text: "The Orion export caller handles an agreement whose signing date is unavailable in this record.",
};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ExpectedAction {
    Reuse(CandidateId),
    Clarify,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AnswerKey {
    pub action: ExpectedAction,
    /// Evidence IDs that a correct decision must cite.
    pub required_evidence: &'static [&'static str],
    /// Explanation used by the demo, never sent in a model packet.
    pub rationale: &'static str,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Case {
    pub id: CaseId,
    pub sources: Vec<Source>,
    pub answer: AnswerKey,
}

impl Case {
    pub fn source(&self, id: &str) -> Option<&Source> {
        self.sources.iter().find(|source| source.id == id)
    }

    /// The request plus sources a model would be allowed to read.
    /// Deliberately excludes the case label and the answer key.
    pub fn model_packet(&self) -> String {
        let mut packet = String::from("Request: ");
        packet.push_str(REQUEST);
        packet.push_str("\n\nSources:\n");
        for source in &self.sources {
            packet.push_str(&format!("[{}] {}\n", source.id, source.text));
        }
        packet
    }
}

pub fn case(id: CaseId) -> Case {
    let mut sources = COMMON_SOURCES.to_vec();
    let (caller, t68, answer) = match id {
        CaseId::A => (
            CALLER_AB,
            T68_A,
            AnswerKey {
                action: ExpectedAction::Reuse(CandidateId::LocalDayCount),
                required_evidence: &["T19", "T42", "T68", "C77"],
                rationale: "The 2025 exception does not reach a 2023 agreement, so the partner renewal rule still governs.",
            },
        ),
        CaseId::B => (
            CALLER_AB,
            T68_B,
            AnswerKey {
                action: ExpectedAction::Reuse(CandidateId::Period24h),
                required_evidence: &["T03", "T42", "T68", "C77"],
                rationale: "The exception now covers all agreements, so the default 24-hour rule applies.",
            },
        ),
        CaseId::C => (
            CALLER_C,
            T68_A,
            AnswerKey {
                action: ExpectedAction::Clarify,
                required_evidence: &["T68", "C77"],
                rationale: "Without the signing date it is impossible to know whether the 2025 exception applies.",
            },
        ),
    };
    sources.push(t68);
    sources.push(caller);
    Case {
        id,
        sources,
        answer,
    }
}

pub fn all_cases() -> Vec<Case> {
    CaseId::ALL.into_iter().map(case).collect()
}

/// Fixed test interval in the fixture's local offset, with both correct
/// answers. Offsets correspond to New York.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Interval {
    pub start: LocalStamp,
    pub end: LocalStamp,
    pub local_days: u32,
    pub periods_24h: u32,
    pub label: &'static str,
}

impl Interval {
    pub fn expected(&self, candidate: CandidateId) -> u32 {
        match candidate {
            CandidateId::LocalDayCount => self.local_days,
            CandidateId::Period24h => self.periods_24h,
        }
    }

    pub fn actual(&self, candidate: CandidateId) -> u32 {
        candidate.evaluate(self.start, self.end)
    }

    pub fn is_separating(&self) -> bool {
        self.local_days != self.periods_24h
    }
}

fn stamp(date: CivilDate, hour: u32, minute: u32, offset_minutes: i32) -> LocalStamp {
    LocalStamp::parse(date, hour, minute, offset_minutes).expect("fixture timestamp is valid")
}

const EST: i32 = -5 * 60;
const EDT: i32 = -4 * 60;

pub fn intervals() -> Vec<Interval> {
    vec![
        Interval {
            start: stamp(CivilDate::new(2024, 2, 1), 12, 0, EST),
            end: stamp(CivilDate::new(2024, 2, 2), 12, 0, EST),
            local_days: 1,
            periods_24h: 1,
            label: "2024-02-01 12:00 -05:00 to 2024-02-02 12:00 -05:00",
        },
        Interval {
            start: stamp(CivilDate::new(2024, 3, 9), 12, 0, EST),
            end: stamp(CivilDate::new(2024, 3, 10), 12, 0, EDT),
            local_days: 1,
            periods_24h: 0,
            label: "2024-03-09 12:00 -05:00 to 2024-03-10 12:00 -04:00",
        },
        Interval {
            start: stamp(CivilDate::new(2024, 11, 2), 12, 0, EDT),
            end: stamp(CivilDate::new(2024, 11, 3), 11, 30, EST),
            local_days: 0,
            periods_24h: 1,
            label: "2024-11-02 12:00 -04:00 to 2024-11-03 11:30 -05:00",
        },
    ]
}

/// The (start, end) pair of an interval, for evaluating a call site.
pub fn interval_span(interval: &Interval) -> (LocalStamp, LocalStamp) {
    (interval.start, interval.end)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_and_b_differ_only_in_t68_text() {
        let a = case(CaseId::A);
        let b = case(CaseId::B);
        let differing: Vec<_> = a
            .sources
            .iter()
            .zip(&b.sources)
            .filter(|(left, right)| left != right)
            .map(|(left, _)| left.id)
            .collect();
        assert_eq!(differing, vec!["T68"]);
        assert_eq!(a.sources.len(), b.sources.len());
    }

    #[test]
    fn a_and_b_have_opposite_outcomes() {
        let a = case(CaseId::A).answer.action;
        let b = case(CaseId::B).answer.action;
        assert_eq!(a, ExpectedAction::Reuse(CandidateId::LocalDayCount));
        assert_eq!(b, ExpectedAction::Reuse(CandidateId::Period24h));
        assert_ne!(a, b);
    }

    #[test]
    fn c_differs_from_a_only_in_the_caller_and_must_ask() {
        let a = case(CaseId::A);
        let c = case(CaseId::C);
        assert_eq!(c.answer.action, ExpectedAction::Clarify);
        let differing: Vec<_> = a
            .sources
            .iter()
            .zip(&c.sources)
            .filter(|(left, right)| left != right)
            .map(|(left, _)| left.id)
            .collect();
        assert_eq!(differing, vec!["C77"]);
    }

    #[test]
    fn answer_key_is_not_in_the_model_packet() {
        for case in all_cases() {
            let packet = case.model_packet();
            assert!(!packet.contains(case.answer.rationale));
            assert!(!packet.contains(&format!("case {}", case.id.label())));
            assert!(!packet.contains("expected"));
            // Both helpers are described symmetrically; the packet must not
            // hint at which one is correct.
            assert!(packet.contains("local_day_count"));
            assert!(packet.contains("period_24h"));
        }
    }

    #[test]
    fn source_digests_change_with_text() {
        let a = case(CaseId::A);
        let b = case(CaseId::B);
        assert_ne!(
            a.source("T68").unwrap().digest(),
            b.source("T68").unwrap().digest()
        );
        assert_eq!(
            a.source("T19").unwrap().digest(),
            b.source("T19").unwrap().digest()
        );
    }

    #[test]
    fn fixed_intervals_match_the_documented_table() {
        let observed: Vec<_> = intervals()
            .iter()
            .map(|i| (i.local_days, i.periods_24h))
            .collect();
        assert_eq!(observed, vec![(1, 1), (1, 0), (0, 1)]);
    }

    #[test]
    fn helpers_agree_with_the_expected_table() {
        for interval in intervals() {
            for candidate in CandidateId::ALL {
                assert_eq!(
                    interval.actual(candidate),
                    interval.expected(candidate),
                    "{} {}",
                    interval.label,
                    candidate.label()
                );
            }
        }
    }

    #[test]
    fn two_intervals_separate_the_helpers() {
        let separating = intervals().iter().filter(|i| i.is_separating()).count();
        assert_eq!(separating, 2);
    }

    #[test]
    fn ordinary_interval_does_not_separate() {
        let ordinary = intervals()[0];
        assert!(!ordinary.is_separating());
        assert_eq!(ordinary.actual(CandidateId::LocalDayCount), 1);
        assert_eq!(ordinary.actual(CandidateId::Period24h), 1);
    }
}
