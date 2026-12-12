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
    assert!(stdout.starts_with("recall "));
}

#[test]
fn unknown_command_fails_with_usage() {
    let output = run(&["frobnicate"]);
    assert_eq!(output.status.code(), Some(2));
    let stderr = String::from_utf8(output.stderr).expect("utf-8 output");
    assert!(stderr.contains("usage: recall"));
}
