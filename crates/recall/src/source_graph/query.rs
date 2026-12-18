//! Atlas queries: one place where the indexed graph is asked a question.
//!
//! The agent's graph tools, the terminal `/atlas` command and the CLI all go
//! through this module, so every surface answers from the same index and
//! classifies its answer the same way. Nothing here indexes, parses or writes:
//! it only reads a [`SourceIndex`] and reports what the graph actually
//! supports.
//!
//! Every result carries a [`Resolution`] that says how much is known:
//! `exact` (the query named the symbol exactly), `resolved` (exactly one local
//! definition matched), `ambiguous` (several matched - all are listed and none
//! is chosen), `heuristic` (a name or fingerprint similarity only) or `none`.
//! Relationships are syntactic evidence with their own confidence, never
//! compiler proof, and every entry cites a workspace-relative file and line
//! span.

use super::duplicates::{DuplicateCandidate, DuplicateKind};
use super::graph::{is_declaration, Confidence, EdgeKind, SourceGraph, SymbolEdge, SymbolNode};
use super::index::SourceIndex;
use super::{SourceSpan, SymbolKind};

/// How strongly the graph supports a result. Ordered weakest to strongest so
/// several sources can be combined with `max`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum Resolution {
    /// Nothing matched.
    None,
    /// A substring or fingerprint similarity: plausible, not proven.
    Heuristic,
    /// Several definitions matched. They are listed; none is chosen.
    Ambiguous,
    /// Exactly one local definition matched by name.
    Resolved,
    /// The query named the symbol exactly (qualified path or unique file).
    Exact,
}

impl Resolution {
    pub fn label(self) -> &'static str {
        match self {
            Resolution::None => "none",
            Resolution::Heuristic => "heuristic",
            Resolution::Ambiguous => "ambiguous",
            Resolution::Resolved => "resolved",
            Resolution::Exact => "exact",
        }
    }

    /// One sentence that explains the scale once per answer.
    pub fn legend() -> &'static str {
        "exact = the query named the symbol; resolved = one definition matched; \
         ambiguous = several matched and none was chosen; heuristic = name or \
         similarity match only. Relationships are syntactic evidence, not compiler proof."
    }
}

/// Hard bounds for one query. Every count is a cap, not a target.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AtlasQueryLimits {
    pub max_symbols: usize,
    pub max_relations: usize,
    pub max_duplicates: usize,
    pub max_files: usize,
}

impl AtlasQueryLimits {
    pub fn defaults() -> Self {
        Self {
            max_symbols: 10,
            max_relations: 20,
            max_duplicates: 10,
            max_files: 20,
        }
    }

    pub fn tight() -> Self {
        Self {
            max_symbols: 5,
            max_relations: 8,
            max_duplicates: 4,
            max_files: 8,
        }
    }
}

impl Default for AtlasQueryLimits {
    fn default() -> Self {
        Self::defaults()
    }
}

/// One question about the source graph.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum AtlasQuery {
    /// Which symbols have this name or path fragment.
    Symbols { text: String, limit: usize },
    /// Everything about one symbol: definition, callers, references,
    /// dependencies, tests and impact.
    Inspect { target: String, limit: usize },
    /// Who calls a symbol.
    Callers { target: String, limit: usize },
    /// What a symbol depends on.
    Dependencies { target: String, limit: usize },
    /// Which tests exercise a symbol.
    Tests { target: String, limit: usize },
    /// What a change to a symbol can affect.
    Impact { target: String, limit: usize },
    /// Possible duplicate implementations, optionally filtered.
    Duplicates { hint: Option<String>, limit: usize },
    /// Existing functions that may already do what a new one would.
    Reuse { hint: String, limit: usize },
    /// Counted graph statistics.
    Stats,
    /// The command's own help.
    Help,
}

impl AtlasQuery {
    /// Short stable intent token (`inspect`, `callers`, ...).
    pub fn intent(&self) -> &'static str {
        match self {
            AtlasQuery::Symbols { .. } => "symbols",
            AtlasQuery::Inspect { .. } => "inspect",
            AtlasQuery::Callers { .. } => "callers",
            AtlasQuery::Dependencies { .. } => "dependencies",
            AtlasQuery::Tests { .. } => "tests",
            AtlasQuery::Impact { .. } => "impact",
            AtlasQuery::Duplicates { .. } => "duplicates",
            AtlasQuery::Reuse { .. } => "reuse",
            AtlasQuery::Stats => "stats",
            AtlasQuery::Help => "help",
        }
    }

    /// The user-visible target of the query, for labels.
    pub fn target(&self) -> Option<&str> {
        match self {
            AtlasQuery::Symbols { text, .. } => Some(text),
            AtlasQuery::Inspect { target, .. }
            | AtlasQuery::Callers { target, .. }
            | AtlasQuery::Dependencies { target, .. }
            | AtlasQuery::Tests { target, .. }
            | AtlasQuery::Impact { target, .. } => Some(target),
            AtlasQuery::Duplicates { hint, .. } => hint.as_deref(),
            AtlasQuery::Reuse { hint, .. } => Some(hint),
            AtlasQuery::Stats | AtlasQuery::Help => None,
        }
    }

    /// Parse `/atlas`-style words (`inspect foo`, `callers foo`, ...).
    pub fn parse(words: &[String]) -> Result<AtlasQuery, String> {
        let Some(action) = words.first() else {
            return Ok(AtlasQuery::Help);
        };
        let rest = words[1..].join(" ");
        let rest = rest.trim();
        let target = |required: bool| -> Result<String, String> {
            if rest.is_empty() && required {
                return Err(format!("atlas {action} needs a symbol or path"));
            }
            if rest.chars().count() > 512 {
                return Err(String::from("the query is longer than 512 characters"));
            }
            Ok(rest.to_string())
        };
        let limit = 10;
        match action.as_str() {
            "help" | "?" => Ok(AtlasQuery::Help),
            "stats" => Ok(AtlasQuery::Stats),
            "symbols" => Ok(AtlasQuery::Symbols {
                text: target(false)?,
                limit,
            }),
            "inspect" | "show" => Ok(AtlasQuery::Inspect {
                target: target(true)?,
                limit,
            }),
            "callers" | "references" => Ok(AtlasQuery::Callers {
                target: target(true)?,
                limit,
            }),
            "deps" | "dependencies" => Ok(AtlasQuery::Dependencies {
                target: target(true)?,
                limit,
            }),
            "tests" => Ok(AtlasQuery::Tests {
                target: target(true)?,
                limit,
            }),
            "impact" => Ok(AtlasQuery::Impact {
                target: target(true)?,
                limit,
            }),
            "duplicates" => Ok(AtlasQuery::Duplicates {
                hint: (!rest.is_empty()).then(|| rest.to_string()),
                limit,
            }),
            "reuse" => Ok(AtlasQuery::Reuse {
                hint: target(true)?,
                limit,
            }),
            other => Err(format!(
                "unknown atlas action {other:?}; try symbols, inspect, callers, deps, tests, impact, duplicates, reuse, stats or help"
            )),
        }
    }

    /// Subcommands offered by autocomplete, with one-line descriptions.
    pub fn subcommands() -> [(&'static str, &'static str); 10] {
        [
            ("help", "Atlas options and what each result means"),
            ("stats", "Counted graph statistics for this project"),
            ("symbols", "Find symbols by name or path fragment"),
            ("inspect", "Definition, callers, deps, tests and impact"),
            ("callers", "Who references a symbol"),
            ("deps", "What a symbol depends on"),
            ("tests", "Tests that exercise a symbol"),
            ("impact", "Files and dependents a change can affect"),
            ("duplicates", "Possible duplicate implementations"),
            ("reuse", "Existing code that may already do the job"),
        ]
    }
}

/// A symbol reference with its source location.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AtlasSymbol {
    pub kind: SymbolKind,
    pub qualified_path: String,
    pub file: String,
    pub span: SourceSpan,
    pub is_test: bool,
}

impl AtlasSymbol {
    fn from_node(node: &SymbolNode) -> Self {
        Self {
            kind: node.kind,
            qualified_path: node.qualified_path.clone(),
            file: node.file.clone(),
            span: node.span,
            is_test: node.is_test,
        }
    }

    /// `file:start-end`, workspace-relative.
    pub fn location(&self) -> String {
        format!(
            "{}:{}-{}",
            self.file, self.span.start_line, self.span.end_line
        )
    }

    pub fn summary(&self) -> String {
        format!(
            "{} {}{} · {}",
            self.kind.label(),
            self.qualified_path,
            if self.is_test { " (test)" } else { "" },
            self.location()
        )
    }
}

/// One relationship with its evidence location.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AtlasRelation {
    pub kind: EdgeKind,
    pub confidence: Confidence,
    /// Qualified path of the other endpoint (from for incoming, to for
    /// outgoing).
    pub other: String,
    /// File containing the evidence.
    pub file: String,
    pub span: SourceSpan,
}

impl AtlasRelation {
    fn incoming(edge: &SymbolEdge, graph: &SourceGraph) -> Self {
        Self {
            kind: edge.kind,
            confidence: edge.confidence,
            other: display_node(graph, &edge.from),
            file: edge.file.clone(),
            span: edge.span,
        }
    }

    fn outgoing(edge: &SymbolEdge, graph: &SourceGraph) -> Self {
        Self {
            kind: edge.kind,
            confidence: edge.confidence,
            other: display_node(graph, &edge.to),
            file: edge.file.clone(),
            span: edge.span,
        }
    }

    pub fn summary(&self, incoming: bool) -> String {
        let arrow = if incoming { "<-" } else { "->" };
        format!(
            "{arrow} {} [{} {}] {}:{}",
            self.other,
            self.kind.label(),
            self.confidence.label(),
            self.file,
            self.span.start_line
        )
    }
}

/// One duplicate candidate, resolved for display.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AtlasDuplicate {
    pub kind: DuplicateKind,
    pub similarity_permille: u16,
    pub left: String,
    pub right: String,
    pub left_file: String,
    pub left_span: SourceSpan,
    pub right_file: String,
    pub right_span: SourceSpan,
}

impl AtlasDuplicate {
    pub fn summary(&self) -> String {
        format!(
            "{} ({}/1000) · {} {}:{}-{} ↔ {} {}:{}-{}",
            self.kind.label(),
            self.similarity_permille,
            self.left,
            self.left_file,
            self.left_span.start_line,
            self.left_span.end_line,
            self.right,
            self.right_file,
            self.right_span.start_line,
            self.right_span.end_line
        )
    }
}

/// Everything one query established, classified and bounded.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AtlasResult {
    pub intent: &'static str,
    /// The request as the user or model phrased it, bounded.
    pub request: String,
    pub resolution: Resolution,
    pub symbols: Vec<AtlasSymbol>,
    pub callers: Vec<AtlasRelation>,
    pub references: Vec<AtlasRelation>,
    pub dependencies: Vec<AtlasRelation>,
    pub tests: Vec<AtlasRelation>,
    pub duplicates: Vec<AtlasDuplicate>,
    /// Workspace-relative files a change can affect.
    pub impact_files: Vec<String>,
    /// Depth-2 dependent symbols counted during the impact walk.
    pub transitive_dependents: usize,
    /// Per-section counts beyond the returned lists.
    pub omitted: usize,
    pub notes: Vec<String>,
    pub truncated: bool,
    /// Ready-to-show lines for a panel (never includes the legend).
    pub detail: Vec<String>,
    pub stats: Vec<String>,
}

impl AtlasResult {
    fn new(intent: &'static str, request: impl Into<String>) -> Self {
        Self {
            intent,
            request: request.into(),
            resolution: Resolution::None,
            symbols: Vec::new(),
            callers: Vec::new(),
            references: Vec::new(),
            dependencies: Vec::new(),
            tests: Vec::new(),
            duplicates: Vec::new(),
            impact_files: Vec::new(),
            transitive_dependents: 0,
            omitted: 0,
            notes: Vec::new(),
            truncated: false,
            detail: Vec::new(),
            stats: Vec::new(),
        }
    }

    /// One-line identity for activity lines and lists.
    pub fn summary(&self) -> String {
        let mut text = format!("atlas {} · {}", self.intent, self.resolution.label());
        if !self.symbols.is_empty() {
            text.push_str(&format!(" · {} symbol(s)", self.symbols.len()));
        }
        if self.omitted > 0 {
            text.push_str(&format!(" · {} more omitted", self.omitted));
        }
        text
    }

    /// The complete answer as the model sees it: classification first, then
    /// bounded evidence with source locations.
    pub fn model_text(&self) -> String {
        format!(
            "atlas {} {:?} · classification {}\n{}",
            self.intent,
            self.request,
            self.resolution.label(),
            self.model_body()
        )
    }

    /// The answer body without its own header: the legend, the evidence, the
    /// statistics and the notes. Used where the caller supplies the header.
    pub fn model_body(&self) -> String {
        let mut text = format!("classification legend: {}\n", Resolution::legend());
        for line in &self.detail {
            text.push_str(line);
            text.push('\n');
        }
        for line in &self.stats {
            text.push_str(line);
            text.push('\n');
        }
        for note in &self.notes {
            text.push_str(&format!("note: {note}\n"));
        }
        text
    }

    /// Lines for the terminal output panel: a header, the detail and notes.
    fn panel_lines(&self, index_summary: Option<&str>) -> Vec<String> {
        let mut lines = vec![format!(
            "atlas {} · {} · {}",
            self.intent,
            self.resolution.label(),
            self.request
        )];
        if let Some(summary) = index_summary {
            lines.push(summary.to_string());
        }
        lines.extend(self.stats.iter().cloned());
        lines.extend(self.detail.iter().cloned());
        lines.extend(self.notes.iter().map(|note| format!("note: {note}")));
        if self.detail.is_empty() && self.stats.is_empty() {
            lines.push(String::from(
                "No structural evidence matched. Try a shorter name or a path fragment (/atlas symbols <text>).",
            ));
        }
        lines
    }

    /// Push one detail line and count what was left out.
    fn push_detail(&mut self, line: String) {
        self.detail.push(line);
    }
}

fn display_node(graph: &SourceGraph, id: &str) -> String {
    graph
        .node(id)
        .map(|node| node.qualified_path.clone())
        .unwrap_or_else(|| id.to_string())
}

fn file_of_node_id(id: &str) -> String {
    id.strip_prefix("sym:")
        .and_then(|rest| rest.split_once('#'))
        .map(|(file, _)| file.to_string())
        .unwrap_or_default()
}

/// Explain a missing match honestly. An index with no source files cannot
/// match anything - that is different from a name that is simply not there.
fn empty_index_note(graph: &SourceGraph) -> Option<String> {
    let files = graph
        .nodes()
        .filter(|node| node.kind == SymbolKind::File)
        .count();
    (files == 0).then(|| {
        String::from(
            "no source files are indexed in this workspace, so nothing can match; open a project folder that contains source files",
        )
    })
}

/// What naming one target established.
struct Target<'a> {
    resolution: Resolution,
    node: Option<&'a SymbolNode>,
    candidates: Vec<&'a SymbolNode>,
}

/// Resolve a symbol or file target: exact qualified path or file first, then
/// an exact short name, then a substring search. Ambiguity is returned as a
/// list, never resolved by picking one.
fn resolve_target<'a>(graph: &'a SourceGraph, target: &str, limit: usize) -> Target<'a> {
    let declarations = || graph.nodes().filter(|node| is_declaration(node.kind));
    let exact_path: Vec<&SymbolNode> = declarations()
        .filter(|node| node.qualified_path == target)
        .take(limit)
        .collect();
    if exact_path.len() == 1 {
        return Target {
            resolution: Resolution::Exact,
            node: Some(exact_path[0]),
            candidates: exact_path,
        };
    }
    if exact_path.len() > 1 {
        return Target {
            resolution: Resolution::Ambiguous,
            node: None,
            candidates: exact_path,
        };
    }
    let exact_file: Vec<&SymbolNode> = graph
        .nodes()
        .filter(|node| node.kind == SymbolKind::File && node.file == target)
        .take(limit)
        .collect();
    if exact_file.len() == 1 {
        return Target {
            resolution: Resolution::Exact,
            node: Some(exact_file[0]),
            candidates: exact_file,
        };
    }
    let by_name = graph.find_symbols(target, limit);
    match by_name.len() {
        0 => {}
        1 => {
            return Target {
                resolution: Resolution::Resolved,
                node: Some(by_name[0]),
                candidates: by_name,
            }
        }
        _ => {
            return Target {
                resolution: Resolution::Ambiguous,
                node: None,
                candidates: by_name,
            }
        }
    }
    let fuzzy = graph.search_symbols(target, limit);
    if fuzzy.is_empty() {
        Target {
            resolution: Resolution::None,
            node: None,
            candidates: Vec::new(),
        }
    } else {
        let unique = fuzzy.len() == 1;
        Target {
            resolution: Resolution::Heuristic,
            node: unique.then(|| fuzzy[0]),
            candidates: fuzzy,
        }
    }
}

/// Run one query over an already indexed workspace. Pure: it reads the index
/// and allocates only the bounded result.
pub fn run(index: &SourceIndex, query: &AtlasQuery, limits: &AtlasQueryLimits) -> AtlasResult {
    match query {
        AtlasQuery::Help => help_result(),
        AtlasQuery::Stats => stats_result(index),
        AtlasQuery::Symbols { text, limit } => {
            symbols_result(index, text, (*limit).min(limits.max_symbols))
        }
        AtlasQuery::Duplicates { hint, limit } => {
            duplicates_result(index, hint.as_deref(), (*limit).min(limits.max_duplicates))
        }
        AtlasQuery::Reuse { hint, limit } => {
            reuse_result(index, hint, (*limit).min(limits.max_symbols))
        }
        AtlasQuery::Inspect { target, limit } => {
            inspect_result(index, target, (*limit).min(limits.max_relations), "inspect")
        }
        AtlasQuery::Callers { target, limit } => relation_result(
            index,
            target,
            (*limit).min(limits.max_relations),
            RelationFocus::Callers,
        ),
        AtlasQuery::Dependencies { target, limit } => relation_result(
            index,
            target,
            (*limit).min(limits.max_relations),
            RelationFocus::Dependencies,
        ),
        AtlasQuery::Tests { target, limit } => relation_result(
            index,
            target,
            (*limit).min(limits.max_relations),
            RelationFocus::Tests,
        ),
        AtlasQuery::Impact { target, limit } => {
            inspect_result(index, target, (*limit).min(limits.max_relations), "impact")
        }
    }
}

fn help_result() -> AtlasResult {
    let mut result = AtlasResult::new("help", "");
    result.resolution = Resolution::Exact;
    result.detail = help_lines();
    result
}

/// The `/atlas` help text, shared by the terminal command and the graph.
pub fn help_lines() -> Vec<String> {
    let mut lines = vec![String::from(
        "Atlas answers structural questions about this project from the local source graph (read-only, never uploaded).",
    )];
    for (name, description) in AtlasQuery::subcommands() {
        lines.push(format!("  /atlas {name:<10} {description}"));
    }
    lines.push(String::from(
        "Targets may be a symbol name, a qualified path (crate::module::name) or a workspace-relative file.",
    ));
    lines.push(format!("Legend: {}", Resolution::legend()));
    lines
}

fn stats_result(index: &SourceIndex) -> AtlasResult {
    let stats = index.stats();
    let mut result = AtlasResult::new("stats", "");
    result.resolution = Resolution::Exact;
    result.stats = vec![
        format!(
            "files {} · symbols {} · external targets {} · edges {}",
            stats.files, stats.symbols, stats.external_targets, stats.edges
        ),
        format!(
            "edges: {}",
            stats
                .edges_by_kind
                .iter()
                .map(|(kind, count)| format!("{} {count}", kind.label()))
                .collect::<Vec<_>>()
                .join(" · ")
        ),
        format!(
            "confidence: {}",
            stats
                .edges_by_confidence
                .iter()
                .map(|(confidence, count)| format!("{} {count}", confidence.label()))
                .collect::<Vec<_>>()
                .join(" · ")
        ),
        format!(
            "unresolved references {} · ambiguous references {} · recovered files {} · duplicate candidates {}",
            stats.unresolved_references,
            stats.ambiguous_references,
            stats.recovered_files,
            stats.duplicate_candidates
        ),
    ];
    result
}

fn symbols_result(index: &SourceIndex, text: &str, limit: usize) -> AtlasResult {
    let graph = index.graph();
    let mut result = AtlasResult::new("symbols", text);
    let text = text.trim();
    if text.is_empty() {
        result.symbols = graph
            .nodes()
            .filter(|node| is_declaration(node.kind))
            .take(limit)
            .map(AtlasSymbol::from_node)
            .collect();
        result.resolution = Resolution::Heuristic;
        result.notes.push(String::from(
            "no query: listing declarations in path order, bounded - a listing is not a match",
        ));
    } else {
        let exact = graph.find_symbols(text, limit);
        let (matches, resolution, reason) = if exact.is_empty() {
            let fuzzy = graph.search_symbols(text, limit);
            if fuzzy.is_empty() {
                (fuzzy, Resolution::None, "")
            } else {
                (
                    fuzzy,
                    Resolution::Heuristic,
                    "substring match on names and paths, not a definition lookup",
                )
            }
        } else if exact.len() == 1 {
            (
                exact,
                Resolution::Resolved,
                "one definition has this exact name",
            )
        } else {
            (
                exact,
                Resolution::Ambiguous,
                "several definitions share this name; use the qualified path",
            )
        };
        result.symbols = matches
            .iter()
            .map(|node| AtlasSymbol::from_node(node))
            .collect();
        result.resolution = resolution;
        if resolution == Resolution::None {
            result
                .notes
                .push(empty_index_note(graph).unwrap_or_else(|| {
                    String::from("no symbol matched; try a shorter name or a path fragment")
                }));
        } else {
            result.notes.push(reason.to_string());
        }
    }
    if result.symbols.len() >= limit {
        result.truncated = true;
        result.omitted += 1;
        result.notes.push(format!(
            "bounded at {limit} symbols; refine the query for more precise results"
        ));
    }
    let lines: Vec<String> = result
        .symbols
        .iter()
        .map(|symbol| format!("  {}", symbol.summary()))
        .collect();
    result.detail.extend(lines);
    result
}

fn duplicates_result(index: &SourceIndex, hint: Option<&str>, limit: usize) -> AtlasResult {
    let graph = index.graph();
    let needle = hint.map(|hint| hint.to_ascii_lowercase());
    let mut result = AtlasResult::new("duplicates", hint.unwrap_or(""));
    // Fingerprint similarity is evidence, never proof of equivalence.
    result.resolution = Resolution::Heuristic;
    for candidate in index.duplicate_candidates() {
        if result.duplicates.len() >= limit {
            result.truncated = true;
            result.omitted += 1;
            continue;
        }
        let left_name = display_node(graph, &candidate.left).to_ascii_lowercase();
        let right_name = display_node(graph, &candidate.right).to_ascii_lowercase();
        if let Some(needle) = &needle {
            if !left_name.contains(needle) && !right_name.contains(needle) {
                continue;
            }
        }
        result.duplicates.push(duplicate_view(candidate));
    }
    if result.duplicates.is_empty() {
        result.notes.push(String::from(
            "no duplicate candidates matched; similarity is lexical, so an empty result is not proof of uniqueness",
        ));
    } else {
        result.notes.push(String::from(
            "similarity is measured, not semantic equivalence: read both implementations before reusing one",
        ));
    }
    let lines: Vec<String> = result
        .duplicates
        .iter()
        .map(|duplicate| format!("  {}", duplicate.summary()))
        .collect();
    result.detail.extend(lines);
    result
}

fn duplicate_view(candidate: &DuplicateCandidate) -> AtlasDuplicate {
    AtlasDuplicate {
        kind: candidate.kind,
        similarity_permille: candidate.similarity_permille,
        left: candidate.left.clone(),
        right: candidate.right.clone(),
        left_file: file_of_node_id(&candidate.left),
        left_span: candidate.left_span,
        right_file: file_of_node_id(&candidate.right),
        right_span: candidate.right_span,
    }
}

fn reuse_result(index: &SourceIndex, hint: &str, limit: usize) -> AtlasResult {
    let graph = index.graph();
    let mut result = AtlasResult::new("reuse", hint);
    result.resolution = Resolution::Heuristic;
    let matches = index.reusable_implementations(hint, limit);
    result.symbols = matches
        .iter()
        .map(|node| AtlasSymbol::from_node(node))
        .collect();
    if result.symbols.len() >= limit {
        result.truncated = true;
        result.omitted += 1;
    }
    let needle = hint.to_ascii_lowercase();
    for candidate in index.duplicate_candidates() {
        if result.duplicates.len() >= limit / 2 {
            break;
        }
        let left = display_node(graph, &candidate.left).to_ascii_lowercase();
        let right = display_node(graph, &candidate.right).to_ascii_lowercase();
        if left.contains(&needle) || right.contains(&needle) {
            result.duplicates.push(duplicate_view(candidate));
        }
    }
    result.notes.push(String::from(
        "name and fingerprint matches only: read the cited implementations before deciding to reuse one",
    ));
    let mut lines: Vec<String> = result
        .symbols
        .iter()
        .map(|symbol| format!("  existing {}", symbol.summary()))
        .collect();
    lines.extend(
        result
            .duplicates
            .iter()
            .map(|duplicate| format!("  similar {}", duplicate.summary())),
    );
    result.detail.extend(lines);
    if result.symbols.is_empty() && result.duplicates.is_empty() {
        result.notes.push(String::from(
            "nothing similar is indexed; that is not proof the functionality is absent",
        ));
    }
    result
}

enum RelationFocus {
    Callers,
    Dependencies,
    Tests,
}

fn relation_result(
    index: &SourceIndex,
    target: &str,
    limit: usize,
    focus: RelationFocus,
) -> AtlasResult {
    let graph = index.graph();
    let found = resolve_target(graph, target, limit);
    let intent = match focus {
        RelationFocus::Callers => "callers",
        RelationFocus::Dependencies => "dependencies",
        RelationFocus::Tests => "tests",
    };
    let mut result = AtlasResult::new(intent, target);
    result.resolution = found.resolution;
    result.symbols = found
        .candidates
        .iter()
        .map(|node| AtlasSymbol::from_node(node))
        .collect();
    let Some(node) = found.node else {
        if found.resolution == Resolution::None {
            result.notes.push(
                empty_index_note(graph)
                    .unwrap_or_else(|| String::from("no symbol matched; try a shorter name")),
            );
        } else {
            result.notes.push(String::from(
                "several symbols matched and none was chosen; repeat with one qualified path from the list",
            ));
        }
        let lines: Vec<String> = result
            .symbols
            .iter()
            .map(|symbol| format!("  candidate {}", symbol.summary()))
            .collect();
        result.detail.extend(lines);
        return result;
    };
    result.push_detail(format!(
        "  target {}",
        AtlasSymbol::from_node(node).summary()
    ));
    match focus {
        RelationFocus::Callers => {
            fill_callers(graph, node, limit, &mut result);
        }
        RelationFocus::Dependencies => {
            fill_dependencies(graph, node, limit, &mut result);
        }
        RelationFocus::Tests => {
            fill_tests(graph, node, limit, &mut result);
        }
    }
    result
}

fn fill_callers(graph: &SourceGraph, node: &SymbolNode, limit: usize, result: &mut AtlasResult) {
    let incoming: Vec<&SymbolEdge> = graph
        .incoming(&node.id)
        .into_iter()
        .filter(|edge| edge.kind == EdgeKind::Calls)
        .collect();
    let total = incoming.len();
    for edge in incoming.into_iter().take(limit) {
        result.callers.push(AtlasRelation::incoming(edge, graph));
    }
    if result.callers.is_empty() {
        result.notes.push(String::from(
            "no call edges reach this symbol; it may be unused, called dynamically, or only referenced (try /atlas inspect)",
        ));
    }
    if total > result.callers.len() {
        result.truncated = true;
        result.omitted += total - result.callers.len();
        result.notes.push(format!(
            "{} caller(s) beyond the limit",
            total - result.callers.len()
        ));
    }
    let lines: Vec<String> = result
        .callers
        .iter()
        .map(|relation| format!("  caller {}", relation.summary(true)))
        .collect();
    result.detail.extend(lines);
}

fn fill_dependencies(
    graph: &SourceGraph,
    node: &SymbolNode,
    limit: usize,
    result: &mut AtlasResult,
) {
    let outgoing: Vec<&SymbolEdge> = graph
        .outgoing(&node.id)
        .into_iter()
        .filter(|edge| edge.kind.is_dependency())
        .collect();
    let total = outgoing.len();
    for edge in outgoing.into_iter().take(limit) {
        result
            .dependencies
            .push(AtlasRelation::outgoing(edge, graph));
    }
    if result.dependencies.is_empty() {
        result.notes.push(String::from(
            "no outgoing dependency edges from this symbol",
        ));
    }
    if total > result.dependencies.len() {
        result.truncated = true;
        result.omitted += total - result.dependencies.len();
        result.notes.push(format!(
            "{} dependency edge(s) beyond the limit",
            total - result.dependencies.len()
        ));
    }
    let lines: Vec<String> = result
        .dependencies
        .iter()
        .map(|relation| format!("  depends {}", relation.summary(false)))
        .collect();
    result.detail.extend(lines);
}

fn fill_tests(graph: &SourceGraph, node: &SymbolNode, limit: usize, result: &mut AtlasResult) {
    // A TestedBy edge points from the code under test to the test that calls
    // it, so it leaves this node.
    let outgoing: Vec<&SymbolEdge> = graph
        .outgoing(&node.id)
        .into_iter()
        .filter(|edge| edge.kind == EdgeKind::TestedBy)
        .collect();
    let total = outgoing.len();
    for edge in outgoing.into_iter().take(limit) {
        result.tests.push(AtlasRelation::outgoing(edge, graph));
    }
    if result.tests.is_empty() {
        result.notes.push(String::from(
            "no test calls this symbol directly; that is not coverage evidence either way",
        ));
    }
    if total > result.tests.len() {
        result.truncated = true;
        result.omitted += total - result.tests.len();
    }
    let lines: Vec<String> = result
        .tests
        .iter()
        .map(|relation| {
            format!(
                "  tested by {} · {}:{}",
                relation.other, relation.file, relation.span.start_line
            )
        })
        .collect();
    result.detail.extend(lines);
}

fn inspect_result(
    index: &SourceIndex,
    target: &str,
    limit: usize,
    intent: &'static str,
) -> AtlasResult {
    let graph = index.graph();
    let found = resolve_target(graph, target, limit);
    let mut result = AtlasResult::new(intent, target);
    result.resolution = found.resolution;
    result.symbols = found
        .candidates
        .iter()
        .take(limit)
        .map(|node| AtlasSymbol::from_node(node))
        .collect();
    let Some(node) = found.node else {
        match found.resolution {
            Resolution::None => result.notes.push(empty_index_note(graph).unwrap_or_else(|| {
                String::from("no symbol matched; try /atlas symbols <text>")
            })),
            _ => result.notes.push(String::from(
                "several symbols matched and none was chosen; repeat with one qualified path from the list",
            )),
        }
        let lines: Vec<String> = result
            .symbols
            .iter()
            .map(|symbol| format!("  candidate {}", symbol.summary()))
            .collect();
        result.detail.extend(lines);
        return result;
    };
    result.push_detail(format!(
        "  definition {}",
        AtlasSymbol::from_node(node).summary()
    ));
    // Incoming edges: calls become callers, test edges become tests, the rest
    // are references.
    let incoming = graph.incoming(&node.id);
    let mut extra_references = 0;
    for edge in incoming {
        match edge.kind {
            // An incoming TestedBy edge means this symbol is a test that
            // exercises others; that is reported by the target's own query.
            EdgeKind::TestedBy => {}
            EdgeKind::Calls => {
                if result.callers.len() < limit {
                    result.callers.push(AtlasRelation::incoming(edge, graph));
                } else {
                    extra_references += 1;
                }
            }
            kind if kind.is_dependency() => {
                if result.references.len() < limit {
                    result.references.push(AtlasRelation::incoming(edge, graph));
                } else {
                    extra_references += 1;
                }
            }
            // Defines/Contains are structural parents, not references.
            _ => {}
        }
    }
    for edge in graph.outgoing(&node.id) {
        match edge.kind {
            // A TestedBy edge leaves the code under test toward its test.
            EdgeKind::TestedBy => {
                if result.tests.len() < limit {
                    result.tests.push(AtlasRelation::outgoing(edge, graph));
                } else {
                    extra_references += 1;
                }
            }
            kind if kind.is_dependency() => {
                if result.dependencies.len() < limit {
                    result
                        .dependencies
                        .push(AtlasRelation::outgoing(edge, graph));
                } else {
                    extra_references += 1;
                }
            }
            _ => {}
        }
    }
    if extra_references > 0 {
        result.truncated = true;
        result.omitted += extra_references;
        result.notes.push(format!(
            "{extra_references} relationship(s) beyond the limit"
        ));
    }
    // Impact: direct dependents' files plus counted depth-2 dependents.
    let mut files: std::collections::BTreeSet<String> = std::collections::BTreeSet::new();
    files.insert(node.file.clone());
    for relation in result.callers.iter().chain(&result.references) {
        files.insert(relation.file.clone());
    }
    for relation in &result.tests {
        files.insert(relation.file.clone());
    }
    let neighborhood = graph.neighborhood(&node.id, 2, limit * 8);
    result.transitive_dependents = neighborhood.iter().filter(|step| !step.outgoing).count();
    for step in &neighborhood {
        if !step.outgoing {
            if let Some(other) = graph.node(&step.node) {
                files.insert(other.file.clone());
            }
        }
    }
    result.impact_files = files.iter().take(20).cloned().collect();
    if files.len() > 20 {
        result.truncated = true;
        result.omitted += files.len() - 20;
    }
    if result.callers.is_empty() && result.references.is_empty() && result.dependencies.is_empty() {
        result.notes.push(String::from(
            "this symbol has no recorded relationships; it may be unused or only referenced by name patterns Atlas cannot resolve",
        ));
    }
    let mut lines: Vec<String> = Vec::new();
    lines.extend(
        result
            .callers
            .iter()
            .map(|relation| format!("  caller {}", relation.summary(true))),
    );
    lines.extend(
        result
            .references
            .iter()
            .map(|relation| format!("  reference {}", relation.summary(true))),
    );
    lines.extend(
        result
            .dependencies
            .iter()
            .map(|relation| format!("  depends {}", relation.summary(false))),
    );
    lines.extend(result.tests.iter().map(|relation| {
        format!(
            "  tested by {} · {}:{}",
            relation.other, relation.file, relation.span.start_line
        )
    }));
    lines.push(format!(
        "  impact {} file(s), {} depth-2 dependent(s): {}",
        result.impact_files.len(),
        result.transitive_dependents,
        result.impact_files.join(", ")
    ));
    result.detail.extend(lines);
    result
}

/// Render a result for the terminal panel.
pub fn panel_lines(result: &AtlasResult, index_summary: Option<&str>) -> Vec<String> {
    result.panel_lines(index_summary)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn resolution_orders_from_none_to_exact() {
        assert!(Resolution::None < Resolution::Heuristic);
        assert!(Resolution::Heuristic < Resolution::Ambiguous);
        assert!(Resolution::Ambiguous < Resolution::Resolved);
        assert!(Resolution::Resolved < Resolution::Exact);
    }

    #[test]
    fn query_parsing_is_explicit_about_missing_targets() {
        let words =
            |text: &str| -> Vec<String> { text.split_whitespace().map(str::to_string).collect() };
        assert_eq!(AtlasQuery::parse(&words("")).unwrap(), AtlasQuery::Help);
        assert_eq!(AtlasQuery::parse(&words("help")).unwrap(), AtlasQuery::Help);
        assert_eq!(
            AtlasQuery::parse(&words("stats")).unwrap(),
            AtlasQuery::Stats
        );
        assert!(matches!(
            AtlasQuery::parse(&words("inspect foo::bar")).unwrap(),
            AtlasQuery::Inspect { target, .. } if target == "foo::bar"
        ));
        assert!(AtlasQuery::parse(&words("inspect")).is_err());
        assert!(AtlasQuery::parse(&words("nonsense")).is_err());
        assert!(matches!(
            AtlasQuery::parse(&words("duplicates")).unwrap(),
            AtlasQuery::Duplicates { hint: None, .. }
        ));
    }

    #[test]
    fn every_subcommand_parses() {
        for (name, _) in AtlasQuery::subcommands() {
            let words = vec![name.to_string(), String::from("thing")];
            let parsed = AtlasQuery::parse(&words);
            assert!(parsed.is_ok(), "{name}: {parsed:?}");
        }
    }
}
