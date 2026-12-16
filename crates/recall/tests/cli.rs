//! End-to-end check of the `recall` binary.
//!
//! Uses the Cargo-provided `CARGO_BIN_EXE_recall` path so the test runs the
//! real executable without a shell.

use std::process::Command;

fn run(args: &[&str]) -> std::process::Output {
    Command::new(env!("CARGO_BIN_EXE_recall"))
        .args(args)
        .output()
        .expect("recall binary runs")
}

#[test]
fn demo_prints_the_offline_report() {
    let output = run(&["demo"]);
    assert!(output.status.success());
    let stdout = String::from_utf8(output.stdout).expect("utf-8 output");
    assert!(stdout.contains("Recall demo: offline fixtures"));
    assert!(stdout.contains("accepted 3/5"));
    assert!(stdout.contains("separates"));
    assert!(output.stderr.is_empty());
}

#[test]
fn default_command_is_demo() {
    let output = run(&[]);
    assert!(output.status.success());
    let stdout = String::from_utf8(output.stdout).expect("utf-8 output");
    assert!(stdout.contains("accepted 3/5"));
}

#[test]
fn version_is_reported() {
    let output = run(&["--version"]);
    assert!(output.status.success());
    let stdout = String::from_utf8(output.stdout).expect("utf-8 output");
    // The workspace version is the single source of truth; the binary must
    // report exactly it, and the command name stays `recall`.
    assert_eq!(
        stdout.trim(),
        format!("recall {}", env!("CARGO_PKG_VERSION"))
    );
}

#[test]
fn unknown_command_fails_with_usage() {
    let output = run(&["frobnicate"]);
    assert_eq!(output.status.code(), Some(2));
    let stderr = String::from_utf8(output.stderr).expect("utf-8 output");
    assert!(stderr.contains("usage: recall"));
}

fn run_in(dir: &std::path::Path, args: &[&str]) -> std::process::Output {
    Command::new(env!("CARGO_BIN_EXE_recall"))
        .args(args)
        .current_dir(dir)
        .output()
        .expect("recall binary runs")
}

fn temp_dir(label: &str) -> std::path::PathBuf {
    let nanos = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|duration| duration.as_nanos())
        .unwrap_or(0);
    let dir =
        std::env::temp_dir().join(format!("recall-cli-{label}-{}-{nanos}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    dir
}

#[test]
fn help_works_globally_and_per_command() {
    for flag in ["--help", "-h"] {
        let output = run(&[flag]);
        assert!(output.status.success(), "{flag}: {output:?}");
        let stdout = String::from_utf8(output.stdout).expect("utf-8");
        assert!(stdout.contains("usage: recall"), "{flag}: {stdout}");
    }
    for command in [
        "chat",
        "tui",
        "demo",
        "decide",
        "run",
        "replay",
        "compare",
        "journal",
        "project",
        "atlas",
        "longcontext",
        "support",
    ] {
        for flag in ["--help", "-h"] {
            let output = run(&[command, flag]);
            assert!(output.status.success(), "{command} {flag}: {output:?}");
            let stdout = String::from_utf8(output.stdout).expect("utf-8");
            assert!(
                stdout.contains("usage: recall"),
                "{command} {flag}: {stdout}"
            );
        }
    }
    let output = run(&["help", "run"]);
    assert!(output.status.success());
    let stdout = String::from_utf8(output.stdout).expect("utf-8");
    assert!(stdout.contains("--dry-run"));
    let output = run(&["help", "frobnicate"]);
    assert_eq!(output.status.code(), Some(2));
}

#[test]
fn no_argument_commands_reject_extras() {
    for args in [
        vec!["demo", "extra"],
        vec!["support", "extra"],
        vec!["journal", "extra"],
        vec!["compare", "--live"],
        vec!["compare", "extra"],
        vec!["replay", "one", "two"],
        vec!["--version", "extra"],
        vec!["project", "list", "a", "b"],
        vec!["atlas", "stats", "extra"],
        vec!["chat", "--frobnicate"],
    ] {
        let output = run(&args);
        assert_eq!(output.status.code(), Some(2), "{args:?} was accepted");
    }
}

#[test]
fn dry_run_previews_without_executing_or_writing() {
    let dir = temp_dir("dry-run");
    let output = run_in(&dir, &["run", "--case", "A", "--dry-run"]);
    assert!(output.status.success(), "{output:?}");
    let stdout = String::from_utf8(output.stdout).expect("utf-8");
    assert!(stdout.contains("run preview"));
    assert!(stdout.contains("no transport call"));
    assert!(stdout.contains("request_body_bytes:"));
    assert!(
        !dir.join("runs").exists(),
        "a dry run must not create a run record"
    );
    // A dry run never contacts a provider, so asking for both is refused.
    let output = run_in(&dir, &["run", "--case", "A", "--dry-run", "--live"]);
    assert_eq!(output.status.code(), Some(2));
    // The decision command keeps its manifest-only dry run.
    let output = run_in(&dir, &["decide", "--case", "A", "--dry-run"]);
    assert!(output.status.success());
    let stdout = String::from_utf8(output.stdout).expect("utf-8");
    assert!(stdout.contains("no network access"));
    assert!(!dir.join("runs").exists());
    std::fs::remove_dir_all(&dir).ok();
}

#[test]
fn replay_never_reads_outside_the_runs_directory() {
    let dir = temp_dir("replay");
    std::fs::create_dir_all(dir.join("runs")).unwrap();
    std::fs::write(dir.join("outside.json"), "sentinel-outside-record").unwrap();
    for run_id in [
        "../outside",
        r"..\outside",
        "..",
        ".",
        "",
        "runs/../../outside",
        "C:\\Windows\\win.ini",
    ] {
        let output = run_in(&dir, &["replay", run_id]);
        assert_eq!(
            output.status.code(),
            Some(2),
            "{run_id:?} was not rejected as a usage error"
        );
        let stdout = String::from_utf8(output.stdout).expect("utf-8");
        assert!(
            !stdout.contains("sentinel-outside-record"),
            "{run_id:?} escaped runs/"
        );
    }
    std::fs::remove_dir_all(&dir).ok();
}

#[test]
fn a_saved_run_replays_and_bad_records_are_runtime_failures() {
    let dir = temp_dir("replay-roundtrip");
    let output = run_in(&dir, &["run", "--case", "B"]);
    assert!(output.status.success(), "{output:?}");
    let stdout = String::from_utf8(output.stdout).expect("utf-8");
    let id = stdout
        .lines()
        .find_map(|line| line.strip_prefix("run "))
        .and_then(|rest| rest.split(' ').next())
        .expect("the run id is printed")
        .to_string();
    let output = run_in(&dir, &["replay", &id]);
    assert!(output.status.success(), "{output:?}");
    let stdout = String::from_utf8(output.stdout).expect("utf-8");
    assert!(stdout.contains("\"status\": \"verified\""));

    // A well-formed but unknown id, and a malformed record, are runtime
    // failures (exit 1), not usage errors.
    let output = run_in(&dir, &["replay", "no-such-run"]);
    assert_eq!(output.status.code(), Some(1));
    std::fs::write(dir.join("runs").join("bad.json"), "{not json").unwrap();
    let output = run_in(&dir, &["replay", "bad"]);
    assert_eq!(output.status.code(), Some(1));
    std::fs::remove_dir_all(&dir).ok();
}

fn temp_project() -> std::path::PathBuf {
    let nanos = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|duration| duration.as_nanos())
        .unwrap_or(0);
    let dir =
        std::env::temp_dir().join(format!("recall-cli-project-{}-{nanos}", std::process::id()));
    std::fs::create_dir_all(dir.join("src")).unwrap();
    std::fs::write(dir.join("src/main.rs"), b"fn main() { let needle = 1; }\n").unwrap();
    std::fs::write(dir.join(".env"), b"SECRET=needle\n").unwrap();
    dir
}

#[test]
fn project_list_read_and_search_are_offline_and_scoped() {
    let dir = temp_project();
    let root = dir.to_str().unwrap();

    let output = run(&["project", "list", "--root", root]);
    assert!(output.status.success(), "{output:?}");
    let stdout = String::from_utf8(output.stdout).expect("utf-8");
    assert!(stdout.contains("workspace "));
    assert!(stdout.contains("src/main.rs"));
    assert!(!stdout.contains(".env"), "sensitive files are excluded");

    let output = run(&["project", "read", "src/main.rs", "--root", root]);
    assert!(output.status.success());
    let stdout = String::from_utf8(output.stdout).expect("utf-8");
    assert!(stdout.contains("1 | fn main()"));
    assert!(stdout.contains("whole file"));

    let output = run(&["project", "search", "needle", "--root", root]);
    assert!(output.status.success());
    let stdout = String::from_utf8(output.stdout).expect("utf-8");
    assert!(stdout.contains("src/main.rs:1:"));
    assert!(!stdout.contains(".env"));

    // A range and a regex filter both work.
    let output = run(&["project", "read", "src/main.rs", "1", "1", "--root", root]);
    assert!(output.status.success());
    let output = run(&["project", "search", "n+e+dle", "--regex", "--root", root]);
    assert!(output.status.success());

    std::fs::remove_dir_all(&dir).ok();
}

#[test]
fn project_paths_that_escape_or_are_excluded_fail_cleanly() {
    let dir = temp_project();
    let root = dir.to_str().unwrap();
    for path in ["../outside.txt", ".env", "missing.txt"] {
        let output = run(&["project", "read", path, "--root", root]);
        assert!(!output.status.success(), "{path} must not succeed");
        let stdout = String::from_utf8(output.stdout).expect("utf-8");
        let stderr = String::from_utf8(output.stderr).expect("utf-8");
        assert!(
            !stdout.is_empty() || !stderr.is_empty(),
            "{path} reported nothing"
        );
        assert!(!stdout.contains("whole file"), "{path} returned content");
    }
    std::fs::remove_dir_all(&dir).ok();
}

#[test]
fn project_refuses_an_overly_broad_root() {
    let home = std::env::var_os("USERPROFILE")
        .or_else(|| std::env::var_os("HOME"))
        .map(std::path::PathBuf::from)
        .expect("a home directory in the test environment");
    let output = run(&["project", "list", "--root", home.to_str().unwrap()]);
    assert!(!output.status.success());
    let stderr = String::from_utf8(output.stderr).expect("utf-8");
    assert!(stderr.contains("refusing"), "{stderr}");
}
