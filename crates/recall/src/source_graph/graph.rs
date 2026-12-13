//! Typed source graph: nodes, edges, confidence and read-only queries.
//!
//! The graph is engine-owned and deterministic: every collection is ordered,
//! every identity is derived from the source location and the qualified name,
//! and no query returns model text or arbitrary ordering. A node is a symbol
//! (or a file, a module or an external import target); an edge is one typed
//! relationship with explicit confidence, so a syntactic guess is never
//! presented as compiler-resolved fact.

use super::{SourceSpan, SymbolKind};
use std::collections::{BTreeMap, BTreeSet, VecDeque};

/// One declared symbol, file or external target.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SymbolNode {
    /// Stable identity: `file:<path>` for a file root, `sym:<path>#<qualified>`
    /// for a declaration, `ext:<dotted path>` for an unresolved import target.
    pub id: String,
    pub kind: SymbolKind,
    /// Short source name (`apply`, `ApplyReport`, a file path, a dotted path).
    pub name: String,
    /// Fully qualified path in this workspace's naming scheme, e.g.
    /// `crate::tools::edit::apply`.
    pub qualified_path: String,
    /// Workspace-relative file with forward slashes.
    pub file: String,
    /// Exact source span of the declaration.
    pub span: SourceSpan,
    /// SHA-256 of the whole file at indexing time; evidence points back to the
    /// exact bytes it was derived from.
    pub file_digest: String,
    /// A `#[test]` function (a fact from the source, not a guess).
    pub is_test: bool,
}

impl SymbolNode {
    /// One readable line for a terminal panel or a script.
    pub fn summary(&self) -> String {
        format!(
            "{} {} · {} · {}:{}",
            self.kind.label(),
            self.qualified_path,
            self.file,
            self.span.start_line,
            self.span.end_line
        )
    }
}

/// Typed relationship between two nodes.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum EdgeKind {
    /// A scope (file or module) declares a symbol.
    Defines,
    /// A body (implementation or trait) physically contains a method.
    Contains,
    /// A `use` declaration names a path.
    Imports,
    /// A call expression names a function or method.
    Calls,
    /// An `impl Trait for Type` links the implementation to the trait.
    Implements,
    /// A type name appears in a signature, field or body annotation.
    References,
    /// A `#[test]` function calls the target, so the target is exercised by
    /// that test.
    TestedBy,
}

impl EdgeKind {
    pub fn label(self) -> &'static str {
        match self {
            EdgeKind::Defines => "defines",
            EdgeKind::Contains => "contains",
            EdgeKind::Imports => "imports",
            EdgeKind::Calls => "calls",
            EdgeKind::Implements => "implements",
            EdgeKind::References => "references",
            EdgeKind::TestedBy => "tested by",
        }
    }

    /// Whether the edge expresses that `from` depends on `to`.
    pub fn is_dependency(self) -> bool {
        matches!(
            self,
            EdgeKind::Imports | EdgeKind::Calls | EdgeKind::References | EdgeKind::Implements
        )
    }

    /// Short stable token used inside edge identities.
    pub fn code(self) -> &'static str {
        match self {
            EdgeKind::Defines => "defines",
            EdgeKind::Contains => "contains",
            EdgeKind::Imports => "imports",
            EdgeKind::Calls => "calls",
            EdgeKind::Implements => "implements",
            EdgeKind::References => "references",
            EdgeKind::TestedBy => "tested-by",
        }
    }

    /// Fixed display order.
    pub const ALL: [EdgeKind; 7] = [
        EdgeKind::Defines,
        EdgeKind::Contains,
        EdgeKind::Imports,
        EdgeKind::Calls,
        EdgeKind::Implements,
        EdgeKind::References,
        EdgeKind::TestedBy,
    ];
}

/// How much the engine actually knows about an edge's target.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum Confidence {
    /// Exactly one local definition matched the name or path.
    Resolved,
    /// A syntactic path or name match that is plausible but not proven: an
    /// external import target, or a name that only matched by convention.
    Candidate,
    /// Several local definitions matched; the candidates are listed on the
    /// edge. This is not a resolved reference.
    Ambiguous,
}

impl Confidence {
    pub fn label(self) -> &'static str {
        match self {
            Confidence::Resolved => "resolved",
            Confidence::Candidate => "candidate",
            Confidence::Ambiguous => "ambiguous",
        }
    }
}

/// One typed relationship with its evidence.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SymbolEdge {
    /// Stable identity derived from endpoints, kind, file and line.
    pub id: String,
    pub from: String,
    pub to: String,
    pub kind: EdgeKind,
    pub confidence: Confidence,
    /// Other definitions that also matched, sorted; empty when unique.
    pub candidates: Vec<String>,
    /// File that contains the evidence.
    pub file: String,
    /// Span of the evidence (the call, the use tree, the type name).
    pub span: SourceSpan,
    pub file_digest: String,
}

impl SymbolEdge {
    pub fn summary(&self) -> String {
        let mut text = format!(
            "{} -[{} {}]-> {} @ {}:{}",
            self.from,
            self.kind.label(),
            self.confidence.label(),
            self.to,
            self.file,
            self.span.start_line
        );
        if !self.candidates.is_empty() {
            text.push_str(&format!(" (also: {})", self.candidates.join(", ")));
        }
        text
    }
}

/// One step of a bounded neighborhood walk.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Neighbor {
    /// 1 for a direct neighbor, 2 for a neighbor of a neighbor, ...
    pub depth: usize,
    /// `true` when the edge points away from the start node.
    pub outgoing: bool,
    pub node: String,
    pub edge: EdgeKind,
    pub confidence: Confidence,
}

/// File-level summary the graph keeps for removal and statistics.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct FileContribution {
    pub nodes: Vec<String>,
    pub edges: Vec<String>,
}

/// The graph itself. Mutation is crate-internal: callers build one through
/// [`super::SourceIndex`], which owns parsing, limits and invalidation.
#[derive(Debug, Clone, Default)]
pub struct SourceGraph {
    nodes: BTreeMap<String, SymbolNode>,
    edges: BTreeMap<String, SymbolEdge>,
    /// Everything one file contributed, for incremental removal.
    by_file: BTreeMap<String, FileContribution>,
}

impl SourceGraph {
    pub fn node(&self, id: &str) -> Option<&SymbolNode> {
        self.nodes.get(id)
    }

    /// All nodes in stable id order.
    pub fn nodes(&self) -> impl Iterator<Item = &SymbolNode> {
        self.nodes.values()
    }

    /// All edges in stable id order.
    pub fn edges(&self) -> impl Iterator<Item = &SymbolEdge> {
        self.edges.values()
    }

    pub fn node_count(&self) -> usize {
        self.nodes.len()
    }

    pub fn edge_count(&self) -> usize {
        self.edges.len()
    }

    /// Exact-name lookup over declarations (not files and not external
    /// targets), bounded and sorted by qualified path.
    pub fn find_symbols(&self, name: &str, limit: usize) -> Vec<&SymbolNode> {
        self.symbols_matching(|node| node.name == name, limit)
    }

    /// Case-insensitive substring search over declaration names and qualified
    /// paths, bounded and sorted.
    pub fn search_symbols(&self, needle: &str, limit: usize) -> Vec<&SymbolNode> {
        let needle = needle.to_ascii_lowercase();
        self.symbols_matching(
            |node| {
                node.name.to_ascii_lowercase().contains(&needle)
                    || node.qualified_path.to_ascii_lowercase().contains(&needle)
            },
            limit,
        )
    }

    fn symbols_matching(
        &self,
        predicate: impl Fn(&SymbolNode) -> bool,
        limit: usize,
    ) -> Vec<&SymbolNode> {
        if limit == 0 {
            return Vec::new();
        }
        self.nodes
            .values()
            .filter(|node| is_declaration(node.kind))
            .filter(|node| predicate(node))
            .take(limit)
            .collect()
    }

    /// Edges that leave a node, in stable order.
    pub fn outgoing(&self, id: &str) -> Vec<&SymbolEdge> {
        self.edges.values().filter(|edge| edge.from == id).collect()
    }

    /// Edges that arrive at a node, in stable order.
    pub fn incoming(&self, id: &str) -> Vec<&SymbolEdge> {
        self.edges.values().filter(|edge| edge.to == id).collect()
    }

    /// Incoming dependency references: who imports, calls, references or
    /// implements this node.
    pub fn references_to(&self, id: &str, limit: usize) -> Vec<&SymbolEdge> {
        self.edges
            .values()
            .filter(|edge| edge.to == id && edge.kind.is_dependency())
            .take(limit)
            .collect()
    }

    /// Outgoing dependency edges of a node.
    pub fn dependencies_of(&self, id: &str, limit: usize) -> Vec<&SymbolEdge> {
        self.edges
            .values()
            .filter(|edge| edge.from == id && edge.kind.is_dependency())
            .take(limit)
            .collect()
    }

    /// Bounded breadth-first neighborhood in both directions. Cycles are
    /// harmless: every node is visited once, and the walk stops at
    /// `max_nodes`.
    pub fn neighborhood(&self, id: &str, depth: usize, max_nodes: usize) -> Vec<Neighbor> {
        let mut out = Vec::new();
        if !self.nodes.contains_key(id) || depth == 0 || max_nodes == 0 {
            return out;
        }
        let mut visited: BTreeSet<String> = BTreeSet::new();
        visited.insert(id.to_string());
        let mut queue: VecDeque<(String, usize)> = VecDeque::new();
        queue.push_back((id.to_string(), 0));
        while let Some((current, current_depth)) = queue.pop_front() {
            if current_depth >= depth {
                continue;
            }
            let mut adjacent: Vec<(&SymbolEdge, bool)> = Vec::new();
            for edge in self.edges.values() {
                if edge.from == current {
                    adjacent.push((edge, true));
                } else if edge.to == current {
                    adjacent.push((edge, false));
                }
            }
            for (edge, outgoing) in adjacent {
                let next = if outgoing { &edge.to } else { &edge.from };
                if !visited.insert(next.clone()) {
                    continue;
                }
                out.push(Neighbor {
                    depth: current_depth + 1,
                    outgoing,
                    node: next.clone(),
                    edge: edge.kind,
                    confidence: edge.confidence,
                });
                if out.len() >= max_nodes {
                    return out;
                }
                queue.push_back((next.clone(), current_depth + 1));
            }
        }
        out
    }

    /// Insert a node unless one with the same id exists.
    pub(crate) fn insert_node(&mut self, node: SymbolNode) -> bool {
        if self.nodes.contains_key(&node.id) {
            return false;
        }
        self.by_file
            .entry(node.file.clone())
            .or_default()
            .nodes
            .push(node.id.clone());
        self.nodes.insert(node.id.clone(), node);
        true
    }

    /// Insert an edge unless one with the same id exists.
    pub(crate) fn insert_edge(&mut self, edge: SymbolEdge) -> bool {
        if self.edges.contains_key(&edge.id) {
            return false;
        }
        self.by_file
            .entry(edge.file.clone())
            .or_default()
            .edges
            .push(edge.id.clone());
        self.edges.insert(edge.id.clone(), edge);
        true
    }

    /// Remove everything one file contributed. Returns the counts.
    pub(crate) fn remove_file(&mut self, file: &str) -> (usize, usize) {
        let Some(contribution) = self.by_file.remove(file) else {
            return (0, 0);
        };
        let mut nodes = 0;
        for id in contribution.nodes {
            if self.nodes.remove(&id).is_some() {
                nodes += 1;
            }
        }
        let mut edges = 0;
        for id in contribution.edges {
            if self.edges.remove(&id).is_some() {
                edges += 1;
            }
        }
        (nodes, edges)
    }

    /// The resolution-relevant identity of every node one file contributes,
    /// sorted. Two snapshots with the same keys resolve references the same
    /// way, so an incremental update can skip re-resolution when nothing that
    /// matters changed.
    pub(crate) fn file_symbol_keys(
        &self,
        file: &str,
    ) -> Vec<(String, SymbolKind, String, String, bool)> {
        let Some(contribution) = self.by_file.get(file) else {
            return Vec::new();
        };
        let mut keys: Vec<(String, SymbolKind, String, String, bool)> = contribution
            .nodes
            .iter()
            .filter_map(|id| self.nodes.get(id))
            .map(|node| {
                (
                    node.id.clone(),
                    node.kind,
                    node.name.clone(),
                    node.qualified_path.clone(),
                    node.is_test,
                )
            })
            .collect();
        keys.sort();
        keys.dedup();
        keys
    }

    /// Remove every edge one file contributed, keeping its nodes. Used before
    /// re-resolving a file whose references may now point elsewhere.
    pub(crate) fn remove_edges_of_file(&mut self, file: &str) -> usize {
        let ids = match self.by_file.get_mut(file) {
            Some(contribution) => std::mem::take(&mut contribution.edges),
            None => return 0,
        };
        let mut removed = 0;
        for id in ids {
            if self.edges.remove(&id).is_some() {
                removed += 1;
            }
        }
        removed
    }

    /// Remove external targets no edge refers to any more: an import that now
    /// resolves locally leaves its old external node behind, and a fresh scan
    /// would never have created it.
    pub(crate) fn drop_orphan_externals(&mut self) -> usize {
        let referenced: BTreeSet<&String> = self
            .edges
            .values()
            .flat_map(|edge| [&edge.from, &edge.to])
            .collect();
        let orphans: Vec<String> = self
            .nodes
            .values()
            .filter(|node| node.kind == SymbolKind::External && !referenced.contains(&node.id))
            .map(|node| node.id.clone())
            .collect();
        for id in &orphans {
            if let Some(node) = self.nodes.remove(id) {
                if let Some(contribution) = self.by_file.get_mut(&node.file) {
                    contribution.nodes.retain(|known| known != id);
                }
            }
        }
        orphans.len()
    }

    /// Drop edges whose endpoints no longer exist (a removed or renamed
    /// symbol leaves them dangling). Every dropped edge is removed from its
    /// file contribution too.
    pub(crate) fn drop_dangling_edges(&mut self) -> usize {
        let dangling: Vec<String> = self
            .edges
            .values()
            .filter(|edge| {
                !self.nodes.contains_key(&edge.from) || !self.nodes.contains_key(&edge.to)
            })
            .map(|edge| edge.id.clone())
            .collect();
        for id in &dangling {
            if let Some(edge) = self.edges.remove(id) {
                if let Some(contribution) = self.by_file.get_mut(&edge.file) {
                    contribution.edges.retain(|known| known != id);
                }
            }
        }
        dangling.len()
    }
}

/// Whether a kind is a declaration a user would search for.
pub fn is_declaration(kind: SymbolKind) -> bool {
    !matches!(
        kind,
        SymbolKind::File | SymbolKind::Module | SymbolKind::External | SymbolKind::Impl
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    fn node(id: &str, name: &str, qualified: &str, file: &str, kind: SymbolKind) -> SymbolNode {
        SymbolNode {
            id: id.to_string(),
            kind,
            name: name.to_string(),
            qualified_path: qualified.to_string(),
            file: file.to_string(),
            span: SourceSpan::new(0, 1, 1, 1),
            file_digest: String::from("d"),
            is_test: false,
        }
    }

    fn edge(id: &str, from: &str, to: &str, kind: EdgeKind, file: &str) -> SymbolEdge {
        SymbolEdge {
            id: id.to_string(),
            from: from.to_string(),
            to: to.to_string(),
            kind,
            confidence: Confidence::Resolved,
            candidates: Vec::new(),
            file: file.to_string(),
            span: SourceSpan::new(0, 1, 1, 1),
            file_digest: String::from("d"),
        }
    }

    fn sample() -> SourceGraph {
        let mut graph = SourceGraph::default();
        graph.insert_node(node(
            "file:a.rs",
            "a.rs",
            "crate::a",
            "a.rs",
            SymbolKind::File,
        ));
        graph.insert_node(node(
            "sym:a.rs#crate::a::one",
            "one",
            "crate::a::one",
            "a.rs",
            SymbolKind::Function,
        ));
        graph.insert_node(node(
            "sym:b.rs#crate::b::two",
            "two",
            "crate::b::two",
            "b.rs",
            SymbolKind::Function,
        ));
        graph.insert_edge(edge(
            "e1",
            "sym:a.rs#crate::a::one",
            "sym:b.rs#crate::b::two",
            EdgeKind::Calls,
            "a.rs",
        ));
        graph
    }

    #[test]
    fn queries_are_stable_and_typed() {
        let graph = sample();
        assert_eq!(graph.node_count(), 3);
        assert_eq!(graph.edge_count(), 1);
        let found = graph.find_symbols("one", 5);
        assert_eq!(found.len(), 1);
        assert_eq!(found[0].qualified_path, "crate::a::one");
        assert!(
            graph.find_symbols("a.rs", 5).is_empty(),
            "files are not symbols"
        );
        assert_eq!(graph.search_symbols("TWO", 5).len(), 1);
        assert_eq!(graph.search_symbols("two", 0).len(), 0, "bounded");
        let references = graph.references_to("sym:b.rs#crate::b::two", 10);
        assert_eq!(references.len(), 1);
        assert_eq!(references[0].kind, EdgeKind::Calls);
        let dependencies = graph.dependencies_of("sym:a.rs#crate::a::one", 10);
        assert_eq!(dependencies.len(), 1);
    }

    #[test]
    fn neighborhood_is_bounded_and_cycle_safe() {
        let mut graph = sample();
        graph.insert_edge(edge(
            "e2",
            "sym:b.rs#crate::b::two",
            "sym:a.rs#crate::a::one",
            EdgeKind::Calls,
            "b.rs",
        ));
        let walk = graph.neighborhood("sym:a.rs#crate::a::one", 4, 10);
        // The cycle cannot revisit the start; the only new node is `two`.
        assert_eq!(walk.len(), 1);
        assert_eq!(walk[0].node, "sym:b.rs#crate::b::two");
        assert_eq!(walk[0].depth, 1);
        assert!(graph
            .neighborhood("sym:a.rs#crate::a::one", 4, 0)
            .is_empty());
        assert!(graph.neighborhood("missing", 4, 10).is_empty());
    }

    #[test]
    fn removal_by_file_and_dangling_cleanup() {
        let mut graph = sample();
        // b.rs's node disappears but a.rs's edge remains: it dangles.
        let (nodes, edges) = graph.remove_file("b.rs");
        assert_eq!((nodes, edges), (1, 0));
        assert_eq!(graph.drop_dangling_edges(), 1);
        assert_eq!(graph.edge_count(), 0);
        assert_eq!(graph.remove_file("b.rs"), (0, 0), "idempotent");
    }
}
