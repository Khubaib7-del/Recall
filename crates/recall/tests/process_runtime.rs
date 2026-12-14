//! Integration tests for the process runtime on real child processes.
//!
//! The "fixture program" is this very test executable re-invoked with a filter
//! that runs only [`fixture_child`], with a behavior selected by an
//! environment variable. That makes the fixtures portable Rust programs - no
//! shell, no platform-specific scripts - that can print, write to both
//! streams, read stdin, sleep, inspect their environment and exit with a code.

use recall::process_runtime::{
    isolation_capabilities, run_authorized, run_process, run_process_with_id, run_verification,
    ApprovalEvidence, ApprovalScope, DenialReason, DisposableDir, EnvironmentPolicy,
    ExecutionAuthority, ExecutionGate, ExecutionOperation, ExecutionRequest, ExitKind,
    FilesystemPolicy, IsolationPolicy, NetworkPolicy, ProcessError, ProcessLimits, ProcessSpec,
    ProcessStatus, VerificationProgram,
};
use recall::tools::Cancellation;
use std::path::PathBuf;
use std::time::{Duration, Instant};

const FIXTURE_ENV: &str = "RECALL_PROCESS_FIXTURE";

/// Selects the fixture behavior in the child process.
fn fixture_mode() -> Option<String> {
    std::env::var(FIXTURE_ENV).ok()
}

/// The child fixture. In a normal test run the environment is absent and this
/// is a no-op; when the runner re-invokes the binary it performs the selected
/// behavior and ends the process.
#[test]
fn fixture_child() {
    let Some(mode) = fixture_mode() else {
        return;
    };
    use std::io::{Read, Write};
    let stdout = std::io::stdout();
    let stderr = std::io::stderr();
    match mode.as_str() {
        "echo" => {
            let args: Vec<String> = std::env::args().skip(1).collect();
            let mut out = stdout.lock();
            writeln!(out, "args={args:?}").unwrap();
            writeln!(out, "cwd={}", std::env::current_dir().unwrap().display()).unwrap();
        }
        "env" => {
            let mut out = stdout.lock();
            for name in [
                "RECALL_FIXTURE_VISIBLE",
                "RECALL_FIXTURE_SECRET",
                "SUBQ_API_KEY",
            ] {
                match std::env::var(name) {
                    Ok(value) => writeln!(out, "{name}={value}").unwrap(),
                    Err(_) => writeln!(out, "{name}=<absent>").unwrap(),
                }
            }
        }
        "stdin" => {
            let mut input = Vec::new();
            std::io::stdin().read_to_end(&mut input).unwrap();
            let mut out = stdout.lock();
            writeln!(out, "stdin={}", String::from_utf8_lossy(&input)).unwrap();
        }
        "fail" => {
            let mut out = stdout.lock();
            writeln!(out, "about to fail").unwrap();
            let mut err = stderr.lock();
            writeln!(err, "failing with 7").unwrap();
            std::process::exit(7);
        }
        "large" => {
            // 256 KiB to each stream, interleaved, far above the cap below.
            let block = vec![b'x'; 4096];
            let mut out = stdout.lock();
            let mut err = stderr.lock();
            for index in 0..64 {
                out.write_all(&block).unwrap();
                err.write_all(&block).unwrap();
                if index % 8 == 0 {
                    out.flush().unwrap();
                    err.flush().unwrap();
                }
            }
            out.flush().unwrap();
            err.flush().unwrap();
        }
        "sleep" => {
            std::thread::sleep(Duration::from_secs(30));
        }
        // Spawn another copy of this fixture with an explicit mode, so a
        // grandchild never re-enters the parent's mode.
        "tree" => {
            spawn_grandchild("heartbeat");
            std::thread::sleep(Duration::from_secs(30));
        }
        "background" => {
            spawn_grandchild("heartbeat");
            // The child exits at once; the grandchild would outlive it.
        }
        "heartbeat" => {
            std::thread::sleep(Duration::from_secs(2));
            std::fs::write("grandchild-heartbeat.txt", b"the grandchild survived").unwrap();
        }
        "forker" => {
            let mut started = 0;
            for _ in 0..3 {
                let mut command = std::process::Command::new(std::env::current_exe().unwrap());
                command
                    .args(["fixture_child", "--exact", "--nocapture"])
                    .env(FIXTURE_ENV, "short");
                if command.spawn().is_ok() {
                    started += 1;
                }
            }
            writeln!(stdout.lock(), "started={started}").unwrap();
        }
        "short" => {
            std::thread::sleep(Duration::from_millis(200));
        }
        "hog-memory" => {
            // Touch every page so the limit applies to real use, not just
            // reserved address space.
            let mut block = vec![0u8; 512 * 1024 * 1024];
            for index in (0..block.len()).step_by(4096) {
                block[index] = 1;
            }
            writeln!(stdout.lock(), "allocated").unwrap();
            std::thread::sleep(Duration::from_secs(2));
        }
        "hog-cpu" => {
            let started = Instant::now();
            let mut spinner: u64 = 0;
            while started.elapsed() < Duration::from_secs(20) {
                spinner = spinner.wrapping_mul(6364136223846793005).wrapping_add(1);
            }
            writeln!(stdout.lock(), "spinner={spinner}").unwrap();
        }
        "write-file" => {
            std::fs::write("big.bin", vec![b'x'; 1024 * 1024]).unwrap();
        }
        "touch" => {
            std::fs::write("created-by-child.txt", b"child was here").unwrap();
        }
        "verify" => {
            // A controlled verification fixture: the staged file must hold
            // the expected bytes, or the program fails with a distinct code.
            let staged = std::fs::read_to_string("staged.txt").unwrap_or_default();
            if staged == "staged bytes" {
                writeln!(stdout.lock(), "verified staged.txt").unwrap();
            } else {
                writeln!(stderr.lock(), "staged.txt does not match").unwrap();
                std::process::exit(3);
            }
        }
        "write-outside" => {
            let target = std::env::var("RECALL_FIXTURE_TARGET").unwrap();
            match std::fs::write(&target, b"escaped") {
                Ok(()) => writeln!(stdout.lock(), "escaped").unwrap(),
                Err(error) => writeln!(stdout.lock(), "blocked: {error}").unwrap(),
            }
        }
        "connect" => {
            let target = std::env::var("RECALL_FIXTURE_TARGET").unwrap();
            match std::net::TcpStream::connect(&target) {
                Ok(_) => writeln!(stdout.lock(), "connected").unwrap(),
                Err(error) => writeln!(stdout.lock(), "blocked: {error}").unwrap(),
            }
        }
        other => panic!("unknown fixture mode {other}"),
    }
}

/// A spec that re-invokes this test binary as the fixture program.
fn fixture(mode: &str) -> ProcessSpec {
    let exe = std::env::current_exe().expect("test executable path");
    ProcessSpec::new(exe)
        .args(["fixture_child", "--exact", "--nocapture"])
        .env(FIXTURE_ENV, mode)
}

/// Start another copy of the fixture from inside the child process.
///
/// The handle is deliberately not waited on: the point of these fixtures is
/// that the containment backend, not the parent program, must terminate the
/// grandchild.
#[allow(clippy::zombie_processes)]
fn spawn_grandchild(mode: &str) {
    std::process::Command::new(std::env::current_exe().unwrap())
        .args(["fixture_child", "--exact", "--nocapture"])
        .env(FIXTURE_ENV, mode)
        .spawn()
        .unwrap();
}

#[test]
fn a_successful_program_reports_spawn_argv_cwd_and_measured_receipt() {
    let dir = DisposableDir::new().unwrap();
    let spec = fixture("echo").args(["one; two", "three && four"]);
    let outcome = run_process_with_id(&spec, &dir, &Cancellation::new(), "exec-test-1").unwrap();

    assert_eq!(outcome.status, ProcessStatus::Succeeded);
    assert_eq!(outcome.exit, ExitKind::Exited(0));
    assert!(outcome.is_success());
    let text = outcome.stdout.text();
    // Arguments arrive verbatim: nothing was split or shell-interpreted.
    assert!(text.contains("one; two"), "{text}");
    assert!(text.contains("three && four"), "{text}");
    // The child really ran inside the disposable working directory (the
    // canonical path may carry a verbatim prefix on Windows, so compare the
    // canonical forms).
    let reported = text
        .lines()
        .find_map(|line| line.strip_prefix("cwd="))
        .expect("the child reports its working directory");
    assert_eq!(
        std::fs::canonicalize(reported).unwrap(),
        std::fs::canonicalize(dir.work()).unwrap()
    );
    assert_eq!(outcome.receipt.operation_id, "exec-test-1");
    assert_eq!(outcome.receipt.argument_count, 5);
    assert!(outcome.receipt.duration_ms < 30_000);
    assert!(!outcome.receipt.truncated);
    assert!(!outcome.receipt.output_incomplete);
    assert!(outcome.receipt.cleanup.tree_contained);
    assert!(!outcome.receipt.cleanup.incomplete);
}

#[test]
fn the_environment_is_allowlisted_not_inherited() {
    // A secret planted in the parent must not reach the child, while an
    // explicitly passed variable must.
    std::env::set_var("RECALL_FIXTURE_SECRET", "parent-only-value");
    std::env::set_var("SUBQ_API_KEY", "should-never-reach-a-child");
    let dir = DisposableDir::new().unwrap();
    let spec = fixture("env").env("RECALL_FIXTURE_VISIBLE", "explicit-value");
    let outcome = run_process(&spec, &dir, &Cancellation::new()).unwrap();
    let text = outcome.stdout.text();
    assert!(
        text.contains("RECALL_FIXTURE_VISIBLE=explicit-value"),
        "{text}"
    );
    assert!(text.contains("RECALL_FIXTURE_SECRET=<absent>"), "{text}");
    assert!(text.contains("SUBQ_API_KEY=<absent>"), "{text}");
    std::env::remove_var("RECALL_FIXTURE_SECRET");
    std::env::remove_var("SUBQ_API_KEY");
}

#[test]
fn a_registered_verification_program_runs_over_a_staged_tree() {
    // The integration boundary with the edit workflow: a host-registered
    // program runs over a disposable copy of a staged file.
    let dir = DisposableDir::new().unwrap();
    dir.write("staged.txt", b"staged bytes").unwrap();
    let program = VerificationProgram::register("check-staged", fixture("verify")).unwrap();
    let outcome = run_verification(&program, &dir, &Cancellation::new()).unwrap();
    assert!(outcome.status.is_success(), "{:?}", outcome.receipt);
    assert!(outcome.stdout.text().contains("verified staged.txt"));

    // The same program over changed bytes fails with its own exit code: a
    // verification result is observed, never assumed.
    dir.write("staged.txt", b"tampered").unwrap();
    let outcome = run_verification(&program, &dir, &Cancellation::new()).unwrap();
    assert_eq!(outcome.status, ProcessStatus::Failed);
    assert_eq!(outcome.exit, ExitKind::Exited(3));
    assert!(outcome.stderr.text().contains("does not match"));
}

#[test]
fn stdin_is_fed_and_closed() {
    let dir = DisposableDir::new().unwrap();
    let spec = fixture("stdin").stdin("line one\nline two\n");
    let outcome = run_process(&spec, &dir, &Cancellation::new()).unwrap();
    assert!(outcome.status.is_success());
    assert!(outcome.stdout.text().contains("stdin=line one\nline two"));
}

#[test]
fn a_nonzero_exit_is_a_structured_failure_with_both_streams() {
    let dir = DisposableDir::new().unwrap();
    let outcome = run_process(&fixture("fail"), &dir, &Cancellation::new()).unwrap();
    assert_eq!(outcome.status, ProcessStatus::Failed);
    assert_eq!(outcome.exit, ExitKind::Exited(7));
    assert_eq!(outcome.receipt.exit_code, Some(7));
    assert!(!outcome.is_success());
    assert!(outcome.stdout.text().contains("about to fail"));
    assert!(outcome.stderr.text().contains("failing with 7"));
}

#[test]
fn large_output_on_both_streams_is_drained_concurrently_and_bounded() {
    let dir = DisposableDir::new().unwrap();
    let limits = ProcessLimits::defaults()
        .with_timeout(Duration::from_secs(60))
        .with_stream_bytes(64 * 1024);
    let started = Instant::now();
    let outcome = run_process(&fixture("large").limits(limits), &dir, &Cancellation::new())
        .expect("a child flooding both pipes must never deadlock the runner");
    let elapsed = started.elapsed();

    assert!(outcome.status.is_success());
    // Both streams were read to EOF (their totals exceed the cap), which can
    // only happen if they were drained concurrently.
    for stream in [&outcome.stdout, &outcome.stderr] {
        assert_eq!(stream.kept(), 64 * 1024);
        assert!(stream.total() >= 256 * 1024);
        assert!(stream.truncated());
    }
    assert!(outcome.receipt.truncated);
    assert!(
        !outcome.is_success(),
        "truncated output cannot claim success"
    );
    assert!(elapsed < Duration::from_secs(60));
}

#[test]
fn a_child_past_the_deadline_is_killed_and_reported() {
    let dir = DisposableDir::new().unwrap();
    let limits = ProcessLimits::defaults().with_timeout(Duration::from_millis(300));
    let started = Instant::now();
    let outcome =
        run_process(&fixture("sleep").limits(limits), &dir, &Cancellation::new()).unwrap();
    let elapsed = started.elapsed();
    assert_eq!(outcome.status, ProcessStatus::TimedOut);
    assert_eq!(outcome.exit, ExitKind::TimedOut);
    assert_eq!(outcome.receipt.exit_code, None);
    assert!(
        elapsed < Duration::from_secs(20),
        "killed promptly: {elapsed:?}"
    );
}

#[test]
fn cancellation_stops_a_running_child() {
    let dir = DisposableDir::new().unwrap();
    let cancel = Cancellation::new();
    let token = cancel.clone();
    let canceller = std::thread::spawn(move || {
        std::thread::sleep(Duration::from_millis(200));
        token.cancel();
    });
    let started = Instant::now();
    let outcome = run_process(&fixture("sleep"), &dir, &cancel).unwrap();
    canceller.join().unwrap();
    assert_eq!(outcome.status, ProcessStatus::Cancelled);
    assert_eq!(outcome.exit, ExitKind::Cancelled);
    assert!(started.elapsed() < Duration::from_secs(20));
    // Measured: cancellation is polled every 10 ms, so the run ends shortly
    // after the request, not at the 30 s sleep.
    assert!(
        outcome.receipt.duration_ms < 5_000,
        "cancelled after {} ms",
        outcome.receipt.duration_ms
    );
}

#[test]
fn an_already_cancelled_request_starts_nothing() {
    let dir = DisposableDir::new().unwrap();
    let cancel = Cancellation::new();
    cancel.cancel();
    assert_eq!(
        run_process(&fixture("echo"), &dir, &cancel),
        Err(ProcessError::Cancelled)
    );
}

#[test]
fn the_disposable_directory_is_cleaned_up_after_every_outcome() {
    // Success writes into the tree, then the tree must vanish on drop.
    let dir = DisposableDir::new().unwrap();
    let root = dir.root().to_path_buf();
    run_process(&fixture("touch"), &dir, &Cancellation::new()).unwrap();
    assert!(root.join("work").join("created-by-child.txt").is_file());
    drop(dir);
    assert!(!root.exists(), "disposable tree removed on drop");

    // A killed child leaves the same guarantee.
    let dir = DisposableDir::new().unwrap();
    let root = dir.root().to_path_buf();
    let limits = ProcessLimits::defaults().with_timeout(Duration::from_millis(200));
    run_process(&fixture("sleep").limits(limits), &dir, &Cancellation::new()).unwrap();
    drop(dir);
    assert!(!root.exists(), "disposable tree removed after a kill");
}

#[test]
fn a_missing_program_is_a_spawn_failure() {
    let dir = DisposableDir::new().unwrap();
    let missing = dir.work().join(if cfg!(windows) {
        "does-not-exist.exe"
    } else {
        "does-not-exist"
    });
    let error = run_process(&ProcessSpec::new(missing), &dir, &Cancellation::new()).unwrap_err();
    assert!(matches!(error, ProcessError::Spawn { .. }), "{error:?}");
}

#[test]
fn receipts_are_redacted_but_measured() {
    let dir = DisposableDir::new().unwrap();
    // No leading dashes: the fixture is this test binary, and the test
    // harness would parse a `--flag` as its own option.
    let spec = fixture("echo")
        .arg("token=super-secret")
        .env("RECALL_FIXTURE_VISIBLE", "env-secret");
    let outcome = run_process(&spec, &dir, &Cancellation::new()).unwrap();
    // The output (which the model or owner may see) does contain the argument.
    assert!(outcome.stdout.text().contains("super-secret"));
    // The receipt and its summary never do: no argv values, env values or
    // output text - only counts, status and digests.
    let summary = outcome.receipt.summary();
    for secret in ["super-secret", "env-secret"] {
        assert!(
            !summary.contains(secret),
            "receipt leaked {secret:?}: {summary}"
        );
    }
    assert!(summary.contains("status=succeeded"));
    assert!(summary.contains(&format!("stdout={}B", outcome.stdout.kept())));
    assert_eq!(outcome.receipt.stdout_digest, outcome.stdout.digest());
    assert!(!outcome.receipt.stdout_digest.is_empty());
}

#[test]
fn a_registered_verification_program_can_receive_staged_bytes_on_stdin() {
    let dir = DisposableDir::new().unwrap();
    dir.write("staged.txt", b"staged bytes").unwrap();
    let program =
        VerificationProgram::register("check-stdin", fixture("stdin").stdin("staged bytes"))
            .unwrap();
    let outcome = run_verification(&program, &dir, &Cancellation::new()).unwrap();
    assert!(outcome.status.is_success());
    assert!(outcome.stdout.text().contains("stdin=staged bytes"));
}

#[test]
fn the_spec_describes_the_command_but_the_receipt_does_not() {
    let dir = DisposableDir::new().unwrap();
    let spec = fixture("echo").arg("reviewed-argument");
    let description = spec.describe(dir.work());
    assert!(description.contains("reviewed-argument"));
    assert!(description.contains("program:"));
    let outcome = run_process(&spec, &dir, &Cancellation::new()).unwrap();
    assert!(!outcome.summary().contains("reviewed-argument"));
    // Paths are not part of the receipt either.
    let work: PathBuf = dir.work().to_path_buf();
    assert!(!outcome.summary().contains(&work.display().to_string()));
}

#[test]
fn a_cancelled_run_terminates_descendants_too() {
    let dir = DisposableDir::new().unwrap();
    let cancel = Cancellation::new();
    let token = cancel.clone();
    let canceller = std::thread::spawn(move || {
        std::thread::sleep(Duration::from_millis(400));
        token.cancel();
    });
    let outcome = run_process(&fixture("tree"), &dir, &cancel).unwrap();
    canceller.join().unwrap();
    assert_eq!(outcome.status, ProcessStatus::Cancelled);
    assert!(outcome.receipt.cleanup.terminated);
    // The grandchild writes its heartbeat after two seconds. Wait past that
    // and prove it never ran: killing only the direct child used to leave it.
    std::thread::sleep(Duration::from_secs(3));
    assert!(
        !dir.work().join("grandchild-heartbeat.txt").exists(),
        "the grandchild survived cancellation"
    );
}

#[test]
fn a_normally_exiting_child_leaves_no_background_descendants() {
    let dir = DisposableDir::new().unwrap();
    let started = Instant::now();
    let outcome = run_process(&fixture("background"), &dir, &Cancellation::new()).unwrap();
    assert!(outcome.status.is_success());
    // The grandchild inherits stdout; the run must not wait on it forever.
    assert!(
        started.elapsed() < Duration::from_secs(10),
        "{:?}",
        started.elapsed()
    );
    std::thread::sleep(Duration::from_secs(3));
    assert!(
        !dir.work().join("grandchild-heartbeat.txt").exists(),
        "a background descendant survived a normal exit"
    );
}

#[test]
fn the_process_count_limit_is_enforced_where_the_host_supports_it() {
    let dir = DisposableDir::new().unwrap();
    let limits = ProcessLimits::defaults()
        .with_max_processes(2)
        .with_timeout(Duration::from_secs(30));
    let outcome = run_process(
        &fixture("forker").limits(limits),
        &dir,
        &Cancellation::new(),
    )
    .unwrap();
    let text = outcome.stdout.text();
    let started: u32 = text
        .lines()
        .find_map(|line| line.strip_prefix("started="))
        .expect("the forker reports its children")
        .parse()
        .unwrap();
    if cfg!(windows) {
        // One slot belongs to the child itself, so at most one grandchild.
        assert!(started <= 1, "started={started}: {text}");
    }
    // Elsewhere RLIMIT_NPROC counts every process of the user, so the limit is
    // documented as approximate instead of asserted here.
}

#[test]
fn the_memory_limit_stops_a_runaway_child() {
    let dir = DisposableDir::new().unwrap();
    let limits = ProcessLimits::defaults()
        .with_memory_bytes(256 * 1024 * 1024)
        .with_timeout(Duration::from_secs(60));
    let outcome = run_process(
        &fixture("hog-memory").limits(limits),
        &dir,
        &Cancellation::new(),
    )
    .expect("a limited child still returns an outcome");
    if cfg!(target_os = "macos") {
        // RLIMIT_AS cannot be lowered on Darwin; the matrix says so instead
        // of claiming enforcement.
        assert!(!outcome.receipt.enforcement.memory.is_enforced());
    } else {
        assert!(
            !outcome.status.is_success(),
            "a 512 MiB allocation under a 256 MiB limit must not succeed"
        );
    }
}

#[test]
fn the_cpu_time_limit_stops_a_spinning_child() {
    let dir = DisposableDir::new().unwrap();
    let limits = ProcessLimits::defaults()
        .with_cpu_time(Duration::from_secs(1))
        .with_timeout(Duration::from_secs(60));
    let started = Instant::now();
    let outcome = run_process(
        &fixture("hog-cpu").limits(limits),
        &dir,
        &Cancellation::new(),
    )
    .unwrap();
    assert!(!outcome.status.is_success());
    assert!(started.elapsed() < Duration::from_secs(30));
}

#[test]
fn the_file_size_limit_is_enforced_where_the_host_supports_it() {
    let dir = DisposableDir::new().unwrap();
    let limits = ProcessLimits::defaults().with_file_bytes(64 * 1024);
    let outcome = run_process(
        &fixture("write-file").limits(limits),
        &dir,
        &Cancellation::new(),
    )
    .unwrap();
    if cfg!(windows) {
        // Documented as unavailable: the write goes through.
        assert!(outcome.status.is_success());
    } else {
        assert!(
            !outcome.status.is_success(),
            "RLIMIT_FSIZE must stop a 1 MiB write"
        );
    }
}

#[test]
fn cancellation_shortly_after_spawn_returns_promptly() {
    let dir = DisposableDir::new().unwrap();
    let cancel = Cancellation::new();
    let token = cancel.clone();
    let canceller = std::thread::spawn(move || {
        std::thread::sleep(Duration::from_millis(5));
        token.cancel();
    });
    let started = Instant::now();
    let outcome = run_process(&fixture("sleep"), &dir, &cancel).unwrap();
    canceller.join().unwrap();
    assert_eq!(outcome.status, ProcessStatus::Cancelled);
    assert!(started.elapsed() < Duration::from_secs(10));
}

#[test]
fn the_receipt_reports_containment_and_accounting() {
    let dir = DisposableDir::new().unwrap();
    let outcome = run_process(&fixture("background"), &dir, &Cancellation::new()).unwrap();
    assert!(outcome.receipt.cleanup.tree_contained);
    assert!(!outcome.receipt.cleanup.incomplete);
    assert!(outcome.receipt.enforcement.process_tree.is_enforced());
    if cfg!(windows) {
        // The job reports zero live processes after cleanup.
        assert_eq!(outcome.receipt.cleanup.survivors_observed, Some(0));
        assert!(
            outcome.receipt.accounting.total_processes.unwrap_or(0) >= 2,
            "the job counted the child and its grandchild: {:?}",
            outcome.receipt.accounting
        );
    }
}

#[test]
fn confined_filesystem_access_is_enforced_or_refused() {
    let dir = DisposableDir::new().unwrap();
    let outside = dir
        .root()
        .parent()
        .unwrap()
        .join(format!("recall-escape-{}.txt", std::process::id()));
    // Filesystem confinement only: on a host that can enforce it, the
    // Landlock/sandbox-exec path is really exercised (a policy that also
    // required network isolation would be refused earlier on Linux).
    let policy = IsolationPolicy {
        filesystem: FilesystemPolicy::confined(),
        network: NetworkPolicy::Inherit,
    };
    let spec = fixture("write-outside")
        .env("RECALL_FIXTURE_TARGET", outside.display().to_string())
        .isolation(policy);
    let capabilities = isolation_capabilities();
    match run_process(&spec, &dir, &Cancellation::new()) {
        Ok(outcome) => {
            assert!(
                capabilities.filesystem.is_available(),
                "a run only happens when the policy is enforceable"
            );
            let text = outcome.stdout.text();
            assert!(
                text.contains("blocked"),
                "the child wrote outside its workspace: {text}"
            );
            assert!(!outside.exists(), "a confined child must not escape");
        }
        Err(ProcessError::Unsupported { what, .. }) => {
            assert!(what.contains("isolation"));
            assert!(
                !capabilities.filesystem.is_available() || !capabilities.network.is_available()
            );
        }
        Err(other) => panic!("unexpected error: {other}"),
    }
}

#[test]
fn confined_network_access_is_enforced_or_refused() {
    let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let address = listener.local_addr().unwrap().to_string();
    let dir = DisposableDir::new().unwrap();
    // Network denial only: filesystem isolation would otherwise be refused
    // first on hosts that lack one of the two.
    let policy = IsolationPolicy {
        filesystem: FilesystemPolicy::Unrestricted,
        network: NetworkPolicy::Deny,
    };
    let spec = fixture("connect")
        .env("RECALL_FIXTURE_TARGET", address)
        .isolation(policy);
    let capabilities = isolation_capabilities();
    match run_process(&spec, &dir, &Cancellation::new()) {
        Ok(outcome) => {
            assert!(capabilities.network.is_available());
            let text = outcome.stdout.text();
            assert!(
                text.contains("blocked"),
                "the child reached a local endpoint despite the deny policy: {text}"
            );
        }
        Err(ProcessError::Unsupported { what, .. }) => {
            assert!(what.contains("isolation"));
            assert!(
                !capabilities.network.is_available() || !capabilities.filesystem.is_available()
            );
        }
        Err(other) => panic!("unexpected error: {other}"),
    }
}

#[test]
fn a_relative_isolation_path_is_refused() {
    let dir = DisposableDir::new().unwrap();
    let spec =
        fixture("echo").isolation(IsolationPolicy::confined().with_read_only("relative/path"));
    assert!(matches!(
        run_process(&spec, &dir, &Cancellation::new()),
        Err(ProcessError::InvalidSpec { .. })
    ));
}

fn request_for(
    spec: &ProcessSpec,
    dir: &DisposableDir,
    workspace: &str,
    snapshot: &str,
) -> ExecutionRequest {
    let mut environment = EnvironmentPolicy::allowlist_only();
    for (name, value) in spec.environment() {
        environment = environment.with(name.clone(), value.clone());
    }
    ExecutionRequest::new(
        workspace,
        snapshot,
        spec.program().to_path_buf(),
        spec.arguments().to_vec(),
        dir.work().to_path_buf(),
        environment,
        spec.process_limits().clone(),
        spec.isolation_policy().clone(),
        ExecutionOperation::Other,
    )
}

#[test]
fn an_authorized_execution_is_bound_and_recorded() {
    let dir = DisposableDir::new().unwrap();
    let spec = fixture("echo").arg("reviewed");
    let request = request_for(&spec, &dir, "project-1", "snapshot-1");
    let authority = ExecutionAuthority::new();
    let mut grant = authority.approve_once(&request);
    let grant_id = grant.id().to_string();
    let outcome = run_authorized(
        &authority,
        &request,
        Some(&mut grant),
        &spec,
        &dir,
        &Cancellation::new(),
    )
    .unwrap();
    assert!(outcome.status.is_success());
    assert_eq!(
        outcome.receipt.approval,
        ApprovalEvidence::Authorized {
            grant_id,
            scope: ApprovalScope::Once
        }
    );
    let binding = outcome.receipt.binding.expect("an authorized run is bound");
    assert_eq!(binding.request_fingerprint, request.fingerprint());
    assert_eq!(binding.snapshot_digest, "snapshot-1");
    // The workspace identity is recorded only as a digest.
    assert_ne!(binding.workspace_digest, "project-1");
    assert_eq!(
        binding.workspace_digest,
        recall::sha256::sha256_hex(b"project-1")
    );
}

#[test]
fn execution_without_approval_is_refused_and_runs_nothing() {
    let dir = DisposableDir::new().unwrap();
    let spec = fixture("touch");
    let request = request_for(&spec, &dir, "project-1", "snapshot-1");
    let authority = ExecutionAuthority::new();
    let error = run_authorized(
        &authority,
        &request,
        None,
        &spec,
        &dir,
        &Cancellation::new(),
    )
    .unwrap_err();
    assert_eq!(error, ProcessError::Denied(DenialReason::NoGrant));
    assert!(
        !dir.work().join("created-by-child.txt").exists(),
        "nothing may run without approval"
    );
}

#[test]
fn a_revoked_approval_is_refused() {
    let dir = DisposableDir::new().unwrap();
    let spec = fixture("touch");
    let request = request_for(&spec, &dir, "project-1", "snapshot-1");
    let authority = ExecutionAuthority::new();
    let mut grant = authority.approve_session(&request);
    authority.revoke();
    let error = run_authorized(
        &authority,
        &request,
        Some(&mut grant),
        &spec,
        &dir,
        &Cancellation::new(),
    )
    .unwrap_err();
    assert_eq!(error, ProcessError::Denied(DenialReason::Revoked));
    assert!(!dir.work().join("created-by-child.txt").exists());
}

#[test]
fn approvals_never_cross_workspaces_or_snapshots() {
    let dir = DisposableDir::new().unwrap();
    let spec = fixture("touch");
    let authority = ExecutionAuthority::new();
    let approved = request_for(&spec, &dir, "project-1", "snapshot-1");

    let mut grant = authority.approve_once(&approved);
    let other_workspace = request_for(&spec, &dir, "project-2", "snapshot-1");
    assert_eq!(
        run_authorized(
            &authority,
            &other_workspace,
            Some(&mut grant),
            &spec,
            &dir,
            &Cancellation::new()
        )
        .unwrap_err(),
        ProcessError::Denied(DenialReason::Mismatch { field: "workspace" })
    );

    let mut grant = authority.approve_once(&approved);
    let stale_snapshot = request_for(&spec, &dir, "project-1", "snapshot-2");
    assert_eq!(
        run_authorized(
            &authority,
            &stale_snapshot,
            Some(&mut grant),
            &spec,
            &dir,
            &Cancellation::new()
        )
        .unwrap_err(),
        ProcessError::Denied(DenialReason::Mismatch { field: "snapshot" })
    );
    assert!(!dir.work().join("created-by-child.txt").exists());
}

#[test]
fn a_request_must_describe_the_process_it_authorizes() {
    let dir = DisposableDir::new().unwrap();
    let spec = fixture("echo").arg("approved");
    let request = request_for(&spec, &dir, "project-1", "snapshot-1");
    let authority = ExecutionAuthority::new();
    let mut grant = authority.approve_once(&request);
    // Same approval, different command: the binding check refuses it.
    let other = fixture("echo").arg("not-approved");
    let error = run_authorized(
        &authority,
        &request,
        Some(&mut grant),
        &other,
        &dir,
        &Cancellation::new(),
    )
    .unwrap_err();
    assert!(
        matches!(error, ProcessError::InvalidSpec { .. }),
        "{error:?}"
    );
}

#[test]
fn workspace_storage_is_measured_and_exceeding_the_limit_is_exhaustion() {
    let dir = DisposableDir::new().unwrap();
    let limits = ProcessLimits::defaults().with_workspace_bytes(64 * 1024);
    let outcome = run_process(
        &fixture("write-file").limits(limits),
        &dir,
        &Cancellation::new(),
    )
    .unwrap();
    let measured = outcome
        .receipt
        .workspace_bytes
        .expect("a configured limit is measured");
    assert!(
        measured >= 1024 * 1024,
        "the 1 MiB file was counted: {measured}"
    );
    assert!(outcome.receipt.workspace_exceeded);
    assert!(
        !outcome.is_success(),
        "resource exhaustion is never success"
    );

    // Under the limit the same run is not flagged.
    let dir = DisposableDir::new().unwrap();
    let limits = ProcessLimits::defaults().with_workspace_bytes(8 * 1024 * 1024);
    let outcome = run_process(
        &fixture("write-file").limits(limits),
        &dir,
        &Cancellation::new(),
    )
    .unwrap();
    assert!(!outcome.receipt.workspace_exceeded);
    assert!(outcome.is_success());
}

#[test]
fn the_execution_gate_bounds_parallel_runs() {
    let gate = ExecutionGate::new(1);
    let first = gate.acquire();
    assert!(
        gate.try_acquire().is_none(),
        "no second slot while one is held"
    );
    drop(first);
    let second = gate.acquire_timeout(Duration::from_secs(1)).unwrap();
    drop(second);
}
