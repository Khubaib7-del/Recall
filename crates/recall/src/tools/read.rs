//! Bounded, numbered, source-addressable file reading.

use super::scope::{AuthorizedScope, Expect};
use super::{
    content_digest, human_bytes, looks_binary, protect_line, read_bounded, Budget, Cancellation,
    EvidenceRef, Executed, LineSpan, NumberedLine, ReadArgs, SourceRevision, ToolFailure,
    ToolLimits, ToolStats, ToolStatus,
};

/// Whether a digest covers the entire file or only the returned content.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DigestScope {
    WholeFile,
    ReturnedContent,
}

impl DigestScope {
    pub fn label(self) -> &'static str {
        match self {
            DigestScope::WholeFile => "whole file",
            DigestScope::ReturnedContent => "returned content",
        }
    }
}

/// Structured read result.
///
/// Byte semantics: `bytes_returned` counts the canonical returned content -
/// the returned line texts joined with `\n`, no trailing newline - which is
/// also what a partial-content digest covers. A whole-file digest instead
/// covers the exact file bytes (including CRLF line endings). The outcome
/// statistics report the same canonical count.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ReadResult {
    pub path: String,
    /// The range the caller asked for (after argument validation).
    pub requested: LineSpan,
    /// The range actually returned.
    pub returned: Option<LineSpan>,
    pub lines: Vec<NumberedLine>,
    /// Known only when the whole file was examined.
    pub total_lines: Option<usize>,
    pub truncated: bool,
    /// Lines shortened for width protection.
    pub long_lines_truncated: usize,
    /// Canonical bytes of the returned lines (joined with `\n`).
    pub bytes_returned: u64,
    pub digest: String,
    pub digest_scope: DigestScope,
    pub evidence: EvidenceRef,
    pub revision: SourceRevision,
}

impl ReadResult {
    pub fn lines(&self) -> Vec<String> {
        let mut out = Vec::with_capacity(self.lines.len() + 3);
        let total = self
            .total_lines
            .map(|total| format!(" of {total}"))
            .unwrap_or_default();
        let span = self
            .returned
            .map(|span| format!("{}–{}", span.start, span.end))
            .unwrap_or_else(|| String::from("none"));
        out.push(format!(
            "{} · lines {span}{total} · {} · digest {} ({})",
            self.path,
            human_bytes(self.bytes_returned),
            short_digest(&self.digest),
            self.digest_scope.label()
        ));
        let width = self
            .lines
            .iter()
            .map(|line| line.number.to_string().len())
            .max()
            .unwrap_or(1);
        for line in &self.lines {
            out.push(format!(
                "{:>width$} | {}",
                line.number,
                line.text,
                width = width
            ));
        }
        if self.long_lines_truncated > 0 {
            out.push(format!(
                "({} long line(s) shortened to fit)",
                self.long_lines_truncated
            ));
        }
        if self.truncated {
            out.push(String::from("… partial read; more content exists"));
        }
        out
    }
}

fn short_digest(digest: &str) -> String {
    digest.chars().take(12).collect()
}

/// Read a whole small file or a bounded line range.
pub(crate) fn execute(
    scope: &AuthorizedScope,
    args: &ReadArgs,
    limits: &ToolLimits,
    cancel: &Cancellation,
) -> Result<Executed, ToolFailure> {
    let budget = Budget::new(limits, cancel);
    let start = args.start_line.unwrap_or(1);
    if start == 0 {
        return Err(ToolFailure::InvalidArguments {
            message: String::from("line numbers start at 1"),
        });
    }
    if let Some(end) = args.end_line {
        if end < start {
            return Err(ToolFailure::InvalidArguments {
                message: format!("end line {end} is before start line {start}"),
            });
        }
    }
    let resolved = scope.resolve_existing(&args.path, Expect::File)?;
    let (mut file, metadata) = scope.open_file(&resolved)?;
    if metadata.len() > limits.max_bytes_scanned {
        return Err(ToolFailure::TooLarge {
            path: args.path.clone(),
            size: metadata.len(),
            limit: limits.max_bytes_scanned,
        });
    }
    let revision = SourceRevision::new(
        metadata.len(),
        metadata.modified().ok().map(|time| time.into_std()),
    );

    let (bytes, more) = read_bounded(&mut file, limits.max_bytes_returned, &budget)?;
    if looks_binary(&bytes) {
        return Err(ToolFailure::BinaryFile {
            path: args.path.clone(),
        });
    }
    // Only complete lines are decoded when the byte budget cut the file; a
    // partial trailing line would claim content we cannot verify.
    let bytes: &[u8] = if more {
        match bytes.iter().rposition(|byte| *byte == b'\n') {
            Some(index) => &bytes[..index + 1],
            None => &bytes,
        }
    } else {
        &bytes
    };
    let text = match std::str::from_utf8(bytes) {
        Ok(text) => text,
        Err(error) if more => std::str::from_utf8(&bytes[..error.valid_up_to()]).map_err(|_| {
            ToolFailure::UnsupportedEncoding {
                path: args.path.clone(),
                offset: error.valid_up_to(),
            }
        })?,
        Err(error) => {
            return Err(ToolFailure::UnsupportedEncoding {
                path: args.path.clone(),
                offset: error.valid_up_to(),
            })
        }
    };

    let requested_end = args
        .end_line
        .unwrap_or_else(|| start.saturating_add(limits.max_lines.saturating_sub(1)));
    let mut requested = LineSpan::new(start, requested_end);
    let mut truncated = more;
    if requested.line_count() > limits.max_lines {
        requested.end = start + limits.max_lines.saturating_sub(1);
        truncated = true;
    }

    let mut lines = Vec::new();
    let mut long_lines_truncated = 0;
    let mut total_lines = 0usize;
    for (index, line) in text.lines().enumerate() {
        let number = index + 1;
        total_lines = number;
        if !requested.contains(number) {
            continue;
        }
        if lines.len() >= limits.max_lines {
            truncated = true;
            break;
        }
        let (text, shortened) = protect_line(line, limits.max_line_width);
        if shortened {
            long_lines_truncated += 1;
        }
        lines.push(NumberedLine { number, text });
    }

    let returned = match (lines.first(), lines.last()) {
        (Some(first), Some(last)) => Some(LineSpan::new(first.number, last.number)),
        _ => None,
    };
    // No explicit end was requested: stopping at the line cap means more
    // content exists.
    if args.end_line.is_none() && total_lines > requested.end {
        truncated = true;
    }
    let complete = !more
        && start == 1
        && long_lines_truncated == 0
        && returned.map(|span| span.end).unwrap_or(0) == total_lines
        && requested.end >= total_lines;
    // Canonical returned content: line texts joined with '\n'. Both the
    // reported byte count and a partial-content digest cover exactly this.
    let canonical = lines
        .iter()
        .map(|line| line.text.as_str())
        .collect::<Vec<_>>()
        .join("\n");
    let bytes_returned = canonical.len() as u64;
    let digest = if complete {
        // Whole-file scope binds to the exact file bytes, CRLF included.
        content_digest(bytes)
    } else {
        content_digest(canonical.as_bytes())
    };
    let digest_scope = if complete {
        DigestScope::WholeFile
    } else {
        DigestScope::ReturnedContent
    };
    let evidence = EvidenceRef {
        path: args.path.clone(),
        digest: Some(digest.clone()),
        span: returned,
        complete,
    };
    let stats = ToolStats {
        files_visited: 1,
        bytes_scanned: bytes.len() as u64,
        bytes_returned,
        result_count: lines.len(),
        truncated,
        ..ToolStats::default()
    };

    let result = ReadResult {
        path: args.path.clone(),
        requested,
        returned,
        lines,
        total_lines: if more { None } else { Some(total_lines) },
        truncated,
        long_lines_truncated,
        bytes_returned,
        digest,
        digest_scope,
        evidence,
        revision,
    };
    let mut executed = Executed::empty(
        if truncated {
            ToolStatus::Partial
        } else {
            ToolStatus::Succeeded
        },
        stats,
    );
    executed.read = Some(result);
    Ok(executed)
}

#[cfg(test)]
mod tests {
    use super::super::scope::tests::{scope_for, write};
    use super::*;
    use std::path::Path;

    fn read(dir: &Path, args: ReadArgs) -> Result<Executed, ToolFailure> {
        let scope = scope_for(dir);
        execute(&scope, &args, &ToolLimits::reading(), &Cancellation::new())
    }

    fn args(path: &str) -> ReadArgs {
        ReadArgs {
            path: path.to_string(),
            start_line: None,
            end_line: None,
        }
    }

    #[test]
    fn whole_small_file_is_complete_and_hashed() {
        let (dir, _workspace) = super::super::scope::tests::workspace("read-whole");
        write(&dir, "src/lib.rs", b"one\ntwo\nthree\n");
        let executed = read(&dir, args("src/lib.rs")).unwrap();
        let result = executed.read.unwrap();
        assert_eq!(result.lines.len(), 3);
        assert_eq!(result.lines[0].number, 1);
        assert_eq!(result.lines[2].text, "three");
        assert_eq!(result.total_lines, Some(3));
        assert!(!result.truncated);
        assert_eq!(result.digest_scope, DigestScope::WholeFile);
        assert_eq!(result.digest, content_digest(b"one\ntwo\nthree\n"));
        assert!(result.evidence.complete);
        std::fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn line_ranges_are_one_based_inclusive_and_bounded() {
        let (dir, _workspace) = super::super::scope::tests::workspace("read-range");
        write(&dir, "a.txt", b"l1\nl2\nl3\nl4\nl5\n");
        let mut range = args("a.txt");
        range.start_line = Some(2);
        range.end_line = Some(4);
        let result = read(&dir, range).unwrap().read.unwrap();
        assert_eq!(
            result
                .lines
                .iter()
                .map(|l| l.text.as_str())
                .collect::<Vec<_>>(),
            vec!["l2", "l3", "l4"]
        );
        assert_eq!(result.returned, Some(LineSpan::new(2, 4)));
        assert_eq!(result.digest_scope, DigestScope::ReturnedContent);
        assert!(!result.evidence.complete);

        let mut bad = args("a.txt");
        bad.start_line = Some(4);
        bad.end_line = Some(2);
        assert!(matches!(
            read(&dir, bad),
            Err(ToolFailure::InvalidArguments { .. })
        ));
        let mut zero = args("a.txt");
        zero.start_line = Some(0);
        assert!(matches!(
            read(&dir, zero),
            Err(ToolFailure::InvalidArguments { .. })
        ));
        std::fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn crlf_is_displayed_cleanly_but_hashed_exactly() {
        let (dir, _workspace) = super::super::scope::tests::workspace("read-crlf");
        write(&dir, "win.txt", b"alpha\r\nbeta\r\n");
        let result = read(&dir, args("win.txt")).unwrap().read.unwrap();
        assert_eq!(result.lines[0].text, "alpha");
        assert_eq!(result.lines[1].text, "beta");
        assert_eq!(result.digest_scope, DigestScope::WholeFile);
        assert_eq!(result.digest, content_digest(b"alpha\r\nbeta\r\n"));
        std::fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn empty_file_is_a_complete_empty_read() {
        let (dir, _workspace) = super::super::scope::tests::workspace("read-empty");
        write(&dir, "empty.txt", b"");
        let result = read(&dir, args("empty.txt")).unwrap().read.unwrap();
        assert!(result.lines.is_empty());
        assert_eq!(result.total_lines, Some(0));
        assert_eq!(result.returned, None);
        assert_eq!(result.digest_scope, DigestScope::WholeFile);
        std::fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn binary_and_non_utf8_files_are_refused() {
        let (dir, _workspace) = super::super::scope::tests::workspace("read-binary");
        write(&dir, "image.bin", &[0x89, 0x50, 0x4e, 0x47, 0x00, 0x01]);
        assert!(matches!(
            read(&dir, args("image.bin")),
            Err(ToolFailure::BinaryFile { .. })
        ));
        write(&dir, "latin1.txt", &[0x61, 0xff, 0x62]);
        assert!(matches!(
            read(&dir, args("latin1.txt")),
            Err(ToolFailure::UnsupportedEncoding { offset: 1, .. })
        ));
        std::fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn byte_limits_truncate_honestly() {
        let (dir, _workspace) = super::super::scope::tests::workspace("read-bytes");
        let content: String = (0..200).map(|index| format!("line {index}\n")).collect();
        write(&dir, "long.txt", content.as_bytes());
        let mut limits = ToolLimits::reading();
        limits.max_bytes_returned = 20;
        let scope = scope_for(&dir);
        let executed = execute(&scope, &args("long.txt"), &limits, &Cancellation::new()).unwrap();
        let result = executed.read.unwrap();
        assert!(result.truncated);
        assert_eq!(result.total_lines, None, "unknown when the file was cut");
        assert_eq!(result.digest_scope, DigestScope::ReturnedContent);
        assert!(result.lines.len() < 5);
        std::fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn long_lines_are_shortened_and_counted() {
        let (dir, _workspace) = super::super::scope::tests::workspace("read-long");
        write(&dir, "one-line.txt", "x".repeat(500).as_bytes());
        let mut limits = ToolLimits::reading();
        limits.max_line_width = 40;
        let scope = scope_for(&dir);
        let result = execute(&scope, &args("one-line.txt"), &limits, &Cancellation::new())
            .unwrap()
            .read
            .unwrap();
        assert_eq!(result.long_lines_truncated, 1);
        assert_eq!(result.lines[0].text.chars().count(), 40);
        std::fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn line_limit_is_enforced() {
        let (dir, _workspace) = super::super::scope::tests::workspace("read-lines");
        let content: String = (0..100).map(|index| format!("line {index}\n")).collect();
        write(&dir, "many.txt", content.as_bytes());
        let mut limits = ToolLimits::reading();
        limits.max_lines = 5;
        let scope = scope_for(&dir);
        let result = execute(&scope, &args("many.txt"), &limits, &Cancellation::new())
            .unwrap()
            .read
            .unwrap();
        assert_eq!(result.lines.len(), 5);
        assert!(result.truncated);
        std::fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn excluded_and_missing_files_fail_closed() {
        let (dir, _workspace) = super::super::scope::tests::workspace("read-refused");
        write(&dir, ".env", b"SECRET=1\n");
        write(&dir, "dir/file.txt", b"x");
        assert!(matches!(
            read(&dir, args(".env")),
            Err(ToolFailure::Excluded { .. })
        ));
        assert!(matches!(
            read(&dir, args("dir")),
            Err(ToolFailure::NotAFile { .. })
        ));
        assert!(matches!(
            read(&dir, args("missing.txt")),
            Err(ToolFailure::NotFound { .. })
        ));
        std::fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn cancellation_is_reported() {
        let (dir, _workspace) = super::super::scope::tests::workspace("read-cancel");
        write(&dir, "a.txt", b"content\n");
        let cancel = Cancellation::new();
        cancel.cancel();
        let scope = scope_for(&dir);
        assert!(matches!(
            execute(&scope, &args("a.txt"), &ToolLimits::reading(), &cancel),
            Err(ToolFailure::Cancelled)
        ));
        std::fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn byte_accounting_is_canonical_and_consistent() {
        let (dir, _workspace) = super::super::scope::tests::workspace("read-bytes-semantics");
        write(&dir, "lf.txt", b"alpha\nbeta\n");
        write(&dir, "crlf.txt", b"alpha\r\nbeta\r\n");
        let scope = scope_for(&dir);
        let run = |path: &str, start: Option<usize>, end: Option<usize>| {
            let executed = execute(
                &scope,
                &ReadArgs {
                    path: path.to_string(),
                    start_line: start,
                    end_line: end,
                },
                &ToolLimits::reading(),
                &Cancellation::new(),
            )
            .unwrap();
            let stats = executed.stats.clone();
            (executed.read.unwrap(), stats)
        };
        let (lf, lf_stats) = run("lf.txt", None, None);
        let (crlf, crlf_stats) = run("crlf.txt", None, None);
        assert_eq!(lf.lines, crlf.lines, "CRLF is stripped for display");
        assert_eq!(lf.bytes_returned, crlf.bytes_returned, "canonical count");
        assert_eq!(lf.bytes_returned, "alpha\nbeta".len() as u64);
        assert_eq!(lf_stats.bytes_returned, lf.bytes_returned, "stats agree");
        assert_eq!(crlf_stats.bytes_returned, crlf.bytes_returned);
        assert_ne!(lf.digest, crlf.digest, "whole-file digests bind raw bytes");

        let (partial, partial_stats) = run("crlf.txt", Some(2), Some(2));
        assert_eq!(partial.bytes_returned, "beta".len() as u64);
        assert_eq!(partial.digest, content_digest(b"beta"));
        assert_eq!(partial.digest_scope, DigestScope::ReturnedContent);
        assert_eq!(partial_stats.bytes_returned, partial.bytes_returned);

        write(&dir, "unicode.txt", "héllo\n".as_bytes());
        let (unicode, unicode_stats) = run("unicode.txt", None, None);
        assert_eq!(unicode.bytes_returned, "héllo".len() as u64);
        assert!(unicode.bytes_returned > "héllo".chars().count() as u64);
        assert_eq!(unicode_stats.bytes_returned, unicode.bytes_returned);
        assert!(unicode.lines()[0].contains(&human_bytes(unicode.bytes_returned)));
        std::fs::remove_dir_all(&dir).ok();
    }
}
