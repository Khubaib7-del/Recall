//! Real Rust toolchain through the process runtime.
//!
//! These tests compile and run tiny, trusted fixtures authored here - never
//! project code - inside a disposable directory with the sanitized child
//! environment (ADR 0018). They prove the integration that a future verify
//! step depends on: valid code compiles, invalid code fails with diagnostics,
//! a passing test runs, and a failing assertion is reported as a failure.
//!
//! A machine without `rustc` on the controlled `PATH` skips every test with an
//! explicit message; a missing toolchain is never reported as a verification
//! success.

use recall::process_runtime::{
    run_process, DisposableDir, ProcessError, ProcessOutcome, ProcessSpec,
};
use recall::tools::Cancellation;

fn exe_name() -> String {
    format!("fixture{}", std::env::consts::EXE_SUFFIX)
}

/// Whether `rustc` can be started through the runtime's restricted
/// environment at all. Checked once per test in a disposable directory.
fn toolchain_available(dir: &DisposableDir) -> bool {
    match run_process(
        &ProcessSpec::new("rustc").arg("--version"),
        dir,
        &Cancellation::new(),
    ) {
        Ok(outcome) => outcome.status.is_success(),
        Err(error) => {
            eprintln!("rustc is unavailable through the process runtime ({error}); skipping");
            false
        }
    }
}

/// Compile `source` from the working directory; `test_harness` adds `--test`.
fn compile(
    dir: &DisposableDir,
    source: &str,
    test_harness: bool,
) -> Result<ProcessOutcome, ProcessError> {
    dir.write("fixture.rs", source).unwrap();
    let mut spec = ProcessSpec::new("rustc")
        .args(["fixture.rs", "--edition", "2021", "-o", &exe_name()])
        .env("RUST_BACKTRACE", "0");
    if test_harness {
        spec = spec.arg("--test");
    }
    run_process(&spec, dir, &Cancellation::new())
}

/// Run the produced binary through the same runtime.
fn run_fixture(dir: &DisposableDir) -> Result<ProcessOutcome, ProcessError> {
    run_process(
        &ProcessSpec::new(dir.work().join(exe_name())),
        dir,
        &Cancellation::new(),
    )
}

const VALID: &str = r#"
fn main() {
    println!("hello from the fixture");
}
"#;

const INVALID: &str = r#"
fn main() {
    let number: u32 = "not a number";
}
"#;

const PASSING_TEST: &str = r#"
#[test]
fn addition_works() {
    assert_eq!(2 + 2, 4);
}
"#;

const FAILING_TEST: &str = r#"
#[test]
fn addition_is_wrong() {
    assert_eq!(2 + 2, 5);
}
"#;

#[test]
fn valid_rust_compiles_and_runs_through_the_runtime() {
    let dir = DisposableDir::new().unwrap();
    if !toolchain_available(&dir) {
        return;
    }
    let compiled = compile(&dir, VALID, false).expect("the compiler ran");
    assert!(
        compiled.is_success(),
        "compilation failed: {}",
        compiled.stderr.text()
    );
    let ran = run_fixture(&dir).expect("the binary ran");
    assert!(ran.is_success(), "{}", ran.stderr.text());
    assert!(ran.stdout.text().contains("hello from the fixture"));
}

#[test]
fn invalid_rust_fails_with_compiler_diagnostics() {
    let dir = DisposableDir::new().unwrap();
    if !toolchain_available(&dir) {
        return;
    }
    let compiled = compile(&dir, INVALID, false).expect("the compiler ran");
    assert!(!compiled.is_success());
    assert!(
        compiled.stderr.text().contains("error"),
        "expected diagnostics, got: {}",
        compiled.stderr.text()
    );
    assert!(
        !dir.work().join(exe_name()).exists(),
        "a failed compilation produces no binary"
    );
}

#[test]
fn a_passing_unit_test_runs_and_reports_success() {
    let dir = DisposableDir::new().unwrap();
    if !toolchain_available(&dir) {
        return;
    }
    let compiled = compile(&dir, PASSING_TEST, true).expect("the compiler ran");
    assert!(
        compiled.is_success(),
        "test compilation failed: {}",
        compiled.stderr.text()
    );
    let ran = run_fixture(&dir).expect("the test binary ran");
    assert!(ran.is_success(), "{}", ran.stdout.text());
    assert!(
        ran.stdout.text().contains("test result: ok"),
        "{}",
        ran.stdout.text()
    );
}

#[test]
fn a_failing_assertion_is_reported_as_a_failure() {
    let dir = DisposableDir::new().unwrap();
    if !toolchain_available(&dir) {
        return;
    }
    let compiled = compile(&dir, FAILING_TEST, true).expect("the compiler ran");
    assert!(
        compiled.is_success(),
        "the incorrect test still compiles: {}",
        compiled.stderr.text()
    );
    let ran = run_fixture(&dir).expect("the test binary ran");
    assert!(!ran.is_success(), "a failing assertion must not pass");
    assert!(
        ran.stdout.text().contains("FAILED") || ran.stderr.text().contains("FAILED"),
        "stdout: {} stderr: {}",
        ran.stdout.text(),
        ran.stderr.text()
    );
}

#[test]
fn a_missing_program_is_an_explicit_spawn_error() {
    // Not a toolchain test: a program that cannot exist must be reported as
    // unavailable, never as a successful verification.
    let dir = DisposableDir::new().unwrap();
    let result = run_process(
        &ProcessSpec::new("recall-definitely-not-a-real-program"),
        &dir,
        &Cancellation::new(),
    );
    assert!(matches!(result, Err(ProcessError::Spawn { .. })));
}
