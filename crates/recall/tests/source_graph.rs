//! Atlas integration tests on real temporary project trees.
//!
//! Every test builds an actual directory, authorizes it explicitly and drives
//! the public engine contract (`SourceIndex`, `SourceGraph`, `SourceIndexLimits`)
//! - no mocked filesystem, no model.

use recall::project::{ProjectAccess, ProjectWorkspace};
use recall::sha256::sha256_hex;
use recall::source_graph::{
    query, AtlasQuery, AtlasQueryLimits, AtlasSession, Confidence, DuplicateKind, EdgeKind,
    IndexStop, ParseStatus, Resolution, SourceIndex, SourceIndexLimits, Staleness, SymbolKind,
};
use recall::tools::{AuthorizedScope, Cancellation};
use std::path::{Path, PathBuf};
use std::time::Duration;

fn temp_project(tag: &str) -> PathBuf {
    let nanos = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|duration| duration.as_nanos())
        .unwrap_or(0);
    let dir =
        std::env::temp_dir().join(format!("recall-atlas-{tag}-{}-{nanos}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    dir
}

fn scope(dir: &Path) -> AuthorizedScope {
    let workspace = ProjectWorkspace::discover(dir).unwrap();
    let authorized = workspace.authorize(ProjectAccess::Trusted).unwrap();
    AuthorizedScope::open(&authorized).unwrap()
}

fn write(dir: &Path, relative: &str, content: &[u8]) {
    let path = dir.join(relative);
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent).unwrap();
    }
    std::fs::write(path, content).unwrap();
}

fn index(dir: &Path) -> (SourceIndex, recall::source_graph::IndexReport) {
    let scope = scope(dir);
    let mut index = SourceIndex::new(scope.workspace_id());
    let report = index
        .index_scope(&scope, &SourceIndexLimits::defaults(), &Cancellation::new())
        .unwrap();
    (index, report)
}

fn reindex(index: &mut SourceIndex, scope: &AuthorizedScope) -> recall::source_graph::IndexReport {
    index
        .index_scope(scope, &SourceIndexLimits::defaults(), &Cancellation::new())
        .unwrap()
}

/// Node ids in stable order.
fn node_ids(index: &SourceIndex) -> Vec<String> {
    index.graph().nodes().map(|node| node.id.clone()).collect()
}

/// Edge ids in stable order.
fn edge_ids(index: &SourceIndex) -> Vec<String> {
    index.graph().edges().map(|edge| edge.id.clone()).collect()
}

fn edges_of(index: &SourceIndex, kind: EdgeKind) -> Vec<&recall::source_graph::SymbolEdge> {
    index
        .graph()
        .edges()
        .filter(|edge| edge.kind == kind)
        .collect()
}

/// Everything a caller can observe about the graph, normalized for
/// comparison: node identities, edge identities, endpoints, kind, confidence,
/// candidates and per-file records.
fn normalized(index: &SourceIndex) -> (Vec<String>, Vec<String>, Vec<String>, Vec<String>) {
    let nodes: Vec<String> = index
        .graph()
        .nodes()
        .map(|node| {
            format!(
                "{}|{}|{}|{}|{}|{}",
                node.id,
                node.kind.label(),
                node.name,
                node.qualified_path,
                node.file,
                node.is_test
            )
        })
        .collect();
    let edges: Vec<String> = index
        .graph()
        .edges()
        .map(|edge| {
            format!(
                "{}|{}|{}|{}|{}|{}|{}",
                edge.id,
                edge.from,
                edge.to,
                edge.kind.code(),
                edge.confidence.label(),
                edge.candidates.join(","),
                edge.file
            )
        })
        .collect();
    let files: Vec<String> = index
        .files()
        .map(|record| {
            format!(
                "{}|{}|{}|{}|{}|{}|{}|{}",
                record.path,
                record.digest,
                record.language,
                record.parse.label(),
                record.symbols,
                record.edges,
                record.unresolved_refs,
                record.ambiguous_refs
            )
        })
        .collect();
    let stats = vec![format!("{:?}", index.stats())];
    (nodes, edges, files, stats)
}

/// The incremental index must agree with a fresh index of the same tree.
fn assert_matches_fresh(incremental: &SourceIndex, dir: &Path) {
    let (fresh, _) = index(dir);
    let (nodes, edges, files, stats) = normalized(incremental);
    let (fresh_nodes, fresh_edges, fresh_files, fresh_stats) = normalized(&fresh);
    assert_eq!(
        nodes, fresh_nodes,
        "node identities differ from a fresh scan"
    );
    assert_eq!(edges, fresh_edges, "edges differ from a fresh scan");
    assert_eq!(files, fresh_files, "file records differ from a fresh scan");
    assert_eq!(stats, fresh_stats, "statistics differ from a fresh scan");
}

fn call_edges(index: &SourceIndex) -> Vec<(String, String, Confidence)> {
    index
        .graph()
        .edges()
        .filter(|edge| edge.kind == EdgeKind::Calls)
        .map(|edge| (edge.from.clone(), edge.to.clone(), edge.confidence))
        .collect()
}

#[test]
fn a_renamed_and_restored_definition_re_resolves_an_unchanged_caller() {
    let dir = temp_project("restore");
    write(
        &dir,
        "src/lib.rs",
        b"mod math;\n\npub fn caller() {\n    math::total();\n}\n",
    );
    write(&dir, "src/math.rs", b"pub fn total() {}\n");
    let scope = scope(&dir);
    let mut index = SourceIndex::new(scope.workspace_id());
    reindex(&mut index, &scope);

    let total = index.graph().find_symbols("total", 5)[0].id.clone();
    let caller = index.graph().find_symbols("caller", 5)[0].id.clone();
    assert_eq!(
        call_edges(&index),
        vec![(caller.clone(), total.clone(), Confidence::Resolved)],
        "the initial call is resolved"
    );
    assert_eq!(index.graph().dependencies_of(&caller, 10).len(), 1);
    assert_eq!(index.graph().references_to(&total, 10).len(), 1);

    // Step 2: rename the callee only. The caller file is untouched.
    write(&dir, "src/math.rs", b"pub fn renamed() {}\n");
    let report = reindex(&mut index, &scope);
    assert_eq!(report.files_indexed, 1);
    assert_eq!(report.files_unchanged, 1);
    assert!(
        call_edges(&index).is_empty(),
        "the old relationship must not survive a rename"
    );
    assert_matches_fresh(&index, &dir);

    // Step 3: restore the original definition.
    write(&dir, "src/math.rs", b"pub fn total() {}\n");
    let report = reindex(&mut index, &scope);
    assert_eq!(report.files_indexed, 1);
    assert_eq!(
        call_edges(&index),
        vec![(caller, total, Confidence::Resolved)],
        "the restored definition must re-resolve the unchanged caller"
    );
    assert_matches_fresh(&index, &dir);
    std::fs::remove_dir_all(&dir).ok();
}

#[test]
fn a_deleted_and_recreated_definition_restores_dependent_edges() {
    let dir = temp_project("recreate");
    write(
        &dir,
        "src/lib.rs",
        b"mod worker;\n\npub fn caller() {\n    worker::task();\n}\n",
    );
    write(&dir, "src/worker.rs", b"pub fn task() {}\n");
    let scope = scope(&dir);
    let mut index = SourceIndex::new(scope.workspace_id());
    reindex(&mut index, &scope);
    let task = index.graph().find_symbols("task", 5)[0].id.clone();
    let caller = index.graph().find_symbols("caller", 5)[0].id.clone();
    assert_eq!(
        call_edges(&index),
        vec![(caller.clone(), task.clone(), Confidence::Resolved)]
    );

    std::fs::remove_file(dir.join("src/worker.rs")).unwrap();
    reindex(&mut index, &scope);
    assert!(
        call_edges(&index).is_empty(),
        "a deleted target leaves no call"
    );
    assert_matches_fresh(&index, &dir);

    write(&dir, "src/worker.rs", b"pub fn task() {}\n");
    reindex(&mut index, &scope);
    assert_eq!(
        call_edges(&index),
        vec![(caller, task, Confidence::Resolved)],
        "a recreated definition re-resolves the unchanged caller"
    );
    assert_matches_fresh(&index, &dir);
    std::fs::remove_dir_all(&dir).ok();
}

#[test]
fn introduced_and_removed_definitions_flip_ambiguity() {
    let dir = temp_project("ambiguity-transitions");
    write(&dir, "src/a.rs", b"pub fn shared() {}\n");
    write(&dir, "src/c.rs", b"pub fn caller() { shared(); }\n");
    let scope = scope(&dir);
    let mut index = SourceIndex::new(scope.workspace_id());
    reindex(&mut index, &scope);
    let unique = call_edges(&index);
    assert_eq!(unique.len(), 1);
    assert_eq!(unique[0].2, Confidence::Resolved);
    assert!(index.graph().edges().all(|edge| edge.candidates.is_empty()));

    // A second definition of the same name: unique becomes ambiguous.
    write(&dir, "src/b.rs", b"pub fn shared() {}\n");
    reindex(&mut index, &scope);
    let ambiguous = call_edges(&index);
    assert_eq!(ambiguous.len(), 1);
    assert_eq!(ambiguous[0].2, Confidence::Ambiguous);
    let edge = index
        .graph()
        .edges()
        .find(|edge| edge.kind == EdgeKind::Calls)
        .unwrap();
    assert_eq!(edge.candidates.len(), 2, "both candidates are recorded");
    assert_matches_fresh(&index, &dir);

    // Removing it: ambiguous becomes unique again.
    std::fs::remove_file(dir.join("src/b.rs")).unwrap();
    reindex(&mut index, &scope);
    assert_eq!(call_edges(&index), unique);
    assert_matches_fresh(&index, &dir);
    std::fs::remove_dir_all(&dir).ok();
}

#[test]
fn an_unresolved_name_resolves_when_its_definition_appears() {
    let dir = temp_project("unresolved");
    write(&dir, "src/c.rs", b"pub fn caller() { later(); }\n");
    let scope = scope(&dir);
    let mut index = SourceIndex::new(scope.workspace_id());
    reindex(&mut index, &scope);
    assert!(call_edges(&index).is_empty());
    assert_eq!(index.file("src/c.rs").unwrap().unresolved_refs, 1);

    write(&dir, "src/a.rs", b"pub fn later() {}\n");
    reindex(&mut index, &scope);
    let calls = call_edges(&index);
    assert_eq!(calls.len(), 1);
    assert_eq!(calls[0].2, Confidence::Resolved);
    assert_eq!(index.file("src/c.rs").unwrap().unresolved_refs, 0);
    assert_matches_fresh(&index, &dir);
    std::fs::remove_dir_all(&dir).ok();
}

#[test]
fn a_changed_declaration_kind_re_resolves_dependent_references() {
    let dir = temp_project("kind-change");
    write(&dir, "src/a.rs", b"pub fn holder() {}\n");
    write(&dir, "src/c.rs", b"pub fn caller() { holder(); }\n");
    let scope = scope(&dir);
    let mut index = SourceIndex::new(scope.workspace_id());
    reindex(&mut index, &scope);
    let holder = index.graph().find_symbols("holder", 5)[0].id.clone();
    assert_eq!(call_edges(&index).len(), 1);

    // Same identity, different kind: the call can no longer mean it.
    write(&dir, "src/a.rs", b"pub struct holder;\n");
    reindex(&mut index, &scope);
    assert!(call_edges(&index).is_empty(), "a struct is not callable");
    assert_eq!(index.graph().find_symbols("holder", 5)[0].id, holder);
    assert_matches_fresh(&index, &dir);

    write(&dir, "src/a.rs", b"pub fn holder() {}\n");
    reindex(&mut index, &scope);
    assert_eq!(call_edges(&index).len(), 1);
    assert_matches_fresh(&index, &dir);
    std::fs::remove_dir_all(&dir).ok();
}

#[test]
fn a_renamed_imported_type_re_resolves_cross_file_references() {
    let dir = temp_project("import-restore");
    write(
        &dir,
        "src/types.rs",
        b"pub struct Widget { pub size: u32 }\n",
    );
    write(
        &dir,
        "src/use_site.rs",
        b"use crate::types::Widget;\n\npub fn make() -> Widget {\n    Widget { size: 1 }\n}\n",
    );
    let scope = scope(&dir);
    let mut index = SourceIndex::new(scope.workspace_id());
    reindex(&mut index, &scope);
    let widget = index.graph().find_symbols("Widget", 5)[0].id.clone();
    let resolved_refs = |index: &SourceIndex| {
        index
            .graph()
            .edges()
            .filter(|edge| edge.kind == EdgeKind::References && edge.to == widget)
            .count()
    };
    assert!(resolved_refs(&index) >= 1, "the reference resolves locally");
    let make = index.graph().find_symbols("make", 5)[0].id.clone();
    assert!(index
        .graph()
        .dependencies_of(&make, 10)
        .iter()
        .any(|edge| edge.to == widget));

    // The type disappears: the import becomes an external dependency.
    write(
        &dir,
        "src/types.rs",
        b"pub struct Gadget { pub size: u32 }\n",
    );
    reindex(&mut index, &scope);
    assert_eq!(resolved_refs(&index), 0);
    assert!(index.graph().node(&widget).is_none());
    let external = index
        .graph()
        .nodes()
        .find(|node| node.kind == SymbolKind::External && node.name.contains("Widget"))
        .expect("the unresolved import is an external target");
    assert!(index
        .graph()
        .edges()
        .any(|edge| edge.to == external.id && edge.confidence == Confidence::Candidate));
    assert_matches_fresh(&index, &dir);

    // Restoring it re-resolves the unchanged importer and drops the orphan.
    write(
        &dir,
        "src/types.rs",
        b"pub struct Widget { pub size: u32 }\n",
    );
    reindex(&mut index, &scope);
    assert!(resolved_refs(&index) >= 1);
    assert!(
        !index
            .graph()
            .nodes()
            .any(|node| node.kind == SymbolKind::External && node.name.contains("Widget")),
        "the orphan external target is gone"
    );
    assert_matches_fresh(&index, &dir);
    std::fs::remove_dir_all(&dir).ok();
}

#[test]
fn repeated_indexing_without_changes_is_a_no_op() {
    let dir = temp_project("repeat");
    write(&dir, "src/lib.rs", b"mod a;\npub fn root() { a::one(); }\n");
    write(&dir, "src/a.rs", b"pub fn one() {}\n");
    let scope = scope(&dir);
    let mut index = SourceIndex::new(scope.workspace_id());
    reindex(&mut index, &scope);
    let snapshot = normalized(&index);
    for _ in 0..3 {
        let report = reindex(&mut index, &scope);
        assert_eq!(report.files_indexed, 0);
        assert_eq!(report.files_re_resolved, 0);
        assert_eq!(report.files_unchanged, 2);
        assert_eq!(normalized(&index), snapshot);
    }
    assert_matches_fresh(&index, &dir);
    std::fs::remove_dir_all(&dir).ok();
}

#[test]
fn a_cancelled_update_recovers_to_a_fresh_equivalent_index() {
    let dir = temp_project("cancel-update");
    for file in 0..24 {
        write(
            &dir,
            &format!("src/f{file}.rs"),
            format!("pub fn target{file}() {{}}\n").as_bytes(),
        );
    }
    write(
        &dir,
        "src/caller.rs",
        b"pub fn call_all() { crate::f0::target0(); crate::f1::target1(); }\n",
    );
    let scope = scope(&dir);
    let mut index = SourceIndex::new(scope.workspace_id());
    reindex(&mut index, &scope);

    // Rewrite every target, then cancel from another thread while the update
    // runs. Where exactly it stops is timing-dependent; the guarantee tested
    // is that the index never claims a half-updated state and the next clean
    // operation reaches exactly the fresh result.
    for file in 0..24 {
        write(
            &dir,
            &format!("src/f{file}.rs"),
            format!("pub fn renamed{file}() {{}}\n").as_bytes(),
        );
    }
    let cancel = Cancellation::new();
    let token = cancel.clone();
    let canceller = std::thread::spawn(move || {
        std::thread::sleep(Duration::from_millis(1));
        token.cancel();
    });
    let report = index
        .index_scope(&scope, &SourceIndexLimits::defaults(), &cancel)
        .unwrap();
    canceller.join().unwrap();
    assert!(
        report.stop.is_none() || report.stop == Some(IndexStop::Cancelled),
        "{report:?}"
    );

    let report = reindex(&mut index, &scope);
    assert_eq!(report.stop, None, "{report:?}");
    assert_matches_fresh(&index, &dir);
    std::fs::remove_dir_all(&dir).ok();
}

#[test]
fn symbols_carry_exact_spans_qualified_paths_and_digests() {
    let dir = temp_project("symbols");
    let source = "pub mod tools;\n\n/// Adds two numbers.\npub fn add(left: u32, right: u32) -> u32 {\n    left + right\n}\n\npub struct Counter {\n    pub value: u32,\n}\n\nimpl Counter {\n    pub fn new() -> Self {\n        Counter { value: 0 }\n    }\n\n    pub fn bump(&mut self) {\n        self.value += 1;\n    }\n}\n";
    write(&dir, "src/lib.rs", source.as_bytes());
    write(&dir, "src/tools.rs", b"pub fn helper() -> bool { true }\n");
    let (index, report) = index(&dir);
    assert_eq!(report.files_indexed, 2, "{report:?}");

    let add = index.graph().find_symbols("add", 5);
    assert_eq!(add.len(), 1, "one definition of add");
    assert_eq!(add[0].kind, SymbolKind::Function);
    assert_eq!(add[0].qualified_path, "crate::add");
    assert_eq!(add[0].file, "src/lib.rs");
    assert_eq!(add[0].span.start_line, 4);
    assert_eq!(add[0].span.end_line, 6);
    assert_eq!(
        &source[add[0].span.start_byte..add[0].span.end_byte],
        "pub fn add(left: u32, right: u32) -> u32 {\n    left + right\n}",
        "the span addresses exactly the declaration"
    );
    assert_eq!(add[0].file_digest, sha256_hex(source.as_bytes()));

    let helper = index.graph().find_symbols("helper", 5);
    assert_eq!(helper[0].qualified_path, "crate::tools::helper");

    let new = index.graph().find_symbols("new", 5);
    assert_eq!(new[0].kind, SymbolKind::Method);
    assert_eq!(new[0].qualified_path, "crate::Counter::new");
    let bump = index.graph().find_symbols("bump", 5);
    assert_eq!(bump[0].qualified_path, "crate::Counter::bump");

    // The file root declares its items with Defines edges.
    let defines = edges_of(&index, EdgeKind::Defines);
    let file_id = String::from("file:src/lib.rs");
    assert!(defines
        .iter()
        .any(|edge| edge.from == file_id && edge.to == add[0].id));
    std::fs::remove_dir_all(&dir).ok();
}

#[test]
fn indexing_is_deterministic_and_identities_are_stable() {
    let dir = temp_project("deterministic");
    write(
        &dir,
        "src/lib.rs",
        b"pub mod a;\npub mod b;\npub fn root() { a::one(); b::two(); }\n",
    );
    write(&dir, "src/a.rs", b"pub fn one() {}\npub struct Same;\n");
    write(&dir, "src/b.rs", b"pub fn two() {}\npub struct Same;\n");
    let (first, report) = index(&dir);
    let (second, second_report) = index(&dir);
    assert_eq!(node_ids(&first), node_ids(&second));
    assert_eq!(edge_ids(&first), edge_ids(&second));
    assert_eq!(first.stats(), second.stats());
    // Everything except the measured duration is deterministic.
    let mut report = report;
    let mut second_report = second_report;
    report.elapsed_ms = 0;
    second_report.elapsed_ms = 0;
    assert_eq!(report, second_report);

    // Re-indexing the same tree changes nothing and reparses nothing.
    let scope = scope(&dir);
    let mut index = first;
    let again = reindex(&mut index, &scope);
    assert_eq!(again.files_indexed, 0);
    assert_eq!(again.files_unchanged, 3);
    assert!(again.renames.is_empty());
    std::fs::remove_dir_all(&dir).ok();
}

#[test]
fn ambiguous_and_unresolved_references_are_explicit() {
    let dir = temp_project("ambiguity");
    write(&dir, "src/a.rs", b"pub fn shared() {}\n");
    write(&dir, "src/b.rs", b"pub fn shared() {}\n");
    write(
        &dir,
        "src/c.rs",
        b"pub fn caller() { shared(); nowhere_at_all(); }\n",
    );
    let (index, _report) = index(&dir);
    let calls = edges_of(&index, EdgeKind::Calls);
    let ambiguous = calls
        .iter()
        .find(|edge| edge.to.contains("shared"))
        .expect("an edge for the ambiguous call");
    assert_eq!(ambiguous.confidence, Confidence::Ambiguous);
    assert_eq!(ambiguous.candidates.len(), 2, "both candidates are listed");
    assert!(
        !calls.iter().any(|edge| edge.to.contains("nowhere_at_all")),
        "an unknown name gets no invented edge"
    );
    let record = index.file("src/c.rs").unwrap();
    assert_eq!(record.unresolved_refs, 1);
    assert_eq!(record.ambiguous_refs, 1);
    assert_eq!(index.stats().ambiguous_references, 1);
    assert_eq!(index.stats().unresolved_references, 1);
    std::fs::remove_dir_all(&dir).ok();
}

#[test]
fn imports_resolve_across_files_and_external_targets_stay_candidates() {
    let dir = temp_project("imports");
    write(
        &dir,
        "src/b.rs",
        b"pub struct Beta { pub value: u32 }\npub fn build() -> Beta { Beta { value: 1 } }\n",
    );
    write(
        &dir,
        "src/a.rs",
        b"use crate::b::Beta;\nuse std::fmt::Debug;\n\npub struct Holder {\n    pub beta: Beta,\n}\n",
    );
    let (index, _report) = index(&dir);
    let beta = index.graph().find_symbols("Beta", 5)[0].id.clone();
    let imports = edges_of(&index, EdgeKind::Imports);
    let local = imports
        .iter()
        .find(|edge| edge.to == beta)
        .expect("the local import resolves");
    assert_eq!(local.confidence, Confidence::Resolved);
    let external = imports
        .iter()
        .find(|edge| edge.to.contains("std::fmt::Debug"))
        .expect("the external import is recorded");
    assert_eq!(external.confidence, Confidence::Candidate);
    assert_eq!(
        index.graph().node(&external.to).unwrap().kind,
        SymbolKind::External
    );
    // `beta: Beta` references the imported type, not a random namesake.
    let references = edges_of(&index, EdgeKind::References);
    assert!(references.iter().any(|edge| edge.to == beta));
    std::fs::remove_dir_all(&dir).ok();
}

#[test]
fn nested_modules_and_duplicate_names_get_distinct_identities() {
    let dir = temp_project("nested");
    write(
        &dir,
        "src/lib.rs",
        b"pub mod alpha {\n    pub fn run() {}\n    pub mod deep {\n        pub fn run() {}\n    }\n}\npub mod beta;\npub fn run() {}\n",
    );
    write(&dir, "src/beta.rs", b"pub fn run() {}\n");
    let (index, _report) = index(&dir);
    let runs = index.graph().find_symbols("run", 10);
    assert_eq!(runs.len(), 4, "four distinct run definitions");
    let paths: Vec<&str> = runs
        .iter()
        .map(|node| node.qualified_path.as_str())
        .collect();
    assert!(paths.contains(&"crate::run"));
    assert!(paths.contains(&"crate::alpha::run"));
    assert!(paths.contains(&"crate::alpha::deep::run"));
    assert!(paths.contains(&"crate::beta::run"));
    let ids: std::collections::BTreeSet<&str> = runs.iter().map(|node| node.id.as_str()).collect();
    assert_eq!(ids.len(), 4, "ids are unique");
    std::fs::remove_dir_all(&dir).ok();
}

#[test]
fn colliding_qualified_paths_get_deterministic_ordinal_ids() {
    let dir = temp_project("collision");
    // The same function text twice in one file: valid parse, duplicate name.
    write(&dir, "src/lib.rs", b"pub fn twin() {}\npub fn twin() {}\n");
    let (first, _report) = index(&dir);
    let twins = first.graph().find_symbols("twin", 10);
    assert_eq!(twins.len(), 2);
    assert_ne!(twins[0].id, twins[1].id);
    assert!(twins[0].id.ends_with("crate::twin"));
    assert!(twins[1].id.contains("#2"), "the second gets an ordinal");
    // Deterministic across a fresh index.
    let (again, _) = index(&dir);
    assert_eq!(node_ids(&first), node_ids(&again));
    std::fs::remove_dir_all(&dir).ok();
}

#[test]
fn graph_cycles_are_indexed_and_searched_without_looping() {
    let dir = temp_project("cycles");
    write(&dir, "src/lib.rs", b"pub mod a;\npub mod b;\n");
    write(&dir, "src/a.rs", b"pub fn ping() { crate::b::pong(); }\n");
    write(&dir, "src/b.rs", b"pub fn pong() { crate::a::ping(); }\n");
    let (index, _report) = index(&dir);
    let ping = index.graph().find_symbols("ping", 5)[0].id.clone();
    let pong = index.graph().find_symbols("pong", 5)[0].id.clone();
    let calls: Vec<(&str, &str)> = edges_of(&index, EdgeKind::Calls)
        .iter()
        .map(|edge| (edge.from.as_str(), edge.to.as_str()))
        .collect();
    assert!(calls.contains(&(ping.as_str(), pong.as_str())));
    assert!(calls.contains(&(pong.as_str(), ping.as_str())));
    let walk = index.graph().neighborhood(&ping, 6, 50);
    assert!(!walk.is_empty());
    assert!(walk.len() <= 50, "bounded even with a cycle");
    std::fs::remove_dir_all(&dir).ok();
}

#[test]
fn incremental_updates_reindex_only_changed_files_and_remove_stale_edges() {
    let dir = temp_project("incremental");
    write(&dir, "src/lib.rs", b"pub mod target;\npub mod caller;\n");
    write(&dir, "src/target.rs", b"pub fn work() {}\n");
    write(
        &dir,
        "src/caller.rs",
        b"pub fn run() { crate::target::work(); }\n",
    );
    let scope = scope(&dir);
    let mut index = SourceIndex::new(scope.workspace_id());
    reindex(&mut index, &scope);
    assert!(edges_of(&index, EdgeKind::Calls)
        .iter()
        .any(|edge| edge.to.contains("work")));

    // Change the callee: the caller file is untouched but its reference is
    // re-resolved against the new definitions (not reparsed), so the stale
    // call edge goes and the record matches a fresh scan.
    write(&dir, "src/target.rs", b"pub fn renamed() {}\n");
    let report = reindex(&mut index, &scope);
    assert_eq!(report.files_indexed, 1, "{report:?}");
    assert_eq!(report.files_unchanged, 2);
    assert_eq!(report.files_re_resolved, 1, "{report:?}");
    assert!(!edges_of(&index, EdgeKind::Calls)
        .iter()
        .any(|edge| edge.to.contains("work")));
    assert!(index.graph().find_symbols("work", 5).is_empty());
    assert_matches_fresh(&index, &dir);

    // Delete the caller: its nodes and edges disappear.
    std::fs::remove_file(dir.join("src/caller.rs")).unwrap();
    let report = reindex(&mut index, &scope);
    assert_eq!(report.files_removed, 1);
    assert!(index.graph().find_symbols("run", 5).is_empty());
    assert!(index.file("src/caller.rs").is_none());

    // Rename: identical content at a new path is reported, old nodes removed.
    let content = std::fs::read(dir.join("src/target.rs")).unwrap();
    std::fs::remove_file(dir.join("src/target.rs")).unwrap();
    write(&dir, "src/moved.rs", &content);
    write(&dir, "src/lib.rs", b"pub mod moved;\n");
    let report = reindex(&mut index, &scope);
    assert_eq!(
        report.renames,
        vec![recall::source_graph::FileRename {
            from: String::from("src/target.rs"),
            to: String::from("src/moved.rs"),
        }]
    );
    assert!(index.file("src/target.rs").is_none());
    let renamed = index.graph().find_symbols("renamed", 5);
    assert_eq!(renamed[0].file, "src/moved.rs");
    assert!(
        renamed[0].id.contains("src/moved.rs"),
        "identity follows the path"
    );
    std::fs::remove_dir_all(&dir).ok();
}

#[test]
fn targeted_updates_and_staleness_follow_the_recorded_digest() {
    let dir = temp_project("targeted");
    write(&dir, "src/lib.rs", b"pub fn first() {}\n");
    let scope = scope(&dir);
    let mut index = SourceIndex::new(scope.workspace_id());
    reindex(&mut index, &scope);
    assert_eq!(
        index.check_staleness(&scope, "src/lib.rs").unwrap(),
        Staleness::Fresh
    );

    write(&dir, "src/lib.rs", b"pub fn second() {}\n");
    assert!(matches!(
        index.check_staleness(&scope, "src/lib.rs").unwrap(),
        Staleness::Changed { .. }
    ));
    let report = index
        .update_paths(
            &scope,
            &[String::from("src/lib.rs")],
            &SourceIndexLimits::defaults(),
            &Cancellation::new(),
        )
        .unwrap();
    assert_eq!(report.files_indexed, 1);
    assert!(index.graph().find_symbols("second", 5).len() == 1);
    assert!(index.graph().find_symbols("first", 5).is_empty());

    std::fs::remove_file(dir.join("src/lib.rs")).unwrap();
    assert_eq!(
        index.check_staleness(&scope, "src/lib.rs").unwrap(),
        Staleness::Missing
    );
    let report = index
        .update_paths(
            &scope,
            &[String::from("src/lib.rs")],
            &SourceIndexLimits::defaults(),
            &Cancellation::new(),
        )
        .unwrap();
    assert_eq!(report.files_removed, 1);
    assert!(index.graph().node_count() == 0);
    std::fs::remove_dir_all(&dir).ok();
}

#[test]
fn empty_malformed_binary_and_non_utf8_files_are_handled_honestly() {
    let dir = temp_project("malformed");
    write(&dir, "src/empty.rs", b"");
    write(&dir, "src/broken.rs", b"fn broken( { let x = ; \n");
    write(&dir, "src/binary.rs", &[0x00, 0x01, 0x02]);
    write(&dir, "src/latin1.rs", &[0x66, 0x6e, 0xff, 0x28, 0x29]);
    write(&dir, "src/good.rs", b"pub fn fine() {}\n");
    let (index, report) = index(&dir);
    let empty = index.file("src/empty.rs").expect("empty file is indexed");
    assert_eq!(empty.parse, ParseStatus::Clean);
    assert_eq!(empty.symbols, 0);
    let broken = index
        .file("src/broken.rs")
        .expect("malformed file is indexed");
    assert!(matches!(broken.parse, ParseStatus::Recovered { error_nodes } if error_nodes > 0));
    assert_eq!(index.stats().recovered_files, 1);
    assert!(index.file("src/binary.rs").is_none());
    assert!(index.file("src/latin1.rs").is_none());
    assert_eq!(report.files_skipped, 2);
    let reasons: Vec<&str> = report
        .skipped
        .iter()
        .map(|skipped| skipped.reason.label())
        .collect();
    assert!(reasons.contains(&"binary"));
    assert!(reasons.contains(&"not UTF-8"));
    assert!(index.graph().find_symbols("fine", 5).len() == 1);
    std::fs::remove_dir_all(&dir).ok();
}

#[test]
fn unsupported_languages_are_skipped_and_counted() {
    let dir = temp_project("unsupported");
    write(&dir, "src/lib.rs", b"pub fn known() {}\n");
    write(&dir, "docs/notes.md", b"# not source\n");
    write(&dir, "data/config.json", b"{\"a\": 1}\n");
    let (index, report) = index(&dir);
    assert_eq!(report.files_seen, 3);
    assert_eq!(report.files_skipped, 2);
    assert_eq!(report.files_indexed, 1);
    assert_eq!(index.files().count(), 1);
    std::fs::remove_dir_all(&dir).ok();
}

#[test]
fn unicode_and_crlf_keep_byte_and_line_spans() {
    let dir = temp_project("unicode");
    let source =
        "// héllo 日本語\r\npub fn naïve() -> String {\r\n    String::from(\"héllo\")\r\n}\r\n";
    write(&dir, "src/uni.rs", source.as_bytes());
    let (index, report) = index(&dir);
    assert_eq!(report.files_indexed, 1);
    let found = index.graph().find_symbols("naïve", 5)[0];
    assert_eq!(found.span.start_line, 2);
    assert_eq!(found.span.end_line, 4);
    assert_eq!(
        &source[found.span.start_byte..found.span.end_byte],
        "pub fn naïve() -> String {\r\n    String::from(\"héllo\")\r\n}"
    );
    assert_eq!(found.file_digest, sha256_hex(source.as_bytes()));
    std::fs::remove_dir_all(&dir).ok();
}

#[test]
fn exclusions_and_workspace_boundaries_are_respected() {
    let dir = temp_project("boundaries");
    write(&dir, "src/lib.rs", b"pub fn visible() {}\n");
    write(
        &dir,
        "target/debug/generated.rs",
        b"pub fn generated() {}\n",
    );
    write(&dir, ".env", b"SECRET=1\n");
    write(&dir, "history.db", b"sqlite\n");
    let outside = temp_project("boundaries-outside");
    write(&outside, "secret.rs", b"pub fn outside_secret() {}\n");

    let scope = scope(&dir);
    let mut index = SourceIndex::new(scope.workspace_id());
    reindex(&mut index, &scope);
    assert!(index.graph().find_symbols("visible", 5).len() == 1);
    for hidden in ["generated", "outside_secret"] {
        assert!(
            index.graph().find_symbols(hidden, 5).is_empty(),
            "{hidden} must not be indexed"
        );
    }
    // A targeted update cannot escape the workspace either.
    let escape = outside.join("secret.rs");
    index
        .update_paths(
            &scope,
            &[escape.to_string_lossy().to_string()],
            &SourceIndexLimits::defaults(),
            &Cancellation::new(),
        )
        .unwrap();
    assert!(index.graph().find_symbols("outside_secret", 5).is_empty());
    std::fs::remove_dir_all(&dir).ok();
    std::fs::remove_dir_all(&outside).ok();
}

#[test]
fn cancellation_deadline_and_limits_stop_work_explicitly() {
    let dir = temp_project("limits");
    for index in 0..5 {
        write(
            &dir,
            &format!("src/f{index}.rs"),
            format!("pub fn f{index}() {{}}\n").as_bytes(),
        );
    }
    let scope = scope(&dir);

    let cancelled = Cancellation::new();
    cancelled.cancel();
    let mut index = SourceIndex::new(scope.workspace_id());
    let report = index
        .index_scope(&scope, &SourceIndexLimits::defaults(), &cancelled)
        .unwrap();
    assert_eq!(report.stop, Some(IndexStop::Cancelled));
    assert_eq!(report.files_indexed, 0);

    let mut limits = SourceIndexLimits::defaults();
    limits.deadline = Some(Duration::ZERO);
    let report = index
        .index_scope(&scope, &limits, &Cancellation::new())
        .unwrap();
    assert_eq!(report.stop, Some(IndexStop::Deadline));

    let mut limits = SourceIndexLimits::defaults();
    limits.max_files = 2;
    let report = index
        .index_scope(&scope, &limits, &Cancellation::new())
        .unwrap();
    assert!(report.truncated);
    assert_eq!(report.files_seen, 2);

    let mut limits = SourceIndexLimits::defaults();
    limits.max_file_bytes = 4;
    let (_, report) = {
        let mut index = SourceIndex::new(scope.workspace_id());
        let report = index
            .index_scope(&scope, &limits, &Cancellation::new())
            .unwrap();
        (index, report)
    };
    assert_eq!(report.files_indexed, 0);
    assert!(report
        .skipped
        .iter()
        .all(|skipped| skipped.reason.label() == "too large"));

    let mut limits = SourceIndexLimits::defaults();
    limits.max_symbols = 2;
    let mut index = SourceIndex::new(scope.workspace_id());
    let report = index
        .index_scope(&scope, &limits, &Cancellation::new())
        .unwrap();
    assert!(report.truncated);
    assert!(
        index.graph().node_count() <= 2 + 5,
        "bounded by the symbol budget plus files"
    );

    let mut limits = SourceIndexLimits::defaults();
    limits.max_files = 0;
    assert!(index
        .index_scope(&scope, &limits, &Cancellation::new())
        .is_err());
    std::fs::remove_dir_all(&dir).ok();
}

#[test]
fn separate_projects_keep_separate_memory() {
    let first_dir = temp_project("isolation-a");
    let second_dir = temp_project("isolation-b");
    write(&first_dir, "src/lib.rs", b"pub fn only_in_a() {}\n");
    write(&second_dir, "src/lib.rs", b"pub fn only_in_b() {}\n");
    let (first, _) = index(&first_dir);
    let (second, _) = index(&second_dir);
    assert_ne!(first.workspace_id(), second.workspace_id());
    assert!(first.graph().find_symbols("only_in_a", 5).len() == 1);
    assert!(first.graph().find_symbols("only_in_b", 5).is_empty());
    assert!(second.graph().find_symbols("only_in_b", 5).len() == 1);
    assert!(second.graph().find_symbols("only_in_a", 5).is_empty());
    std::fs::remove_dir_all(&first_dir).ok();
    std::fs::remove_dir_all(&second_dir).ok();
}

#[test]
fn duplicate_candidates_are_conservative_and_never_mutate_the_graph() {
    let dir = temp_project("duplicates");
    let exact = "pub fn compute(values: &[u32]) -> u32 {\n    let mut total = 0;\n    for value in values {\n        total += *value;\n    }\n    total\n}\n";
    let structural = "pub fn compute(values: &[u32]) -> u32 {\n    let mut sum = 0;\n    for item in values {\n        sum += *item;\n    }\n    sum\n}\n";
    write(&dir, "src/a.rs", exact.as_bytes());
    write(&dir, "src/b.rs", exact.as_bytes());
    write(&dir, "src/c.rs", structural.as_bytes());
    // Short functions below the token threshold: no candidate.
    write(&dir, "src/short_a.rs", b"pub fn one() -> u32 { 1 }\n");
    write(&dir, "src/short_b.rs", b"pub fn two() -> u32 { 2 }\n");
    let (index, _) = index(&dir);
    let nodes_before = index.graph().node_count();
    let edges_before = index.graph().edge_count();
    let candidates = index.duplicate_candidates();
    let exact_pair = candidates
        .iter()
        .find(|candidate| candidate.kind == DuplicateKind::ExactDuplicate)
        .expect("identical functions are an exact duplicate");
    assert!(exact_pair.left.contains("src/a.rs"));
    assert!(exact_pair.right.contains("src/b.rs"));
    assert_eq!(exact_pair.similarity_permille, 1000);
    let structural_pair = candidates
        .iter()
        .find(|candidate| {
            candidate.kind == DuplicateKind::StructuralSimilarity
                && candidate.left.contains("src/a.rs")
                && candidate.right.contains("src/c.rs")
        })
        .expect("same shape, different names is a structural similarity");
    assert!(structural_pair.similarity_permille < 1000);
    assert!(
        !candidates.iter().any(
            |candidate| candidate.left.contains("short_") || candidate.right.contains("short_")
        ),
        "tiny functions are not paired"
    );
    assert_eq!(index.graph().node_count(), nodes_before, "read-only query");
    assert_eq!(index.graph().edge_count(), edges_before);
    std::fs::remove_dir_all(&dir).ok();
}

#[test]
fn tested_by_edges_link_tests_to_the_functions_they_call() {
    let dir = temp_project("tested-by");
    write(
        &dir,
        "src/lib.rs",
        b"pub fn helper() -> u32 { 4 }\n\n#[test]\nfn checks_helper() {\n    let value = helper();\n    assert_eq!(value, 4);\n}\n",
    );
    let (index, _) = index(&dir);
    let helper = index.graph().find_symbols("helper", 5)[0].id.clone();
    let test_fn = index.graph().find_symbols("checks_helper", 5)[0].clone();
    assert!(test_fn.is_test, "the #[test] attribute is recorded");
    let tested = edges_of(&index, EdgeKind::TestedBy);
    assert!(
        tested
            .iter()
            .any(|edge| edge.from == helper && edge.to == test_fn.id),
        "tested={tested:?} calls={:?} nodes={:?}",
        edges_of(&index, EdgeKind::Calls),
        node_ids(&index)
    );
    // Reusable-implementation lookup never suggests a test.
    assert!(!index
        .reusable_implementations("helper", 10)
        .iter()
        .any(|node| node.is_test));
    std::fs::remove_dir_all(&dir).ok();
}

#[test]
fn comments_and_strings_never_become_symbols() {
    let dir = temp_project("comments");
    write(
        &dir,
        "src/lib.rs",
        b"// fn commented_out() {}\n/* pub struct AlsoNot {} */\npub const TEXT: &str = \"fn in_string() { Beta }\";\npub fn real() {}\n",
    );
    let (index, _) = index(&dir);
    for phantom in ["commented_out", "AlsoNot", "in_string"] {
        assert!(
            index.graph().find_symbols(phantom, 5).is_empty(),
            "{phantom} came from a comment or string"
        );
    }
    assert_eq!(index.graph().find_symbols("real", 5).len(), 1);
    assert_eq!(index.graph().find_symbols("TEXT", 5).len(), 1);
    std::fs::remove_dir_all(&dir).ok();
}

#[test]
fn queries_are_bounded_and_reusable_lookup_is_useful() {
    let dir = temp_project("queries");
    write(
        &dir,
        "src/text.rs",
        b"pub fn normalize_whitespace(input: &str) -> String { input.split_whitespace().collect::<Vec<_>>().join(\" \") }\npub fn normalize_case(input: &str) -> String { input.to_lowercase() }\npub fn unrelated() {}\n",
    );
    let (index, _) = index(&dir);
    assert_eq!(index.graph().search_symbols("normalize", 1).len(), 1);
    assert_eq!(index.graph().search_symbols("normalize", 10).len(), 2);
    let reusable = index.reusable_implementations("normalize", 10);
    assert_eq!(reusable.len(), 2);
    assert!(reusable
        .iter()
        .all(|node| node.name.starts_with("normalize")));
    let inspect = index.graph().node(&reusable[0].id).unwrap();
    assert_eq!(inspect.file, "src/text.rs");
    std::fs::remove_dir_all(&dir).ok();
}

// ---- Atlas query layer: one cross-file project, every classification ----

/// A small multi-file project with a real caller, a real test, an ambiguous
/// name and a structurally similar second implementation.
fn query_project(tag: &str) -> PathBuf {
    let dir = temp_project(tag);
    write(
        &dir,
        "src/lib.rs",
        b"pub mod app;\npub mod math;\npub mod twin;\n",
    );
    write(
        &dir,
        "src/math.rs",
        b"pub fn add(a: i32, b: i32) -> i32 {\n    let mut total = a;\n    let doubled = b * 2;\n    total += doubled;\n    if total > 100 {\n        total = 100;\n    }\n    total\n}\n\n#[test]\nfn adds() {\n    let value = add(1, 2);\n    assert_eq!(value, 3);\n}\n",
    );
    write(
        &dir,
        "src/app.rs",
        b"use crate::math::add;\n\npub fn total() -> i32 { add(1, 2) }\n",
    );
    write(
        &dir,
        "src/twin.rs",
        b"pub fn sum_pair(x: i32, y: i32) -> i32 {\n    let mut acc = x;\n    let scaled = y * 2;\n    acc += scaled;\n    if acc > 100 {\n        acc = 100;\n    }\n    acc\n}\npub fn shared() {}\n",
    );
    write(&dir, "src/other.rs", b"pub fn shared() {}\n");
    dir
}

fn query_of(index: &SourceIndex, question: AtlasQuery) -> recall::source_graph::AtlasResult {
    query::run(index, &question, &AtlasQueryLimits::defaults())
}

#[test]
fn inspect_resolves_one_symbol_and_cites_real_callers_tests_and_files() {
    let dir = query_project("query-inspect");
    let (index, _) = index(&dir);
    let result = query_of(
        &index,
        AtlasQuery::Inspect {
            target: String::from("add"),
            limit: 10,
        },
    );
    assert_eq!(result.resolution, Resolution::Resolved);
    assert_eq!(result.symbols.len(), 1);
    assert_eq!(result.symbols[0].file, "src/math.rs");
    assert!(
        result
            .callers
            .iter()
            .any(|caller| caller.other == "crate::app::total" && caller.file == "src/app.rs"),
        "callers={:?}",
        result.callers
    );
    assert!(
        !result.tests.is_empty(),
        "the test that calls add is linked: {:?}",
        result.tests
    );
    assert!(result.impact_files.contains(&String::from("src/app.rs")));
    assert!(result.impact_files.contains(&String::from("src/math.rs")));
    // Every cited location is inside the workspace and has a real span.
    for relation in result.callers.iter().chain(&result.tests) {
        assert!(dir.join(&relation.file).is_file(), "{}", relation.file);
        assert!(relation.span.start_line >= 1);
        assert!(relation.span.end_line >= relation.span.start_line);
    }
    // The model text states the classification and cites paths.
    let text = result.model_text();
    assert!(text.contains("classification resolved"), "{text}");
    assert!(text.contains("src/math.rs"), "{text}");
    std::fs::remove_dir_all(&dir).ok();
}

#[test]
fn a_duplicated_name_is_ambiguous_and_never_guessed() {
    let dir = query_project("query-ambiguous");
    let (index, _) = index(&dir);
    let result = query_of(
        &index,
        AtlasQuery::Inspect {
            target: String::from("shared"),
            limit: 10,
        },
    );
    assert_eq!(result.resolution, Resolution::Ambiguous);
    assert_eq!(result.symbols.len(), 2, "both definitions are listed");
    assert!(
        result.callers.is_empty(),
        "nothing is attributed to neither one"
    );
    let files: Vec<&str> = result
        .symbols
        .iter()
        .map(|symbol| symbol.file.as_str())
        .collect();
    assert!(files.contains(&"src/twin.rs") && files.contains(&"src/other.rs"));
    assert!(result
        .notes
        .iter()
        .any(|note| note.contains("none was chosen")));
    // A qualified path is exact and picks one.
    let exact = query_of(
        &index,
        AtlasQuery::Inspect {
            target: String::from("crate::other::shared"),
            limit: 10,
        },
    );
    assert_eq!(exact.resolution, Resolution::Exact);
    assert_eq!(exact.symbols.len(), 1);
    std::fs::remove_dir_all(&dir).ok();
}

#[test]
fn unknown_and_partial_names_report_none_and_heuristic() {
    let dir = query_project("query-classify");
    let (index, _) = index(&dir);
    let none = query_of(
        &index,
        AtlasQuery::Callers {
            target: String::from("no_such_symbol_anywhere"),
            limit: 5,
        },
    );
    assert_eq!(none.resolution, Resolution::None);
    assert!(none.symbols.is_empty());
    let heuristic = query_of(
        &index,
        AtlasQuery::Symbols {
            text: String::from("sum_pai"),
            limit: 5,
        },
    );
    assert_eq!(heuristic.resolution, Resolution::Heuristic);
    assert_eq!(heuristic.symbols.len(), 1);
    assert_eq!(heuristic.symbols[0].qualified_path, "crate::twin::sum_pair");
    std::fs::remove_dir_all(&dir).ok();
}

#[test]
fn duplicate_and_reuse_queries_are_evidence_not_decisions() {
    let dir = query_project("query-duplicates");
    let (index, _) = index(&dir);
    let duplicates = query_of(
        &index,
        AtlasQuery::Duplicates {
            hint: Some(String::from("add")),
            limit: 10,
        },
    );
    assert_eq!(duplicates.resolution, Resolution::Heuristic);
    assert!(
        duplicates
            .duplicates
            .iter()
            .any(|pair| pair.left.contains("add") || pair.right.contains("add")),
        "{:?}",
        duplicates.duplicates
    );
    for pair in &duplicates.duplicates {
        assert!(pair.left_file.ends_with(".rs"), "{}", pair.left_file);
        assert!(pair.right_file.ends_with(".rs"), "{}", pair.right_file);
    }
    let reuse = query_of(
        &index,
        AtlasQuery::Reuse {
            hint: String::from("add"),
            limit: 10,
        },
    );
    assert!(reuse
        .symbols
        .iter()
        .any(|symbol| symbol.qualified_path == "crate::math::add"));
    assert!(!reuse.symbols.iter().any(|symbol| symbol.is_test));
    assert!(reuse
        .notes
        .iter()
        .any(|note| note.contains("read the cited")));
    std::fs::remove_dir_all(&dir).ok();
}

#[test]
fn a_session_keeps_its_index_current_after_edits_and_never_crosses_workspaces() {
    let dir = query_project("query-session");
    let scope = scope(&dir);
    let mut session = AtlasSession::new(scope.workspace_id());
    let first = session
        .sync(&scope, &SourceIndexLimits::defaults(), &Cancellation::new())
        .unwrap();
    assert!(first.files_indexed > 0);
    let second = session
        .sync(&scope, &SourceIndexLimits::defaults(), &Cancellation::new())
        .unwrap();
    assert_eq!(second.files_indexed, 0, "nothing changed: nothing reparsed");
    assert!(second.files_unchanged > 0);

    // A new function appears; a targeted refresh sees exactly it.
    write(
        &dir,
        "src/math.rs",
        b"pub fn add(a: i32, b: i32) -> i32 { a + b }\npub fn square(x: i32) -> i32 { x * x }\n",
    );
    let refreshed = session
        .refresh_paths(
            &scope,
            &[String::from("src/math.rs")],
            &SourceIndexLimits::defaults(),
            &Cancellation::new(),
        )
        .unwrap();
    assert_eq!(refreshed.files_indexed, 1);
    let (result, _) = session
        .query(
            &scope,
            &AtlasQuery::Symbols {
                text: String::from("square"),
                limit: 5,
            },
            &SourceIndexLimits::defaults(),
            &AtlasQueryLimits::defaults(),
            &Cancellation::new(),
        )
        .unwrap();
    assert_eq!(result.symbols.len(), 1);

    // A deleted file disappears from the graph on the next sync.
    std::fs::remove_file(dir.join("src/other.rs")).unwrap();
    session
        .sync(&scope, &SourceIndexLimits::defaults(), &Cancellation::new())
        .unwrap();
    assert!(session.index().file("src/other.rs").is_none());

    // A scope from another workspace is refused, never mixed in.
    let other_dir = query_project("query-session-other");
    let other_scope = self::scope(&other_dir);
    let error = session
        .sync(
            &other_scope,
            &SourceIndexLimits::defaults(),
            &Cancellation::new(),
        )
        .unwrap_err();
    assert!(error.to_string().contains("belongs to workspace"));
    std::fs::remove_dir_all(&dir).ok();
    std::fs::remove_dir_all(&other_dir).ok();
}

#[test]
fn a_session_follows_rename_restore_cancellation_and_stale_references() {
    let dir = query_project("query-session-lifecycle");
    let scope = scope(&dir);
    let mut session = AtlasSession::new(scope.workspace_id());
    session
        .sync(&scope, &SourceIndexLimits::defaults(), &Cancellation::new())
        .unwrap();

    // A file renamed on disk: the old path disappears, the new one is indexed.
    std::fs::rename(dir.join("src/other.rs"), dir.join("src/moved.rs")).unwrap();
    let report = session
        .sync(&scope, &SourceIndexLimits::defaults(), &Cancellation::new())
        .unwrap();
    assert!(report
        .renames
        .iter()
        .any(|rename| rename.to == "src/moved.rs"));
    assert!(session.index().file("src/other.rs").is_none());
    assert!(session.index().file("src/moved.rs").is_some());

    // Restored: the graph agrees with a fresh scan of the same tree.
    std::fs::rename(dir.join("src/moved.rs"), dir.join("src/other.rs")).unwrap();
    session
        .sync(&scope, &SourceIndexLimits::defaults(), &Cancellation::new())
        .unwrap();
    let (fresh, _) = index(&dir);
    let files = |source: &SourceIndex| -> Vec<(String, String)> {
        source
            .files()
            .map(|record| (record.path.clone(), record.digest.clone()))
            .collect()
    };
    assert_eq!(files(session.index()), files(&fresh));

    // A cancelled operation stops honestly and the next one recovers.
    let cancelled = Cancellation::new();
    cancelled.cancel();
    let report = session
        .sync(&scope, &SourceIndexLimits::defaults(), &cancelled)
        .unwrap();
    assert_eq!(report.stop, Some(IndexStop::Cancelled));
    session
        .sync(&scope, &SourceIndexLimits::defaults(), &Cancellation::new())
        .unwrap();

    // A symbol removed outside Recall is gone from the next answer: the
    // query syncs before it reads, so a stale reference is never reported.
    write(&dir, "src/twin.rs", b"pub fn shared() {}\n");
    let (result, _) = session
        .query(
            &scope,
            &AtlasQuery::Symbols {
                text: String::from("sum_pair"),
                limit: 5,
            },
            &SourceIndexLimits::defaults(),
            &AtlasQueryLimits::defaults(),
            &Cancellation::new(),
        )
        .unwrap();
    assert!(result.symbols.is_empty(), "{:?}", result.symbols);
    std::fs::remove_dir_all(&dir).ok();
}
