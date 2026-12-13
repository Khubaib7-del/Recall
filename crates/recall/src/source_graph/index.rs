//! Incremental, bounded source indexing over an authorized workspace.
//!
//! One [`SourceIndex`] belongs to one workspace identity. A full scan walks
//! the authorized scope through the same ignore-aware, exclusion-filtered
//! walker the read-only tools use, and every file is opened through the
//! capability handle - the index can never see more than the tools can.
//!
//! Updates are incremental by content digest: an unchanged file is not
//! reparsed, a changed file has its previous nodes and edges removed before
//! the new ones are inserted, a deleted file is removed entirely, and a file
//! whose digest reappears at another path is reported as a rename. When a
//! file's declarations change, the unchanged files are re-resolved from their
//! kept pending references (never re-parsed), so a caller still points at a
//! renamed-and-restored definition and no stale relationship survives.
//! Resolution is name-and-path based: an edge is `resolved` only when exactly
//! one local definition matched, `ambiguous` when several did (with the
//! candidates recorded), and `candidate` for external import targets. Nothing
//! here claims compiler-level understanding.

use super::duplicates::{self, DuplicateCandidate, Fingerprint};
use super::graph::{Confidence, EdgeKind, SourceGraph, SymbolEdge, SymbolNode};
use super::parse::{self, FileExtraction, PendingRef, Target};
use super::{SkipReason, SourceGraphError, SourceSpan, SymbolKind};
use crate::project::ExclusionPolicy;
use crate::sha256::sha256_hex;
use crate::tools::{AuthorizedScope, Cancellation};
use std::collections::{BTreeMap, BTreeSet};
use std::io::Read;
use std::path::Path;
use std::time::{Duration, Instant};

/// Resource envelope for one index operation. Every field is a hard bound.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SourceIndexLimits {
    /// Most files visited in one walk.
    pub max_files: usize,
    /// Most bytes accepted from one file.
    pub max_file_bytes: u64,
    /// Most bytes parsed across all changed files in one operation.
    pub max_total_bytes: u64,
    /// Most symbol nodes in the graph.
    pub max_symbols: usize,
    /// Most edges in the graph.
    pub max_edges: usize,
    /// Most duplicate pairs reported.
    pub max_duplicate_pairs: usize,
    /// Most alternative candidates recorded on one ambiguous edge.
    pub max_candidates: usize,
    /// Wall-clock budget for one operation.
    pub deadline: Option<Duration>,
}

impl SourceIndexLimits {
    pub fn defaults() -> Self {
        Self {
            max_files: 512,
            max_file_bytes: 512 * 1024,
            max_total_bytes: 16 * 1024 * 1024,
            max_symbols: 20_000,
            max_edges: 50_000,
            max_duplicate_pairs: 500,
            max_candidates: 8,
            deadline: Some(Duration::from_secs(10)),
        }
    }

    /// Check that the limits can be honored at all.
    pub fn validate(&self) -> Result<(), SourceGraphError> {
        if self.max_files == 0 {
            return Err(SourceGraphError::InvalidLimits {
                message: String::from("max_files must be at least 1"),
            });
        }
        if self.max_file_bytes == 0 {
            return Err(SourceGraphError::InvalidLimits {
                message: String::from("max_file_bytes must be at least 1"),
            });
        }
        if self.max_candidates == 0 {
            return Err(SourceGraphError::InvalidLimits {
                message: String::from("max_candidates must be at least 1"),
            });
        }
        Ok(())
    }
}

impl Default for SourceIndexLimits {
    fn default() -> Self {
        Self::defaults()
    }
}

/// How one file's parse ended.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ParseStatus {
    /// No error or missing nodes.
    Clean,
    /// The parser recovered from syntax errors; the declarations that could
    /// be read are indexed.
    Recovered { error_nodes: usize },
}

impl ParseStatus {
    pub fn label(self) -> &'static str {
        match self {
            ParseStatus::Clean => "clean",
            ParseStatus::Recovered { .. } => "recovered",
        }
    }
}

/// What the index knows about one file.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FileRecord {
    pub path: String,
    /// SHA-256 of the exact file bytes.
    pub digest: String,
    pub bytes: u64,
    pub language: &'static str,
    pub parse: ParseStatus,
    pub symbols: usize,
    pub edges: usize,
    pub unresolved_refs: usize,
    pub ambiguous_refs: usize,
}

/// One file that could not be indexed, with a content-free reason.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SkippedFile {
    pub path: String,
    pub reason: SkipReason,
}

/// One detected rename: the same content under a new path.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FileRename {
    pub from: String,
    pub to: String,
}

/// Why an operation stopped early.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum IndexStop {
    Cancelled,
    Deadline,
}

impl IndexStop {
    pub fn label(self) -> &'static str {
        match self {
            IndexStop::Cancelled => "cancelled",
            IndexStop::Deadline => "deadline",
        }
    }
}

/// Measured result of one index operation.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct IndexReport {
    pub files_seen: usize,
    pub files_indexed: usize,
    pub files_unchanged: usize,
    pub files_removed: usize,
    /// Unchanged files whose references were re-resolved (not re-parsed)
    /// because another file's declarations changed.
    pub files_re_resolved: usize,
    pub files_skipped: usize,
    /// Bounded detail for skipped files (the count above is exact).
    pub skipped: Vec<SkippedFile>,
    pub renames: Vec<FileRename>,
    pub stale_edges_removed: usize,
    pub symbols: usize,
    pub edges: usize,
    pub unresolved_references: usize,
    pub ambiguous_references: usize,
    pub duplicate_candidates: usize,
    /// A limit stopped the work before it finished.
    pub truncated: bool,
    pub stop: Option<IndexStop>,
    pub elapsed_ms: u64,
}

impl IndexReport {
    /// One compact line for a panel or a log.
    pub fn summary(&self) -> String {
        let mut text = format!(
            "{} indexed, {} unchanged, {} removed, {} skipped · {} symbols, {} edges · {} ms",
            self.files_indexed,
            self.files_unchanged,
            self.files_removed,
            self.files_skipped,
            self.symbols,
            self.edges,
            self.elapsed_ms
        );
        if !self.renames.is_empty() {
            text.push_str(&format!(" · {} rename(s)", self.renames.len()));
        }
        if self.files_re_resolved > 0 {
            text.push_str(&format!(" · {} re-resolved", self.files_re_resolved));
        }
        if self.stale_edges_removed > 0 {
            text.push_str(&format!(" · {} stale edge(s)", self.stale_edges_removed));
        }
        if self.truncated {
            text.push_str(" · truncated");
        }
        if let Some(stop) = self.stop {
            text.push_str(" · ");
            text.push_str(stop.label());
        }
        text
    }
}

/// Whether a recorded file still matches the workspace.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Staleness {
    /// The file's bytes still have the recorded digest.
    Fresh,
    /// The file changed since it was indexed.
    Changed { recorded: String, current: String },
    /// The file no longer exists.
    Missing,
}

/// Project-wide statistics combining the graph, files and duplicate
/// candidates. Everything is counted, not estimated.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AtlasStats {
    pub files: usize,
    /// Nodes that are neither file roots nor external targets.
    pub symbols: usize,
    pub external_targets: usize,
    pub edges: usize,
    /// Every edge kind in fixed order, including zero counts.
    pub edges_by_kind: Vec<(EdgeKind, usize)>,
    /// Every confidence in fixed order, including zero counts.
    pub edges_by_confidence: Vec<(Confidence, usize)>,
    pub unresolved_references: usize,
    pub ambiguous_references: usize,
    pub duplicate_candidates: usize,
    pub exact_duplicates: usize,
    pub structural_similarities: usize,
    pub unresolved_semantic_similarities: usize,
    /// Files the parser had to recover in.
    pub recovered_files: usize,
}

/// The engine-owned source index of one workspace.
#[derive(Debug, Clone, Default)]
pub struct SourceIndex {
    workspace_id: String,
    graph: SourceGraph,
    files: BTreeMap<String, FileRecord>,
    /// Pending references per file, kept so an unchanged file can be
    /// re-resolved against a changed set of definitions without reparsing it.
    refs: BTreeMap<String, Vec<PendingRef>>,
    fingerprints: BTreeMap<String, Fingerprint>,
    duplicates: Vec<DuplicateCandidate>,
    /// A stopped operation may have left part of the graph unresolved; the
    /// next operation re-resolves everything once before trusting the index.
    dirty: bool,
}

/// Content read from one file through the authorized scope.
struct SourceText {
    text: String,
    digest: String,
    bytes: u64,
}

impl SourceIndex {
    /// A fresh index for one workspace identity. Nothing is shared between
    /// projects or worktrees: one index belongs to one workspace.
    pub fn new(workspace_id: impl Into<String>) -> Self {
        Self {
            workspace_id: workspace_id.into(),
            ..Self::default()
        }
    }

    pub fn workspace_id(&self) -> &str {
        &self.workspace_id
    }

    pub fn graph(&self) -> &SourceGraph {
        &self.graph
    }

    /// Indexed files in path order.
    pub fn files(&self) -> impl Iterator<Item = &FileRecord> {
        self.files.values()
    }

    pub fn file(&self, path: &str) -> Option<&FileRecord> {
        self.files.get(path)
    }

    pub fn duplicate_candidates(&self) -> &[DuplicateCandidate] {
        &self.duplicates
    }

    /// Full scan of the authorized workspace. Unchanged files are skipped by
    /// digest; removed and renamed files are invalidated.
    pub fn index_scope(
        &mut self,
        scope: &AuthorizedScope,
        limits: &SourceIndexLimits,
        cancel: &Cancellation,
    ) -> Result<IndexReport, SourceGraphError> {
        limits.validate()?;
        let started = Instant::now();
        let deadline = limits.deadline.map(|budget| started + budget);
        let mut report = IndexReport::default();
        let (paths, walk_truncated, walk_stop) =
            self.collect_paths(scope, limits, cancel, deadline, &mut report);
        report.truncated |= walk_truncated;
        let mut stop = walk_stop;
        if stop.is_none() {
            let seen: BTreeSet<String> = paths.iter().cloned().collect();
            let removed: Vec<String> = self
                .files
                .keys()
                .filter(|path| !seen.contains(*path))
                .cloned()
                .collect();
            self.apply(
                scope,
                paths,
                removed,
                limits,
                cancel,
                deadline,
                &mut report,
                &mut stop,
            );
        }
        report.stop = stop;
        report.elapsed_ms = started.elapsed().as_millis() as u64;
        Ok(report)
    }

    /// Targeted update for explicitly named paths: each existing file is
    /// re-read and re-indexed only if its digest changed; a missing path that
    /// is recorded is removed. Paths are still opened through the scope, so
    /// nothing outside the workspace can be reached.
    pub fn update_paths(
        &mut self,
        scope: &AuthorizedScope,
        paths: &[String],
        limits: &SourceIndexLimits,
        cancel: &Cancellation,
    ) -> Result<IndexReport, SourceGraphError> {
        limits.validate()?;
        let started = Instant::now();
        let deadline = limits.deadline.map(|budget| started + budget);
        let mut report = IndexReport::default();
        let mut stop = None;
        let mut removed = Vec::new();
        let mut candidates = Vec::new();
        let policy = ExclusionPolicy::default();
        for path in paths {
            if let Some(reason) = check_stop(cancel, deadline) {
                stop = Some(reason);
                break;
            }
            let normalized = path.replace('\\', "/");
            let normalized = normalized.trim_start_matches("./").to_string();
            if normalized.is_empty() {
                continue;
            }
            report.files_seen += 1;
            if policy.is_excluded(Path::new(&normalized)) {
                push_skipped(&mut report, &normalized, SkipReason::Excluded);
                continue;
            }
            // One existence check here; the actual read happens once in
            // `apply`. Paths are still opened through the capability there.
            match scope.entry_metadata(Path::new(&normalized)) {
                Ok(Some(_)) => candidates.push(normalized),
                _ => {
                    if self.files.contains_key(&normalized) {
                        removed.push(normalized);
                    }
                }
            }
        }
        self.apply(
            scope,
            candidates,
            removed,
            limits,
            cancel,
            deadline,
            &mut report,
            &mut stop,
        );
        report.stop = stop;
        report.elapsed_ms = started.elapsed().as_millis() as u64;
        Ok(report)
    }

    /// Whether a recorded file is still fresh, changed or gone.
    pub fn check_staleness(
        &self,
        scope: &AuthorizedScope,
        path: &str,
    ) -> Result<Staleness, SourceGraphError> {
        let Some(record) = self.files.get(path) else {
            return Ok(Staleness::Missing);
        };
        match read_source(scope, path, u64::MAX) {
            Some(source) if source.digest == record.digest => Ok(Staleness::Fresh),
            Some(source) => Ok(Staleness::Changed {
                recorded: record.digest.clone(),
                current: source.digest,
            }),
            None => Ok(Staleness::Missing),
        }
    }

    /// Project-wide counted statistics.
    pub fn stats(&self) -> AtlasStats {
        let mut edges_by_kind: BTreeMap<EdgeKind, usize> = BTreeMap::new();
        let mut edges_by_confidence: BTreeMap<Confidence, usize> = BTreeMap::new();
        for edge in self.graph.edges() {
            *edges_by_kind.entry(edge.kind).or_default() += 1;
            *edges_by_confidence.entry(edge.confidence).or_default() += 1;
        }
        let mut exact = 0;
        let mut structural = 0;
        let mut semantic = 0;
        for candidate in &self.duplicates {
            match candidate.kind {
                duplicates::DuplicateKind::ExactDuplicate => exact += 1,
                duplicates::DuplicateKind::StructuralSimilarity => structural += 1,
                duplicates::DuplicateKind::UnresolvedSemanticSimilarity => semantic += 1,
            }
        }
        let files = self.files.len();
        let external = self
            .graph
            .nodes()
            .filter(|node| node.kind == SymbolKind::External)
            .count();
        AtlasStats {
            files,
            symbols: self.graph.node_count().saturating_sub(files + external),
            external_targets: external,
            edges: self.graph.edge_count(),
            edges_by_kind: EdgeKind::ALL
                .iter()
                .map(|kind| (*kind, edges_by_kind.get(kind).copied().unwrap_or(0)))
                .collect(),
            edges_by_confidence: [
                Confidence::Resolved,
                Confidence::Candidate,
                Confidence::Ambiguous,
            ]
            .iter()
            .map(|confidence| {
                (
                    *confidence,
                    edges_by_confidence.get(confidence).copied().unwrap_or(0),
                )
            })
            .collect(),
            unresolved_references: self.files.values().map(|file| file.unresolved_refs).sum(),
            ambiguous_references: self.files.values().map(|file| file.ambiguous_refs).sum(),
            duplicate_candidates: self.duplicates.len(),
            exact_duplicates: exact,
            structural_similarities: structural,
            unresolved_semantic_similarities: semantic,
            recovered_files: self
                .files
                .values()
                .filter(|file| matches!(file.parse, ParseStatus::Recovered { .. }))
                .count(),
        }
    }

    /// Possible reusable implementations: non-test functions or methods whose
    /// name or qualified path contain `hint` (case-insensitive). Bounded and
    /// sorted; a caller must still read and judge each candidate.
    pub fn reusable_implementations(&self, hint: &str, limit: usize) -> Vec<&SymbolNode> {
        let hint = hint.to_ascii_lowercase();
        self.graph
            .nodes()
            .filter(|node| matches!(node.kind, SymbolKind::Function | SymbolKind::Method))
            .filter(|node| !node.is_test)
            .filter(|node| {
                node.name.to_ascii_lowercase().contains(&hint)
                    || node.qualified_path.to_ascii_lowercase().contains(&hint)
            })
            .take(limit)
            .collect()
    }

    /// Walk the scope for supported and unsupported files, bounded.
    fn collect_paths(
        &self,
        scope: &AuthorizedScope,
        limits: &SourceIndexLimits,
        cancel: &Cancellation,
        deadline: Option<Instant>,
        report: &mut IndexReport,
    ) -> (Vec<String>, bool, Option<IndexStop>) {
        let root = scope.root().to_path_buf();
        let policy = ExclusionPolicy::default();
        let mut walker = ignore::WalkBuilder::new(&root);
        walker
            .follow_links(false)
            .hidden(false)
            .parents(false)
            .git_global(false)
            .git_exclude(false)
            .require_git(false)
            .sort_by_file_path(|a, b| a.cmp(b));
        {
            let root = root.clone();
            let policy = policy.clone();
            walker.filter_entry(move |entry| match entry.path().strip_prefix(&root) {
                Ok(relative) => !policy.is_excluded(relative),
                Err(_) => false,
            });
        }
        let mut paths = Vec::new();
        let mut truncated = false;
        for item in walker.build() {
            if let Some(reason) = check_stop(cancel, deadline) {
                return (paths, truncated, Some(reason));
            }
            let Ok(entry) = item else {
                continue;
            };
            if !entry.file_type().is_some_and(|kind| kind.is_file()) {
                continue;
            }
            let Ok(relative) = entry.path().strip_prefix(&root) else {
                continue;
            };
            if paths.len() >= limits.max_files {
                truncated = true;
                break;
            }
            paths.push(crate::project::relative_display(relative));
            report.files_seen += 1;
        }
        (paths, truncated, None)
    }

    /// Shared apply step for full scans and targeted updates.
    #[allow(clippy::too_many_arguments)]
    fn apply(
        &mut self,
        scope: &AuthorizedScope,
        candidates: Vec<String>,
        removed: Vec<String>,
        limits: &SourceIndexLimits,
        cancel: &Cancellation,
        deadline: Option<Instant>,
        report: &mut IndexReport,
        stop: &mut Option<IndexStop>,
    ) {
        let mut changed: Vec<(String, SourceText)> = Vec::new();
        let mut total_bytes = 0u64;
        for path in candidates {
            if let Some(reason) = check_stop(cancel, deadline) {
                *stop = Some(reason);
                break;
            }
            if parse::language_for(&path).is_none() {
                push_skipped(report, &path, SkipReason::UnsupportedLanguage);
                continue;
            }
            let Some(source) = read_source(scope, &path, limits.max_file_bytes) else {
                if let Some(reason) = skip_reason(scope, &path, limits.max_file_bytes) {
                    push_skipped(report, &path, reason);
                }
                continue;
            };
            if let Some(record) = self.files.get(&path) {
                if record.digest == source.digest {
                    report.files_unchanged += 1;
                    continue;
                }
            }
            if total_bytes + source.bytes > limits.max_total_bytes {
                push_skipped(report, &path, SkipReason::LimitReached);
                report.truncated = true;
                continue;
            }
            total_bytes += source.bytes;
            changed.push((path, source));
        }

        // Renames: identical content reappears at another path.
        let mut unclaimed: Vec<&String> = removed.iter().collect();
        let mut renames = Vec::new();
        for (path, source) in &changed {
            if let Some(position) = unclaimed.iter().position(|old| {
                self.files
                    .get(old.as_str())
                    .is_some_and(|record| record.digest == source.digest)
            }) {
                let from = (*unclaimed.remove(position)).clone();
                renames.push(FileRename {
                    from,
                    to: path.clone(),
                });
            }
        }
        renames.sort_by(|a, b| a.to.cmp(&b.to));
        report.renames = renames;

        // Invalidate removed files completely. A removed declaration can
        // invalidate references held by unchanged files, so note it.
        let mut structure_changed = std::mem::take(&mut self.dirty);
        for path in &removed {
            let (nodes, _edges) = self.remove_file(path);
            structure_changed |= nodes > 0;
            report.files_removed += 1;
        }

        // Two phases so resolution never depends on walk order: every changed
        // file's nodes exist before any reference is resolved. An unchanged
        // file already contributes its nodes from an earlier operation.
        let mut parsed: Vec<(String, SourceText, FileExtraction)> = Vec::new();
        let mut node_counts: BTreeMap<String, usize> = BTreeMap::new();
        for (path, source) in changed {
            if let Some(reason) = check_stop(cancel, deadline) {
                *stop = Some(reason);
                break;
            }
            let before = self.graph.file_symbol_keys(&path);
            self.remove_file(&path);
            let extraction = parse::parse_rust(&path, &source.digest, &source.text);
            let (inserted, truncated) = self.insert_nodes(&extraction, limits);
            if before != self.graph.file_symbol_keys(&path) {
                structure_changed = true;
            }
            node_counts.insert(path.clone(), inserted);
            report.truncated |= truncated;
            parsed.push((path, source, extraction));
        }
        let tables = ResolutionTables::build(&self.graph);
        let mut resolved_now: BTreeSet<String> = BTreeSet::new();
        for (path, source, extraction) in parsed {
            if let Some(reason) = check_stop(cancel, deadline) {
                *stop = Some(reason);
                // The file's nodes are in but its record is not: invalidate
                // them so the graph never holds half a file.
                self.remove_file(&path);
                break;
            }
            let parse_status = if extraction.error_nodes == 0 {
                ParseStatus::Clean
            } else {
                ParseStatus::Recovered {
                    error_nodes: extraction.error_nodes,
                }
            };
            let (edges, unresolved, ambiguous, truncated) =
                self.resolve_extraction(&path, &source.digest, extraction, limits, &tables);
            report.truncated |= truncated;
            report.files_indexed += 1;
            report.edges += edges;
            report.unresolved_references += unresolved;
            report.ambiguous_references += ambiguous;
            let symbols = node_counts.get(&path).copied().unwrap_or(0);
            report.symbols += symbols;
            resolved_now.insert(path.clone());
            self.files.insert(
                path.clone(),
                FileRecord {
                    path,
                    digest: source.digest,
                    bytes: source.bytes,
                    language: "rust",
                    parse: parse_status,
                    symbols,
                    edges,
                    unresolved_refs: unresolved,
                    ambiguous_refs: ambiguous,
                },
            );
        }

        // A declaration that appeared, disappeared or changed shape can change
        // how unchanged files resolve. Their pending references are re-resolved
        // against the new graph - no file is parsed again.
        if structure_changed {
            let unchanged: Vec<String> = self
                .files
                .keys()
                .filter(|path| !resolved_now.contains(*path))
                .cloned()
                .collect();
            for path in unchanged {
                if let Some(reason) = check_stop(cancel, deadline) {
                    *stop = Some(reason);
                    break;
                }
                let refs = self.refs.remove(&path).unwrap_or_default();
                let digest = self.files.get(&path).map(|record| record.digest.clone());
                let Some(digest) = digest else {
                    self.refs.insert(path, refs);
                    continue;
                };
                if refs.is_empty() {
                    self.refs.insert(path, refs);
                    continue;
                }
                self.graph.remove_edges_of_file(&path);
                let (edges, unresolved, ambiguous, truncated) =
                    self.resolve_refs(&path, &digest, &refs, limits, &tables);
                self.refs.insert(path.clone(), refs);
                report.truncated |= truncated;
                report.files_re_resolved += 1;
                if let Some(record) = self.files.get_mut(&path) {
                    record.edges = edges;
                    record.unresolved_refs = unresolved;
                    record.ambiguous_refs = ambiguous;
                }
            }
        }

        // A stopped operation may leave files resolved against a partial
        // graph; the next one starts by re-resolving them.
        if stop.is_some() {
            self.dirty = true;
        }

        // A removed or renamed symbol leaves edges pointing at nothing.
        report.stale_edges_removed = self.graph.drop_dangling_edges();
        self.graph.drop_orphan_externals();
        self.duplicates = duplicates::candidates(&self.fingerprints, limits.max_duplicate_pairs);
        report.duplicate_candidates = self.duplicates.len();
    }

    /// Remove one file's nodes, edges, references and fingerprints. Returns
    /// the removed node and edge counts.
    fn remove_file(&mut self, path: &str) -> (usize, usize) {
        let counts = self.graph.remove_file(path);
        let removed_nodes: Vec<String> = self
            .fingerprints
            .keys()
            .filter(|id| id.starts_with(&format!("sym:{path}#")))
            .cloned()
            .collect();
        for id in removed_nodes {
            self.fingerprints.remove(&id);
        }
        self.refs.remove(path);
        self.files.remove(path);
        counts
    }

    /// Insert one parsed file and resolve its pending references.
    #[allow(clippy::type_complexity)]
    /// Phase A: insert one parsed file's nodes. Returns the count inserted and
    /// whether the symbol budget cut it short.
    fn insert_nodes(
        &mut self,
        extraction: &FileExtraction,
        limits: &SourceIndexLimits,
    ) -> (usize, bool) {
        let mut truncated = false;
        let mut symbols = 0;
        for node in &extraction.nodes {
            if self.graph.node_count() >= limits.max_symbols {
                truncated = true;
                break;
            }
            let is_file_root = node.kind == SymbolKind::File;
            if self.graph.insert_node(node.clone()) && !is_file_root {
                symbols += 1;
            }
        }
        (symbols, truncated)
    }

    /// Phase B: resolve one parsed file's pending references now that every
    /// changed file's nodes exist, and keep those references for later
    /// re-resolution. Returns (edges, unresolved, ambiguous, truncated).
    fn resolve_extraction(
        &mut self,
        path: &str,
        digest: &str,
        extraction: FileExtraction,
        limits: &SourceIndexLimits,
        tables: &ResolutionTables,
    ) -> (usize, usize, usize, bool) {
        let FileExtraction {
            refs, fingerprints, ..
        } = extraction;
        let outcome = self.resolve_refs(path, digest, &refs, limits, tables);
        self.refs.insert(path.to_string(), refs);
        for fingerprint in fingerprints {
            self.fingerprints
                .insert(fingerprint.node.clone(), fingerprint);
        }
        outcome
    }

    /// Resolve one file's pending references against the current graph.
    /// Returns (edges, unresolved, ambiguous, truncated).
    fn resolve_refs(
        &mut self,
        path: &str,
        digest: &str,
        refs: &[PendingRef],
        limits: &SourceIndexLimits,
        tables: &ResolutionTables,
    ) -> (usize, usize, usize, bool) {
        let mut truncated = false;
        let mut edges = 0;
        let mut unresolved = 0;
        let mut ambiguous = 0;
        let mut imports: BTreeMap<String, ImportBinding> = BTreeMap::new();
        // Imports first: their targets are what local names resolve to.
        for pending in refs
            .iter()
            .filter(|pending| pending.kind == EdgeKind::Imports)
        {
            if self.graph.edge_count() >= limits.max_edges {
                truncated = true;
                break;
            }
            if let Some((edge, binding)) =
                self.resolve_import(path, digest, pending, limits, tables)
            {
                if self.graph.insert_edge(edge) {
                    edges += 1;
                }
                if let Some(binding) = binding {
                    imports
                        .entry(binding.name.clone())
                        .and_modify(|existing| {
                            if existing.target != binding.target {
                                existing.ambiguous = true;
                            }
                        })
                        .or_insert(binding);
                }
            }
        }
        for pending in refs
            .iter()
            .filter(|pending| pending.kind != EdgeKind::Imports)
        {
            if self.graph.edge_count() >= limits.max_edges {
                truncated = true;
                break;
            }
            match self.resolve_reference(path, digest, &imports, pending, limits, tables) {
                Resolution::One(edge) => {
                    let from_is_test = self.graph.node(&edge.from).is_some_and(|node| node.is_test);
                    if self.graph.insert_edge(edge.clone()) {
                        edges += 1;
                    }
                    // A test that calls a symbol proves the symbol is tested
                    // by it - a recorded observation, not a coverage claim.
                    if from_is_test && edge.kind == EdgeKind::Calls {
                        if let Some(tested) = make_edge(
                            &edge.to,
                            &edge.from,
                            EdgeKind::TestedBy,
                            edge.confidence,
                            edge.candidates.clone(),
                            path,
                            edge.span,
                            digest,
                        ) {
                            if self.graph.insert_edge(tested) {
                                edges += 1;
                            }
                        }
                    }
                }
                Resolution::Ambiguous(edge) => {
                    if self.graph.insert_edge(edge) {
                        edges += 1;
                    }
                    ambiguous += 1;
                }
                Resolution::None => unresolved += 1,
            }
        }
        (edges, unresolved, ambiguous, truncated)
    }

    fn resolve_import(
        &mut self,
        path: &str,
        digest: &str,
        pending: &PendingRef,
        limits: &SourceIndexLimits,
        tables: &ResolutionTables,
    ) -> Option<(SymbolEdge, Option<ImportBinding>)> {
        let Target::ImportPath(segments) = &pending.target else {
            return None;
        };
        let glob = segments.last().map(String::as_str) == Some("*");
        let joined = segments.join("::");
        let lookup = if glob {
            segments[..segments.len() - 1].join("::")
        } else {
            joined.clone()
        };
        let matches: Vec<String> = tables.with_path(&lookup).to_vec();
        let from = &pending.from;
        if matches.len() == 1 {
            let target = matches[0].clone();
            let edge = make_edge(
                from,
                &target,
                EdgeKind::Imports,
                Confidence::Resolved,
                Vec::new(),
                path,
                pending.span,
                digest,
            )?;
            let binding = (!glob).then(|| ImportBinding {
                name: segments.last().cloned().unwrap_or_default(),
                target,
                ambiguous: false,
            });
            return Some((edge, binding));
        }
        if matches.len() > 1 {
            let candidates: Vec<String> = matches
                .iter()
                .take(limits.max_candidates)
                .cloned()
                .collect();
            let primary = candidates[0].clone();
            let edge = make_edge(
                from,
                &primary,
                EdgeKind::Imports,
                Confidence::Ambiguous,
                candidates,
                path,
                pending.span,
                digest,
            )?;
            return Some((edge, None));
        }
        // No local definition: record the dependency on an external target.
        let external_id = format!("ext:{path}#{joined}");
        let external = SymbolNode {
            id: external_id.clone(),
            kind: SymbolKind::External,
            name: joined.clone(),
            qualified_path: joined,
            file: path.to_string(),
            span: pending.span,
            file_digest: digest.to_string(),
            is_test: false,
        };
        if self.graph.node_count() < limits.max_symbols {
            self.graph.insert_node(external);
        }
        let edge = make_edge(
            from,
            &external_id,
            EdgeKind::Imports,
            Confidence::Candidate,
            Vec::new(),
            path,
            pending.span,
            digest,
        )?;
        Some((edge, None))
    }

    fn resolve_reference(
        &mut self,
        path: &str,
        digest: &str,
        imports: &BTreeMap<String, ImportBinding>,
        pending: &PendingRef,
        limits: &SourceIndexLimits,
        tables: &ResolutionTables,
    ) -> Resolution {
        let from = &pending.from;
        match &pending.target {
            Target::TypeName(name) | Target::CallName(name) => {
                let callable = matches!(pending.target, Target::CallName(_));
                // A name imported in this file wins over a global coincidence.
                if let Some(binding) = imports.get(name) {
                    if !binding.ambiguous {
                        let confidence = if binding.target_is_external() {
                            Confidence::Candidate
                        } else {
                            Confidence::Resolved
                        };
                        return match make_edge(
                            from,
                            &binding.target,
                            pending.kind,
                            confidence,
                            Vec::new(),
                            path,
                            pending.span,
                            digest,
                        ) {
                            Some(edge) => Resolution::One(edge),
                            None => Resolution::None,
                        };
                    }
                }
                let candidates = name_candidates(&self.graph, tables, name, callable);
                named_resolution(from, pending, path, digest, limits, candidates)
            }
            Target::Method { receiver, name } => {
                // Prefer `Type::name` when the receiver names a known type.
                if let Some(receiver) = receiver {
                    let base = receiver
                        .split('<')
                        .next()
                        .unwrap_or(receiver)
                        .rsplit("::")
                        .next()
                        .unwrap_or(receiver)
                        .trim();
                    if base != "self" && !base.is_empty() {
                        let suffix = format!("::{base}::{name}");
                        let matches: Vec<String> = name_candidates(&self.graph, tables, name, true)
                            .into_iter()
                            .filter(|id| {
                                self.graph
                                    .node(id)
                                    .is_some_and(|node| node.qualified_path.ends_with(&suffix))
                            })
                            .collect();
                        if matches.len() == 1 {
                            return match make_edge(
                                from,
                                &matches[0],
                                pending.kind,
                                Confidence::Resolved,
                                Vec::new(),
                                path,
                                pending.span,
                                digest,
                            ) {
                                Some(edge) => Resolution::One(edge),
                                None => Resolution::None,
                            };
                        }
                    }
                }
                let candidates = name_candidates(&self.graph, tables, name, true);
                named_resolution(from, pending, path, digest, limits, candidates)
            }
            Target::TypePath(segments) => {
                let joined = segments.join("::");
                let matches: Vec<String> = tables.with_path(&joined).to_vec();
                named_resolution(from, pending, path, digest, limits, matches)
            }
            // Structural relations are exact by construction: the extractor
            // created both endpoints from the same syntax node.
            Target::Node(id) => match make_edge(
                from,
                id,
                pending.kind,
                Confidence::Resolved,
                Vec::new(),
                path,
                pending.span,
                digest,
            ) {
                Some(edge) => Resolution::One(edge),
                None => Resolution::None,
            },
            Target::ImportPath(_) => Resolution::None,
        }
    }
}

/// Turn a candidate list into a resolved, ambiguous or absent relationship.
fn named_resolution(
    from: &str,
    pending: &PendingRef,
    path: &str,
    digest: &str,
    limits: &SourceIndexLimits,
    candidates: Vec<String>,
) -> Resolution {
    if candidates.is_empty() {
        return Resolution::None;
    }
    let limited: Vec<String> = candidates
        .iter()
        .take(limits.max_candidates)
        .cloned()
        .collect();
    let (confidence, target) = if candidates.len() == 1 {
        (Confidence::Resolved, candidates[0].clone())
    } else {
        (Confidence::Ambiguous, limited[0].clone())
    };
    match make_edge(
        from,
        &target,
        pending.kind,
        confidence,
        if candidates.len() > 1 {
            limited
        } else {
            Vec::new()
        },
        path,
        pending.span,
        digest,
    ) {
        Some(edge) if confidence == Confidence::Ambiguous => Resolution::Ambiguous(edge),
        Some(edge) => Resolution::One(edge),
        None => Resolution::None,
    }
}

/// Node ids matching a short name among the kinds a reference can mean.
fn name_candidates(
    graph: &SourceGraph,
    tables: &ResolutionTables,
    name: &str,
    callable: bool,
) -> Vec<String> {
    let kinds: &[SymbolKind] = if callable {
        &[SymbolKind::Function, SymbolKind::Method]
    } else {
        &[
            SymbolKind::Struct,
            SymbolKind::Enum,
            SymbolKind::Trait,
            SymbolKind::TypeAlias,
            SymbolKind::Union,
        ]
    };
    tables
        .with_name(name)
        .iter()
        .filter(|id| {
            graph
                .node(id)
                .is_some_and(|node| kinds.contains(&node.kind))
        })
        .cloned()
        .collect()
}

/// One name imported into a file.
struct ImportBinding {
    name: String,
    target: String,
    ambiguous: bool,
}

impl ImportBinding {
    fn target_is_external(&self) -> bool {
        self.target.starts_with("ext:")
    }
}

/// Name and path lookups built once per operation.
///
/// Rebuilding is linear in the graph and every reference then costs a
/// logarithmic lookup instead of scanning every node - the difference between
/// a full index of a real repository finishing and hitting its deadline.
/// Ids are owned strings so the tables never borrow the graph while it is
/// being mutated.
struct ResolutionTables {
    by_name: BTreeMap<String, Vec<String>>,
    by_path: BTreeMap<String, Vec<String>>,
}

impl ResolutionTables {
    fn build(graph: &SourceGraph) -> Self {
        let mut by_name: BTreeMap<String, Vec<String>> = BTreeMap::new();
        let mut by_path: BTreeMap<String, Vec<String>> = BTreeMap::new();
        // External targets are outcomes of resolution, never inputs to it:
        // counting them here would make a later file resolve against an
        // earlier file's placeholder, which a fresh scan never does.
        for node in graph
            .nodes()
            .filter(|node| node.kind != SymbolKind::External)
        {
            by_name
                .entry(node.name.clone())
                .or_default()
                .push(node.id.clone());
            by_path
                .entry(node.qualified_path.clone())
                .or_default()
                .push(node.id.clone());
        }
        for ids in by_name.values_mut().chain(by_path.values_mut()) {
            ids.sort_unstable();
            ids.dedup();
        }
        Self { by_name, by_path }
    }

    fn with_name(&self, name: &str) -> &[String] {
        self.by_name.get(name).map(Vec::as_slice).unwrap_or(&[])
    }

    fn with_path(&self, path: &str) -> &[String] {
        self.by_path.get(path).map(Vec::as_slice).unwrap_or(&[])
    }
}

enum Resolution {
    One(SymbolEdge),
    Ambiguous(SymbolEdge),
    None,
}

/// Build one edge with its stable identity.
#[allow(clippy::too_many_arguments)]
fn make_edge(
    from: &str,
    to: &str,
    kind: EdgeKind,
    confidence: Confidence,
    candidates: Vec<String>,
    file: &str,
    span: SourceSpan,
    digest: &str,
) -> Option<SymbolEdge> {
    Some(SymbolEdge {
        id: format!(
            "edge:{}:{from}->{to}:{file}:{}",
            kind.code(),
            span.start_line
        ),
        from: from.to_string(),
        to: to.to_string(),
        kind,
        confidence,
        candidates,
        file: file.to_string(),
        span,
        file_digest: digest.to_string(),
    })
}

/// Read one file through the authorized scope, bounded.
fn read_source(scope: &AuthorizedScope, path: &str, max_bytes: u64) -> Option<SourceText> {
    let relative = crate::tools::validate_relative(path).ok()?;
    let (file, metadata) = scope.open_file(&relative).ok()?;
    if metadata.len() > max_bytes {
        return None;
    }
    let mut bytes = Vec::with_capacity(metadata.len().min(1024 * 1024) as usize);
    file.take(max_bytes.saturating_add(1))
        .read_to_end(&mut bytes)
        .ok()?;
    if bytes.len() as u64 > max_bytes {
        return None;
    }
    if bytes.iter().take(8192).any(|byte| *byte == 0) {
        return None;
    }
    let text = String::from_utf8(bytes.clone()).ok()?;
    Some(SourceText {
        text,
        digest: sha256_hex(&bytes),
        bytes: bytes.len() as u64,
    })
}

/// A best-effort reason a file was skipped; content is never inspected twice.
fn skip_reason(scope: &AuthorizedScope, path: &str, max_bytes: u64) -> Option<SkipReason> {
    let relative = crate::tools::validate_relative(path).ok()?;
    let (file, metadata) = scope.open_file(&relative).ok()?;
    if metadata.len() > max_bytes {
        return Some(SkipReason::TooLarge);
    }
    let mut bytes = Vec::new();
    file.take(8192).read_to_end(&mut bytes).ok()?;
    if bytes.contains(&0) {
        return Some(SkipReason::Binary);
    }
    if std::str::from_utf8(&bytes).is_err() {
        return Some(SkipReason::NotUtf8);
    }
    Some(SkipReason::Unreadable)
}

fn push_skipped(report: &mut IndexReport, path: &str, reason: SkipReason) {
    const MAX_DETAIL: usize = 20;
    report.files_skipped += 1;
    if report.skipped.len() < MAX_DETAIL {
        report.skipped.push(SkippedFile {
            path: path.to_string(),
            reason,
        });
    }
}

fn check_stop(cancel: &Cancellation, deadline: Option<Instant>) -> Option<IndexStop> {
    if cancel.is_cancelled() {
        return Some(IndexStop::Cancelled);
    }
    if deadline.is_some_and(|deadline| Instant::now() >= deadline) {
        return Some(IndexStop::Deadline);
    }
    None
}
