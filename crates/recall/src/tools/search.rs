//! Bounded workspace text search over ignore-aware walks.

use super::scope::{AuthorizedScope, Expect};
use super::{
    display_path, looks_binary, protect_line, read_bounded, Budget, Cancellation, Executed,
    NumberedLine, SearchArgs, SourceRevision, Stop, ToolFailure, ToolLimits, ToolStats, ToolStatus,
};
use crate::project::ExclusionPolicy;
use std::path::PathBuf;

/// One match with its bounded surrounding context.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SearchMatch {
    pub path: String,
    /// 1-based line number.
    pub line: usize,
    /// 1-based column in Unicode scalar values (characters), not bytes.
    pub column: usize,
    /// The matching line, long-line protected.
    pub text: String,
    pub context_before: Vec<NumberedLine>,
    pub context_after: Vec<NumberedLine>,
    /// Observed file state; a later read returns an authoritative digest.
    pub revision: SourceRevision,
}

/// Structured search result.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SearchResult {
    pub query: String,
    pub regex: bool,
    pub case_insensitive: bool,
    pub matches: Vec<SearchMatch>,
    pub files_searched: usize,
    pub files_skipped: usize,
    pub truncated: bool,
}

impl SearchResult {
    pub fn lines(&self) -> Vec<String> {
        let mut out = Vec::new();
        let files = self
            .matches
            .iter()
            .map(|found| found.path.as_str())
            .collect::<std::collections::BTreeSet<_>>()
            .len();
        out.push(format!(
            "query {:?} · {} match(es) in {files} file(s) · {} searched",
            self.query,
            self.matches.len(),
            self.files_searched
        ));
        for found in &self.matches {
            for context in &found.context_before {
                out.push(format!("  {:>5} | {}", context.number, context.text));
            }
            out.push(format!(
                "> {:>5} | {}  [{}:{}:{}]",
                found.line, found.text, found.path, found.line, found.column
            ));
            for context in &found.context_after {
                out.push(format!("  {:>5} | {}", context.number, context.text));
            }
        }
        if self.truncated {
            out.push(String::from("… truncated; refine the query or scope"));
        }
        out
    }
}

/// Search project text with literal or regex matching.
pub(crate) fn execute(
    scope: &AuthorizedScope,
    args: &SearchArgs,
    limits: &ToolLimits,
    cancel: &Cancellation,
) -> Result<Executed, ToolFailure> {
    let budget = Budget::new(limits, cancel);
    if args.query.trim().is_empty() {
        return Err(ToolFailure::InvalidArguments {
            message: String::from("a search query is required"),
        });
    }
    let context_lines = args.context_lines.min(5);
    let matcher = build_matcher(args)?;
    let start = scope.resolve_existing(args.path.as_deref().unwrap_or("."), Expect::Any)?;
    let start_metadata = scope.symlink_metadata(&start)?;
    let single_file = start_metadata.is_file();

    let root = scope.root().to_path_buf();
    let policy = ExclusionPolicy::default();
    let mut walker = ignore::WalkBuilder::new(root.join(&start));
    walker
        .follow_links(false)
        .hidden(false)
        .parents(false)
        .git_global(false)
        .git_exclude(false)
        .require_git(false)
        .max_depth(Some(if single_file {
            1
        } else {
            limits.max_depth.max(1)
        }))
        .sort_by_file_path(|a, b| a.cmp(b));
    if !args.globs.is_empty() {
        let mut overrides = ignore::overrides::OverrideBuilder::new(&root);
        for glob in &args.globs {
            overrides
                .add(glob)
                .map_err(|error| ToolFailure::InvalidArguments {
                    message: format!("invalid glob {glob:?}: {error}"),
                })?;
        }
        let overrides = overrides
            .build()
            .map_err(|error| ToolFailure::InvalidArguments {
                message: format!("invalid glob filter: {error}"),
            })?;
        walker.overrides(overrides);
    }
    {
        let root = root.clone();
        let policy = policy.clone();
        walker.filter_entry(move |entry| match entry.path().strip_prefix(&root) {
            Ok(relative) => !policy.is_excluded(relative),
            Err(_) => false,
        });
    }

    let mut matches = Vec::new();
    let mut stats = ToolStats::default();
    let mut files_searched = 0usize;
    let mut files_skipped = 0usize;
    let mut truncated = false;
    let mut stop: Option<Stop> = None;

    'files: for item in walker.build() {
        if let Err(reason) = budget.check() {
            stop = Some(reason);
            break;
        }
        if stats.files_visited >= limits.max_files {
            truncated = true;
            break;
        }
        let entry = match item {
            Ok(entry) => entry,
            Err(_) => {
                files_skipped += 1;
                stats.files_skipped += 1;
                continue;
            }
        };
        if !entry.file_type().is_some_and(|kind| kind.is_file()) {
            continue;
        }
        let relative: PathBuf = match entry.path().strip_prefix(&root) {
            Ok(relative) => relative.to_path_buf(),
            Err(_) => {
                files_skipped += 1;
                stats.files_skipped += 1;
                continue;
            }
        };
        if policy.is_excluded(&relative) {
            continue;
        }
        stats.files_visited += 1;
        let remaining_scan = limits.max_bytes_scanned.saturating_sub(stats.bytes_scanned);
        if remaining_scan == 0 {
            truncated = true;
            break;
        }
        let (mut file, metadata) = match scope.open_file(&relative) {
            Ok(opened) => opened,
            Err(ToolFailure::PermissionDenied { .. }) | Err(ToolFailure::NotFound { .. }) => {
                files_skipped += 1;
                stats.files_skipped += 1;
                continue;
            }
            Err(failure) => return Err(failure),
        };
        let revision = SourceRevision::new(
            metadata.len(),
            metadata.modified().ok().map(|time| time.into_std()),
        );
        let (bytes, more) = read_bounded(&mut file, remaining_scan, &budget)?;
        stats.bytes_scanned += bytes.len() as u64;
        if more {
            truncated = true;
        }
        if looks_binary(&bytes) {
            files_skipped += 1;
            stats.files_skipped += 1;
            continue;
        }
        let text = match std::str::from_utf8(&bytes) {
            Ok(text) => text,
            Err(_) => {
                files_skipped += 1;
                stats.files_skipped += 1;
                continue;
            }
        };
        files_searched += 1;
        let all: Vec<&str> = text.lines().collect();
        let display_path = display_path(&relative);
        for (index, line) in all.iter().enumerate() {
            if index % 64 == 0 {
                if let Err(reason) = budget.check() {
                    stop = Some(reason);
                    break 'files;
                }
            }
            let line_number = index + 1;
            for found in matcher.find_iter(line) {
                if let Err(reason) = budget.check() {
                    stop = Some(reason);
                    break 'files;
                }
                if matches.len() >= limits.max_results {
                    truncated = true;
                    break 'files;
                }
                let column = line[..found.start()].chars().count() + 1;
                let (text, _) = protect_line(line, limits.max_line_width);
                let context_before =
                    context(&all, index, context_lines, true, limits.max_line_width);
                let context_after =
                    context(&all, index, context_lines, false, limits.max_line_width);
                let cost = text.len() as u64
                    + context_before
                        .iter()
                        .chain(context_after.iter())
                        .map(|line| line.text.len() as u64 + 7)
                        .sum::<u64>()
                    + display_path.len() as u64
                    + 24;
                if stats.bytes_returned + cost > limits.max_bytes_returned {
                    truncated = true;
                    break 'files;
                }
                stats.bytes_returned += cost;
                matches.push(SearchMatch {
                    path: display_path.clone(),
                    line: line_number,
                    column,
                    text,
                    context_before,
                    context_after,
                    revision,
                });
            }
        }
    }

    stats.result_count = matches.len();
    stats.truncated = truncated;
    stats.cancelled = stop == Some(Stop::Cancelled);
    let result = SearchResult {
        query: args.query.clone(),
        regex: args.regex,
        case_insensitive: args.case_insensitive,
        matches,
        files_searched,
        files_skipped,
        truncated,
    };
    let mut executed = Executed::empty(
        if truncated {
            ToolStatus::Partial
        } else {
            ToolStatus::Succeeded
        },
        stats,
    );
    executed.search = Some(result);
    if let Some(stop) = stop {
        executed.stats.cancelled = stop == Stop::Cancelled;
        executed.failure = Some(Budget::stop_failure(stop));
        executed.status = match stop {
            Stop::Cancelled => ToolStatus::Cancelled,
            Stop::Deadline => ToolStatus::Partial,
        };
        if executed
            .search
            .as_ref()
            .is_some_and(|search| search.matches.is_empty())
        {
            return Err(Budget::stop_failure(stop));
        }
    }
    Ok(executed)
}

fn build_matcher(args: &SearchArgs) -> Result<regex::Regex, ToolFailure> {
    let pattern = if args.regex {
        args.query.clone()
    } else {
        regex::escape(&args.query)
    };
    regex::RegexBuilder::new(&pattern)
        .case_insensitive(args.case_insensitive)
        .size_limit(10 * 1024 * 1024)
        .dfa_size_limit(10 * 1024 * 1024)
        .build()
        .map_err(|error| ToolFailure::InvalidArguments {
            message: format!("invalid search pattern: {error}"),
        })
}

fn context(
    all: &[&str],
    index: usize,
    count: usize,
    before: bool,
    width: usize,
) -> Vec<NumberedLine> {
    if count == 0 {
        return Vec::new();
    }
    let (start, end) = if before {
        (index.saturating_sub(count), index)
    } else {
        (index + 1, (index + 1 + count).min(all.len()))
    };
    (start..end)
        .map(|position| {
            let (text, _) = protect_line(all[position], width);
            NumberedLine {
                number: position + 1,
                text,
            }
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::super::scope::tests::{scope_for, workspace, write};
    use super::*;
    use std::path::Path;

    fn args(query: &str) -> SearchArgs {
        SearchArgs {
            query: query.to_string(),
            regex: false,
            case_insensitive: false,
            path: None,
            globs: Vec::new(),
            context_lines: 1,
        }
    }

    fn search(dir: &Path, args: SearchArgs) -> Result<Executed, ToolFailure> {
        let scope = scope_for(dir);
        execute(&scope, &args, &ToolLimits::search(), &Cancellation::new())
    }

    fn project(dir: &Path) {
        write(dir, "src/a.rs", b"fn alpha() {\n    let needle = 1;\n}\n");
        write(dir, "src/b.rs", b"fn beta() {}\n");
        write(
            dir,
            "docs/notes.md",
            b"the needle appears here\nand again: needle\n",
        );
        write(dir, "target/debug/junk.rs", b"needle in build output\n");
        write(dir, ".env", b"NEEDLE=secret\n");
        write(dir, "binary.bin", &[0x00, 0x6e, 0x65, 0x65]);
    }

    #[test]
    fn finds_literal_matches_with_line_and_column() {
        let (dir, _workspace) = workspace("search-basic");
        project(&dir);
        let result = search(&dir, args("needle")).unwrap().search.unwrap();
        let summary: Vec<(String, usize, usize)> = result
            .matches
            .iter()
            .map(|found| (found.path.clone(), found.line, found.column))
            .collect();
        assert_eq!(
            summary,
            vec![
                (String::from("docs/notes.md"), 1, 5),
                (String::from("docs/notes.md"), 2, 12),
                (String::from("src/a.rs"), 2, 9),
            ],
            "deterministic file order, excluded content absent, binary skipped"
        );
        assert_eq!(result.files_searched, 3);
        std::fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn context_lines_surround_each_match() {
        let (dir, _workspace) = workspace("search-context");
        write(&dir, "a.txt", b"one\ntwo needle\nthree\nfour\n");
        let result = search(&dir, args("needle")).unwrap().search.unwrap();
        let found = &result.matches[0];
        assert_eq!(
            found.context_before,
            vec![NumberedLine {
                number: 1,
                text: String::from("one")
            }]
        );
        assert_eq!(
            found.context_after,
            vec![NumberedLine {
                number: 3,
                text: String::from("three")
            }]
        );
        std::fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn case_sensitivity_and_regex_are_explicit() {
        let (dir, _workspace) = workspace("search-case");
        write(&dir, "a.txt", b"Needle\nneedle\n");
        let sensitive = search(&dir, args("needle")).unwrap().search.unwrap();
        assert_eq!(sensitive.matches.len(), 1);
        let mut insensitive = args("needle");
        insensitive.case_insensitive = true;
        let both = search(&dir, insensitive).unwrap().search.unwrap();
        assert_eq!(both.matches.len(), 2);

        let mut regex = args(r"ne+dle");
        regex.regex = true;
        assert_eq!(
            search(&dir, regex).unwrap().search.unwrap().matches.len(),
            1
        );
        let mut invalid = args("(unclosed");
        invalid.regex = true;
        assert!(matches!(
            search(&dir, invalid),
            Err(ToolFailure::InvalidArguments { .. })
        ));
        // A literal query with regex metacharacters is matched literally.
        write(&dir, "meta.txt", b"a.b\naxb\n");
        assert_eq!(
            search(&dir, args("a.b"))
                .unwrap()
                .search
                .unwrap()
                .matches
                .len(),
            1
        );
        std::fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn glob_filters_and_subdirectory_scope() {
        let (dir, _workspace) = workspace("search-glob");
        project(&dir);
        let mut filtered = args("needle");
        filtered.globs = vec![String::from("*.md")];
        let result = search(&dir, filtered).unwrap().search.unwrap();
        assert!(result
            .matches
            .iter()
            .all(|found| found.path.ends_with(".md")));
        assert_eq!(result.matches.len(), 2);

        let mut scoped = args("needle");
        scoped.path = Some(String::from("src"));
        let result = search(&dir, scoped).unwrap().search.unwrap();
        assert!(result
            .matches
            .iter()
            .all(|found| found.path.starts_with("src/")));
        assert_eq!(result.matches.len(), 1);
        std::fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn single_file_scope_works() {
        let (dir, _workspace) = workspace("search-file");
        project(&dir);
        let mut scoped = args("needle");
        scoped.path = Some(String::from("src/a.rs"));
        let result = search(&dir, scoped).unwrap().search.unwrap();
        assert_eq!(result.matches.len(), 1);
        assert_eq!(result.matches[0].path, "src/a.rs");
        std::fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn result_limits_truncate_explicitly() {
        let (dir, _workspace) = workspace("search-limits");
        let content: String = (0..50).map(|index| format!("needle {index}\n")).collect();
        write(&dir, "many.txt", content.as_bytes());
        let mut limits = ToolLimits::search();
        limits.max_results = 3;
        let scope = scope_for(&dir);
        let executed = execute(&scope, &args("needle"), &limits, &Cancellation::new()).unwrap();
        assert_eq!(executed.status, ToolStatus::Partial);
        assert!(executed.stats.truncated);
        assert_eq!(executed.search.unwrap().matches.len(), 3);
        std::fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn cancellation_and_deadline_stop_the_walk() {
        let (dir, _workspace) = workspace("search-cancel");
        for index in 0..50 {
            write(&dir, &format!("f{index}.txt"), b"needle\n");
        }
        let cancel = Cancellation::new();
        cancel.cancel();
        let scope = scope_for(&dir);
        assert!(matches!(
            execute(&scope, &args("needle"), &ToolLimits::search(), &cancel),
            Err(ToolFailure::Cancelled)
        ));

        let mut limits = ToolLimits::search();
        limits.deadline = Some(std::time::Duration::ZERO);
        assert!(matches!(
            execute(&scope, &args("needle"), &limits, &Cancellation::new()),
            Err(ToolFailure::DeadlineExceeded)
        ));
        std::fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn no_match_is_an_empty_success() {
        let (dir, _workspace) = workspace("search-none");
        project(&dir);
        let result = search(&dir, args("zzz-not-there"));
        let result = result.unwrap().search.unwrap();
        assert!(result.matches.is_empty());
        assert!(!result.truncated);
        std::fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn empty_query_is_invalid() {
        let (dir, _workspace) = workspace("search-empty");
        assert!(matches!(
            search(&dir, args("   ")),
            Err(ToolFailure::InvalidArguments { .. })
        ));
        std::fs::remove_dir_all(&dir).ok();
    }
}
