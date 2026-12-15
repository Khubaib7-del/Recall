//! Cross-tool integration tests on real temporary project trees.
//!
//! Every test builds an actual directory, authorizes it explicitly and drives
//! the public engine contract - no mocked filesystem results.

use recall::project::{ProjectAccess, ProjectWorkspace};
use recall::sha256::sha256_hex;
use recall::tools::{
    AuthorizedScope, Cancellation, ListArgs, ReadArgs, SearchArgs, ToolFailure, ToolKind,
    ToolLimits, ToolOutcome, ToolRequest, ToolStatus,
};
use std::path::{Path, PathBuf};

fn temp_project(tag: &str) -> PathBuf {
    let nanos = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|duration| duration.as_nanos())
        .unwrap_or(0);
    let dir = std::env::temp_dir().join(format!("recall-it-{tag}-{}-{nanos}", std::process::id()));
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

fn list(scope: &AuthorizedScope, path: Option<&str>) -> ToolOutcome {
    ToolRequest::list(
        "op-list",
        ListArgs {
            path: path.map(str::to_string),
            depth: None,
        },
        ToolLimits::listing(),
    )
    .execute(scope, &Cancellation::new())
}

fn read(scope: &AuthorizedScope, path: &str) -> ToolOutcome {
    ToolRequest::read(
        "op-read",
        ReadArgs {
            path: path.to_string(),
            start_line: None,
            end_line: None,
        },
        ToolLimits::reading(),
    )
    .execute(scope, &Cancellation::new())
}

fn search(scope: &AuthorizedScope, query: &str) -> ToolOutcome {
    ToolRequest::search(
        "op-search",
        SearchArgs {
            query: query.to_string(),
            regex: false,
            case_insensitive: false,
            path: None,
            globs: Vec::new(),
            context_lines: 1,
        },
        ToolLimits::search(),
    )
    .execute(scope, &Cancellation::new())
}

/// Every path with its size and content digest, plus directory entries.
fn fingerprint(root: &Path) -> Vec<(String, u64, String)> {
    fn walk(root: &Path, dir: &Path, out: &mut Vec<(String, u64, String)>) {
        let mut entries: Vec<_> = std::fs::read_dir(dir)
            .unwrap()
            .map(|entry| entry.unwrap().path())
            .collect();
        entries.sort();
        for path in entries {
            let relative = path
                .strip_prefix(root)
                .unwrap()
                .to_string_lossy()
                .replace('\\', "/");
            let metadata = std::fs::symlink_metadata(&path).unwrap();
            if metadata.is_dir() {
                out.push((format!("{relative}/"), 0, String::from("dir")));
                walk(root, &path, out);
            } else if metadata.is_file() {
                let bytes = std::fs::read(&path).unwrap();
                out.push((relative, metadata.len(), sha256_hex(&bytes)));
            } else {
                out.push((relative, 0, String::from("other")));
            }
        }
    }
    let mut out = Vec::new();
    walk(root, root, &mut out);
    out
}

#[test]
fn tools_never_modify_the_workspace() {
    let dir = temp_project("no-write");
    write(
        &dir,
        "src/main.rs",
        b"fn main() { println!(\"needle\"); }\n",
    );
    write(&dir, "docs/guide.md", b"# guide\nneedle in docs\n");
    write(&dir, "binary.bin", &[0, 1, 2, 3]);
    let before = fingerprint(&dir);
    let scope = scope(&dir);
    assert!(list(&scope, None).status.is_success());
    assert!(read(&scope, "src/main.rs").status.is_success());
    assert!(search(&scope, "needle").status.is_success());
    assert_eq!(fingerprint(&dir), before, "read-only means unchanged");
    std::fs::remove_dir_all(&dir).ok();
}

#[test]
fn unicode_and_space_names_round_trip() {
    let dir = temp_project("unicode");
    write(
        &dir,
        "src/space name.rs",
        "const S: &str = \"héllo\";\n".as_bytes(),
    );
    write(&dir, "données/日本語.txt", "needle\n".as_bytes());
    let scope = scope(&dir);
    let listed = list(&scope, None).list.expect("listing");
    let paths: Vec<&str> = listed
        .entries
        .iter()
        .map(|entry| entry.path.as_str())
        .collect();
    assert!(paths.contains(&"src/space name.rs"), "{paths:?}");
    assert!(paths.contains(&"données/日本語.txt"), "{paths:?}");
    let read = read(&scope, "src/space name.rs").read.expect("read");
    assert!(read.lines[0].text.contains("héllo"));
    let found = search(&scope, "needle").search.expect("search");
    assert_eq!(found.matches.len(), 1);
    assert_eq!(found.matches[0].path, "données/日本語.txt");
    std::fs::remove_dir_all(&dir).ok();
}

#[cfg(windows)]
#[test]
fn windows_separators_are_accepted() {
    let dir = temp_project("separators");
    write(&dir, "src/main.rs", b"fn main() {}\n");
    let scope = scope(&dir);
    let outcome = read(&scope, r"src\main.rs");
    assert!(outcome.status.is_success(), "{:?}", outcome.failure);
    std::fs::remove_dir_all(&dir).ok();
}

#[test]
fn stale_source_is_detectable_after_a_later_change() {
    let dir = temp_project("stale");
    write(&dir, "src/app.rs", b"line one\nline two\n");
    let scope = scope(&dir);
    let first = read(&scope, "src/app.rs").read.expect("read");
    // Unchanged: the revision matches and the digest is stable.
    let again = read(&scope, "src/app.rs").read.expect("read");
    assert!(!first.revision.may_have_changed(&again.revision));
    assert_eq!(first.digest, again.digest);
    // Changed: length/time move and a re-read produces a new digest.
    std::fs::write(dir.join("src/app.rs"), b"line one\nline two\nline three\n").unwrap();
    let later = read(&scope, "src/app.rs").read.expect("read");
    assert!(first.revision.may_have_changed(&later.revision));
    assert_ne!(first.digest, later.digest);
    assert_eq!(later.total_lines, Some(3));
    std::fs::remove_dir_all(&dir).ok();
}

#[test]
fn repeated_runs_are_deterministic() {
    let dir = temp_project("deterministic");
    for index in 0..20 {
        write(
            &dir,
            &format!("d{}/file{index}.txt", index % 3),
            format!("content {index}\nneedle {index}\n").as_bytes(),
        );
    }
    let scope = scope(&dir);
    let first = list(&scope, None).list.expect("listing");
    let second = list(&scope, None).list.expect("listing");
    assert_eq!(first, second);
    let first = search(&scope, "needle").search.expect("search");
    let second = search(&scope, "needle").search.expect("search");
    assert_eq!(first, second);
    std::fs::remove_dir_all(&dir).ok();
}

#[test]
fn results_only_contain_workspace_relative_paths() {
    let dir = temp_project("relative");
    write(&dir, "src/main.rs", b"needle\n");
    let scope = scope(&dir);
    let outcome = search(&scope, "needle");
    let found = outcome.search.expect("search");
    for matched in &found.matches {
        assert!(!Path::new(&matched.path).is_absolute());
        assert!(!matched.path.contains(&*dir.to_string_lossy()));
    }
    std::fs::remove_dir_all(&dir).ok();
}

#[test]
fn excluded_content_is_unreachable_through_every_tool() {
    let dir = temp_project("exclusions");
    write(&dir, ".env", b"TOKEN=needle\n");
    write(&dir, "certs/key.pem", b"needle\n");
    write(&dir, "target/debug/app.rs", b"needle\n");
    write(&dir, "src/ok.rs", b"needle\n");
    let scope = scope(&dir);
    assert!(matches!(
        read(&scope, ".env"),
        ToolOutcome {
            failure: Some(ToolFailure::Excluded { .. }),
            ..
        }
    ));
    assert!(matches!(
        read(&scope, "certs/key.pem"),
        ToolOutcome {
            failure: Some(ToolFailure::Excluded { .. }),
            ..
        }
    ));
    let listed = list(&scope, None).list.expect("listing");
    let paths: Vec<&str> = listed
        .entries
        .iter()
        .map(|entry| entry.path.as_str())
        .collect();
    assert_eq!(paths, vec!["certs", "src", "src/ok.rs"]);
    let found = search(&scope, "needle").search.expect("search");
    assert_eq!(found.matches.len(), 1);
    assert_eq!(found.matches[0].path, "src/ok.rs");
    std::fs::remove_dir_all(&dir).ok();
}

#[test]
fn cancellation_is_cooperative_and_reported() {
    let dir = temp_project("cancel");
    for index in 0..100 {
        write(&dir, &format!("f{index}.txt"), b"needle\n");
    }
    let scope = scope(&dir);
    let cancel = Cancellation::new();
    cancel.cancel();
    let outcome = ToolRequest::search(
        "op-cancel",
        SearchArgs {
            query: String::from("needle"),
            regex: false,
            case_insensitive: false,
            path: None,
            globs: Vec::new(),
            context_lines: 0,
        },
        ToolLimits::search(),
    )
    .execute(&scope, &cancel);
    assert_eq!(outcome.status, ToolStatus::Cancelled);
    assert_eq!(outcome.failure, Some(ToolFailure::Cancelled));
    assert!(outcome.search.is_none());
    std::fs::remove_dir_all(&dir).ok();
}

#[cfg(unix)]
#[test]
fn permission_denied_is_a_typed_failure() {
    use std::os::unix::fs::PermissionsExt;
    let dir = temp_project("permission");
    write(&dir, "locked.txt", b"secret\n");
    let path = dir.join("locked.txt");
    std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o000)).unwrap();
    // Root ignores permission bits; only assert when the OS enforces them.
    let enforced = std::fs::File::open(&path).is_err();
    if enforced {
        let scope = scope(&dir);
        let outcome = read(&scope, "locked.txt");
        assert_eq!(outcome.status, ToolStatus::Failed);
        assert!(matches!(
            outcome.failure,
            Some(ToolFailure::PermissionDenied { .. })
        ));
    }
    std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o644)).unwrap();
    std::fs::remove_dir_all(&dir).ok();
}

#[cfg(windows)]
#[test]
fn junctions_cannot_expand_the_scope() {
    let dir = temp_project("junction");
    let outside = temp_project("junction-outside");
    write(&outside, "secret.txt", b"outside\n");
    let junction = dir.join("linked");
    let created = std::process::Command::new("cmd")
        .args(["/C", "mklink", "/J"])
        .arg(&junction)
        .arg(&outside)
        .output()
        .map(|output| output.status.success())
        .unwrap_or(false);
    if !created {
        std::fs::remove_dir_all(&dir).ok();
        std::fs::remove_dir_all(&outside).ok();
        return;
    }
    let scope = scope(&dir);
    // Reading through the junction must fail closed, not return outside text.
    let outcome = read(&scope, "linked/secret.txt");
    assert!(!outcome.status.is_success(), "junction escaped the scope");
    // Listing never follows it either.
    let listed = list(&scope, None).list.expect("listing");
    assert!(
        !listed
            .entries
            .iter()
            .any(|entry| entry.path.starts_with("linked/")),
        "junctions are not descended: {:?}",
        listed.entries
    );
    std::fs::remove_dir_all(&dir).ok();
    std::fs::remove_dir_all(&outside).ok();
}

#[cfg(unix)]
#[test]
fn symlink_loops_terminate_with_an_error_not_a_hang() {
    let dir = temp_project("loop");
    std::fs::create_dir_all(dir.join("inner")).unwrap();
    let first = std::os::unix::fs::symlink(dir.join("inner"), dir.join("inner/back"));
    if first.is_err() {
        std::fs::remove_dir_all(&dir).ok();
        return;
    }
    std::os::unix::fs::symlink(&dir, dir.join("inner/up")).unwrap();
    let scope = scope(&dir);
    // Listing completes (the walker never follows links).
    let listed = list(&scope, None).list.expect("listing");
    assert!(!listed.entries.is_empty());
    // Reading through the loop is an error, not a hang.
    let outcome = read(&scope, "inner/back/up/inner/back/up/inner");
    assert!(!outcome.status.is_success());
    std::fs::remove_dir_all(&dir).ok();
}

#[test]
fn cancellation_latency_is_bounded_on_a_large_tree() {
    use std::sync::atomic::{AtomicU64, Ordering};
    use std::sync::Arc;
    let dir = temp_project("latency");
    // ~20 MB across 320 files so the search is still running at cancel time.
    let body: String = (0..1024)
        .map(|index| format!("ordinary source line {index} with some text\n"))
        .collect();
    for index in 0..320 {
        write(&dir, &format!("src/mod{index}/file.rs"), body.as_bytes());
    }
    let scope = scope(&dir);
    let cancel = Cancellation::new();
    let elapsed_micros = Arc::new(AtomicU64::new(0));
    let started = std::time::Instant::now();
    let shared = Arc::clone(&elapsed_micros);
    let token = cancel.clone();
    let canceller = std::thread::spawn(move || {
        std::thread::sleep(std::time::Duration::from_millis(10));
        shared.store(started.elapsed().as_micros() as u64, Ordering::SeqCst);
        token.cancel();
    });
    let outcome = ToolRequest::search(
        "op-latency",
        SearchArgs {
            query: String::from("zzz-absent"),
            regex: false,
            case_insensitive: false,
            path: None,
            globs: Vec::new(),
            context_lines: 0,
        },
        ToolLimits::search(),
    )
    .execute(&scope, &cancel);
    let finished = started.elapsed().as_micros() as u64;
    canceller.join().unwrap();
    let cancelled_at = elapsed_micros.load(Ordering::SeqCst);
    let latency_ms = finished.saturating_sub(cancelled_at) as f64 / 1000.0;
    eprintln!(
        "cancellation latency: {latency_ms:.2} ms (search ran {} ms before cancel)",
        cancelled_at as f64 / 1000.0
    );
    assert_eq!(outcome.status, ToolStatus::Cancelled);
    assert!(latency_ms < 1000.0, "cancellation took {latency_ms:.2} ms");
    std::fs::remove_dir_all(&dir).ok();
}

#[test]
fn tool_kinds_match_their_contracts() {
    let dir = temp_project("kinds");
    write(&dir, "a.txt", b"x\n");
    let scope = scope(&dir);
    assert_eq!(list(&scope, None).tool, ToolKind::List);
    assert_eq!(read(&scope, "a.txt").tool, ToolKind::Read);
    assert_eq!(search(&scope, "x").tool, ToolKind::Search);
    // Every outcome carries the workspace identity, never a bare path.
    let outcome = list(&scope, None);
    assert_eq!(outcome.workspace_id, scope.workspace_id());
    std::fs::remove_dir_all(&dir).ok();
}

#[test]
fn a_bare_scope_refuses_atlas_instead_of_answering_from_another_index() {
    use recall::source_graph::AtlasQuery;
    use recall::tools::{AtlasArgs, Cancellation, ToolKind, ToolLimits, ToolRequest, ToolStatus};
    let dir = temp_project("atlas-refusal");
    write(&dir, "src/main.rs", b"fn main() {}\n");
    let scope = scope(&dir);
    let request = ToolRequest::atlas(
        "op-atlas-1",
        AtlasArgs {
            query: AtlasQuery::Stats,
        },
        ToolLimits::atlas(),
    );
    assert_eq!(request.kind(), ToolKind::Atlas);
    let outcome = request.execute(&scope, &Cancellation::new());
    assert_eq!(outcome.status, ToolStatus::Failed);
    assert!(
        matches!(&outcome.failure, Some(recall::tools::ToolFailure::Refused { reason }) if reason.contains("graph session")),
        "{:?}",
        outcome.failure
    );
    assert!(outcome.atlas.is_none());
    std::fs::remove_dir_all(&dir).ok();
}
