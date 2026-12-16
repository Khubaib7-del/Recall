//! Engine-assigned evidence for project observations.
//!
//! Every executed tool gets a stable id (`E1`, `E2`, …) assigned by the host.
//! The model may cite these ids but can never create them, and a citation is
//! only valid if the evidence was actually observed during this run.

use crate::agent::decision::KnownEvidence;
use crate::tools::{ToolKind, ToolOutcome, ToolRequest, ToolStatus};

/// One tool execution, kept with its identity and bounded outcome.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Observation {
    /// Host-assigned evidence id (`E1`, …).
    pub evidence_id: String,
    /// Provider tool-call id this observation answers, when there is one.
    pub call_id: Option<String>,
    pub tool: ToolKind,
    pub request: ToolRequest,
    pub outcome: ToolOutcome,
}

impl Observation {
    pub fn new(
        evidence_id: impl Into<String>,
        call_id: Option<String>,
        request: ToolRequest,
        outcome: ToolOutcome,
    ) -> Self {
        let tool = request.kind();
        Self {
            evidence_id: evidence_id.into(),
            call_id,
            tool,
            request,
            outcome,
        }
    }

    /// Whether the observation carries usable project content.
    pub fn is_success(&self) -> bool {
        self.outcome.status.is_success()
    }

    /// Compact source reference, e.g. `read src/lib.rs:1-30`.
    pub fn reference(&self) -> String {
        if let Some(edit) = &self.outcome.edit {
            let first = edit
                .proposal
                .patches
                .first()
                .map(|patch| patch.path.as_str())
                .unwrap_or(".");
            let more = edit.proposal.patch_count().saturating_sub(1);
            return if more > 0 {
                format!("edit {first} +{more} more")
            } else {
                format!("edit {first}")
            };
        }
        if let Some(atlas) = &self.outcome.atlas {
            let target = atlas.request.trim();
            return if target.is_empty() {
                format!("atlas {}", atlas.intent)
            } else {
                let target: String = target.chars().take(64).collect();
                format!(
                    "atlas {} {target:?} ({})",
                    atlas.intent,
                    atlas.resolution.label()
                )
            };
        }
        match (&self.outcome.read, &self.outcome.search, &self.outcome.list) {
            (Some(read), _, _) => {
                let span = read
                    .returned
                    .map(|span| format!("{}:{}–{}", read.path, span.start, span.end))
                    .unwrap_or_else(|| read.path.clone());
                format!("read {span}")
            }
            (_, Some(search), _) => {
                let query: String = search.query.chars().take(60).collect();
                format!("search {:?} ({} match(es))", query, search.matches.len())
            }
            (_, _, Some(list)) => format!("list {}", list.base),
            _ => format!("{} ({})", self.tool.label(), self.outcome.status.label()),
        }
    }

    pub fn known(&self) -> KnownEvidence {
        KnownEvidence {
            evidence_id: self.evidence_id.clone(),
            reference: self.reference(),
        }
    }

    /// Compact one-line label for the terminal activity group.
    ///
    /// A failure always carries its reason: "failed" alone is not a
    /// diagnostic the reader or the owner can act on.
    pub fn activity_label(&self) -> String {
        let detail = if let Some(edit) = &self.outcome.edit {
            match &edit.apply {
                Some(apply) => format!("{} · {}", edit.proposal.patch_count(), apply.summary()),
                None => format!("{} patch(es) · not applied", edit.proposal.patch_count()),
            }
        } else if let Some(atlas) = &self.outcome.atlas {
            format!(
                "{} · {} · {} entr(ies)",
                atlas.intent,
                atlas.resolution.label(),
                atlas.symbols.len()
                    + atlas.callers.len()
                    + atlas.references.len()
                    + atlas.dependencies.len()
                    + atlas.tests.len()
                    + atlas.duplicates.len()
            )
        } else {
            match (&self.outcome.read, &self.outcome.search, &self.outcome.list) {
                (Some(read), _, _) => read
                    .returned
                    .map(|span| format!("{}:{}-{}", read.path, span.start, span.end))
                    .unwrap_or_else(|| read.path.clone()),
                (_, Some(search), _) if search.matches.is_empty() => {
                    format!("no matches ({} file(s) searched)", search.files_searched)
                }
                (_, Some(search), _) => format!(
                    "{} match(es) in {} file(s)",
                    search.matches.len(),
                    search
                        .matches
                        .iter()
                        .map(|found| found.path.as_str())
                        .collect::<std::collections::BTreeSet<_>>()
                        .len()
                ),
                (_, _, Some(list)) => format!("{} entries", list.entries.len()),
                _ => self.outcome.status.label().to_string(),
            }
        };
        let marker = if self.is_success() { "✓" } else { "✗" };
        let reason = self
            .outcome
            .failure
            .as_ref()
            .map(|failure| format!(" · {}", bounded_failure(failure)))
            .unwrap_or_default();
        format!(
            "{marker} {} {} · {detail}{reason} · {} ms [{}]",
            self.tool.label(),
            if self.is_success() { "" } else { "failed" },
            self.outcome.stats.elapsed_ms,
            self.evidence_id
        )
        .replace("  ", " ")
    }

    /// The observation as the model sees it: bounded, source-addressable and
    /// explicitly marked when incomplete. Never contains credentials or
    /// absolute host paths.
    pub fn model_content(&self, max_bytes: u64) -> String {
        let mut header = format!(
            "[{}] {} · status {}",
            self.evidence_id,
            self.reference(),
            self.outcome.status.label()
        );
        if let Some(read) = &self.outcome.read {
            // The model needs the complete whole-file digest to build a valid
            // update proposal; abbreviations are for human-facing surfaces
            // only and can never authorize a write.
            header.push_str(&format!(
                " · digest {} ({})",
                read.digest,
                read.digest_scope.label()
            ));
            if read.digest_scope == crate::tools::read::DigestScope::WholeFile && !read.truncated {
                header.push_str(" · whole-file digest usable as expected_sha256");
            } else {
                header.push_str(
                    " · partial digest only: read the whole file before proposing an update",
                );
            }
            header.push_str(&format!(
                " · rev {}@{}",
                read.revision.length,
                read.revision
                    .modified_ms
                    .map(|value| value.to_string())
                    .unwrap_or_else(|| String::from("-"))
            ));
        }
        if let Some(edit) = &self.outcome.edit {
            header.push_str(&format!(" · proposal {}", edit.proposal.proposal_id));
            match &edit.apply {
                Some(apply) => header.push_str(&format!(" · {}", apply.summary())),
                None => header.push_str(" · not applied"),
            }
        }
        if self.outcome.stats.truncated {
            header.push_str(" · output truncated");
        }
        // An Atlas answer carries its classification legend and every source
        // location, so the model can tell proof from guess and cite spans.
        if let Some(atlas) = &self.outcome.atlas {
            let mut text = header;
            text.push_str(&format!(" · classification {}", atlas.resolution.label()));
            text.push('\n');
            text.push_str(&atlas.model_body());
            return truncate_bytes(&text, max_bytes);
        }
        let mut body = header;
        body.push('\n');
        if let Some(search) = &self.outcome.search {
            if search.matches.is_empty() && self.outcome.status.is_success() {
                // An empty success is not a failure, and it is worth saying
                // what was actually covered so the next query can improve.
                body.push_str(&format!(
                    "No matches for {:?} in {} file(s) ({} skipped: binary, non-UTF-8, \
                     unreadable or excluded). Try a shorter literal, a different case \
                     setting, a narrower path or a glob filter.\n",
                    search.query, search.files_searched, search.files_skipped
                ));
            }
            body.push_str(&consolidated_search(search));
        } else {
            for line in self.outcome.detail_lines() {
                body.push_str(&line);
                body.push('\n');
            }
        }
        if let Some(failure) = &self.outcome.failure {
            body.push_str(&format!("({failure})\n"));
        }
        truncate_bytes(&body, max_bytes)
    }
}

/// One bounded, single-line rendering of a tool failure.
pub fn bounded_failure(failure: &crate::tools::ToolFailure) -> String {
    let text = failure.to_string().replace(['\n', '\r'], " ");
    let mut bounded: String = text.chars().take(120).collect();
    if text.chars().count() > 120 {
        bounded.push('…');
    }
    bounded
}

/// Cut to `max_bytes` on a character boundary. A truncation marker is added
/// when it fits; the result is always valid UTF-8 and never longer than the
/// request (unless a single character is wider than the budget).
pub fn truncate_bytes(text: &str, max_bytes: u64) -> String {
    if text.len() as u64 <= max_bytes {
        return text.to_string();
    }
    let max = max_bytes as usize;
    let marker = "\n… [observation truncated]";
    let (room, marker) = if max > marker.len() {
        (max - marker.len(), marker)
    } else {
        (max, "")
    };
    let mut end = room.min(text.len());
    while end > 0 && !text.is_char_boundary(end) {
        end -= 1;
    }
    format!("{}{}", &text[..end], marker)
}

/// One file's merged context block: overlapping ranges are printed once.
#[derive(Debug, Default)]
struct Block {
    path: String,
    first: usize,
    last: usize,
    lines: std::collections::BTreeMap<usize, String>,
    marks: std::collections::BTreeMap<usize, Vec<usize>>,
}

/// Render search matches with overlapping context consolidated per file.
/// Individual match locations are preserved as `line:column` markers.
pub fn consolidated_search(search: &crate::tools::search::SearchResult) -> String {
    let mut blocks: Vec<Block> = Vec::new();
    for found in &search.matches {
        let start = found
            .context_before
            .first()
            .map(|line| line.number)
            .unwrap_or(found.line);
        let end = found
            .context_after
            .last()
            .map(|line| line.number)
            .unwrap_or(found.line);
        let block = match blocks.last_mut() {
            Some(block) if block.path == found.path && start <= block.last + 1 => block,
            _ => {
                blocks.push(Block {
                    path: found.path.clone(),
                    first: start,
                    last: end,
                    ..Block::default()
                });
                blocks.last_mut().expect("just pushed")
            }
        };
        block.first = block.first.min(start);
        block.last = block.last.max(end);
        for line in &found.context_before {
            block
                .lines
                .entry(line.number)
                .or_insert_with(|| line.text.clone());
        }
        block
            .lines
            .entry(found.line)
            .or_insert_with(|| found.text.clone());
        for line in &found.context_after {
            block
                .lines
                .entry(line.number)
                .or_insert_with(|| line.text.clone());
        }
        block
            .marks
            .entry(found.line)
            .or_default()
            .push(found.column);
    }
    let mut out = String::new();
    for block in blocks {
        out.push_str(&block.path);
        out.push('\n');
        for (number, text) in &block.lines {
            match block.marks.get(number) {
                Some(columns) => {
                    let columns: Vec<String> =
                        columns.iter().map(|column| column.to_string()).collect();
                    out.push_str(&format!(
                        "> {:>5} | {}  [{}:{}]\n",
                        number,
                        text,
                        number,
                        columns.join(",")
                    ));
                }
                None => out.push_str(&format!("  {:>5} | {}\n", number, text)),
            }
        }
    }
    if search.truncated {
        out.push_str("… [search truncated]\n");
    }
    out
}

/// Whether an outcome is a failure that repeating the same call cannot fix.
pub fn is_authorization_failure(outcome: &ToolOutcome) -> bool {
    matches!(outcome.status, ToolStatus::Failed | ToolStatus::Cancelled)
        && matches!(
            outcome.failure,
            Some(crate::tools::ToolFailure::Unauthorized { .. })
                | Some(crate::tools::ToolFailure::Excluded { .. })
                | Some(crate::tools::ToolFailure::InvalidArguments { .. })
        )
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::tools::list::{ListEntry, ListEntryKind, ListResult};

    fn list_outcome() -> ToolOutcome {
        ToolOutcome {
            operation_id: String::from("op-1"),
            workspace_id: String::from("p-1"),
            tool: ToolKind::List,
            status: ToolStatus::Succeeded,
            failure: None,
            list: Some(ListResult {
                base: String::from("src"),
                depth: 1,
                entries: vec![ListEntry {
                    path: String::from("src/main.rs"),
                    kind: ListEntryKind::File,
                    size: Some(10),
                }],
                truncated: false,
            }),
            read: None,
            search: None,
            edit: None,
            atlas: None,
            stats: Default::default(),
        }
    }

    #[test]
    fn observation_content_is_addressable_and_bounded() {
        let request = ToolRequest::list(
            "op-1",
            crate::tools::ListArgs {
                path: Some(String::from("src")),
                depth: Some(1),
            },
            crate::tools::ToolLimits::listing(),
        );
        let observation =
            Observation::new("E1", Some(String::from("call_1")), request, list_outcome());
        let content = observation.model_content(4096);
        assert!(content.starts_with("[E1] list src"));
        assert!(content.contains("src/main.rs"));
        assert_eq!(
            observation.known().evidence_id,
            "E1",
            "evidence identity is host-assigned"
        );
        let tiny = observation.model_content(40);
        assert!(tiny.len() <= 40 + 40);
        assert!(tiny.contains("truncated"));
    }

    #[test]
    fn truncation_never_splits_a_character() {
        let text = "∞".repeat(100);
        let cut = truncate_bytes(&text, 20);
        assert!(cut.starts_with('∞'));
        assert!(cut.len() <= 20);
        assert_eq!(cut.chars().count(), 6, "six 3-byte characters fit in 18");
        let cut = truncate_bytes(&text, 200);
        assert!(cut.contains("truncated"), "a marker fits at this size");
        assert!(cut.len() <= 200);
    }

    fn search_outcome(
        matches: Vec<crate::tools::search::SearchMatch>,
        failure: Option<crate::tools::ToolFailure>,
    ) -> ToolOutcome {
        ToolOutcome {
            operation_id: String::from("op-2"),
            workspace_id: String::from("p-1"),
            tool: ToolKind::Search,
            status: if failure.is_some() {
                ToolStatus::Failed
            } else {
                ToolStatus::Succeeded
            },
            failure,
            list: None,
            read: None,
            search: Some(crate::tools::search::SearchResult {
                query: String::from("needle"),
                regex: false,
                case_insensitive: false,
                matches,
                files_searched: 3,
                files_skipped: 1,
                truncated: false,
            }),
            edit: None,
            atlas: None,
            stats: Default::default(),
        }
    }

    fn search_request() -> ToolRequest {
        ToolRequest::search(
            "op-2",
            crate::tools::SearchArgs {
                query: String::from("needle"),
                regex: false,
                case_insensitive: false,
                path: None,
                globs: vec![String::from("[unclosed")],
                context_lines: 0,
            },
            crate::tools::ToolLimits::search(),
        )
    }

    #[test]
    fn a_failed_search_carries_an_actionable_reason() {
        let failure = crate::tools::ToolFailure::InvalidArguments {
            message: String::from("invalid glob \"[unclosed\": unclosed character class"),
        };
        let observation = Observation::new(
            "E7",
            Some(String::from("call_7")),
            search_request(),
            search_outcome(Vec::new(), Some(failure)),
        );
        let label = observation.activity_label();
        assert!(label.contains("search failed"), "{label}");
        assert!(label.contains("unclosed character class"), "{label}");
        let content = observation.model_content(4096);
        assert!(content.contains("unclosed character class"), "{content}");
    }

    #[test]
    fn an_empty_search_says_no_matches_and_what_was_covered() {
        let observation = Observation::new(
            "E3",
            Some(String::from("call_3")),
            search_request(),
            search_outcome(Vec::new(), None),
        );
        let label = observation.activity_label();
        assert!(label.contains("no matches"), "{label}");
        assert!(label.contains("3 file(s) searched"), "{label}");
        let content = observation.model_content(4096);
        assert!(content.contains("No matches"), "{content}");
        assert!(content.contains("1 skipped"), "{content}");
        assert!(content.contains("Try a shorter literal"), "{content}");
    }

    #[test]
    fn overlapping_search_context_is_printed_once() {
        use crate::tools::search::{SearchMatch, SearchResult};
        use crate::tools::NumberedLine;
        let revision = crate::tools::SourceRevision::new(10, None);
        let found = |line: usize, column: usize, before: usize, after: usize| SearchMatch {
            path: String::from("src/a.rs"),
            line,
            column,
            text: format!("match {line}"),
            context_before: (before..line)
                .map(|number| NumberedLine {
                    number,
                    text: format!("line {number}"),
                })
                .collect(),
            context_after: (line + 1..=after)
                .map(|number| NumberedLine {
                    number,
                    text: format!("line {number}"),
                })
                .collect(),
            revision,
        };
        let view = SearchResult {
            query: String::from("match"),
            regex: false,
            case_insensitive: false,
            matches: vec![found(5, 1, 3, 7), found(6, 4, 4, 8)],
            files_searched: 1,
            files_skipped: 0,
            truncated: false,
        };
        let text = consolidated_search(&view);
        // Lines 4-7 are shared context and appear once.
        assert_eq!(text.matches("line 4").count(), 1, "{text}");
        assert_eq!(text.matches("line 7").count(), 1, "{text}");
        assert!(text.contains("[5:1]"));
        assert!(text.contains("[6:4]"));
    }
}
