//! Structured, bounded diagnostics from compiler and test output.
//!
//! Compiler and test output is untrusted data: it comes from project code,
//! build scripts and macros, may contain terminal control sequences, absolute
//! paths or secrets, and can be arbitrarily large. This module turns it into a
//! typed, bounded set of findings that a terminal can render and a later
//! repair step could consume - never by echoing the raw stream.
//!
//! Rust diagnostics are read from cargo's JSON message stream
//! (`--message-format=json`) rather than scraped from human text; the libtest
//! summary and panic locations are parsed from the test harness output, and a
//! minimal fallback understands plain `error:` / `warning:` / `-->` lines.
//! Every path is made workspace-relative (an outside path is withheld), every
//! string is sanitized and byte-bounded, and the number of findings is capped.

use serde_json::Value;
use std::path::{Path, PathBuf};

/// How a finding is classified.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum DiagnosticSeverity {
    Error,
    Warning,
    Note,
    Help,
}

impl DiagnosticSeverity {
    pub fn label(self) -> &'static str {
        match self {
            DiagnosticSeverity::Error => "error",
            DiagnosticSeverity::Warning => "warning",
            DiagnosticSeverity::Note => "note",
            DiagnosticSeverity::Help => "help",
        }
    }
}

/// Where a finding came from.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DiagnosticCategory {
    Compiler,
    Test,
    BuildScript,
    Cargo,
    Dependency,
    Format,
    Other,
}

impl DiagnosticCategory {
    pub fn label(self) -> &'static str {
        match self {
            DiagnosticCategory::Compiler => "compiler",
            DiagnosticCategory::Test => "test",
            DiagnosticCategory::BuildScript => "build script",
            DiagnosticCategory::Cargo => "cargo",
            DiagnosticCategory::Dependency => "dependency",
            DiagnosticCategory::Format => "formatting",
            DiagnosticCategory::Other => "other",
        }
    }
}

/// One bounded finding. Paths are workspace-relative, text is sanitized.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StructuredDiagnostic {
    pub severity: DiagnosticSeverity,
    pub code: Option<String>,
    pub path: Option<String>,
    pub line: Option<u32>,
    pub column: Option<u32>,
    pub message: String,
    pub notes: Vec<String>,
    pub test_name: Option<String>,
    pub category: DiagnosticCategory,
}

impl StructuredDiagnostic {
    /// One compact line for a terminal list.
    pub fn line(&self) -> String {
        let mut text = String::new();
        if let Some(path) = &self.path {
            text.push_str(path);
            if let Some(line) = self.line {
                text.push(':');
                text.push_str(&line.to_string());
                if let Some(column) = self.column {
                    text.push(':');
                    text.push_str(&column.to_string());
                }
            }
            text.push_str(": ");
        }
        text.push_str(&self.message);
        text
    }
}

/// The libtest totals, when the test harness ran.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct TestSummary {
    pub passed: u32,
    pub failed: u32,
    pub ignored: u32,
}

impl TestSummary {
    /// Tests the harness actually discovered. A harness that ran zero tests is
    /// a vacuous success, never evidence that the tests passed.
    pub fn discovered(&self) -> u32 {
        self.passed + self.failed + self.ignored
    }
}

/// A cargo-level problem that is not a compiler diagnostic.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CargoProblem {
    MissingDependency,
    UnsupportedProject,
    Manifest,
    /// The host-built command line itself was rejected by cargo or the tool it
    /// forwarded to (an unknown option, an unexpected argument). This is an
    /// infrastructure defect, never something the proposed source can fix.
    Invocation,
    Other,
}

/// Bounds for one parse.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct DiagnosticLimits {
    pub max_items: usize,
    pub max_message_bytes: usize,
    pub max_notes: usize,
}

impl DiagnosticLimits {
    pub fn defaults() -> Self {
        Self {
            max_items: 200,
            max_message_bytes: 2_048,
            max_notes: 8,
        }
    }
}

impl Default for DiagnosticLimits {
    fn default() -> Self {
        Self::defaults()
    }
}

/// Everything the parser learned from one execution's output.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct DiagnosticSet {
    pub items: Vec<StructuredDiagnostic>,
    /// Findings seen before the bound, including dropped ones.
    pub total: usize,
    pub truncated: bool,
    pub errors: usize,
    pub warnings: usize,
    /// The cargo build's final verdict, when it reported one.
    pub build_finished: Option<bool>,
    /// The libtest summary, when the harness ran.
    pub test_summary: Option<TestSummary>,
    /// Names of failing tests, bounded.
    pub failed_tests: Vec<String>,
    /// What cargo itself complained about, when it was not a compile error.
    pub cargo_problem: Option<CargoProblem>,
}

impl DiagnosticSet {
    pub fn has_errors(&self) -> bool {
        self.errors > 0 || self.test_summary.is_some_and(|summary| summary.failed > 0)
    }

    pub fn summary_line(&self) -> String {
        let mut parts = vec![format!("{} error(s)", self.errors)];
        if self.warnings > 0 {
            parts.push(format!("{} warning(s)", self.warnings));
        }
        if let Some(tests) = self.test_summary {
            parts.push(format!(
                "{} test(s) passed, {} failed, {} ignored",
                tests.passed, tests.failed, tests.ignored
            ));
        }
        if self.truncated {
            parts.push(format!("(showing {})", self.items.len()));
        }
        parts.join(" · ")
    }

    /// The first few findings, already bounded and sanitized.
    pub fn preview(&self, count: usize) -> Vec<String> {
        self.items
            .iter()
            .take(count)
            .map(StructuredDiagnostic::line)
            .collect()
    }
}

/// Parse one execution's stdout and stderr. `root` is the snapshot root that
/// absolute paths are made relative to.
pub fn parse_output(
    stdout: &str,
    stderr: &str,
    root: &Path,
    limits: &DiagnosticLimits,
) -> DiagnosticSet {
    let mut parser = Parser {
        root: root.to_path_buf(),
        limits: *limits,
        set: DiagnosticSet::default(),
        seen: std::collections::BTreeSet::new(),
        current_test: None,
        in_failures: false,
    };
    for line in stdout.lines().chain(stderr.lines()) {
        parser.line(line);
    }
    parser.set
}

struct Parser {
    root: PathBuf,
    limits: DiagnosticLimits,
    set: DiagnosticSet,
    seen: std::collections::BTreeSet<String>,
    current_test: Option<String>,
    in_failures: bool,
}

impl Parser {
    fn line(&mut self, line: &str) {
        let trimmed = line.trim_end();
        if trimmed.trim_start().starts_with('{') {
            if let Ok(value) = serde_json::from_str::<Value>(trimmed) {
                self.json(value);
                return;
            }
        }
        self.text(trimmed);
    }

    fn json(&mut self, value: Value) {
        match value.get("reason").and_then(Value::as_str) {
            Some("compiler-message") => {
                if let Some(message) = value.get("message") {
                    self.compiler_message(message);
                }
            }
            Some("build-finished") => {
                self.set.build_finished = value.get("success").and_then(Value::as_bool);
            }
            _ => {}
        }
    }

    fn compiler_message(&mut self, message: &Value) {
        let severity = match message.get("level").and_then(Value::as_str) {
            Some("error") => DiagnosticSeverity::Error,
            Some("warning") => DiagnosticSeverity::Warning,
            Some("help") => DiagnosticSeverity::Help,
            _ => DiagnosticSeverity::Note,
        };
        let text = message
            .get("message")
            .and_then(Value::as_str)
            .unwrap_or_default();
        let code = message
            .get("code")
            .and_then(|code| code.get("code"))
            .and_then(Value::as_str)
            .map(str::to_string);
        let spans = message
            .get("spans")
            .and_then(Value::as_array)
            .cloned()
            .unwrap_or_default();
        let span = spans
            .iter()
            .find(|span| span.get("is_primary").and_then(Value::as_bool) == Some(true))
            .or_else(|| spans.first());
        let (path, line, column) = match span {
            Some(span) => (
                span.get("file_name")
                    .and_then(Value::as_str)
                    .and_then(|name| self.normalize_path(name)),
                span.get("line_start")
                    .and_then(Value::as_u64)
                    .map(|n| n as u32),
                span.get("column_start")
                    .and_then(Value::as_u64)
                    .map(|n| n as u32),
            ),
            None => (None, None, None),
        };
        let category = if code.as_deref() == Some("custom-build") {
            DiagnosticCategory::BuildScript
        } else {
            DiagnosticCategory::Compiler
        };
        let mut notes = Vec::new();
        if let Some(children) = message.get("children").and_then(Value::as_array) {
            for child in children {
                if let Some(text) = child.get("message").and_then(Value::as_str) {
                    let text = sanitize(text, self.limits.max_message_bytes);
                    if notes.len() < self.limits.max_notes {
                        notes.push(text);
                    }
                }
            }
        }
        self.push(StructuredDiagnostic {
            severity,
            code,
            path,
            line,
            column,
            message: sanitize(text, self.limits.max_message_bytes),
            notes,
            test_name: None,
            category,
        });
    }

    fn text(&mut self, line: &str) {
        let trimmed = line.trim();
        // libtest summary.
        if let Some(rest) = trimmed.strip_prefix("test result:") {
            let rest = rest.trim_start();
            let (verdict, rest) = match rest.split_once('.') {
                Some((verdict, rest)) => (verdict, rest),
                None => (rest, ""),
            };
            let mut summary = TestSummary::default();
            for part in rest.split(';') {
                let part = part.trim();
                let mut words = part.split_whitespace();
                if let (Some(count), Some(what)) = (words.next(), words.next()) {
                    if let Ok(count) = count.parse::<u32>() {
                        match what {
                            "passed" => summary.passed = count,
                            "failed" => summary.failed = count,
                            "ignored" => summary.ignored = count,
                            _ => {}
                        }
                    }
                }
            }
            let _ = verdict;
            // One summary per test target (unit tests, integration tests,
            // doctests): the totals are the whole run, not the last target.
            let merged = self.set.test_summary.get_or_insert(TestSummary::default());
            merged.passed += summary.passed;
            merged.failed += summary.failed;
            merged.ignored += summary.ignored;
            self.in_failures = false;
            self.current_test = None;
            return;
        }
        // "test name ... ok|FAILED|ignored"
        if let Some(rest) = trimmed.strip_prefix("test ") {
            if let Some((name, verdict)) = rest.rsplit_once(" ... ") {
                let verdict = verdict.trim();
                if verdict == "FAILED" {
                    self.note_failed_test(name);
                }
                return;
            }
        }
        if trimmed == "failures:" {
            self.in_failures = true;
            return;
        }
        if self.in_failures {
            if trimmed.is_empty() {
                self.in_failures = false;
            } else if !trimmed.contains(':') || trimmed.ends_with("stdout ----") {
                // The indented list of failing test names.
                if !trimmed.starts_with("----") {
                    self.note_failed_test(trimmed);
                }
            }
            if trimmed.starts_with("----") {
                self.in_failures = false;
            }
        }
        // "---- name stdout ----"
        if let Some(rest) = trimmed.strip_prefix("---- ") {
            if let Some(name) = rest.strip_suffix(" stdout ----") {
                self.current_test = Some(name.to_string());
                return;
            }
        }
        // Panic location: "thread 'x' panicked at src/lib.rs:12:5:"
        if let Some(position) = trimmed.find("panicked at ") {
            let location = &trimmed[position + "panicked at ".len()..];
            let location = location.trim_end_matches(':');
            if let Some((path, line, column)) = parse_location(location) {
                let path = self.normalize_path(&path);
                self.push(StructuredDiagnostic {
                    severity: DiagnosticSeverity::Error,
                    code: None,
                    path,
                    line: Some(line),
                    column: Some(column),
                    message: format!(
                        "test {:?} panicked",
                        self.current_test.as_deref().unwrap_or("unknown")
                    ),
                    notes: Vec::new(),
                    test_name: self.current_test.clone(),
                    category: DiagnosticCategory::Test,
                });
            }
            return;
        }
        // Plain rustc fallback: "error: ...", "warning: ...", "--> path:line:col".
        if let Some(rest) = trimmed.strip_prefix("error") {
            if let Some(message) = rest.strip_prefix(": ") {
                self.cargo_or_compiler(message);
                return;
            }
            if let Some(bracketed) = rest.strip_prefix('[') {
                if let Some((code, message)) = bracketed.split_once("]: ") {
                    self.push(StructuredDiagnostic {
                        severity: DiagnosticSeverity::Error,
                        code: Some(code.to_string()),
                        path: None,
                        line: None,
                        column: None,
                        message: sanitize(message, self.limits.max_message_bytes),
                        notes: Vec::new(),
                        test_name: None,
                        category: DiagnosticCategory::Compiler,
                    });
                    return;
                }
            }
        }
        if let Some(message) = trimmed.strip_prefix("warning: ") {
            self.push(StructuredDiagnostic {
                severity: DiagnosticSeverity::Warning,
                code: None,
                path: None,
                line: None,
                column: None,
                message: sanitize(message, self.limits.max_message_bytes),
                notes: Vec::new(),
                test_name: None,
                category: DiagnosticCategory::Compiler,
            });
            return;
        }
        if let Some(rest) = trimmed.strip_prefix("--> ") {
            if let Some((path, line, column)) = parse_location(rest) {
                let path = self.normalize_path(&path);
                if let Some(last) = self.set.items.last_mut() {
                    if last.path.is_none() {
                        last.path = path;
                        last.line = Some(line);
                        last.column = Some(column);
                    }
                }
            }
            return;
        }
        // Formatting differences: "Diff in <path> at line N:".
        if let Some(rest) = trimmed.strip_prefix("Diff in ") {
            if let Some((path, line)) = rest.split_once(" at line ") {
                let line = line.trim_end_matches(':').parse::<u32>().ok();
                self.push(StructuredDiagnostic {
                    severity: DiagnosticSeverity::Error,
                    code: None,
                    path: self.normalize_path(path),
                    line,
                    column: None,
                    message: String::from("formatting differs from rustfmt"),
                    notes: Vec::new(),
                    test_name: None,
                    category: DiagnosticCategory::Format,
                });
            }
        }
    }

    /// A cargo-level `error: ...` line from plain stderr.
    fn cargo_or_compiler(&mut self, message: &str) {
        let lower = message.to_ascii_lowercase();
        if lower.contains("no matching package named")
            || lower.contains("failed to get")
            || lower.contains("failed to download")
            || lower.contains("not found in registry")
            || lower.contains("no matching package")
        {
            self.set.cargo_problem = Some(CargoProblem::MissingDependency);
            self.push(StructuredDiagnostic {
                severity: DiagnosticSeverity::Error,
                code: None,
                path: None,
                line: None,
                column: None,
                message: sanitize(message, self.limits.max_message_bytes),
                notes: Vec::new(),
                test_name: None,
                category: DiagnosticCategory::Dependency,
            });
            return;
        }
        if lower.contains("could not find `cargo.toml`")
            || lower.contains("no targets specified")
            || lower.contains("no test target named")
        {
            self.set.cargo_problem = Some(CargoProblem::UnsupportedProject);
        } else if lower.contains("failed to parse manifest")
            || lower.contains("manifest path")
            || lower.contains("invalid manifest")
        {
            self.set.cargo_problem = Some(CargoProblem::Manifest);
        } else if lower.contains("unexpected argument")
            || lower.contains("unrecognized option")
            || lower.contains("unknown option")
            || lower.contains("found argument")
            || lower.contains("invalid value")
            || lower.contains("cannot be used with")
            || lower.contains("requires a value")
            || lower.contains("no such command")
            || lower.contains("is not installed")
        {
            self.set.cargo_problem = Some(CargoProblem::Invocation);
        }
        self.push(StructuredDiagnostic {
            severity: DiagnosticSeverity::Error,
            code: None,
            path: None,
            line: None,
            column: None,
            message: sanitize(message, self.limits.max_message_bytes),
            notes: Vec::new(),
            test_name: None,
            category: DiagnosticCategory::Cargo,
        });
    }

    fn note_failed_test(&mut self, name: &str) {
        if self.set.failed_tests.len() < 64 && !self.set.failed_tests.iter().any(|n| n == name) {
            self.set.failed_tests.push(name.to_string());
        }
    }

    fn push(&mut self, diagnostic: StructuredDiagnostic) {
        match diagnostic.severity {
            DiagnosticSeverity::Error => self.set.errors += 1,
            DiagnosticSeverity::Warning => self.set.warnings += 1,
            _ => {}
        }
        self.set.total += 1;
        let key = format!(
            "{:?}|{}|{}|{:?}|{:?}|{}",
            diagnostic.severity,
            diagnostic.code.as_deref().unwrap_or(""),
            diagnostic.path.as_deref().unwrap_or(""),
            diagnostic.line,
            diagnostic.column,
            diagnostic.message
        );
        if !self.seen.insert(key) {
            return;
        }
        if self.set.items.len() >= self.limits.max_items {
            self.set.truncated = true;
            return;
        }
        self.set.items.push(diagnostic);
    }

    /// Keep only workspace-relative paths; an outside path is withheld.
    fn normalize_path(&self, name: &str) -> Option<String> {
        normalize_path(name, &self.root)
    }
}

/// `path:line:column` (the trailing text may be a message).
fn parse_location(text: &str) -> Option<(String, u32, u32)> {
    // Windows drive letters contain ':' - split from the right.
    let mut parts = text.rsplitn(3, ':');
    let column = parts.next()?.trim().parse::<u32>().ok()?;
    let line = parts.next()?.trim().parse::<u32>().ok()?;
    let path = parts.next()?.trim().to_string();
    if path.is_empty() {
        return None;
    }
    Some((path, line, column))
}

/// Normalize a diagnostic path. Absolute paths under `root` become relative;
/// anything outside is withheld (the caller renders it as unknown), so a
/// toolchain or user path never reaches the transcript.
pub fn normalize_path(name: &str, root: &Path) -> Option<String> {
    let path = Path::new(name);
    let relative = if path.is_absolute() {
        match path.strip_prefix(root) {
            Ok(relative) => relative.to_path_buf(),
            Err(_) => return None,
        }
    } else {
        path.to_path_buf()
    };
    let text = relative
        .components()
        .filter(|component| !matches!(component, std::path::Component::CurDir))
        .map(|component| component.as_os_str().to_string_lossy().into_owned())
        .collect::<Vec<_>>()
        .join("/");
    if text.is_empty() {
        None
    } else {
        Some(text)
    }
}

/// Remove terminal control sequences and bound the length.
///
/// Compiler output can contain escape sequences (from macros, build scripts
/// or a hostile source file) and is rendered into a terminal: it is data, and
/// is treated as such.
pub fn sanitize(text: &str, max_bytes: usize) -> String {
    let mut output = String::new();
    let mut chars = text.chars().peekable();
    while let Some(character) = chars.next() {
        if character == '\u{1b}' {
            match chars.peek() {
                // CSI: ESC [ ... final byte @-~
                Some('[') => {
                    chars.next();
                    for next in chars.by_ref() {
                        if ('@'..='~').contains(&next) {
                            break;
                        }
                    }
                }
                // OSC: ESC ] ... BEL or ESC \
                Some(']') => {
                    chars.next();
                    while let Some(next) = chars.next() {
                        if next == '\u{7}' {
                            break;
                        }
                        if next == '\u{1b}' && chars.peek() == Some(&'\\') {
                            chars.next();
                            break;
                        }
                    }
                }
                _ => {
                    chars.next();
                }
            }
            continue;
        }
        if character.is_control() && character != '\n' && character != '\t' {
            continue;
        }
        output.push(character);
    }
    let trimmed = output.trim();
    if trimmed.len() <= max_bytes {
        return trimmed.to_string();
    }
    let mut end = max_bytes;
    while end > 0 && !trimmed.is_char_boundary(end) {
        end -= 1;
    }
    format!("{}…", &trimmed[..end])
}

#[cfg(test)]
mod tests {
    use super::*;

    fn root() -> PathBuf {
        if cfg!(windows) {
            PathBuf::from("C:/work/snapshot")
        } else {
            PathBuf::from("/work/snapshot")
        }
    }

    #[test]
    fn control_sequences_are_removed_and_text_is_bounded() {
        let text = "\u{1b}[31mred\u{1b}[0m plain\u{7}end";
        assert_eq!(sanitize(text, 100), "red plainend");
        let bounded = sanitize(&"x".repeat(100), 10);
        assert!(bounded.ends_with('…'));
        assert!(bounded.len() <= 14);
        // Multi-byte characters are never split.
        let unicode = sanitize(&"é".repeat(50), 7);
        assert!(unicode.is_char_boundary(unicode.len() - '…'.len_utf8()));
    }

    #[test]
    fn rustc_json_becomes_typed_findings_with_relative_paths() {
        let file = root().join("src").join("main.rs");
        let line = format!(
            r#"{{"reason":"compiler-message","message":{{"code":{{"code":"E0308"}},"level":"error","message":"mismatched types","spans":[{{"file_name":{:?},"line_start":2,"column_start":13,"is_primary":true}}],"children":[{{"level":"note","message":"expected u32"}}]}}}}"#,
            file.display().to_string()
        );
        let finished = r#"{"reason":"build-finished","success":false}"#;
        let set = parse_output(&line, finished, &root(), &DiagnosticLimits::defaults());
        assert_eq!(set.errors, 1);
        assert_eq!(set.build_finished, Some(false));
        let item = &set.items[0];
        assert_eq!(item.code.as_deref(), Some("E0308"));
        assert_eq!(item.path.as_deref(), Some("src/main.rs"));
        assert_eq!(item.line, Some(2));
        assert_eq!(item.column, Some(13));
        assert_eq!(item.notes, vec![String::from("expected u32")]);
        assert!(!item.line().contains(&root().display().to_string()));
    }

    #[test]
    fn a_path_outside_the_workspace_is_withheld() {
        let outside = if cfg!(windows) {
            "C:/Users/someone/secret.rs"
        } else {
            "/home/someone/secret.rs"
        };
        let line = format!(
            r#"{{"reason":"compiler-message","message":{{"level":"error","message":"boom","spans":[{{"file_name":{outside:?},"line_start":1,"column_start":1,"is_primary":true}}]}}}}"#
        );
        let set = parse_output(&line, "", &root(), &DiagnosticLimits::defaults());
        assert_eq!(set.items[0].path, None);
        assert!(!set.items[0].line().contains("someone"));
    }

    #[test]
    fn test_failures_and_summaries_are_parsed() {
        let stdout = "\
running 2 tests
test tests::adds ... ok
test tests::subtracts ... FAILED

failures:

---- tests::subtracts stdout ----
thread 'tests::subtracts' panicked at src/lib.rs:12:5:
assertion `left == right` failed
  left: 5
 right: 4
note: run with `RUST_BACKTRACE=1` for a backtrace

failures:
    tests::subtracts

test result: FAILED. 1 passed; 1 failed; 0 ignored; 0 measured; 0 filtered out; finished in 0.01s
";
        let set = parse_output(stdout, "", &root(), &DiagnosticLimits::defaults());
        let summary = set.test_summary.unwrap();
        assert_eq!(summary.passed, 1);
        assert_eq!(summary.failed, 1);
        assert_eq!(set.failed_tests, vec![String::from("tests::subtracts")]);
        let panic = set
            .items
            .iter()
            .find(|item| item.category == DiagnosticCategory::Test)
            .expect("a panic finding");
        assert_eq!(panic.path.as_deref(), Some("src/lib.rs"));
        assert_eq!(panic.line, Some(12));
        assert_eq!(panic.test_name.as_deref(), Some("tests::subtracts"));
    }

    #[test]
    fn missing_dependencies_and_unsupported_projects_are_distinguished() {
        let set = parse_output(
            "",
            "error: no matching package named `serde` found\n",
            &root(),
            &DiagnosticLimits::defaults(),
        );
        assert_eq!(set.cargo_problem, Some(CargoProblem::MissingDependency));
        let set = parse_output(
            "",
            "error: could not find `Cargo.toml` in `C:\\work` or any parent directory\n",
            &root(),
            &DiagnosticLimits::defaults(),
        );
        assert_eq!(set.cargo_problem, Some(CargoProblem::UnsupportedProject));
    }

    #[test]
    fn an_invalid_tool_invocation_is_not_a_source_diagnostic() {
        // The exact clap text a misplaced cargo option produced.
        let set = parse_output(
            "",
            "error: unexpected argument '--message-format' found\n\nUsage: cargo clippy [OPTIONS] [COMMAND]...\n",
            &root(),
            &DiagnosticLimits::defaults(),
        );
        assert_eq!(set.cargo_problem, Some(CargoProblem::Invocation));
        let set = parse_output(
            "",
            "error: unrecognized option `--locked`\n",
            &root(),
            &DiagnosticLimits::defaults(),
        );
        assert_eq!(set.cargo_problem, Some(CargoProblem::Invocation));
    }

    #[test]
    fn findings_are_capped_and_deduplicated() {
        let mut lines = String::new();
        for index in 0..50 {
            lines.push_str(&format!("error: problem {index}\n"));
        }
        lines.push_str("error: problem 0\n");
        let limits = DiagnosticLimits {
            max_items: 10,
            ..DiagnosticLimits::defaults()
        };
        let set = parse_output(&lines, "", &root(), &limits);
        assert_eq!(set.items.len(), 10);
        assert!(set.truncated);
        assert_eq!(set.total, 51);
        assert_eq!(set.errors, 51);
    }

    #[test]
    fn formatting_differences_become_findings() {
        let path = root().join("src").join("lib.rs");
        let output = format!("Diff in {} at line 3:\n", path.display());
        let set = parse_output(&output, "", &root(), &DiagnosticLimits::defaults());
        assert_eq!(set.items.len(), 1);
        assert_eq!(set.items[0].category, DiagnosticCategory::Format);
        assert_eq!(set.items[0].path.as_deref(), Some("src/lib.rs"));
        assert_eq!(set.items[0].line, Some(3));
    }
}
