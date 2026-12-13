//! Atlas integration tests on real temporary project trees.
//!
//! Every test builds an actual directory, authorizes it explicitly and drives
//! the public engine contract (`SourceIndex`, `SourceGraph`, `SourceIndexLimits`)
//! - no mocked filesystem, no model.

use recall::project::{ProjectAccess, ProjectWorkspace};
use recall::sha256::sha256_hex;
use recall::source_graph::{
    Confidence, DuplicateKind, EdgeKind, IndexStop, ParseStatus, SourceIndex, SourceIndexLimits,
    Staleness, SymbolKind,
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

    // Change the callee: the caller is untouched, the stale call edge goes.
    write(&dir, "src/target.rs", b"pub fn renamed() {}\n");
    let report = reindex(&mut index, &scope);
    assert_eq!(report.files_indexed, 1, "{report:?}");
    assert_eq!(report.files_unchanged, 2);
    assert!(report.stale_edges_removed >= 1, "{report:?}");
    assert!(!edges_of(&index, EdgeKind::Calls)
        .iter()
        .any(|edge| edge.to.contains("work")));
    assert!(index.graph().find_symbols("work", 5).is_empty());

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
