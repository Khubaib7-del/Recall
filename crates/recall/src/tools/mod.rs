//! Engine-owned project tool contracts.
//!
//! Read-only capabilities - list, search and read - and the reviewed edit
//! proposal share one typed request/outcome shape. The contracts are the
//! engine's internal representation; a provider tool schema is a later
//! projection of the same types, so the execution path never depends on a
//! model's response format.
//!
//! Every request carries its operation identity, validated arguments and an
//! explicit resource budget. Every outcome reports a lifecycle status, the
//! workspace identity, bounded statistics and source-addressable evidence.

pub mod edit;
pub mod list;
pub mod read;
pub mod scope;
pub mod search;

use crate::project::relative_display;
use crate::sha256::sha256_hex;
use crate::source_graph::query::{AtlasQuery, AtlasResult};
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::Arc;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

pub use scope::{AuthorizedScope, EntryKind};

/// Cooperative cancellation shared between a caller and a running tool.
///
/// The flag is checked between bounded units of work. A blocking operating
/// system call already in progress is not interrupted - no hard cancellation
/// is claimed - but the tool stops at the next checkpoint and reports it.
#[derive(Debug, Clone, Default)]
pub struct Cancellation {
    flag: Arc<AtomicBool>,
}

impl Cancellation {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn cancel(&self) {
        self.flag.store(true, Ordering::SeqCst);
    }

    pub fn is_cancelled(&self) -> bool {
        self.flag.load(Ordering::SeqCst)
    }
}

/// The engine's project tools: three read-only inspectors, one reviewed edit
/// proposer and the Atlas source-graph queries.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum ToolKind {
    List,
    Read,
    Search,
    Edit,
    Atlas,
}

impl ToolKind {
    pub fn label(self) -> &'static str {
        match self {
            ToolKind::List => "list",
            ToolKind::Read => "read",
            ToolKind::Search => "search",
            ToolKind::Edit => "edit",
            ToolKind::Atlas => "atlas",
        }
    }

    /// The authority every tool of this kind needs. The host grants it by
    /// handing out an [`AuthorizedScope`]; a model can never grant it. Write
    /// authority is narrowed further: one edit proposal is applied only after
    /// the owner approves each patch.
    pub fn required_capability(self) -> &'static str {
        match self {
            ToolKind::List | ToolKind::Read | ToolKind::Search | ToolKind::Atlas => {
                "filesystem:project-read"
            }
            ToolKind::Edit => "filesystem:project-write",
        }
    }
}

/// Resource envelope for one operation.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ToolLimits {
    /// Wall-clock budget checked between units of work.
    pub deadline: Option<Duration>,
    /// Maximum file content bytes examined.
    pub max_bytes_scanned: u64,
    /// Maximum bytes placed in the result.
    pub max_bytes_returned: u64,
    /// Maximum directory entries or files visited.
    pub max_files: usize,
    /// Maximum result items (entries, matches).
    pub max_results: usize,
    /// Maximum directory depth for a listing.
    pub max_depth: usize,
    /// Maximum lines returned by a read.
    pub max_lines: usize,
    /// Maximum characters kept per line (long-line protection).
    pub max_line_width: usize,
}

impl ToolLimits {
    /// Bounded project listing.
    pub fn listing() -> Self {
        Self {
            deadline: Some(Duration::from_secs(5)),
            max_bytes_scanned: 0,
            max_bytes_returned: 512 * 1024,
            max_files: 10_000,
            max_results: 2_000,
            max_depth: 12,
            max_lines: 0,
            max_line_width: 500,
        }
    }

    /// Bounded file reading.
    pub fn reading() -> Self {
        Self {
            deadline: Some(Duration::from_secs(2)),
            max_bytes_scanned: 256 * 1024 + 1,
            max_bytes_returned: 256 * 1024,
            max_files: 1,
            max_results: 2_000,
            max_depth: 0,
            max_lines: 2_000,
            max_line_width: 2_000,
        }
    }

    /// Bounded project search.
    pub fn search() -> Self {
        Self {
            deadline: Some(Duration::from_secs(10)),
            max_bytes_scanned: 64 * 1024 * 1024,
            max_bytes_returned: 256 * 1024,
            max_files: 5_000,
            max_results: 200,
            max_depth: 32,
            max_lines: 0,
            max_line_width: 500,
        }
    }

    /// Bounded edit proposal preparation and application.
    pub fn editing() -> Self {
        let edit = edit::EditLimits::defaults();
        Self {
            deadline: edit.deadline,
            max_bytes_scanned: edit.max_base_bytes,
            max_bytes_returned: edit.max_total_bytes,
            max_files: edit.max_patches,
            max_results: edit.max_patches,
            max_depth: 0,
            max_lines: edit.max_diff_lines,
            max_line_width: 2_000,
        }
    }

    /// Bounded Atlas graph queries: at most a full default scan's files and
    /// bytes, a short deadline and a bounded answer.
    pub fn atlas() -> Self {
        let limits = crate::source_graph::SourceIndexLimits::defaults();
        Self {
            deadline: limits.deadline,
            max_bytes_scanned: limits.max_total_bytes,
            max_bytes_returned: 64 * 1024,
            max_files: limits.max_files,
            max_results: 40,
            max_depth: 0,
            max_lines: 0,
            max_line_width: 400,
        }
    }
}

/// Validated arguments for a directory listing.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ListArgs {
    /// Workspace-relative directory; `None` is the project root.
    pub path: Option<String>,
    /// Recursion depth, capped by the operation limit.
    pub depth: Option<usize>,
}

/// Validated arguments for a file read.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ReadArgs {
    pub path: String,
    /// First line, 1-based inclusive.
    pub start_line: Option<usize>,
    /// Last line, 1-based inclusive.
    pub end_line: Option<usize>,
}

/// Validated arguments for a text search.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SearchArgs {
    pub query: String,
    pub regex: bool,
    pub case_insensitive: bool,
    /// Workspace-relative directory or file limiting the walk.
    pub path: Option<String>,
    /// Glob filters; when present only matching files are searched.
    pub globs: Vec<String>,
    /// Lines of context around each match.
    pub context_lines: usize,
}

/// Validated arguments for one Atlas source-graph query.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AtlasArgs {
    pub query: AtlasQuery,
}

/// Arguments, typed by tool.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ToolArguments {
    List(ListArgs),
    Read(ReadArgs),
    Search(SearchArgs),
    Edit(edit::EditArgs),
    Atlas(AtlasArgs),
}

impl ToolArguments {
    pub fn kind(&self) -> ToolKind {
        match self {
            ToolArguments::List(_) => ToolKind::List,
            ToolArguments::Read(_) => ToolKind::Read,
            ToolArguments::Search(_) => ToolKind::Search,
            ToolArguments::Edit(_) => ToolKind::Edit,
            ToolArguments::Atlas(_) => ToolKind::Atlas,
        }
    }
}

/// One validated tool invocation: identity, arguments and budget.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ToolRequest {
    operation_id: String,
    arguments: ToolArguments,
    limits: ToolLimits,
    /// Edit-specific envelope; only the edit tool uses it.
    edit_limits: Option<edit::EditLimits>,
}

impl ToolRequest {
    pub fn list(operation_id: impl Into<String>, args: ListArgs, limits: ToolLimits) -> Self {
        Self {
            operation_id: operation_id.into(),
            arguments: ToolArguments::List(args),
            limits,
            edit_limits: None,
        }
    }

    pub fn read(operation_id: impl Into<String>, args: ReadArgs, limits: ToolLimits) -> Self {
        Self {
            operation_id: operation_id.into(),
            arguments: ToolArguments::Read(args),
            limits,
            edit_limits: None,
        }
    }

    pub fn search(operation_id: impl Into<String>, args: SearchArgs, limits: ToolLimits) -> Self {
        Self {
            operation_id: operation_id.into(),
            arguments: ToolArguments::Search(args),
            limits,
            edit_limits: None,
        }
    }

    /// An edit proposal. It prepares and stages only; writing happens after
    /// the owner approves individual patches.
    pub fn edit(
        operation_id: impl Into<String>,
        args: edit::EditArgs,
        limits: ToolLimits,
        edit_limits: edit::EditLimits,
    ) -> Self {
        Self {
            operation_id: operation_id.into(),
            arguments: ToolArguments::Edit(args),
            limits,
            edit_limits: Some(edit_limits),
        }
    }

    /// One Atlas source-graph query. It is answered by the workspace graph
    /// session that owns this workspace's index, never by a bare scope.
    pub fn atlas(operation_id: impl Into<String>, args: AtlasArgs, limits: ToolLimits) -> Self {
        Self {
            operation_id: operation_id.into(),
            arguments: ToolArguments::Atlas(args),
            limits,
            edit_limits: None,
        }
    }

    pub fn operation_id(&self) -> &str {
        &self.operation_id
    }

    pub fn arguments(&self) -> &ToolArguments {
        &self.arguments
    }

    pub fn limits(&self) -> &ToolLimits {
        &self.limits
    }

    pub fn edit_limits(&self) -> Option<&edit::EditLimits> {
        self.edit_limits.as_ref()
    }

    pub fn kind(&self) -> ToolKind {
        self.arguments.kind()
    }

    /// Execute against an authorized scope. Preparation is read-only: an edit
    /// proposal stages its bytes and reports a preview, but never writes to
    /// the checkout. Application is a separate, approval-bound step
    /// ([`edit::apply`]).
    ///
    /// Atlas queries need the workspace graph session that owns the index
    /// ([`crate::source_graph::AtlasSession`]); a bare scope cannot answer
    /// them, so this method refuses them explicitly instead of indexing
    /// twice or silently answering from a different workspace.
    pub fn execute(&self, scope: &AuthorizedScope, cancel: &Cancellation) -> ToolOutcome {
        let started = Instant::now();
        let result = match &self.arguments {
            ToolArguments::List(args) => list::execute(scope, args, &self.limits, cancel),
            ToolArguments::Read(args) => read::execute(scope, args, &self.limits, cancel),
            ToolArguments::Search(args) => search::execute(scope, args, &self.limits, cancel),
            ToolArguments::Edit(args) => edit::execute(
                scope,
                args,
                self.edit_limits.as_ref().unwrap_or(&EDIT_LIMITS_FALLBACK),
                cancel,
            ),
            ToolArguments::Atlas(_) => {
                let elapsed_ms = started.elapsed().as_millis() as u64;
                let mut outcome = ToolOutcome::failed(
                    self.operation_id.clone(),
                    scope.workspace_id(),
                    self.kind(),
                    ToolFailure::Refused {
                        reason: String::from(
                            "Atlas queries run against the workspace graph session, not a bare scope",
                        ),
                    },
                );
                outcome.stats.elapsed_ms = elapsed_ms;
                return outcome;
            }
        };
        let elapsed_ms = started.elapsed().as_millis() as u64;
        let mut outcome = ToolOutcome {
            operation_id: self.operation_id.clone(),
            workspace_id: scope.workspace_id().to_string(),
            tool: self.kind(),
            status: ToolStatus::Succeeded,
            failure: None,
            list: None,
            read: None,
            search: None,
            edit: None,
            atlas: None,
            stats: ToolStats::default(),
        };
        match result {
            Ok(executed) => {
                outcome.status = executed.status;
                outcome.failure = executed.failure;
                outcome.list = executed.list;
                outcome.read = executed.read;
                outcome.search = executed.search;
                outcome.edit = executed.edit;
                outcome.stats = executed.stats;
            }
            Err(failure) => {
                outcome.status = match &failure {
                    ToolFailure::Cancelled => ToolStatus::Cancelled,
                    _ => ToolStatus::Failed,
                };
                outcome.failure = Some(failure);
            }
        }
        outcome.stats.elapsed_ms = elapsed_ms;
        outcome
    }
}

/// Used only if a caller constructs an edit request without its envelope;
/// the public constructor always supplies one.
static EDIT_LIMITS_FALLBACK: std::sync::LazyLock<edit::EditLimits> =
    std::sync::LazyLock::new(edit::EditLimits::defaults);

/// Lifecycle state of one operation.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ToolStatus {
    Succeeded,
    /// Completed with explicit truncation or a limit-driven early stop.
    Partial,
    Failed,
    Cancelled,
}

impl ToolStatus {
    pub fn label(self) -> &'static str {
        match self {
            ToolStatus::Succeeded => "succeeded",
            ToolStatus::Partial => "partial",
            ToolStatus::Failed => "failed",
            ToolStatus::Cancelled => "cancelled",
        }
    }

    pub fn is_success(self) -> bool {
        matches!(self, ToolStatus::Succeeded | ToolStatus::Partial)
    }
}

/// Structured failure with a stable category.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ToolFailure {
    /// The workspace was not trusted or the path escaped the scope.
    Unauthorized {
        reason: String,
    },
    /// The arguments were malformed or out of range.
    InvalidArguments {
        message: String,
    },
    /// The path is excluded by policy.
    Excluded {
        path: String,
        category: &'static str,
    },
    NotFound {
        path: String,
    },
    NotAFile {
        path: String,
    },
    PermissionDenied {
        path: String,
    },
    /// A NUL byte or other binary marker was found.
    BinaryFile {
        path: String,
    },
    /// The content is not valid UTF-8.
    UnsupportedEncoding {
        path: String,
        offset: usize,
    },
    TooLarge {
        path: String,
        size: u64,
        limit: u64,
    },
    /// The source changed, appeared or vanished since it was observed, so the
    /// proposed change no longer binds to it.
    Conflict {
        path: String,
        message: String,
    },
    /// The change was refused by verification or policy. This is not an
    /// authorization problem and not a file permission problem.
    Refused {
        reason: String,
    },
    DeadlineExceeded,
    Cancelled,
    Io {
        path: Option<String>,
        message: String,
    },
}

impl ToolFailure {
    pub fn label(&self) -> &'static str {
        match self {
            ToolFailure::Unauthorized { .. } => "unauthorized",
            ToolFailure::InvalidArguments { .. } => "invalid arguments",
            ToolFailure::Excluded { .. } => "excluded",
            ToolFailure::NotFound { .. } => "not found",
            ToolFailure::NotAFile { .. } => "not a file",
            ToolFailure::PermissionDenied { .. } => "permission denied",
            ToolFailure::BinaryFile { .. } => "binary file",
            ToolFailure::UnsupportedEncoding { .. } => "unsupported encoding",
            ToolFailure::TooLarge { .. } => "too large",
            ToolFailure::Conflict { .. } => "conflict",
            ToolFailure::Refused { .. } => "refused",
            ToolFailure::DeadlineExceeded => "deadline exceeded",
            ToolFailure::Cancelled => "cancelled",
            ToolFailure::Io { .. } => "io error",
        }
    }
}

impl std::fmt::Display for ToolFailure {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            ToolFailure::Unauthorized { reason } => {
                write!(f, "not authorized: {reason}")
            }
            ToolFailure::InvalidArguments { message } => write!(f, "{message}"),
            ToolFailure::Excluded { path, category } => write!(
                f,
                "{path:?} is excluded from project tools ({category} content)"
            ),
            ToolFailure::NotFound { path } => write!(f, "{path:?} does not exist"),
            ToolFailure::NotAFile { path } => write!(f, "{path:?} is not a regular file"),
            ToolFailure::PermissionDenied { path } => {
                write!(f, "permission denied reading {path:?}")
            }
            ToolFailure::BinaryFile { path } => {
                write!(f, "{path:?} looks binary; only text files are supported")
            }
            ToolFailure::UnsupportedEncoding { path, offset } => write!(
                f,
                "{path:?} is not valid UTF-8 (first invalid byte at offset {offset})"
            ),
            ToolFailure::TooLarge { path, size, limit } => write!(
                f,
                "{path:?} is {size} bytes, above the {limit}-byte limit for this operation"
            ),
            ToolFailure::Conflict { path, message } => {
                write!(f, "conflict for {path:?}: {message}")
            }
            ToolFailure::Refused { reason } => write!(f, "refused: {reason}"),
            ToolFailure::DeadlineExceeded => write!(f, "the operation ran out of time"),
            ToolFailure::Cancelled => write!(f, "the operation was cancelled"),
            ToolFailure::Io { path, message } => match path {
                Some(path) => write!(f, "{path:?}: {message}"),
                None => write!(f, "{message}"),
            },
        }
    }
}

/// Measured operational facts. No raw content, credentials or queries.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ToolStats {
    pub elapsed_ms: u64,
    pub files_visited: usize,
    pub files_skipped: usize,
    pub bytes_scanned: u64,
    pub bytes_returned: u64,
    pub result_count: usize,
    pub truncated: bool,
    pub cancelled: bool,
}

impl ToolStats {
    pub fn summary(&self) -> String {
        let mut parts = vec![format!("{} ms", self.elapsed_ms)];
        if self.files_visited > 0 {
            parts.push(format!("{} files", self.files_visited));
        }
        if self.bytes_scanned > 0 {
            parts.push(format!("{} scanned", human_bytes(self.bytes_scanned)));
        }
        if self.bytes_returned > 0 {
            parts.push(format!("{} returned", human_bytes(self.bytes_returned)));
        }
        if self.result_count > 0 {
            parts.push(format!("{} result(s)", self.result_count));
        }
        if self.files_skipped > 0 {
            parts.push(format!("{} skipped", self.files_skipped));
        }
        if self.truncated {
            parts.push(String::from("truncated"));
        }
        if self.cancelled {
            parts.push(String::from("cancelled"));
        }
        parts.join(" · ")
    }
}

/// A source-addressable reference to returned evidence.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct EvidenceRef {
    /// Workspace-relative path with forward slashes.
    pub path: String,
    /// SHA-256 of exactly the returned bytes, or `None` when no content was
    /// returned (a listing).
    pub digest: Option<String>,
    /// 1-based inclusive line span of the returned content.
    pub span: Option<LineSpan>,
    /// Whether the returned content is the whole source or a bounded part.
    pub complete: bool,
}

/// Observed source state for staleness detection.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct SourceRevision {
    pub length: u64,
    /// Modification time in milliseconds since the Unix epoch, when the
    /// platform reports one.
    pub modified_ms: Option<u64>,
}

impl SourceRevision {
    pub fn new(length: u64, modified: Option<SystemTime>) -> Self {
        let modified_ms = modified
            .and_then(|time| time.duration_since(UNIX_EPOCH).ok())
            .map(|duration| duration.as_millis() as u64);
        Self {
            length,
            modified_ms,
        }
    }

    /// Whether a later observation may differ from this one. Length and
    /// time are cheap signals; a content digest is the authoritative check.
    pub fn may_have_changed(&self, later: &SourceRevision) -> bool {
        self.length != later.length || self.modified_ms != later.modified_ms
    }
}

/// 1-based inclusive line range.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct LineSpan {
    pub start: usize,
    pub end: usize,
}

impl LineSpan {
    pub fn new(start: usize, end: usize) -> Self {
        Self { start, end }
    }

    pub fn line_count(&self) -> usize {
        self.end.saturating_sub(self.start) + 1
    }

    pub fn contains(&self, line: usize) -> bool {
        line >= self.start && line <= self.end
    }
}

/// One numbered source line.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NumberedLine {
    pub number: usize,
    pub text: String,
}

/// Aggregate result of one executed request.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ToolOutcome {
    pub operation_id: String,
    pub workspace_id: String,
    pub tool: ToolKind,
    pub status: ToolStatus,
    pub failure: Option<ToolFailure>,
    pub list: Option<list::ListResult>,
    pub read: Option<read::ReadResult>,
    pub search: Option<search::SearchResult>,
    pub edit: Option<edit::EditOutcome>,
    /// Present for Atlas queries: the classified, bounded graph answer.
    pub atlas: Option<AtlasResult>,
    pub stats: ToolStats,
}

impl ToolOutcome {
    /// A failed outcome built without a scope (authorization refused before
    /// any filesystem access).
    pub fn failed(
        operation_id: impl Into<String>,
        workspace_id: impl Into<String>,
        tool: ToolKind,
        failure: ToolFailure,
    ) -> Self {
        let status = match failure {
            ToolFailure::Cancelled => ToolStatus::Cancelled,
            _ => ToolStatus::Failed,
        };
        Self {
            operation_id: operation_id.into(),
            workspace_id: workspace_id.into(),
            tool,
            status,
            failure: Some(failure),
            list: None,
            read: None,
            search: None,
            edit: None,
            atlas: None,
            stats: ToolStats::default(),
        }
    }

    /// A successful Atlas outcome: the query result with measured statistics.
    pub fn atlas(
        operation_id: impl Into<String>,
        workspace_id: impl Into<String>,
        result: AtlasResult,
        stats: ToolStats,
    ) -> Self {
        let status = if result.truncated {
            ToolStatus::Partial
        } else {
            ToolStatus::Succeeded
        };
        Self {
            operation_id: operation_id.into(),
            workspace_id: workspace_id.into(),
            tool: ToolKind::Atlas,
            status,
            failure: None,
            list: None,
            read: None,
            search: None,
            edit: None,
            atlas: Some(result),
            stats,
        }
    }

    /// One-line status for headers and notices.
    pub fn summary(&self) -> String {
        let mut text = format!("{} {}", self.tool.label(), self.status.label());
        if let Some(failure) = &self.failure {
            text.push_str(": ");
            text.push_str(failure.label());
        }
        text.push_str(" · ");
        text.push_str(&self.stats.summary());
        text
    }

    /// Bounded, readable lines for a terminal panel or a script. Paths are
    /// workspace-relative and the output is already length-limited by the
    /// operation.
    pub fn detail_lines(&self) -> Vec<String> {
        let mut lines = Vec::new();
        if let Some(failure) = &self.failure {
            lines.push(format!("error: {failure}"));
        }
        if let Some(list) = &self.list {
            lines.extend(list.lines());
        }
        if let Some(read) = &self.read {
            lines.extend(read.lines());
        }
        if let Some(search) = &self.search {
            lines.extend(search.lines());
        }
        if let Some(edit) = &self.edit {
            lines.extend(edit.lines());
        }
        if let Some(atlas) = &self.atlas {
            lines.extend(atlas.detail.iter().cloned());
            lines.extend(atlas.stats.iter().cloned());
            lines.extend(atlas.notes.iter().map(|note| format!("note: {note}")));
        }
        lines
    }

    /// Compact redacted record of the operation: identity, outcome and
    /// measured facts only - never file contents or raw argument text.
    /// Intended for journals, receipts and future replay.
    pub fn diagnostic(&self) -> String {
        let mut text = format!(
            "op={} workspace={} tool={} capability={} status={}",
            self.operation_id,
            self.workspace_id,
            self.tool.label(),
            self.tool.required_capability(),
            self.status.label()
        );
        if let Some(failure) = &self.failure {
            text.push_str(&format!(" failure={}", failure.label()));
        }
        text.push_str(&format!(
            " elapsed_ms={} files_visited={} files_skipped={} bytes_scanned={} bytes_returned={} results={} truncated={} cancelled={}",
            self.stats.elapsed_ms,
            self.stats.files_visited,
            self.stats.files_skipped,
            self.stats.bytes_scanned,
            self.stats.bytes_returned,
            self.stats.result_count,
            self.stats.truncated,
            self.stats.cancelled
        ));
        text
    }
}

/// Partial execution result; `ToolRequest::execute` folds it into a
/// [`ToolOutcome`].
pub(crate) struct Executed {
    pub status: ToolStatus,
    pub failure: Option<ToolFailure>,
    pub list: Option<list::ListResult>,
    pub read: Option<read::ReadResult>,
    pub search: Option<search::SearchResult>,
    pub edit: Option<edit::EditOutcome>,
    pub stats: ToolStats,
}

impl Executed {
    pub fn empty(status: ToolStatus, stats: ToolStats) -> Self {
        Self {
            status,
            failure: None,
            list: None,
            read: None,
            search: None,
            edit: None,
            stats,
        }
    }
}

/// Why a bounded loop stopped early.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Stop {
    Cancelled,
    Deadline,
}

/// Deadline and cancellation checkpoints shared by every tool.
#[derive(Debug)]
pub(crate) struct Budget {
    deadline: Option<Instant>,
    cancel: Cancellation,
}

impl Budget {
    pub fn new(limits: &ToolLimits, cancel: &Cancellation) -> Self {
        Self {
            deadline: limits.deadline.map(|budget| Instant::now() + budget),
            cancel: cancel.clone(),
        }
    }

    pub fn check(&self) -> Result<(), Stop> {
        if self.cancel.is_cancelled() {
            return Err(Stop::Cancelled);
        }
        if let Some(deadline) = self.deadline {
            if Instant::now() >= deadline {
                return Err(Stop::Deadline);
            }
        }
        Ok(())
    }

    pub fn stop_failure(stop: Stop) -> ToolFailure {
        match stop {
            Stop::Cancelled => ToolFailure::Cancelled,
            Stop::Deadline => ToolFailure::DeadlineExceeded,
        }
    }
}

/// Unique operation identity: tool, process, counter and clock.
pub fn new_operation_id(tool: ToolKind) -> String {
    static COUNTER: AtomicU64 = AtomicU64::new(1);
    let counter = COUNTER.fetch_add(1, Ordering::SeqCst);
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|duration| duration.as_nanos())
        .unwrap_or(0);
    format!(
        "op-{}-{:x}-{counter}-{nanos:x}",
        tool.label(),
        std::process::id()
    )
}

/// Human-readable size; powers of 1024 with one decimal.
pub fn human_bytes(bytes: u64) -> String {
    const UNITS: [&str; 4] = ["B", "KiB", "MiB", "GiB"];
    let mut value = bytes as f64;
    let mut unit = 0;
    while value >= 1024.0 && unit + 1 < UNITS.len() {
        value /= 1024.0;
        unit += 1;
    }
    if unit == 0 {
        format!("{bytes} B")
    } else {
        format!("{value:.1} {}", UNITS[unit])
    }
}

/// Digest of exactly the bytes a caller returned.
pub fn content_digest(bytes: &[u8]) -> String {
    sha256_hex(bytes)
}

/// Workspace-relative display path, shared by every result type.
pub fn display_path(relative: &std::path::Path) -> String {
    relative_display(relative)
}

/// Truncate a line to `width` characters with a visible marker. Returns the
/// text and whether it was shortened.
pub(crate) fn protect_line(line: &str, width: usize) -> (String, bool) {
    if width == 0 {
        return (String::new(), !line.is_empty());
    }
    let count = line.chars().count();
    if count <= width {
        return (line.to_string(), false);
    }
    let mut text: String = line.chars().take(width.saturating_sub(1)).collect();
    text.push('…');
    (text, true)
}

/// Read at most `limit` bytes from a file in chunks, checking cancellation and
/// the deadline between chunks. Returns the bytes and whether more remain.
pub(crate) fn read_bounded(
    file: &mut impl std::io::Read,
    limit: u64,
    budget: &Budget,
) -> Result<(Vec<u8>, bool), ToolFailure> {
    const CHUNK: u64 = 64 * 1024;
    let mut collected = Vec::new();
    let mut remaining = limit;
    let mut buffer = vec![0u8; CHUNK as usize];
    loop {
        if let Err(stop) = budget.check() {
            return Err(Budget::stop_failure(stop));
        }
        if remaining == 0 {
            // One more byte decides whether the source continues.
            let mut probe = [0u8; 1];
            let read = file.read(&mut probe).map_err(|error| ToolFailure::Io {
                path: None,
                message: error.to_string(),
            })?;
            return Ok((collected, read > 0));
        }
        let want = remaining.min(CHUNK) as usize;
        let read = file
            .read(&mut buffer[..want])
            .map_err(|error| ToolFailure::Io {
                path: None,
                message: error.to_string(),
            })?;
        if read == 0 {
            return Ok((collected, false));
        }
        collected.extend_from_slice(&buffer[..read]);
        remaining -= read as u64;
    }
}

/// Binary heuristic: a NUL byte in the examined prefix.
pub(crate) fn looks_binary(bytes: &[u8]) -> bool {
    bytes.iter().take(8192).any(|byte| *byte == 0)
}

/// Normalize arbitrary user input into a safe workspace-relative path.
///
/// Rejects absolute paths, drive prefixes, UNC paths, parent traversal and
/// (on Windows) alternate data streams. The capability scope would also
/// refuse escapes at open time; this check exists so the failure is explicit
/// and early.
pub(crate) fn validate_relative(input: &str) -> Result<PathBuf, ToolFailure> {
    use std::path::Component;
    if input.trim().is_empty() {
        return Err(ToolFailure::InvalidArguments {
            message: String::from("a path is required"),
        });
    }
    let raw = std::path::Path::new(input);
    let mut clean = PathBuf::new();
    for component in raw.components() {
        match component {
            Component::Normal(name) => {
                let name = name.to_string_lossy();
                if cfg!(windows) && name.contains(':') {
                    return Err(ToolFailure::InvalidArguments {
                        message: format!(
                            "path component {name:?} contains ':'; stream and device paths are not allowed"
                        ),
                    });
                }
                clean.push(name.as_ref());
            }
            Component::CurDir => {}
            Component::ParentDir => {
                return Err(ToolFailure::InvalidArguments {
                    message: String::from("parent-directory traversal ('..') is not allowed"),
                });
            }
            Component::RootDir | Component::Prefix(_) => {
                return Err(ToolFailure::InvalidArguments {
                    message: String::from(
                        "absolute paths are not allowed; use a project-relative path",
                    ),
                });
            }
        }
    }
    if clean.as_os_str().is_empty() {
        return Ok(PathBuf::from("."));
    }
    Ok(clean)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn operation_ids_are_unique_and_tool_tagged() {
        let first = new_operation_id(ToolKind::Read);
        let second = new_operation_id(ToolKind::Read);
        assert_ne!(first, second);
        assert!(first.starts_with("op-read-"));
    }

    #[test]
    fn limits_are_bounded_per_tool() {
        assert!(ToolLimits::reading().max_bytes_returned >= 1024);
        assert_eq!(ToolLimits::reading().max_files, 1);
        assert!(ToolLimits::search().max_results <= 1000);
        assert!(ToolLimits::listing().max_depth >= 1);
    }

    #[test]
    fn bytes_are_human_readable() {
        assert_eq!(human_bytes(512), "512 B");
        assert_eq!(human_bytes(2048), "2.0 KiB");
        assert_eq!(human_bytes(5 * 1024 * 1024), "5.0 MiB");
    }

    #[test]
    fn line_protection_marks_truncation() {
        let (text, truncated) = protect_line("abcdef", 4);
        assert!(truncated);
        assert_eq!(text.chars().count(), 4);
        assert!(text.ends_with('…'));
        let (text, truncated) = protect_line("abc", 4);
        assert!(!truncated);
        assert_eq!(text, "abc");
        let (text, truncated) = protect_line("abc", 0);
        assert!(truncated);
        assert!(text.is_empty());
    }

    #[test]
    fn relative_validation_rejects_escapes() {
        let mut escapes = vec!["..", "../secret", "/etc/passwd"];
        // A drive prefix only exists on Windows; on Unix the same text is a
        // perfectly ordinary relative file name.
        if cfg!(windows) {
            escapes.push(r"C:\Windows");
        }
        for input in escapes {
            assert!(
                matches!(
                    validate_relative(input),
                    Err(ToolFailure::InvalidArguments { .. })
                ),
                "input {input:?} must be rejected"
            );
        }
        assert_eq!(
            validate_relative("src/main.rs").unwrap(),
            PathBuf::from("src").join("main.rs")
        );
        assert_eq!(
            validate_relative("./src/./main.rs").unwrap(),
            PathBuf::from("src").join("main.rs")
        );
        assert_eq!(validate_relative(".").unwrap(), PathBuf::from("."));
    }

    #[cfg(windows)]
    #[test]
    fn alternate_data_streams_are_rejected_on_windows() {
        assert!(matches!(
            validate_relative("file.txt:hidden"),
            Err(ToolFailure::InvalidArguments { .. })
        ));
    }

    #[test]
    fn cancellation_is_shared() {
        let token = Cancellation::new();
        let clone = token.clone();
        assert!(!clone.is_cancelled());
        token.cancel();
        assert!(clone.is_cancelled());
    }

    #[test]
    fn budget_reports_cancellation_before_deadline() {
        let token = Cancellation::new();
        let budget = Budget::new(&ToolLimits::reading(), &token);
        assert!(budget.check().is_ok());
        token.cancel();
        assert_eq!(budget.check(), Err(Stop::Cancelled));
        assert_eq!(
            Budget::stop_failure(Stop::Cancelled),
            ToolFailure::Cancelled
        );
    }

    #[test]
    fn expired_deadline_stops_the_budget() {
        let token = Cancellation::new();
        let mut limits = ToolLimits::reading();
        limits.deadline = Some(Duration::ZERO);
        let budget = Budget::new(&limits, &token);
        assert_eq!(budget.check(), Err(Stop::Deadline));
    }

    #[test]
    fn bounded_read_detects_more_content() {
        let data = b"0123456789";
        let mut cursor = std::io::Cursor::new(data);
        let budget = Budget::new(&ToolLimits::reading(), &Cancellation::new());
        let (bytes, more) = read_bounded(&mut cursor, 4, &budget).unwrap();
        assert_eq!(bytes, b"0123");
        assert!(more);
        let mut cursor = std::io::Cursor::new(data);
        let (bytes, more) = read_bounded(&mut cursor, 10, &budget).unwrap();
        assert_eq!(bytes, data);
        assert!(!more);
    }

    #[test]
    fn every_tool_declares_its_capability() {
        for tool in [ToolKind::List, ToolKind::Read, ToolKind::Search] {
            assert_eq!(tool.required_capability(), "filesystem:project-read");
        }
    }

    #[test]
    fn diagnostics_are_compact_and_carry_no_content() {
        let outcome = ToolOutcome::failed(
            "op-1",
            "p-1",
            ToolKind::Read,
            ToolFailure::BinaryFile {
                path: String::from("src/a.bin"),
            },
        );
        let text = outcome.diagnostic();
        assert!(text.contains("op=op-1"));
        assert!(text.contains("workspace=p-1"));
        assert!(text.contains("tool=read"));
        assert!(text.contains("status=failed"));
        assert!(text.contains("failure=binary file"));
        assert!(!text.contains('\n'), "one compact record");
        assert!(!text.contains("fn main"), "no content");
    }
}
