//! Bounded create/edit proposals, exact diff preview and owner-approved
//! application.
//!
//! A model can *propose* file changes but never write them. One proposal holds
//! at most a few whole-file patches. Preparation is read-only: each path is
//! validated and exclusion-checked, the current file (if any) is read through
//! the authorized scope, and the proposed bytes are staged in a disposable
//! copy to prove they round-trip before anything is shown. The user reviews the
//! exact diff and decides patch by patch; only then are approved patches
//! re-checked and written, with rollback if a later patch fails.
//!
//! Approval is bound to the workspace identity, the resolved paths, the base
//! digests, the proposed bytes and the proposal identity. Drift in any of them
//! fails closed.

use super::scope::{AuthorizedScope, Expect};
use super::{
    content_digest, human_bytes, validate_relative, Cancellation, ToolFailure, ToolStats,
    ToolStatus,
};
use crate::project::relative_display;
use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

/// Hard cap on patches in one proposal; a turn stays reviewable.
pub const MAX_PATCHES_PER_PROPOSAL: usize = 3;

/// Upper bound when re-reading a target during application or rollback. The
/// base was bounded at review time; a file that grew far beyond that is
/// refused rather than read into memory.
const MAX_RECHECK_BYTES: u64 = 8 * 1024 * 1024;

/// One patch's arguments, validated before anything is read.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PatchArgs {
    /// Workspace-relative path.
    pub path: String,
    /// Complete new file content.
    pub content: String,
    /// Whole-file SHA-256 the model observed, required for an existing file.
    pub expected_sha256: Option<String>,
    /// A reference to an earlier whole-file read observation (`E2`). Only the
    /// agent runtime can resolve it; the edit engine refuses it unresolved.
    pub expected_observation: Option<String>,
}

/// Validated arguments of one edit proposal.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct EditArgs {
    pub patches: Vec<PatchArgs>,
}

impl EditArgs {
    /// Compact label for activity lines.
    pub fn summary(&self) -> String {
        match self.patches.as_slice() {
            [] => String::from("no patches"),
            [one] => format!("editing {}", one.path),
            many => format!("editing {} files", many.len()),
        }
    }
}

/// Resource envelope for one edit proposal and its application.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct EditLimits {
    pub max_patches: usize,
    /// Maximum proposed bytes for one patch.
    pub max_patch_bytes: u64,
    /// Maximum proposed bytes for the whole proposal.
    pub max_total_bytes: u64,
    /// Maximum bytes of an existing file that may be edited.
    pub max_base_bytes: u64,
    /// Maximum diff lines kept for the preview.
    pub max_diff_lines: usize,
    pub deadline: Option<Duration>,
}

impl EditLimits {
    pub fn defaults() -> Self {
        Self {
            max_patches: MAX_PATCHES_PER_PROPOSAL,
            max_patch_bytes: 48 * 1024,
            max_total_bytes: 96 * 1024,
            max_base_bytes: 256 * 1024,
            max_diff_lines: 4_000,
            deadline: Some(Duration::from_secs(15)),
        }
    }
}

impl Default for EditLimits {
    fn default() -> Self {
        Self::defaults()
    }
}

/// Whether a patch creates a new file or replaces an existing one.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PatchKind {
    Create,
    Update,
}

impl PatchKind {
    pub fn label(self) -> &'static str {
        match self {
            PatchKind::Create => "create",
            PatchKind::Update => "update",
        }
    }
}

/// Kind of one preview line, so clients can style without parsing text.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DiffLineKind {
    File,
    Hunk,
    Context,
    Added,
    Removed,
    Note,
}

/// One line of the exact diff preview.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DiffLine {
    pub kind: DiffLineKind,
    pub text: String,
}

impl DiffLine {
    fn new(kind: DiffLineKind, text: impl Into<String>) -> Self {
        Self {
            kind,
            text: text.into(),
        }
    }
}

/// A prepared patch: what will be shown, what will be written and how they are
/// bound together.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PreparedPatch {
    /// Requested workspace-relative path as given.
    pub requested_path: String,
    /// Resolved workspace-relative path (the only path ever written).
    pub path: String,
    pub kind: PatchKind,
    /// Digest of the current file bytes; `None` for a create.
    pub base_digest: Option<String>,
    /// Digest of exactly the bytes that will be written.
    pub new_digest: String,
    pub base_bytes: u64,
    pub new_bytes: u64,
    pub added_lines: usize,
    pub removed_lines: usize,
    /// The proposed content equals the current content.
    pub unchanged: bool,
    pub diff: Vec<DiffLine>,
    pub diff_truncated: bool,
}

impl PreparedPatch {
    /// One-line header for review surfaces.
    pub fn header(&self) -> String {
        let change = format!("+{}/-{}", self.added_lines, self.removed_lines);
        let mut text = format!(
            "{} · {} · {} · {}",
            self.path,
            self.kind.label(),
            change,
            human_bytes(self.new_bytes)
        );
        if self.unchanged {
            text.push_str(" · no change");
        }
        text
    }
}

/// A complete, reviewed-so-far proposal. The proposed bytes are kept private
/// and index-aligned with `patches`; only application reads them.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct EditProposal {
    pub proposal_id: String,
    pub workspace_id: String,
    pub patches: Vec<PreparedPatch>,
    proposed: Vec<Vec<u8>>,
}

impl EditProposal {
    /// Exact bytes approved for patch `index`, if it exists.
    pub fn proposed_bytes(&self, index: usize) -> Option<&[u8]> {
        self.proposed.get(index).map(Vec::as_slice)
    }

    pub fn patch_count(&self) -> usize {
        self.patches.len()
    }

    /// Compact, content-free identity: workspace, proposal and patch digests.
    pub fn binding(&self) -> String {
        let mut text = format!(
            "workspace={} proposal={}",
            self.workspace_id, self.proposal_id
        );
        for patch in &self.patches {
            text.push_str(&format!(
                " | {} base={} new={}",
                patch.path,
                patch.base_digest.as_deref().unwrap_or("-"),
                patch.new_digest
            ));
        }
        text
    }

    /// Content identity independent of the proposal id: re-proposing the same
    /// bytes is recognizable even though its proposal id is new.
    pub fn content_binding(&self) -> String {
        let mut text = format!("workspace={}", self.workspace_id);
        for patch in &self.patches {
            text.push_str(&format!(
                " | {} base={} new={}",
                patch.path,
                patch.base_digest.as_deref().unwrap_or("-"),
                patch.new_digest
            ));
        }
        text
    }
}

/// Combined edit result carried by a tool outcome.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct EditOutcome {
    pub proposal: EditProposal,
    /// Present once the review gate answered and application ran.
    pub apply: Option<ApplyReport>,
}

impl EditOutcome {
    pub fn summary(&self) -> String {
        let mut text = format!("{} patch(es) proposed", self.proposal.patch_count());
        if let Some(apply) = &self.apply {
            text.push_str(" · ");
            text.push_str(&apply.summary());
        }
        text
    }

    /// Bounded readable lines for the terminal panel and the model.
    pub fn lines(&self) -> Vec<String> {
        let mut out = vec![format!("proposal {}", self.proposal.proposal_id)];
        for patch in &self.proposal.patches {
            out.push(format!("  {}", patch.header()));
            if let Some(base) = &patch.base_digest {
                out.push(format!(
                    "    digest {} → {}",
                    short(base),
                    short(&patch.new_digest)
                ));
            } else {
                out.push(format!("    new digest {}", short(&patch.new_digest)));
            }
        }
        if let Some(apply) = &self.apply {
            out.extend(apply.lines());
        } else {
            out.push(String::from("awaiting your review; nothing was written"));
        }
        out
    }
}

/// The owner's decision for one patch.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PatchDecision {
    Apply,
    Reject,
}

impl PatchDecision {
    pub fn label(self) -> &'static str {
        match self {
            PatchDecision::Apply => "apply",
            PatchDecision::Reject => "reject",
        }
    }
}

/// Decisions bound to the proposal they were made for. A late or mismatched
/// answer is refused rather than applied to a newer proposal.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PatchReviewAnswer {
    pub proposal_id: String,
    pub decisions: Vec<PatchDecision>,
}

impl PatchReviewAnswer {
    /// All-reject answer, used on cancellation or a closed prompt.
    pub fn reject_all(proposal_id: impl Into<String>, count: usize) -> Self {
        Self {
            proposal_id: proposal_id.into(),
            decisions: vec![PatchDecision::Reject; count],
        }
    }
}

/// Why an approved patch was refused by the engine itself.
///
/// The owner can only approve what they were shown. A preview that was
/// truncated never showed the complete change, so the engine refuses to
/// apply it no matter what a client answered.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PatchRefusal {
    /// The diff preview was truncated: the change could not be fully
    /// reviewed, so it is never authorized.
    IncompleteReview,
}

impl PatchRefusal {
    pub fn label(self) -> &'static str {
        match self {
            PatchRefusal::IncompleteReview => {
                "the diff preview is truncated, so the change was not fully reviewed"
            }
        }
    }

    /// The structured failure a client can show next to the patch.
    pub fn failure(self, path: &str) -> ToolFailure {
        match self {
            PatchRefusal::IncompleteReview => ToolFailure::Unauthorized {
                reason: format!(
                    "{path}: the diff preview is truncated, so the complete change was never reviewed and cannot be applied"
                ),
            },
        }
    }
}

/// One approved patch that the engine refused to write.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RefusedPatch {
    pub path: String,
    pub reason: PatchRefusal,
}

/// One patch that was written.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AppliedPatch {
    pub path: String,
    pub kind: PatchKind,
    pub digest: String,
    pub unchanged: bool,
}

/// Result of applying the approved subset of a proposal.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ApplyReport {
    pub proposal_id: String,
    pub applied: Vec<AppliedPatch>,
    pub rejected: Vec<String>,
    /// Approved patches the engine refused, with the structured reason.
    pub refused: Vec<RefusedPatch>,
    /// First failure; patches applied before it were rolled back.
    pub failure: Option<ToolFailure>,
    pub rolled_back: Vec<String>,
    pub rollback_failed: Vec<String>,
    pub cancelled: bool,
}

impl ApplyReport {
    fn empty(proposal_id: &str) -> Self {
        Self {
            proposal_id: proposal_id.to_string(),
            applied: Vec::new(),
            rejected: Vec::new(),
            refused: Vec::new(),
            failure: None,
            rolled_back: Vec::new(),
            rollback_failed: Vec::new(),
            cancelled: false,
        }
    }

    /// A report for an application that could not even run.
    pub fn failed(proposal_id: impl Into<String>, failure: ToolFailure) -> Self {
        let proposal_id = proposal_id.into();
        let mut report = Self::empty(&proposal_id);
        report.failure = Some(failure);
        report
    }

    /// Nothing failed and the run was not cancelled.
    ///
    /// A refused patch does not make the report unsuccessful: refusing an
    /// unreviewable change is the safe outcome. Inspect `refused` (and
    /// `applied`) to see what actually happened.
    pub fn is_success(&self) -> bool {
        self.failure.is_none() && !self.cancelled && self.rollback_failed.is_empty()
    }

    pub fn summary(&self) -> String {
        let mut parts = Vec::new();
        parts.push(format!("{} applied", self.applied.len()));
        if !self.rejected.is_empty() {
            parts.push(format!("{} rejected", self.rejected.len()));
        }
        if !self.refused.is_empty() {
            parts.push(format!("{} refused", self.refused.len()));
        }
        if !self.rolled_back.is_empty() {
            parts.push(format!("{} rolled back", self.rolled_back.len()));
        }
        if !self.rollback_failed.is_empty() {
            parts.push(format!("{} rollback failed", self.rollback_failed.len()));
        }
        if self.cancelled {
            parts.push(String::from("cancelled"));
        }
        if let Some(failure) = &self.failure {
            parts.push(format!("failed: {}", failure.label()));
        }
        parts.join(" · ")
    }

    pub fn lines(&self) -> Vec<String> {
        let mut out = vec![format!("review: {}", self.summary())];
        for patch in &self.applied {
            out.push(format!(
                "applied {} ({}{})",
                patch.path,
                patch.kind.label(),
                if patch.unchanged { ", unchanged" } else { "" }
            ));
        }
        for path in &self.rejected {
            out.push(format!("rejected {path} by user"));
        }
        for refused in &self.refused {
            out.push(format!(
                "refused {}: {}",
                refused.path,
                refused.reason.label()
            ));
        }
        for path in &self.rolled_back {
            out.push(format!("rolled back {path}"));
        }
        for path in &self.rollback_failed {
            out.push(format!("ROLLBACK FAILED for {path}; inspect the file"));
        }
        if let Some(failure) = &self.failure {
            out.push(format!("error: {failure}"));
        }
        if self.cancelled {
            out.push(String::from("cancelled before the remaining patches"));
        }
        out
    }
}

fn short(digest: &str) -> String {
    digest.chars().take(12).collect()
}

fn checkpoint(cancel: &Cancellation, deadline: Option<Instant>) -> Result<(), ToolFailure> {
    if cancel.is_cancelled() {
        return Err(ToolFailure::Cancelled);
    }
    if deadline.is_some_and(|deadline| Instant::now() >= deadline) {
        return Err(ToolFailure::DeadlineExceeded);
    }
    Ok(())
}

/// One disposable staging copy, removed on drop.
struct Stage {
    root: PathBuf,
}

impl Stage {
    fn new() -> Result<Self, ToolFailure> {
        // Clock nanos alone can collide between concurrently prepared
        // proposals (a coarse clock, or two threads in one tick), and one
        // Stage's drop would then delete another's files. The counter makes
        // the name unique within this process.
        static COUNTER: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
        let counter = COUNTER.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
        let nanos = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|duration| duration.as_nanos())
            .unwrap_or(0);
        let root = std::env::temp_dir().join(format!(
            "recall-edit-stage-{}-{nanos:x}-{counter}",
            std::process::id()
        ));
        std::fs::create_dir_all(&root).map_err(|error| ToolFailure::Io {
            path: None,
            message: format!("could not create the disposable staging copy: {error}"),
        })?;
        Ok(Self { root })
    }

    fn file(&self, name: &str) -> PathBuf {
        self.root.join(name)
    }

    fn write(&self, name: &str, bytes: &[u8]) -> Result<PathBuf, ToolFailure> {
        let path = self.file(name);
        std::fs::write(&path, bytes).map_err(|error| ToolFailure::Io {
            path: None,
            message: format!("could not stage proposed bytes: {error}"),
        })?;
        Ok(path)
    }
}

impl Drop for Stage {
    fn drop(&mut self) {
        std::fs::remove_dir_all(&self.root).ok();
    }
}

/// Validate one path for writing: relative, inside the scope, not excluded,
/// and never reached through an alias or symlink.
fn resolve_write_path(
    scope: &AuthorizedScope,
    input: &str,
) -> Result<(PathBuf, PathBuf), ToolFailure> {
    let requested = validate_relative(input)?;
    if requested == Path::new(".") {
        return Err(ToolFailure::InvalidArguments {
            message: String::from("a file path is required, not the project root"),
        });
    }
    scope.check_not_excluded(&requested)?;
    let parent = requested.parent().unwrap_or(Path::new(""));
    let parent = if parent.as_os_str().is_empty() {
        Path::new(".")
    } else {
        parent
    };
    let resolved_parent = scope.resolve_existing(&relative_display(parent), Expect::Directory)?;
    let name = requested
        .file_name()
        .ok_or_else(|| ToolFailure::InvalidArguments {
            message: format!("{} does not name a file", relative_display(&requested)),
        })?;
    let resolved = if resolved_parent == Path::new(".") {
        PathBuf::from(name)
    } else {
        resolved_parent.join(name)
    };
    scope.check_not_excluded(&resolved)?;
    if resolved != requested {
        return Err(ToolFailure::Unauthorized {
            reason: format!(
                "{} resolves through an alias to {}; use the canonical path",
                relative_display(&requested),
                relative_display(&resolved)
            ),
        });
    }
    Ok((requested, resolved))
}

/// Read one existing file completely, bounded, and decode it as UTF-8 text.
fn read_base(
    scope: &AuthorizedScope,
    path: &Path,
    max_bytes: u64,
) -> Result<(Vec<u8>, String), ToolFailure> {
    let (file, metadata) = scope.open_file(path)?;
    if metadata.len() > max_bytes {
        return Err(ToolFailure::TooLarge {
            path: relative_display(path),
            size: metadata.len(),
            limit: max_bytes,
        });
    }
    let mut bytes = Vec::with_capacity(metadata.len() as usize);
    file.take(max_bytes + 1)
        .read_to_end(&mut bytes)
        .map_err(|error| ToolFailure::Io {
            path: Some(relative_display(path)),
            message: error.to_string(),
        })?;
    if bytes.len() as u64 > max_bytes {
        return Err(ToolFailure::TooLarge {
            path: relative_display(path),
            size: bytes.len() as u64,
            limit: max_bytes,
        });
    }
    if bytes.iter().take(8192).any(|byte| *byte == 0) {
        return Err(ToolFailure::BinaryFile {
            path: relative_display(path),
        });
    }
    let text =
        String::from_utf8(bytes.clone()).map_err(|error| ToolFailure::UnsupportedEncoding {
            path: relative_display(path),
            offset: error.utf8_error().valid_up_to(),
        })?;
    Ok((bytes, text))
}

/// Normalize the proposed text to the existing file's convention: its
/// dominant line ending is preserved and a UTF-8 BOM stays if it was there.
/// A create keeps exactly the proposed text.
fn normalize_proposed(base: Option<&str>, proposed: &str) -> String {
    let Some(base) = base else {
        return proposed.to_string();
    };
    let crlf = base.matches("\r\n").count();
    let lf_only = base.matches('\n').count().saturating_sub(crlf);
    let mut text = proposed.to_string();
    if crlf > 0 && lf_only == 0 {
        text = to_crlf(&text);
    } else if crlf == 0 {
        text = text.replace("\r\n", "\n");
    }
    if base.starts_with('\u{feff}') && !text.starts_with('\u{feff}') {
        text.insert(0, '\u{feff}');
    }
    text
}

fn to_crlf(text: &str) -> String {
    let mut out = String::with_capacity(text.len() + 16);
    let mut previous = '\0';
    for character in text.chars() {
        if character == '\n' && previous != '\r' {
            out.push('\r');
        }
        out.push(character);
        previous = character;
    }
    out
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Op {
    Equal,
    Delete,
    Insert,
}

/// Line operations from a longest-common-subsequence diff. Falls back to a
/// prefix/suffix split when the table would be too large; the fallback still
/// shows every old and new line of the changed middle truthfully.
fn diff_ops(old: &[&str], new: &[&str]) -> Vec<Op> {
    const MAX_CELLS: usize = 2_000_000;
    if (old.len() + 1).saturating_mul(new.len() + 1) > MAX_CELLS {
        let mut prefix = 0;
        while prefix < old.len().min(new.len()) && old[prefix] == new[prefix] {
            prefix += 1;
        }
        let mut suffix = 0;
        while suffix < old.len() - prefix
            && suffix < new.len() - prefix
            && old[old.len() - 1 - suffix] == new[new.len() - 1 - suffix]
        {
            suffix += 1;
        }
        let mut ops = vec![Op::Equal; prefix];
        ops.extend(std::iter::repeat_n(Op::Delete, old.len() - prefix - suffix));
        ops.extend(std::iter::repeat_n(Op::Insert, new.len() - prefix - suffix));
        ops.extend(std::iter::repeat_n(Op::Equal, suffix));
        return ops;
    }
    let rows = old.len() + 1;
    let columns = new.len() + 1;
    let mut table = vec![0u32; rows * columns];
    for i in (0..old.len()).rev() {
        for j in (0..new.len()).rev() {
            table[i * columns + j] = if old[i] == new[j] {
                table[(i + 1) * columns + j + 1] + 1
            } else {
                table[(i + 1) * columns + j].max(table[i * columns + j + 1])
            };
        }
    }
    let mut ops = Vec::new();
    let (mut i, mut j) = (0usize, 0usize);
    while i < old.len() && j < new.len() {
        if old[i] == new[j] {
            ops.push(Op::Equal);
            i += 1;
            j += 1;
        } else if table[(i + 1) * columns + j] >= table[i * columns + j + 1] {
            ops.push(Op::Delete);
            i += 1;
        } else {
            ops.push(Op::Insert);
            j += 1;
        }
    }
    while i < old.len() {
        ops.push(Op::Delete);
        i += 1;
    }
    while j < new.len() {
        ops.push(Op::Insert);
        j += 1;
    }
    ops
}

/// Build the exact unified diff preview (three context lines per hunk),
/// bounded to `max_lines`.
fn build_diff(
    path: &str,
    kind: PatchKind,
    before: &str,
    after: &str,
    max_lines: usize,
) -> (Vec<DiffLine>, usize, usize, bool) {
    let old: Vec<&str> = before.lines().collect();
    let new: Vec<&str> = after.lines().collect();
    let ops = diff_ops(&old, &new);
    let added = ops.iter().filter(|op| **op == Op::Insert).count();
    let removed = ops.iter().filter(|op| **op == Op::Delete).count();

    // Expand ops to (op, line number in old or new) and group into hunks.
    let mut entries: Vec<(Op, &str)> = Vec::with_capacity(ops.len());
    let (mut old_index, mut new_index) = (0usize, 0usize);
    for op in &ops {
        match op {
            Op::Equal => {
                entries.push((Op::Equal, old[old_index]));
                old_index += 1;
                new_index += 1;
            }
            Op::Delete => {
                entries.push((Op::Delete, old[old_index]));
                old_index += 1;
            }
            Op::Insert => {
                entries.push((Op::Insert, new[new_index]));
                new_index += 1;
            }
        }
    }

    const CONTEXT: usize = 3;
    let changed: Vec<usize> = entries
        .iter()
        .enumerate()
        .filter(|(_, (op, _))| *op != Op::Equal)
        .map(|(index, _)| index)
        .collect();

    let mut lines: Vec<DiffLine> = Vec::new();
    lines.push(DiffLine::new(
        DiffLineKind::File,
        match kind {
            PatchKind::Create => format!("new file: {path}"),
            PatchKind::Update => format!("modified: {path}"),
        },
    ));
    if before.ends_with('\n') != after.ends_with('\n') && !before.is_empty() {
        lines.push(DiffLine::new(
            DiffLineKind::Note,
            String::from(if after.ends_with('\n') {
                "note: a trailing newline is added"
            } else {
                "note: the trailing newline is removed"
            }),
        ));
    }
    if changed.is_empty() {
        lines.push(DiffLine::new(
            DiffLineKind::Note,
            String::from("no content change"),
        ));
        let truncated = lines.len() > max_lines;
        lines.truncate(max_lines);
        return (lines, added, removed, truncated);
    }

    let mut ranges: Vec<(usize, usize)> = Vec::new();
    for index in changed {
        let start = index.saturating_sub(CONTEXT);
        let end = (index + CONTEXT + 1).min(entries.len());
        match ranges.last_mut() {
            Some(last) if start <= last.1 => last.1 = last.1.max(end),
            _ => ranges.push((start, end)),
        }
    }

    let mut old_cursor = 0usize;
    let mut new_cursor = 0usize;
    let mut consumed = 0usize;
    for (start, end) in ranges {
        // Advance counters over lines before the hunk.
        while consumed < start {
            match entries[consumed].0 {
                Op::Equal => {
                    old_cursor += 1;
                    new_cursor += 1;
                }
                Op::Delete => old_cursor += 1,
                Op::Insert => new_cursor += 1,
            }
            consumed += 1;
        }
        let (mut hunk_old, mut hunk_new) = (0usize, 0usize);
        for (op, _) in &entries[start..end] {
            match op {
                Op::Equal => {
                    hunk_old += 1;
                    hunk_new += 1;
                }
                Op::Delete => hunk_old += 1,
                Op::Insert => hunk_new += 1,
            }
        }
        lines.push(DiffLine::new(
            DiffLineKind::Hunk,
            format!(
                "@@ -{},{} +{},{} @@",
                old_cursor + 1,
                hunk_old,
                new_cursor + 1,
                hunk_new
            ),
        ));
        for (op, text) in &entries[start..end] {
            let (kind, marker) = match op {
                Op::Equal => (DiffLineKind::Context, ' '),
                Op::Delete => (DiffLineKind::Removed, '-'),
                Op::Insert => (DiffLineKind::Added, '+'),
            };
            lines.push(DiffLine::new(kind, format!("{marker}{text}")));
            match op {
                Op::Equal => {
                    old_cursor += 1;
                    new_cursor += 1;
                }
                Op::Delete => old_cursor += 1,
                Op::Insert => new_cursor += 1,
            }
        }
        consumed = end;
    }

    let truncated = lines.len() > max_lines;
    if truncated {
        let kept = max_lines.saturating_sub(1);
        let hidden = lines.len() - kept;
        lines.truncate(kept);
        lines.push(DiffLine::new(
            DiffLineKind::Note,
            format!("… diff truncated ({hidden} more line(s)); the full bytes are still bound by digest"),
        ));
    }
    (lines, added, removed, truncated)
}

/// Prepare one proposal without writing anything to the checkout.
pub fn prepare(
    scope: &AuthorizedScope,
    args: &EditArgs,
    limits: &EditLimits,
    cancel: &Cancellation,
) -> Result<EditProposal, ToolFailure> {
    let deadline = limits.deadline.map(|budget| Instant::now() + budget);
    checkpoint(cancel, deadline)?;
    if args.patches.is_empty() {
        return Err(ToolFailure::InvalidArguments {
            message: String::from("at least one patch is required"),
        });
    }
    if args.patches.len() > limits.max_patches {
        return Err(ToolFailure::InvalidArguments {
            message: format!(
                "{} patches in one proposal; at most {} are accepted",
                args.patches.len(),
                limits.max_patches
            ),
        });
    }
    let mut seen_paths = std::collections::BTreeSet::new();
    let mut total_bytes = 0u64;
    let stage = Stage::new()?;
    let nanos = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|duration| duration.as_nanos())
        .unwrap_or(0);
    let proposal_id = format!("patch-{}-{nanos:x}", std::process::id());
    let mut patches = Vec::with_capacity(args.patches.len());
    let mut proposed_bytes = Vec::with_capacity(args.patches.len());

    for (index, patch) in args.patches.iter().enumerate() {
        checkpoint(cancel, deadline)?;
        if patch.expected_observation.is_some() {
            // Only the agent runtime can look up an observation; an
            // unresolved reference must never authorize a write here.
            return Err(ToolFailure::InvalidArguments {
                message: format!(
                    "{}: expected_observation was not resolved by the host; nothing was proposed",
                    patch.path
                ),
            });
        }
        let (requested, resolved) = resolve_write_path(scope, &patch.path)?;
        if !seen_paths.insert(resolved.clone()) {
            return Err(ToolFailure::InvalidArguments {
                message: format!(
                    "{} appears twice in one proposal",
                    relative_display(&resolved)
                ),
            });
        }
        let existing = scope.entry_metadata(&resolved)?;
        let (kind, base_digest, base_text, base_bytes) = match existing {
            Some(metadata) => {
                if metadata.is_symlink() {
                    return Err(ToolFailure::Unauthorized {
                        reason: format!(
                            "{} is a symbolic link; edits are refused through aliases",
                            relative_display(&resolved)
                        ),
                    });
                }
                if !metadata.is_file() {
                    return Err(ToolFailure::NotAFile {
                        path: relative_display(&resolved),
                    });
                }
                let expected = patch.expected_sha256.as_deref().ok_or_else(|| {
                    ToolFailure::Conflict {
                        path: relative_display(&resolved),
                        message: String::from(
                            "the file exists; expected_sha256 is required to edit it (read it first)",
                        ),
                    }
                })?;
                let (bytes, text) = read_base(scope, &resolved, limits.max_base_bytes)?;
                let digest = content_digest(&bytes);
                if !expected.eq_ignore_ascii_case(&digest) {
                    return Err(ToolFailure::Conflict {
                        path: relative_display(&resolved),
                        message: format!(
                            "the file changed since it was read (expected {}, found {})",
                            short(&expected.to_ascii_lowercase()),
                            short(&digest)
                        ),
                    });
                }
                (
                    PatchKind::Update,
                    Some(digest),
                    Some(text),
                    bytes.len() as u64,
                )
            }
            None => {
                if patch.expected_sha256.is_some() {
                    return Err(ToolFailure::Conflict {
                        path: relative_display(&resolved),
                        message: String::from(
                            "the file no longer exists; re-read the project before proposing",
                        ),
                    });
                }
                (PatchKind::Create, None, None, 0)
            }
        };

        let normalized = normalize_proposed(base_text.as_deref(), &patch.content);
        if normalized.contains('\0') {
            return Err(ToolFailure::InvalidArguments {
                message: format!(
                    "{}: proposed content contains a NUL byte; only text files are supported",
                    relative_display(&resolved)
                ),
            });
        }
        let new_bytes_raw = normalized.as_bytes();
        if new_bytes_raw.len() as u64 > limits.max_patch_bytes {
            return Err(ToolFailure::InvalidArguments {
                message: format!(
                    "{}: {} bytes proposed, above the per-patch limit of {}",
                    relative_display(&resolved),
                    new_bytes_raw.len(),
                    limits.max_patch_bytes
                ),
            });
        }
        total_bytes += new_bytes_raw.len() as u64;
        if total_bytes > limits.max_total_bytes {
            return Err(ToolFailure::InvalidArguments {
                message: format!(
                    "the proposal is above the total limit of {} bytes",
                    limits.max_total_bytes
                ),
            });
        }

        // Stage base and proposed bytes in the disposable copy, then derive
        // the preview from what was actually written there.
        let base_name = format!("base-{index}.txt");
        let new_name = format!("new-{index}.txt");
        let base_source = base_text.clone().unwrap_or_default();
        stage.write(&base_name, base_source.as_bytes())?;
        let staged_new = stage.write(&new_name, new_bytes_raw)?;
        let written = std::fs::read(&staged_new).map_err(|error| ToolFailure::Io {
            path: None,
            message: format!("could not verify the staged bytes: {error}"),
        })?;
        let new_digest = content_digest(&written);
        if new_digest != content_digest(new_bytes_raw) {
            return Err(ToolFailure::Io {
                path: None,
                message: String::from("the disposable copy did not round-trip the proposed bytes"),
            });
        }
        let staged_text = String::from_utf8_lossy(&written).into_owned();
        let staged_base = std::fs::read_to_string(stage.file(&base_name)).unwrap_or_default();
        let (diff, added, removed, truncated) = build_diff(
            &relative_display(&resolved),
            kind,
            &staged_base,
            &staged_text,
            limits.max_diff_lines,
        );

        patches.push(PreparedPatch {
            requested_path: relative_display(&requested),
            path: relative_display(&resolved),
            kind,
            base_digest,
            new_digest,
            base_bytes,
            new_bytes: written.len() as u64,
            added_lines: added,
            removed_lines: removed,
            unchanged: written == base_source.as_bytes(),
            diff,
            diff_truncated: truncated,
        });
        proposed_bytes.push(written);
    }

    Ok(EditProposal {
        proposal_id,
        workspace_id: scope.workspace_id().to_string(),
        patches,
        proposed: proposed_bytes,
    })
}

/// Execute preparation and fold it into the generic tool result.
pub(crate) fn execute(
    scope: &AuthorizedScope,
    args: &EditArgs,
    limits: &EditLimits,
    cancel: &Cancellation,
) -> Result<super::Executed, ToolFailure> {
    let proposal = prepare(scope, args, limits, cancel)?;
    let stats = ToolStats {
        files_visited: proposal.patch_count(),
        bytes_scanned: proposal.patches.iter().map(|patch| patch.base_bytes).sum(),
        bytes_returned: proposal.patches.iter().map(|patch| patch.new_bytes).sum(),
        result_count: proposal.patch_count(),
        ..ToolStats::default()
    };
    let mut executed = super::Executed::empty(ToolStatus::Succeeded, stats);
    executed.edit = Some(EditOutcome {
        proposal,
        apply: None,
    });
    Ok(executed)
}

/// Apply the approved patches. Every approved patch is re-checked against the
/// current workspace first; a failure rolls back the patches already written.
pub fn apply(
    scope: &AuthorizedScope,
    proposal: &EditProposal,
    answer: &PatchReviewAnswer,
    cancel: &Cancellation,
) -> ApplyReport {
    let mut report = ApplyReport::empty(&proposal.proposal_id);
    if proposal.workspace_id != scope.workspace_id() {
        report.failure = Some(ToolFailure::Unauthorized {
            reason: String::from("the proposal belongs to a different workspace"),
        });
        return report;
    }
    if answer.proposal_id != proposal.proposal_id {
        report.failure = Some(ToolFailure::Conflict {
            path: String::from("."),
            message: format!(
                "decisions belong to proposal {}, not {}",
                answer.proposal_id, proposal.proposal_id
            ),
        });
        return report;
    }
    if answer.decisions.len() != proposal.patch_count() {
        report.failure = Some(ToolFailure::InvalidArguments {
            message: format!(
                "{} decision(s) for {} patch(es); nothing was applied",
                answer.decisions.len(),
                proposal.patch_count()
            ),
        });
        return report;
    }

    // (patch index, original bytes for an update or None for a create)
    let mut written: Vec<(usize, Option<Vec<u8>>)> = Vec::new();
    for (index, patch) in proposal.patches.iter().enumerate() {
        if answer.decisions[index] == PatchDecision::Reject {
            report.rejected.push(patch.path.clone());
            continue;
        }
        // The engine owns this invariant, not a frontend: a patch whose
        // preview was truncated was never fully reviewed, so an Apply
        // decision cannot authorize it. Other patches keep their decisions.
        if patch.diff_truncated {
            report.refused.push(RefusedPatch {
                path: patch.path.clone(),
                reason: PatchRefusal::IncompleteReview,
            });
            continue;
        }
        if cancel.is_cancelled() {
            report.cancelled = true;
            break;
        }
        let Some(bytes) = proposal.proposed_bytes(index) else {
            report.failure = Some(ToolFailure::InvalidArguments {
                message: String::from("the proposal has no bytes for an approved patch"),
            });
            break;
        };
        match apply_one(scope, patch, bytes) {
            Ok((original, unchanged)) => {
                written.push((index, original));
                report.applied.push(AppliedPatch {
                    path: patch.path.clone(),
                    kind: patch.kind,
                    digest: patch.new_digest.clone(),
                    unchanged,
                });
            }
            Err(failure) => {
                report.failure = Some(failure);
                break;
            }
        }
    }

    if report.failure.is_some() || report.cancelled {
        for (index, original) in written.iter().rev() {
            let patch = &proposal.patches[*index];
            match rollback(scope, patch, original.as_deref()) {
                Ok(()) => report.rolled_back.push(patch.path.clone()),
                Err(()) => report.rollback_failed.push(patch.path.clone()),
            }
        }
        report.applied.clear();
    }
    report
}

/// Write one patch after re-verifying its binding. Returns the original bytes
/// (for an update) and whether the content was already identical.
fn apply_one(
    scope: &AuthorizedScope,
    patch: &PreparedPatch,
    bytes: &[u8],
) -> Result<(Option<Vec<u8>>, bool), ToolFailure> {
    let resolved = PathBuf::from(&patch.path);
    let requested = validate_relative(&patch.path)?;
    if requested != resolved {
        return Err(ToolFailure::Conflict {
            path: patch.path.clone(),
            message: String::from("the stored path is not canonical"),
        });
    }
    scope.check_not_excluded(&resolved)?;
    let metadata = scope.entry_metadata(&resolved)?;
    let original = match (&patch.kind, metadata) {
        (PatchKind::Update, Some(metadata)) => {
            if metadata.is_symlink() {
                return Err(ToolFailure::Unauthorized {
                    reason: format!("{} became a symbolic link", patch.path),
                });
            }
            if !metadata.is_file() {
                return Err(ToolFailure::NotAFile {
                    path: patch.path.clone(),
                });
            }
            let (current, _text) = read_base(scope, &resolved, MAX_RECHECK_BYTES)?;
            let digest = content_digest(&current);
            if patch.base_digest.as_deref() != Some(digest.as_str()) {
                return Err(ToolFailure::Conflict {
                    path: patch.path.clone(),
                    message: format!(
                        "the file changed after the proposal (expected {}, found {}); nothing was overwritten",
                        short(patch.base_digest.as_deref().unwrap_or("-")),
                        short(&digest)
                    ),
                });
            }
            Some(current)
        }
        (PatchKind::Update, None) => {
            return Err(ToolFailure::Conflict {
                path: patch.path.clone(),
                message: String::from("the file was deleted after the proposal"),
            })
        }
        (PatchKind::Create, Some(_)) => {
            return Err(ToolFailure::Conflict {
                path: patch.path.clone(),
                message: String::from("a file appeared at this path after the proposal"),
            })
        }
        (PatchKind::Create, None) => None,
    };

    let unchanged = original.as_deref() == Some(bytes);
    write_patch(scope, patch, bytes)?;

    // Verify exactly the approved bytes landed on disk. A mismatch restores
    // the pre-write state before reporting, so this patch is never left behind.
    let verification = read_base(scope, &resolved, MAX_RECHECK_BYTES)
        .map(|(written, _)| content_digest(&written) == patch.new_digest);
    match verification {
        Ok(true) => Ok((original, unchanged)),
        Ok(false) | Err(_) => {
            let _ = restore(scope, patch, original.as_deref());
            Err(ToolFailure::Io {
                path: Some(patch.path.clone()),
                message: String::from(
                    "the written file does not match the approved digest; the previous content was restored",
                ),
            })
        }
    }
}

/// Put a patch's pre-write state back: rewrite the original bytes or delete
/// the created file.
fn restore(
    scope: &AuthorizedScope,
    patch: &PreparedPatch,
    original: Option<&[u8]>,
) -> Result<(), ()> {
    let resolved = PathBuf::from(&patch.path);
    match original {
        None => scope.remove_regular_file(&resolved).map_err(|_| ()),
        Some(original) => {
            let (mut file, _) = scope.open_file_for_write(&resolved).map_err(|_| ())?;
            file.set_len(0)
                .and_then(|()| file.write_all(original))
                .and_then(|()| file.sync_all())
                .map_err(|_| ())
        }
    }
}

/// Write `bytes` to the target. Updates are staged in a sibling temporary file
/// and swapped in; creates use an exclusive create. The caller verified the
/// binding immediately before.
fn write_patch(
    scope: &AuthorizedScope,
    patch: &PreparedPatch,
    bytes: &[u8],
) -> Result<(), ToolFailure> {
    let resolved = PathBuf::from(&patch.path);
    match patch.kind {
        PatchKind::Create => {
            let mut file = scope.create_file_new(&resolved)?;
            let write = file
                .write_all(bytes)
                .and_then(|()| file.sync_all())
                .map_err(|error| ToolFailure::Io {
                    path: Some(patch.path.clone()),
                    message: error.to_string(),
                });
            if let Err(failure) = write {
                drop(file);
                scope.remove_regular_file(&resolved).ok();
                return Err(failure);
            }
            Ok(())
        }
        PatchKind::Update => {
            let tag = format!(
                "{}-{}",
                short(&patch.new_digest),
                std::time::SystemTime::now()
                    .duration_since(std::time::UNIX_EPOCH)
                    .map(|duration| duration.as_nanos())
                    .unwrap_or(0)
            );
            let parent = resolved.parent().unwrap_or(Path::new(""));
            let temp = if parent.as_os_str().is_empty() {
                PathBuf::from(format!(".recall-edit-{tag}.tmp"))
            } else {
                parent.join(format!(".recall-edit-{tag}.tmp"))
            };
            let backup = if parent.as_os_str().is_empty() {
                PathBuf::from(format!(".recall-edit-{tag}.bak"))
            } else {
                parent.join(format!(".recall-edit-{tag}.bak"))
            };
            // Stage the exact bytes.
            let staged = (|| -> Result<(), ToolFailure> {
                let mut file = scope.create_file_new(&temp)?;
                file.write_all(bytes)
                    .and_then(|()| file.sync_all())
                    .map_err(|error| ToolFailure::Io {
                        path: Some(relative_display(&temp)),
                        message: error.to_string(),
                    })?;
                Ok(())
            })();
            if let Err(failure) = staged {
                scope.remove_regular_file(&temp).ok();
                return Err(failure);
            }
            if cfg!(windows) {
                // Windows cannot rename over an existing file.
                if let Err(error) = scope.rename_within(&resolved, &backup) {
                    scope.remove_regular_file(&temp).ok();
                    return Err(error);
                }
                if let Err(error) = scope.rename_within(&temp, &resolved) {
                    scope.rename_within(&backup, &resolved).ok();
                    scope.remove_regular_file(&temp).ok();
                    return Err(error);
                }
                scope.remove_regular_file(&backup).ok();
            } else {
                if let Err(error) = scope.rename_within(&temp, &resolved) {
                    scope.remove_regular_file(&temp).ok();
                    return Err(error);
                }
            }
            Ok(())
        }
    }
}

/// Restore a patch that was already written. Never clobbers a concurrent
/// change: the current digest must still be the one this proposal wrote.
fn rollback(
    scope: &AuthorizedScope,
    patch: &PreparedPatch,
    original: Option<&[u8]>,
) -> Result<(), ()> {
    let resolved = PathBuf::from(&patch.path);
    let current = read_base(scope, &resolved, MAX_RECHECK_BYTES)
        .map(|(bytes, _)| bytes)
        .map_err(|_| ())?;
    if content_digest(&current) != patch.new_digest {
        return Err(());
    }
    match original {
        None => {
            scope.remove_regular_file(&resolved).map_err(|_| ())?;
            match scope.entry_metadata(&resolved) {
                Ok(None) => Ok(()),
                _ => Err(()),
            }
        }
        Some(original) => {
            restore(scope, patch, Some(original))?;
            let (restored, _) = read_base(scope, &resolved, MAX_RECHECK_BYTES).map_err(|_| ())?;
            if content_digest(&restored) == content_digest(original) {
                Ok(())
            } else {
                Err(())
            }
        }
    }
}

/// Test-only: prepare a two-patch proposal (one update, one create) against a
/// throwaway workspace and clean it up. Shared by terminal and runtime tests.
#[cfg(test)]
pub(crate) fn sample_proposal(tag: &str) -> EditProposal {
    sample_proposal_with(tag, &EditLimits::defaults(), "new a\n")
}

/// Test-only: like [`sample_proposal`] but the first patch's preview is
/// truncated by a small `max_diff_lines`, so it cannot be fully reviewed.
#[cfg(test)]
pub(crate) fn sample_truncated_proposal(tag: &str) -> EditProposal {
    // The create patch's preview is three lines, so it stays complete; the
    // update's twenty-line change does not fit.
    let limits = EditLimits {
        max_diff_lines: 4,
        ..EditLimits::defaults()
    };
    let long = (0..20)
        .map(|index| format!("long proposed line {index}\n"))
        .collect::<String>();
    let proposal = sample_proposal_with(tag, &limits, &long);
    assert!(proposal.patches[0].diff_truncated, "the update truncates");
    assert!(!proposal.patches[1].diff_truncated, "the create fits");
    proposal
}

#[cfg(test)]
fn sample_proposal_with(tag: &str, limits: &EditLimits, a_content: &str) -> EditProposal {
    let nanos = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|duration| duration.as_nanos())
        .unwrap_or(0);
    let dir = std::env::temp_dir().join(format!(
        "recall-edit-sample-{tag}-{}-{nanos}",
        std::process::id()
    ));
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(dir.join("a.txt"), b"old a\n").unwrap();
    let workspace = crate::project::ProjectWorkspace::discover(&dir).unwrap();
    let authorized = workspace
        .authorize(crate::project::ProjectAccess::Trusted)
        .unwrap();
    let scope = AuthorizedScope::open(&authorized).unwrap();
    let proposal = prepare(
        &scope,
        &EditArgs {
            patches: vec![
                PatchArgs {
                    path: String::from("a.txt"),
                    content: a_content.to_string(),
                    expected_sha256: Some(content_digest(b"old a\n")),
                    expected_observation: None,
                },
                PatchArgs {
                    path: String::from("b.txt"),
                    content: String::from("new b\n"),
                    expected_sha256: None,
                    expected_observation: None,
                },
            ],
        },
        limits,
        &Cancellation::new(),
    )
    .unwrap();
    std::fs::remove_dir_all(&dir).ok();
    proposal
}

#[cfg(test)]
mod tests {
    use super::super::scope::tests::{scope_for, workspace, write as write_file};
    use super::*;
    use crate::sha256::sha256_hex;

    fn args(patches: Vec<(&str, &str, Option<&str>)>) -> EditArgs {
        EditArgs {
            patches: patches
                .into_iter()
                .map(|(path, content, digest)| PatchArgs {
                    path: path.to_string(),
                    content: content.to_string(),
                    expected_sha256: digest.map(str::to_string),
                    expected_observation: None,
                })
                .collect(),
        }
    }

    fn prepare_ok(dir: &Path, args: &EditArgs) -> EditProposal {
        let scope = scope_for(dir);
        prepare(&scope, args, &EditLimits::defaults(), &Cancellation::new()).unwrap()
    }

    fn all_apply(proposal: &EditProposal) -> PatchReviewAnswer {
        PatchReviewAnswer {
            proposal_id: proposal.proposal_id.clone(),
            decisions: vec![PatchDecision::Apply; proposal.patch_count()],
        }
    }

    #[test]
    fn creating_the_first_file_in_an_empty_project_writes_real_bytes() {
        let (dir, _workspace) = workspace("edit-empty");
        let html = "<!doctype html>\n<html lang=\"en\">\n<body>héllo ∞</body>\n</html>\n";
        let proposal = prepare_ok(&dir, &args(vec![("index.html", html, None)]));
        assert_eq!(proposal.patch_count(), 1);
        let patch = &proposal.patches[0];
        assert_eq!(patch.kind, PatchKind::Create);
        assert_eq!(patch.base_digest, None);
        assert_eq!(patch.new_digest, sha256_hex(html.as_bytes()));
        assert_eq!(patch.added_lines, 4);
        assert!(!patch.diff_truncated);
        let scope = scope_for(&dir);
        let report = apply(
            &scope,
            &proposal,
            &all_apply(&proposal),
            &Cancellation::new(),
        );
        assert!(report.is_success(), "{report:?}");
        assert_eq!(report.applied.len(), 1);
        assert_eq!(
            std::fs::read(dir.join("index.html")).unwrap(),
            html.as_bytes()
        );
        std::fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn nothing_is_written_before_apply_and_rejection_writes_nothing() {
        let (dir, _workspace) = workspace("edit-reject");
        let proposal = prepare_ok(&dir, &args(vec![("a.txt", "one\n", None)]));
        assert!(!dir.join("a.txt").exists(), "preparation is read-only");
        let scope = scope_for(&dir);
        let answer = PatchReviewAnswer::reject_all(&proposal.proposal_id, 1);
        let report = apply(&scope, &proposal, &answer, &Cancellation::new());
        assert!(report.is_success());
        assert_eq!(report.applied.len(), 0);
        assert_eq!(report.rejected, vec![String::from("a.txt")]);
        assert!(!dir.join("a.txt").exists());
        std::fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn an_update_requires_the_observed_digest_and_preserves_crlf_and_bom() {
        let (dir, _workspace) = workspace("edit-update");
        let base = "\u{feff}alpha\r\nbeta\r\n".as_bytes();
        write_file(&dir, "win.txt", base);
        let digest = sha256_hex(base);
        // The model proposes LF text; the file's CRLF convention and BOM win.
        let proposal = prepare_ok(
            &dir,
            &args(vec![("win.txt", "alpha\r\nbeta\r\ngamma\n", Some(&digest))]),
        );
        let patch = &proposal.patches[0];
        assert_eq!(patch.kind, PatchKind::Update);
        assert_eq!(patch.base_bytes, base.len() as u64);
        assert_eq!(
            proposal.proposed_bytes(0).unwrap(),
            "\u{feff}alpha\r\nbeta\r\ngamma\r\n".as_bytes()
        );
        let scope = scope_for(&dir);
        let report = apply(
            &scope,
            &proposal,
            &all_apply(&proposal),
            &Cancellation::new(),
        );
        assert!(report.is_success());
        assert_eq!(
            std::fs::read(dir.join("win.txt")).unwrap(),
            proposal.proposed_bytes(0).unwrap()
        );
        std::fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn a_stale_digest_is_refused_at_preparation() {
        let (dir, _workspace) = workspace("edit-stale");
        write_file(&dir, "a.txt", b"current\n");
        let scope = scope_for(&dir);
        let error = prepare(
            &scope,
            &args(vec![("a.txt", "next\n", Some(&sha256_hex(b"old")))]),
            &EditLimits::defaults(),
            &Cancellation::new(),
        )
        .unwrap_err();
        assert!(matches!(error, ToolFailure::Conflict { .. }), "{error:?}");
        std::fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn a_change_after_review_fails_closed_at_apply() {
        let (dir, _workspace) = workspace("edit-drift");
        write_file(&dir, "a.txt", b"base\n");
        let digest = sha256_hex(b"base\n");
        let proposal = prepare_ok(&dir, &args(vec![("a.txt", "edited\n", Some(&digest))]));
        // Someone else edits the file while the user reviews.
        write_file(&dir, "a.txt", b"concurrent\n");
        let scope = scope_for(&dir);
        let report = apply(
            &scope,
            &proposal,
            &all_apply(&proposal),
            &Cancellation::new(),
        );
        assert!(!report.is_success());
        assert!(matches!(report.failure, Some(ToolFailure::Conflict { .. })));
        assert_eq!(std::fs::read(dir.join("a.txt")).unwrap(), b"concurrent\n");
        std::fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn overwrites_are_refused_in_both_directions() {
        let (dir, _workspace) = workspace("edit-overwrite");
        write_file(&dir, "exists.txt", b"keep\n");
        let scope = scope_for(&dir);
        // Create over an existing file without a digest.
        let error = prepare(
            &scope,
            &args(vec![("exists.txt", "replace\n", None)]),
            &EditLimits::defaults(),
            &Cancellation::new(),
        )
        .unwrap_err();
        assert!(matches!(error, ToolFailure::Conflict { .. }));
        // Update a file that does not exist.
        let error = prepare(
            &scope,
            &args(vec![("missing.txt", "new\n", Some(&sha256_hex(b"x")))]),
            &EditLimits::defaults(),
            &Cancellation::new(),
        )
        .unwrap_err();
        assert!(matches!(error, ToolFailure::Conflict { .. }));
        assert_eq!(std::fs::read(dir.join("exists.txt")).unwrap(), b"keep\n");
        std::fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn excluded_paths_are_refused_even_when_named_directly() {
        let (dir, _workspace) = workspace("edit-excluded");
        let scope = scope_for(&dir);
        for path in [".env", ".git/config", "target/out.bin", "history.db"] {
            let error = prepare(
                &scope,
                &args(vec![(path, "x\n", None)]),
                &EditLimits::defaults(),
                &Cancellation::new(),
            )
            .unwrap_err();
            assert!(
                matches!(error, ToolFailure::Excluded { .. }),
                "{path}: {error:?}"
            );
        }
        std::fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn escapes_and_aliases_are_refused() {
        let (dir, _workspace) = workspace("edit-escape");
        write_file(&dir, "real.txt", b"real\n");
        let outside = dir.parent().unwrap().join(format!(
            "recall-edit-outside-{}-{}.txt",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map(|d| d.as_nanos())
                .unwrap_or(0)
        ));
        std::fs::write(&outside, b"outside\n").unwrap();
        let scope = scope_for(&dir);
        let outside_text = outside.to_string_lossy().to_string();
        for path in ["../escape.txt", outside_text.as_str()] {
            assert!(
                prepare(
                    &scope,
                    &args(vec![(path, "x\n", None)]),
                    &EditLimits::defaults(),
                    &Cancellation::new(),
                )
                .is_err(),
                "{path}"
            );
        }
        // A symlink alias is refused even when it points inside.
        let link = dir.join("alias.txt");
        let created = make_file_symlink(Path::new("real.txt"), &link);
        if created {
            let error = prepare(
                &scope,
                &args(vec![("alias.txt", "x\n", None)]),
                &EditLimits::defaults(),
                &Cancellation::new(),
            )
            .unwrap_err();
            assert!(
                matches!(error, ToolFailure::Unauthorized { .. }),
                "{error:?}"
            );
        }
        std::fs::remove_file(&outside).ok();
        std::fs::remove_dir_all(&dir).ok();
    }

    #[cfg(unix)]
    fn make_file_symlink(original: &Path, link: &Path) -> bool {
        std::os::unix::fs::symlink(original, link).is_ok()
    }

    #[cfg(windows)]
    fn make_file_symlink(original: &Path, link: &Path) -> bool {
        std::os::windows::fs::symlink_file(original, link).is_ok()
    }

    #[test]
    fn a_partial_failure_rolls_back_the_patches_already_written() {
        let (dir, _workspace) = workspace("edit-rollback");
        write_file(&dir, "b.txt", b"base b\n");
        let digest_b = sha256_hex(b"base b\n");
        let proposal = prepare_ok(
            &dir,
            &args(vec![
                ("a.txt", "created a\n", None),
                ("b.txt", "edited b\n", Some(&digest_b)),
            ]),
        );
        // b changes after review; a is still valid and gets written first.
        write_file(&dir, "b.txt", b"concurrent b\n");
        let scope = scope_for(&dir);
        let report = apply(
            &scope,
            &proposal,
            &all_apply(&proposal),
            &Cancellation::new(),
        );
        assert!(!report.is_success());
        assert_eq!(report.rolled_back, vec![String::from("a.txt")]);
        assert!(!dir.join("a.txt").exists(), "the create was rolled back");
        assert_eq!(std::fs::read(dir.join("b.txt")).unwrap(), b"concurrent b\n");
        std::fs::remove_dir_all(&dir).ok();
    }

    /// Prepare a two-patch proposal (update + create) whose update preview is
    /// truncated by a tiny diff-line cap. Keeps the workspace alive so the
    /// engine-level apply can be exercised.
    fn truncated_proposal(dir: &Path) -> EditProposal {
        write_file(dir, "a.txt", b"old a\n");
        let long: String = (0..20)
            .map(|index| format!("long proposed line {index}\n"))
            .collect();
        let limits = EditLimits {
            max_diff_lines: 4,
            ..EditLimits::defaults()
        };
        let scope = scope_for(dir);
        let proposal = prepare(
            &scope,
            &args(vec![
                ("a.txt", &long, Some(&content_digest(b"old a\n"))),
                ("b.txt", "new b\n", None),
            ]),
            &limits,
            &Cancellation::new(),
        )
        .unwrap();
        assert!(proposal.patches[0].diff_truncated);
        assert!(!proposal.patches[1].diff_truncated);
        proposal
    }

    #[test]
    fn a_truncated_preview_is_never_applied_by_the_engine() {
        // Direct engine call: no terminal, no gate. A frontend that answered
        // "apply" for the truncated patch must still not get it written.
        let (dir, _workspace) = workspace("edit-truncated-engine");
        let proposal = truncated_proposal(&dir);
        let scope = scope_for(&dir);
        let report = apply(
            &scope,
            &proposal,
            &all_apply(&proposal),
            &Cancellation::new(),
        );
        assert!(report.is_success(), "{report:?}");
        assert_eq!(
            report.refused,
            vec![RefusedPatch {
                path: String::from("a.txt"),
                reason: PatchRefusal::IncompleteReview,
            }]
        );
        assert_eq!(report.applied.len(), 1, "the complete create still applies");
        assert_eq!(report.applied[0].path, "b.txt");
        assert_eq!(
            std::fs::read(dir.join("a.txt")).unwrap(),
            b"old a\n",
            "the unreviewable update is untouched"
        );
        assert_eq!(std::fs::read(dir.join("b.txt")).unwrap(), b"new b\n");
        // The refusal carries a structured explanation, not just a label.
        assert!(matches!(
            report.refused[0].reason.failure("a.txt"),
            ToolFailure::Unauthorized { .. }
        ));
        std::fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn a_truncated_patch_alone_writes_nothing_and_keeps_other_decisions() {
        let (dir, _workspace) = workspace("edit-truncated-only");
        let proposal = truncated_proposal(&dir);
        let scope = scope_for(&dir);
        let answer = PatchReviewAnswer {
            proposal_id: proposal.proposal_id.clone(),
            decisions: vec![PatchDecision::Apply, PatchDecision::Reject],
        };
        let report = apply(&scope, &proposal, &answer, &Cancellation::new());
        assert!(report.is_success(), "{report:?}");
        assert!(report.applied.is_empty());
        assert_eq!(report.refused.len(), 1);
        assert_eq!(report.rejected, vec![String::from("b.txt")]);
        assert_eq!(std::fs::read(dir.join("a.txt")).unwrap(), b"old a\n");
        assert!(!dir.join("b.txt").exists());
        std::fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn cancellation_before_apply_writes_nothing() {
        let (dir, _workspace) = workspace("edit-cancel");
        let proposal = prepare_ok(&dir, &args(vec![("a.txt", "one\n", None)]));
        let cancel = Cancellation::new();
        cancel.cancel();
        let scope = scope_for(&dir);
        let report = apply(&scope, &proposal, &all_apply(&proposal), &cancel);
        assert!(report.cancelled);
        assert_eq!(report.applied.len(), 0);
        assert!(!dir.join("a.txt").exists());
        std::fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn a_late_answer_for_another_proposal_is_refused() {
        let (dir, _workspace) = workspace("edit-late");
        let proposal = prepare_ok(&dir, &args(vec![("a.txt", "one\n", None)]));
        let scope = scope_for(&dir);
        let mut answer = all_apply(&proposal);
        answer.proposal_id = String::from("patch-other");
        let report = apply(&scope, &proposal, &answer, &Cancellation::new());
        assert!(!report.is_success());
        assert!(!dir.join("a.txt").exists());
        // Wrong decision count is refused too.
        let short = PatchReviewAnswer {
            proposal_id: proposal.proposal_id.clone(),
            decisions: Vec::new(),
        };
        let report = apply(&scope, &proposal, &short, &Cancellation::new());
        assert!(!report.is_success());
        assert!(!dir.join("a.txt").exists());
        std::fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn mixed_decisions_only_write_the_approved_patch() {
        let (dir, _workspace) = workspace("edit-mixed");
        let proposal = prepare_ok(
            &dir,
            &args(vec![
                ("keep.txt", "keep\n", None),
                ("skip.txt", "skip\n", None),
            ]),
        );
        let scope = scope_for(&dir);
        let answer = PatchReviewAnswer {
            proposal_id: proposal.proposal_id.clone(),
            decisions: vec![PatchDecision::Apply, PatchDecision::Reject],
        };
        let report = apply(&scope, &proposal, &answer, &Cancellation::new());
        assert!(report.is_success());
        assert!(dir.join("keep.txt").exists());
        assert!(!dir.join("skip.txt").exists());
        std::fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn unicode_paths_and_content_are_written_and_digested_exactly() {
        let (dir, _workspace) = workspace("edit-unicode");
        std::fs::create_dir_all(dir.join("données")).unwrap();
        let content = "const greeting = \"héllo ∞ 世界\";\n";
        let proposal = prepare_ok(&dir, &args(vec![("données/éxample.js", content, None)]));
        assert_eq!(proposal.patches[0].path, "données/éxample.js");
        let scope = scope_for(&dir);
        let report = apply(
            &scope,
            &proposal,
            &all_apply(&proposal),
            &Cancellation::new(),
        );
        assert!(report.is_success(), "{report:?}");
        assert_eq!(
            std::fs::read(dir.join("données").join("éxample.js")).unwrap(),
            content.as_bytes()
        );
        std::fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn empty_content_creates_an_empty_file() {
        let (dir, _workspace) = workspace("edit-empty-content");
        let proposal = prepare_ok(&dir, &args(vec![(".gitkeep", "", None)]));
        assert_eq!(proposal.proposed_bytes(0).unwrap(), b"");
        let scope = scope_for(&dir);
        let report = apply(
            &scope,
            &proposal,
            &all_apply(&proposal),
            &Cancellation::new(),
        );
        assert!(report.is_success());
        assert_eq!(std::fs::read(dir.join(".gitkeep")).unwrap(), b"");
        std::fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn the_diff_is_exact_and_shows_hunks() {
        let (dir, _workspace) = workspace("edit-diff");
        let base: String = (0..20).map(|index| format!("line {index}\n")).collect();
        write_file(&dir, "a.txt", base.as_bytes());
        let digest = sha256_hex(base.as_bytes());
        let mut edited = base.clone();
        edited = edited.replace("line 8\n", "line eight\n");
        let proposal = prepare_ok(&dir, &args(vec![("a.txt", &edited, Some(&digest))]));
        let patch = &proposal.patches[0];
        assert_eq!(patch.added_lines, 1);
        assert_eq!(patch.removed_lines, 1);
        let text: Vec<&str> = patch.diff.iter().map(|line| line.text.as_str()).collect();
        assert!(text.contains(&"-line 8"));
        assert!(text.contains(&"+line eight"));
        assert!(text.iter().any(|line| line.starts_with("@@")));
        assert!(text.contains(&" line 5"), "context is kept: {text:?}");
        assert!(text.contains(&" line 11"), "context is kept: {text:?}");
        std::fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn identical_content_is_reported_as_unchanged() {
        let (dir, _workspace) = workspace("edit-unchanged");
        write_file(&dir, "a.txt", b"same\n");
        let digest = sha256_hex(b"same\n");
        let proposal = prepare_ok(&dir, &args(vec![("a.txt", "same\n", Some(&digest))]));
        assert!(proposal.patches[0].unchanged);
        assert!(proposal.patches[0]
            .diff
            .iter()
            .any(|line| line.text.contains("no content change")));
        std::fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn a_binary_or_non_utf8_base_is_refused() {
        let (dir, _workspace) = workspace("edit-binary");
        write_file(&dir, "bin.dat", &[0x00, 0x01, 0x02]);
        write_file(&dir, "latin1.txt", &[0x61, 0xff, 0x62]);
        let scope = scope_for(&dir);
        let error = prepare(
            &scope,
            &args(vec![(
                "bin.dat",
                "x\n",
                Some(&sha256_hex(&[0x00, 0x01, 0x02])),
            )]),
            &EditLimits::defaults(),
            &Cancellation::new(),
        )
        .unwrap_err();
        assert!(matches!(error, ToolFailure::BinaryFile { .. }));
        let error = prepare(
            &scope,
            &args(vec![(
                "latin1.txt",
                "x\n",
                Some(&sha256_hex(&[0x61, 0xff, 0x62])),
            )]),
            &EditLimits::defaults(),
            &Cancellation::new(),
        )
        .unwrap_err();
        assert!(matches!(error, ToolFailure::UnsupportedEncoding { .. }));
        std::fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn oversized_and_duplicate_proposals_are_refused() {
        let (dir, _workspace) = workspace("edit-limits");
        let scope = scope_for(&dir);
        let error = prepare(
            &scope,
            &args(vec![("a.txt", "one\n", None), ("a.txt", "two\n", None)]),
            &EditLimits::defaults(),
            &Cancellation::new(),
        )
        .unwrap_err();
        assert!(matches!(error, ToolFailure::InvalidArguments { .. }));
        let mut limits = EditLimits::defaults();
        limits.max_patch_bytes = 4;
        let error = prepare(
            &scope,
            &args(vec![("b.txt", "too long\n", None)]),
            &limits,
            &Cancellation::new(),
        )
        .unwrap_err();
        assert!(matches!(error, ToolFailure::InvalidArguments { .. }));
        std::fs::remove_dir_all(&dir).ok();
    }
}
