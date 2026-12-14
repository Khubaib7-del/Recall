//! Engine-owned process execution for trusted verification programs.
//!
//! This is the first real process capability of the engine: a host-selected
//! executable with an explicit argument vector, a sanitized environment and a
//! disposable working directory, run with bounded concurrent stdout/stderr
//! draining, a deadline, cooperative cancellation and a measured, redacted
//! receipt (ADR 0018).
//!
//! What it is not: there is no shell, no command string, no model-selected
//! executable and no sandbox. The program is chosen by the host (a trusted
//! verification harness), the environment is rebuilt from an allowlist, and
//! the working directory is a fresh disposable tree. Descendants of the child
//! are not guaranteed to be contained; untrusted code must wait for the
//! containment gate.
//!
//! ```text
//! ProcessSpec (program, argv, env, limits)   <- host-selected, never model text
//!        │
//!        ▼
//! DisposableDir (fresh, isolated, removed on drop)
//!        │
//!        ▼
//! run_process ── spawn directly (no shell)
//!        ├─ drain stdout ─┐ concurrent reader threads, bounded per stream
//!        ├─ drain stderr ─┘
//!        ├─ wait: exit / deadline / cancellation
//!        └─ kill on stop, reap, join or detach the drains
//!        ▼
//! ProcessOutcome (exit status, structured stop, redacted ProcessReceipt)
//! ```

mod containment;
mod drain;
mod gate;
mod permissions;
mod sandbox;

use crate::sha256::sha256_hex;
use crate::tools::Cancellation;
use containment::{CleanupOutcome, Containment, ExecutionAccounting};
use drain::{DrainHandle, DrainLimits, Drained};
pub use gate::{ExecutionGate, ExecutionPermit};
pub use permissions::{
    ApprovalEvidence, ApprovalScope, AuthorizationOutcome, AuthorizedExecution, DenialReason,
    EnvironmentPolicy, ExecutionAuthority, ExecutionDecision, ExecutionGrant, ExecutionOperation,
    ExecutionRequest, StdinBinding,
};
pub use sandbox::{
    capabilities as isolation_capabilities, FilesystemPolicy, IsolationCapabilities,
    IsolationPolicy, NetworkPolicy,
};
use std::collections::BTreeMap;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::{Child, ExitStatus, Stdio};
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

/// Environment variables passed through from the host when they exist.
///
/// The child never inherits the host environment wholesale: provider
/// credentials, tokens and unrelated secrets live there. An allowlist keeps
/// ordinary programs working on every platform while nothing sensitive is
/// leaked by accident. Anything a program genuinely needs is set explicitly
/// on its [`ProcessSpec`].
///
/// Besides the shell, locale and temporary-directory variables, the list
/// carries the ordinary Windows installation layout (`SystemDrive`,
/// `ProgramData`, `ProgramFiles`, ...). Toolchains use them to discover
/// themselves: rustc's MSVC support finds Visual Studio and the Windows SDK
/// through the instance data under `%ProgramData%`, so without it a perfectly
/// installed linker is reported as missing. These variables describe where
/// software is installed; they are not credentials and contain no secrets.
pub const ENV_ALLOWLIST: [&str; 20] = [
    "PATH",
    "Path",
    "PATHEXT",
    "SYSTEMROOT",
    "SystemRoot",
    "SystemDrive",
    "WINDIR",
    "COMSPEC",
    "TEMP",
    "TMP",
    "TMPDIR",
    "HOME",
    "USERPROFILE",
    "ProgramData",
    "ProgramFiles",
    "ProgramFiles(x86)",
    "ProgramW6432",
    "LANG",
    "LC_ALL",
    "TZ",
];

/// Byte cap applied to every stream when a limit does not say otherwise.
pub const DEFAULT_STREAM_BYTES: u64 = 1024 * 1024;

/// How long a drain may keep waiting for EOF once the child is reaped.
///
/// A descendant that inherited the pipe can hold it open indefinitely; after
/// this grace period the reader is detached and the stream is marked
/// incomplete instead of blocking the run.
const DRAIN_GRACE: Duration = Duration::from_secs(1);

/// Poll interval while waiting for the child (bounds cancellation latency).
const POLL: Duration = Duration::from_millis(10);

/// How long the tree may take to disappear after termination.
const DEFAULT_CLEANUP_DEADLINE: Duration = Duration::from_secs(5);

/// What invoking a program produces.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ProcessError {
    /// The specification was malformed: empty or relative program, NUL in an
    /// argument, invalid variable name or value, oversized stdin.
    InvalidSpec { message: String },
    /// The working directory could not be created or resolved.
    WorkingDirectory { message: String },
    /// The program could not be started (not found, not executable, denied).
    Spawn { program: String, message: String },
    /// The request was cancelled before anything was started.
    Cancelled,
    /// The process tree could not be brought under a containment backend.
    Containment { message: String },
    /// The requested isolation cannot be enforced on this host. Nothing ran.
    Unsupported { what: String, reason: String },
    /// The execution approval was missing, stale, revoked or mismatched.
    Denied(DenialReason),
    /// The child could not be waited for or reaped.
    Io { message: String },
}

impl ProcessError {
    pub fn label(&self) -> &'static str {
        match self {
            ProcessError::InvalidSpec { .. } => "invalid specification",
            ProcessError::WorkingDirectory { .. } => "working directory",
            ProcessError::Spawn { .. } => "spawn failed",
            ProcessError::Cancelled => "cancelled",
            ProcessError::Containment { .. } => "containment failed",
            ProcessError::Unsupported { .. } => "unsupported isolation",
            ProcessError::Denied(_) => "permission denied",
            ProcessError::Io { .. } => "io error",
        }
    }
}

impl std::fmt::Display for ProcessError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            ProcessError::InvalidSpec { message } => write!(f, "invalid process spec: {message}"),
            ProcessError::WorkingDirectory { message } => {
                write!(f, "working directory refused: {message}")
            }
            ProcessError::Spawn { program, message } => {
                write!(f, "could not start {program:?}: {message}")
            }
            ProcessError::Cancelled => write!(f, "the process request was cancelled"),
            ProcessError::Containment { message } => {
                write!(f, "process containment failed: {message}")
            }
            ProcessError::Unsupported { what, reason } => {
                write!(f, "cannot enforce {what}: {reason}")
            }
            ProcessError::Denied(reason) => {
                write!(f, "execution not authorized: {}", reason.label())
            }
            ProcessError::Io { message } => write!(f, "{message}"),
        }
    }
}

impl std::error::Error for ProcessError {}

/// Resource envelope for one execution.
///
/// The first three controls are cooperative or application-level; the
/// optional ones below are handed to the operating system where the host
/// supports them (see [`containment::capabilities`]). A limit that a host
/// cannot enforce is reported as unavailable in the receipt, never silently
/// dropped.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ProcessLimits {
    /// Wall-clock budget; when it elapses the child is killed.
    pub timeout: Option<Duration>,
    /// Maximum bytes kept per stream (stdout and stderr separately).
    pub max_stream_bytes: u64,
    /// Maximum bytes written to the child's stdin.
    pub max_stdin_bytes: usize,
    /// Maximum live processes in the tree (hard on Windows).
    pub max_processes: Option<u32>,
    /// Maximum memory in bytes (hard on Windows and Unix).
    pub max_memory_bytes: Option<u64>,
    /// Maximum CPU time (hard on Windows and Unix).
    pub max_cpu_time: Option<Duration>,
    /// Maximum size of one file written by the child, where the OS supports it.
    pub max_file_bytes: Option<u64>,
    /// Maximum total bytes the child may leave in its workspace. Measured
    /// after the run; exceeding it marks the outcome as resource exhaustion.
    pub max_workspace_bytes: Option<u64>,
    /// How long cleanup may take after the child is stopped.
    pub cleanup_deadline: Duration,
}

impl ProcessLimits {
    /// Defaults for a verification program: a short deadline and bounded
    /// output.
    pub fn defaults() -> Self {
        Self {
            timeout: Some(Duration::from_secs(60)),
            max_stream_bytes: DEFAULT_STREAM_BYTES,
            max_stdin_bytes: 64 * 1024,
            max_processes: None,
            max_memory_bytes: None,
            max_cpu_time: None,
            max_file_bytes: None,
            max_workspace_bytes: None,
            cleanup_deadline: DEFAULT_CLEANUP_DEADLINE,
        }
    }

    /// No deadline, for tests and long-running host workloads.
    pub fn unlimited() -> Self {
        Self {
            timeout: None,
            ..Self::defaults()
        }
    }

    pub fn with_timeout(mut self, timeout: Duration) -> Self {
        self.timeout = Some(timeout);
        self
    }

    pub fn with_stream_bytes(mut self, bytes: u64) -> Self {
        self.max_stream_bytes = bytes;
        self
    }

    pub fn with_max_processes(mut self, processes: u32) -> Self {
        self.max_processes = Some(processes);
        self
    }

    pub fn with_memory_bytes(mut self, bytes: u64) -> Self {
        self.max_memory_bytes = Some(bytes);
        self
    }

    pub fn with_cpu_time(mut self, cpu: Duration) -> Self {
        self.max_cpu_time = Some(cpu);
        self
    }

    pub fn with_file_bytes(mut self, bytes: u64) -> Self {
        self.max_file_bytes = Some(bytes);
        self
    }

    pub fn with_workspace_bytes(mut self, bytes: u64) -> Self {
        self.max_workspace_bytes = Some(bytes);
        self
    }

    pub fn with_cleanup_deadline(mut self, deadline: Duration) -> Self {
        self.cleanup_deadline = deadline;
        self
    }

    /// Canonical text used to bind limits into an authorization fingerprint.
    pub fn binding_text(&self) -> String {
        format!(
            "timeout={:?};stream={};stdin={};processes={:?};memory={:?};cpu={:?};file={:?};workspace={:?};cleanup={:?}",
            self.timeout,
            self.max_stream_bytes,
            self.max_stdin_bytes,
            self.max_processes,
            self.max_memory_bytes,
            self.max_cpu_time,
            self.max_file_bytes,
            self.max_workspace_bytes,
            self.cleanup_deadline
        )
    }
}

impl Default for ProcessLimits {
    fn default() -> Self {
        Self::defaults()
    }
}

/// One fully-specified invocation. Built only by the host.
///
/// The program is an absolute path or a bare name resolved through the
/// controlled `PATH`, and every argument is a separate element - there is no
/// place for a shell string to hide. `Display` deliberately omits the
/// arguments and paths so a spec can be logged safely; [`ProcessSpec::describe`]
/// is the explicit, owner-facing summary used by an approval prompt.
#[derive(Clone)]
pub struct ProcessSpec {
    program: PathBuf,
    args: Vec<String>,
    env: BTreeMap<String, String>,
    /// The environment was materialized before approval: spawning no longer
    /// reads the host environment.
    frozen_environment: bool,
    limits: ProcessLimits,
    stdin: Option<Vec<u8>>,
    isolation: IsolationPolicy,
}

impl ProcessSpec {
    pub fn new(program: impl Into<PathBuf>) -> Self {
        Self {
            program: program.into(),
            args: Vec::new(),
            env: BTreeMap::new(),
            frozen_environment: false,
            limits: ProcessLimits::defaults(),
            stdin: None,
            isolation: IsolationPolicy::trusted_host(),
        }
    }

    /// Materialize the effective child environment now and stop consulting
    /// the host environment at spawn time.
    ///
    /// The owner approves the environment as it exists at approval time; a
    /// later change to the host's `PATH` (or any other allowlisted variable)
    /// must not silently change what the approved execution runs with. After
    /// freezing, [`ProcessSpec::effective_environment_digest`] is an identity
    /// of exactly what the child receives.
    pub fn freeze_environment(mut self) -> Self {
        let effective = self.effective_environment();
        self.env = effective;
        self.frozen_environment = true;
        self
    }

    pub fn environment_is_frozen(&self) -> bool {
        self.frozen_environment
    }

    /// The exact bytes written to standard input, if any.
    pub fn stdin_bytes(&self) -> Option<&[u8]> {
        self.stdin.as_deref()
    }

    /// Digest-only identity of the effective child environment: names and a
    /// SHA-256 per value, never a value itself.
    pub fn effective_environment_digest(&self) -> String {
        let environment = self.effective_environment();
        let mut text = String::new();
        for (name, value) in &environment {
            text.push_str(name);
            text.push('=');
            text.push_str(&sha256_hex(value.as_bytes()));
            text.push('\n');
        }
        sha256_hex(text.as_bytes())
    }

    /// Append one argument. It is passed verbatim; nothing is split or
    /// interpreted by a shell.
    pub fn arg(mut self, argument: impl Into<String>) -> Self {
        self.args.push(argument.into());
        self
    }

    pub fn args<I, S>(mut self, arguments: I) -> Self
    where
        I: IntoIterator<Item = S>,
        S: Into<String>,
    {
        self.args.extend(arguments.into_iter().map(Into::into));
        self
    }

    pub fn env(mut self, name: impl Into<String>, value: impl Into<String>) -> Self {
        self.env.insert(name.into(), value.into());
        self
    }

    pub fn limits(mut self, limits: ProcessLimits) -> Self {
        self.limits = limits;
        self
    }

    /// Require the given filesystem and network isolation. A host that cannot
    /// enforce it refuses the run instead of running unisolated.
    pub fn isolation(mut self, policy: IsolationPolicy) -> Self {
        self.isolation = policy;
        self
    }

    /// Least privilege: workspace-confined filesystem, no network.
    pub fn confined(self) -> Self {
        self.isolation(IsolationPolicy::confined())
    }

    /// Bytes written to the child's stdin; stdin is closed afterwards.
    pub fn stdin(mut self, bytes: impl Into<Vec<u8>>) -> Self {
        self.stdin = Some(bytes.into());
        self
    }

    pub fn program(&self) -> &Path {
        &self.program
    }

    pub fn arguments(&self) -> &[String] {
        &self.args
    }

    pub fn environment(&self) -> &BTreeMap<String, String> {
        &self.env
    }

    pub fn process_limits(&self) -> &ProcessLimits {
        &self.limits
    }

    pub fn isolation_policy(&self) -> &IsolationPolicy {
        &self.isolation
    }

    /// Program, argv and working scope, for an explicit approval prompt. This
    /// is the text the owner sees; it is never part of a receipt.
    pub fn describe(&self, working_directory: &Path) -> String {
        format!(
            "program: {}\narguments: {:?}\nworking directory: {}\nstdin: {}",
            self.program.display(),
            self.args,
            working_directory.display(),
            match &self.stdin {
                Some(bytes) => format!("{} bytes", bytes.len()),
                None => String::from("closed"),
            }
        )
    }

    /// Validate the spec before anything is spawned.
    pub fn validate(&self) -> Result<(), ProcessError> {
        if self.program.as_os_str().is_empty() {
            return Err(ProcessError::InvalidSpec {
                message: String::from("a program is required"),
            });
        }
        if self.program.components().count() > 1 && !self.program.is_absolute() {
            return Err(ProcessError::InvalidSpec {
                message: String::from("a program with a path must be absolute"),
            });
        }
        for argument in &self.args {
            if argument.contains('\0') {
                return Err(ProcessError::InvalidSpec {
                    message: String::from("an argument contains a NUL byte"),
                });
            }
        }
        let stdin_len = self.stdin.as_ref().map_or(0, Vec::len);
        if stdin_len > self.limits.max_stdin_bytes {
            return Err(ProcessError::InvalidSpec {
                message: format!(
                    "{} bytes of stdin, above the {} byte limit",
                    stdin_len, self.limits.max_stdin_bytes
                ),
            });
        }
        for (name, value) in &self.env {
            if !valid_env_name(name) {
                return Err(ProcessError::InvalidSpec {
                    message: format!("{name:?} is not a valid environment variable name"),
                });
            }
            if value.contains('\0') {
                return Err(ProcessError::InvalidSpec {
                    message: format!("the value of {name} contains a NUL byte"),
                });
            }
        }
        Ok(())
    }

    /// The environment handed to the child: the allowlisted host variables
    /// that exist, overridden by the explicitly set ones. Once frozen, this is
    /// exactly the stored map and the host environment is not consulted.
    fn effective_environment(&self) -> BTreeMap<String, String> {
        if self.frozen_environment {
            return self.env.clone();
        }
        let mut environment = BTreeMap::new();
        for name in ENV_ALLOWLIST {
            if let Ok(value) = std::env::var(name) {
                if !value.is_empty() {
                    environment.insert(name.to_string(), value);
                }
            }
        }
        for (name, value) in &self.env {
            environment.insert(name.clone(), value.clone());
        }
        environment
    }
}

impl std::fmt::Debug for ProcessSpec {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("ProcessSpec")
            .field("program", &self.program)
            .field("arg_count", &self.args.len())
            .field("env_keys", &self.env.keys().collect::<Vec<_>>())
            .field("frozen_environment", &self.frozen_environment)
            .field("limits", &self.limits)
            .field("isolated", &self.isolation.is_isolated())
            .finish_non_exhaustive()
    }
}

impl std::fmt::Display for ProcessSpec {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(
            f,
            "{} ({} argument(s))",
            self.program.display(),
            self.args.len()
        )
    }
}

/// A portable environment variable name.
///
/// The operating systems forbid exactly `=` and NUL in a name (a leading `=`
/// marks Windows drive-current-directory entries, which are never passed
/// explicitly). Control characters are refused defensively. Names such as
/// `ProgramFiles(x86)` are ordinary on Windows and must not be rejected.
fn valid_env_name(name: &str) -> bool {
    !name.is_empty()
        && !name.starts_with('=')
        && !name.contains('=')
        && !name.contains('\0')
        && !name.chars().any(char::is_control)
}

/// A disposable, authorized working tree for one verification program.
///
/// The directory is created fresh under `<base>/recall-verify-<id>/work`,
/// resolved to its absolute form on creation and removed with everything
/// inside it on drop. `base` is normally the system temporary directory; a
/// caller may hand in another disposable tree instead.
pub struct DisposableDir {
    root: PathBuf,
    work: PathBuf,
    removed: bool,
}

impl DisposableDir {
    /// Create a fresh disposable tree under the given base directory.
    pub fn create_in(base: &Path) -> Result<Self, ProcessError> {
        static COUNTER: AtomicU64 = AtomicU64::new(0);
        let counter = COUNTER.fetch_add(1, Ordering::SeqCst);
        let nanos = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map(|duration| duration.as_nanos())
            .unwrap_or(0);
        let root = base.join(format!(
            "recall-verify-{}-{nanos:x}-{counter}",
            std::process::id()
        ));
        std::fs::create_dir_all(&root).map_err(|error| ProcessError::WorkingDirectory {
            message: format!("could not create {}: {error}", root.display()),
        })?;
        let root =
            std::fs::canonicalize(&root).map_err(|error| ProcessError::WorkingDirectory {
                message: format!("could not resolve {}: {error}", root.display()),
            })?;
        let work = root.join("work");
        std::fs::create_dir(&work).map_err(|error| ProcessError::WorkingDirectory {
            message: format!("could not create {}: {error}", work.display()),
        })?;
        Ok(Self {
            root,
            work,
            removed: false,
        })
    }

    /// A disposable tree under the system temporary directory.
    pub fn new() -> Result<Self, ProcessError> {
        Self::create_in(&std::env::temp_dir())
    }

    /// Remove the whole tree now, reporting the outcome instead of hiding it
    /// in `Drop`. A later drop is a no-op once this succeeded.
    pub fn remove_tree(&mut self) -> std::io::Result<()> {
        match std::fs::remove_dir_all(&self.root) {
            Ok(()) => {
                self.removed = true;
                Ok(())
            }
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
                self.removed = true;
                Ok(())
            }
            Err(error) => Err(error),
        }
    }

    /// The directory a child process runs in.
    pub fn work(&self) -> &Path {
        &self.work
    }

    /// The disposable root that is removed on drop.
    pub fn root(&self) -> &Path {
        &self.root
    }

    /// Write a file inside the working directory; parents are not created.
    pub fn write(
        &self,
        relative: impl AsRef<Path>,
        bytes: impl AsRef<[u8]>,
    ) -> std::io::Result<PathBuf> {
        let path = self.work.join(relative.as_ref());
        std::fs::write(&path, bytes)?;
        Ok(path)
    }

    /// Read a file back from the working directory.
    pub fn read(&self, relative: impl AsRef<Path>) -> std::io::Result<Vec<u8>> {
        std::fs::read(self.work.join(relative.as_ref()))
    }
}

impl Drop for DisposableDir {
    fn drop(&mut self) {
        if !self.removed {
            std::fs::remove_dir_all(&self.root).ok();
        }
    }
}

impl std::fmt::Debug for DisposableDir {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("DisposableDir")
            .field("root", &self.root)
            .finish_non_exhaustive()
    }
}

/// One bounded stream of the child's output.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StreamOutput {
    bytes: Vec<u8>,
    kept: u64,
    total: u64,
    digest: String,
    truncated: bool,
    incomplete: bool,
}

impl StreamOutput {
    pub fn bytes(&self) -> &[u8] {
        &self.bytes
    }

    /// Lossy UTF-8 text, suitable for display and for feeding back to a model.
    pub fn text(&self) -> String {
        String::from_utf8_lossy(&self.bytes).into_owned()
    }

    /// SHA-256 over exactly the bytes kept.
    pub fn digest(&self) -> &str {
        &self.digest
    }

    /// Bytes kept after the cap.
    pub fn kept(&self) -> u64 {
        self.kept
    }

    /// Bytes the child produced in total.
    pub fn total(&self) -> u64 {
        self.total
    }

    pub fn truncated(&self) -> bool {
        self.truncated
    }

    /// The stream was still open when the drain grace expired.
    pub fn incomplete(&self) -> bool {
        self.incomplete
    }

    pub fn is_empty(&self) -> bool {
        self.total == 0
    }
}

/// How the child ended.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ExitKind {
    /// The child exited on its own with this code.
    Exited(i32),
    /// The child was terminated by a signal (Unix).
    Signaled(i32),
    /// The host stopped the child after the deadline.
    TimedOut,
    /// The host stopped the child after a cancellation request.
    Cancelled,
}

impl ExitKind {
    pub fn label(self) -> String {
        match self {
            ExitKind::Exited(code) => format!("exit {code}"),
            ExitKind::Signaled(signal) => format!("signal {signal}"),
            ExitKind::TimedOut => String::from("timed out"),
            ExitKind::Cancelled => String::from("cancelled"),
        }
    }
}

/// Structured category of a finished execution.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ProcessStatus {
    /// Exit code 0.
    Succeeded,
    /// The program ended with a non-zero exit code or a signal.
    Failed,
    /// The deadline elapsed and the child was killed.
    TimedOut,
    /// A cancellation request stopped the child.
    Cancelled,
}

impl ProcessStatus {
    pub fn label(self) -> &'static str {
        match self {
            ProcessStatus::Succeeded => "succeeded",
            ProcessStatus::Failed => "failed",
            ProcessStatus::TimedOut => "timed out",
            ProcessStatus::Cancelled => "cancelled",
        }
    }

    pub fn is_success(self) -> bool {
        self == ProcessStatus::Succeeded
    }
}

/// Content-free, measured record of one execution.
///
/// It names the program and counts the arguments but never stores an argument
/// value, an environment value, a path or any output text. Outputs are bound
/// by length and digest, matching how tool evidence is recorded elsewhere.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ProcessReceipt {
    pub operation_id: String,
    pub program: String,
    pub argument_count: usize,
    pub status: ProcessStatus,
    pub exit: ExitKind,
    pub exit_code: Option<i32>,
    pub duration_ms: u64,
    pub stdout_bytes: u64,
    pub stdout_kept: u64,
    pub stdout_digest: String,
    pub stderr_bytes: u64,
    pub stderr_kept: u64,
    pub stderr_digest: String,
    pub truncated: bool,
    /// A stream did not reach EOF within the drain grace period.
    pub output_incomplete: bool,
    /// What happened to the process tree.
    pub cleanup: CleanupOutcome,
    /// Host-measured resource accounting, where available.
    pub accounting: ExecutionAccounting,
    /// What the host could actually enforce for this execution.
    pub enforcement: containment::ContainmentCapabilities,
    /// What filesystem and network isolation was applied.
    pub isolation: IsolationCapabilities,
    /// Digest of the applied isolation policy (never its paths).
    pub isolation_policy_digest: String,
    /// Who approved this execution.
    pub approval: ApprovalEvidence,
    /// The request this execution was authorized for, when one applied.
    pub binding: Option<ExecutionBinding>,
    /// Total bytes left in the workspace, measured when a limit is set.
    pub workspace_bytes: Option<u64>,
    /// The workspace storage limit was exceeded (resource exhaustion).
    pub workspace_exceeded: bool,
}

/// Digest-only binding of an execution to the request that authorized it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ExecutionBinding {
    /// SHA-256 of the workspace identity (the identity itself is not stored).
    pub workspace_digest: String,
    /// The source snapshot identity. By contract it is already a digest.
    pub snapshot_digest: String,
    /// The fingerprint of the authorized request.
    pub request_fingerprint: String,
}

impl ProcessReceipt {
    /// One compact line with no content, path or environment value.
    pub fn summary(&self) -> String {
        format!(
            "op={} program={} args={} status={} exit={} duration_ms={} stdout={}B/{}B stderr={}B/{}B truncated={} incomplete={} cleanup={}",
            self.operation_id,
            self.program,
            self.argument_count,
            self.status.label(),
            self.exit.label(),
            self.duration_ms,
            self.stdout_kept,
            self.stdout_bytes,
            self.stderr_kept,
            self.stderr_bytes,
            self.truncated,
            self.output_incomplete,
            self.cleanup.label()
        )
    }
}

/// The result of one finished execution: bounded output plus the receipt.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ProcessOutcome {
    pub operation_id: String,
    pub status: ProcessStatus,
    pub exit: ExitKind,
    pub stdout: StreamOutput,
    pub stderr: StreamOutput,
    pub receipt: ProcessReceipt,
}

impl ProcessOutcome {
    /// Whether a verification program passed: exit 0 with complete output and
    /// no resource exhaustion.
    pub fn is_success(&self) -> bool {
        self.status.is_success()
            && !self.stdout.truncated()
            && !self.stderr.truncated()
            && !self.receipt.output_incomplete
            && !self.receipt.workspace_exceeded
    }

    /// One-line status for a terminal or a log.
    pub fn summary(&self) -> String {
        self.receipt.summary()
    }
}

/// Execute a host-selected program inside an authorized disposable tree.
///
/// No shell is involved: the program and each argument are passed to the
/// operating system exactly as given. The child gets the sanitized
/// environment, the disposable working directory and closed-or-fed stdin.
/// stdout and stderr are drained concurrently by two reader threads, so a
/// child that writes heavily to one stream can never block on the other.
///
/// The wait races the deadline and the cancellation token. Stopping the run
/// terminates the whole contained process tree (a job object on Windows, a
/// process group on Unix), and the tree is terminated after a normal exit
/// too, so background descendants never survive. Isolation requested through
/// [`ProcessSpec::isolation`] is enforced or refused before anything starts.
pub fn run_process(
    spec: &ProcessSpec,
    working_directory: &DisposableDir,
    cancel: &Cancellation,
) -> Result<ProcessOutcome, ProcessError> {
    run_process_with_id(spec, working_directory, cancel, new_operation_id())
}

/// Like [`run_process`] but with a caller-supplied operation identity.
pub fn run_process_with_id(
    spec: &ProcessSpec,
    working_directory: &DisposableDir,
    cancel: &Cancellation,
    operation_id: impl Into<String>,
) -> Result<ProcessOutcome, ProcessError> {
    run_contained(
        spec,
        working_directory.work(),
        cancel,
        operation_id.into(),
        ApprovalEvidence::HostTrusted,
        None,
    )
}

/// Run a process only after checking an execution approval.
///
/// The spec must be exactly the process the request describes: an approval for
/// one command never runs another. A denied, stale, revoked or mismatched
/// approval returns [`ProcessError::Denied`] and nothing starts. The receipt
/// records the approval identity and a digest-only binding to the request.
pub fn run_authorized(
    authority: &ExecutionAuthority,
    request: &ExecutionRequest,
    grant: Option<&mut ExecutionGrant>,
    spec: &ProcessSpec,
    working_directory: &Path,
    cancel: &Cancellation,
) -> Result<ProcessOutcome, ProcessError> {
    // An approval must cover everything the child will see. An unfrozen
    // environment could still change between approval and spawn.
    if !spec.environment_is_frozen() {
        return Err(ProcessError::InvalidSpec {
            message: String::from(
                "an authorized execution requires an environment frozen before approval",
            ),
        });
    }
    if !request_matches_spec(request, spec, working_directory) {
        return Err(ProcessError::InvalidSpec {
            message: String::from("the execution request does not describe this process"),
        });
    }
    let outcome = authority.authorize(request, grant);
    let authorized = match outcome {
        AuthorizationOutcome::Authorized(authorized) => authorized,
        AuthorizationOutcome::Denied(reason) => return Err(ProcessError::Denied(reason)),
    };
    let approval = ApprovalEvidence::Authorized {
        grant_id: authorized.grant_id().to_string(),
        scope: authorized.scope(),
    };
    let binding = ExecutionBinding {
        workspace_digest: sha256_hex(request.workspace_id().as_bytes()),
        snapshot_digest: request.snapshot_digest().to_string(),
        request_fingerprint: authorized.fingerprint().to_string(),
    };
    run_contained(
        spec,
        working_directory,
        cancel,
        new_operation_id(),
        approval,
        Some(binding),
    )
}

/// Whether the spec is exactly the process the request names.
fn request_matches_spec(
    request: &ExecutionRequest,
    spec: &ProcessSpec,
    working_directory: &Path,
) -> bool {
    let effective_environment = spec.effective_environment_digest();
    let stdin = StdinBinding::of(spec.stdin_bytes());
    request.executable() == spec.program()
        && request.arguments() == spec.arguments()
        && request.limits() == spec.process_limits()
        && request.isolation() == spec.isolation_policy()
        && request.working_directory() == working_directory
        && request.environment().values() == spec.environment()
        && request.effective_environment_digest() == Some(effective_environment.as_str())
        && request.stdin_binding() == &stdin
}

fn run_contained(
    spec: &ProcessSpec,
    working_directory: &Path,
    cancel: &Cancellation,
    operation_id: String,
    approval: ApprovalEvidence,
    binding: Option<ExecutionBinding>,
) -> Result<ProcessOutcome, ProcessError> {
    spec.validate()?;
    if cancel.is_cancelled() {
        return Err(ProcessError::Cancelled);
    }
    let program_label = spec
        .program
        .file_name()
        .map(|name| name.to_string_lossy().into_owned())
        .unwrap_or_else(|| spec.program.to_string_lossy().into_owned());

    // Isolation is decided before the command exists: an unenforceable
    // policy is a typed refusal, never a silently unrestricted run.
    let plan = sandbox::prepare(
        &spec.isolation,
        &spec.program,
        &spec.args,
        working_directory,
    )?;

    let mut environment = spec.effective_environment();
    if spec.isolation.requires_filesystem_isolation() {
        // A confined child must not inherit the user's home or temp:
        // credential files live there. Both are redirected into the
        // workspace, and toolchains are passed as explicit read-only inputs.
        let home = working_directory.join(".home");
        let temp = working_directory.join(".tmp");
        for directory in [&home, &temp] {
            std::fs::create_dir_all(directory).map_err(|error| ProcessError::WorkingDirectory {
                message: format!("could not create {}: {error}", directory.display()),
            })?;
        }
        for name in ["HOME", "USERPROFILE"] {
            environment.insert(String::from(name), home.display().to_string());
        }
        for name in ["TMP", "TEMP", "TMPDIR"] {
            environment.insert(String::from(name), temp.display().to_string());
        }
    }

    let mut command = std::process::Command::new(&plan.program);
    command
        .args(&plan.arguments)
        .current_dir(working_directory)
        .env_clear()
        .envs(environment)
        .stdin(if spec.stdin.is_some() {
            Stdio::piped()
        } else {
            Stdio::null()
        })
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    #[cfg(unix)]
    apply_unix_limits(&mut command, &spec.limits);
    #[cfg(unix)]
    if let Some(pre_exec) = plan.pre_exec {
        use std::os::unix::process::CommandExt;
        // The closure only makes syscalls (unshare, landlock, prctl).
        unsafe {
            command.pre_exec(pre_exec);
        }
    }

    // Where the backend needs it (Windows), the child is created suspended so
    // containment is attached before it executes one instruction.
    containment::prepare_spawn(&mut command);
    let started = Instant::now();
    let isolation_required = spec.isolation.is_isolated();
    let mut child: Child = command.spawn().map_err(|error| {
        // A failure between fork and exec while applying isolation is a
        // refusal of that isolation, not a generic spawn error - and nothing
        // ran. Any other failure is reported as it is.
        let isolation_failed = isolation_required
            && matches!(
                error.kind(),
                std::io::ErrorKind::Unsupported | std::io::ErrorKind::PermissionDenied
            );
        if isolation_failed {
            ProcessError::Unsupported {
                what: String::from("the requested isolation"),
                reason: format!("could not be applied on this host: {error}"),
            }
        } else {
            ProcessError::Spawn {
                program: program_label.clone(),
                message: error.to_string(),
            }
        }
    })?;
    // Attach before anything else touches the child: no descendant can be
    // created outside the containment backend.
    let containment = Containment::attach(&mut child, &spec.limits)?;

    // Feed stdin from a small thread so a child that never reads it cannot
    // deadlock the runner. The writer ends on EOF, on a broken pipe or when
    // the child is killed; the join after the reap is therefore bounded.
    let stdin_writer = spec
        .stdin
        .clone()
        .zip(child.stdin.take())
        .map(|(bytes, mut piped)| {
            std::thread::spawn(move || {
                piped.write_all(&bytes).ok();
                // Closing the pipe signals EOF to the child.
                drop(piped);
            })
        });

    let limits = DrainLimits {
        cap: spec.limits.max_stream_bytes,
    };
    let stdout_handle = DrainHandle::spawn(child.stdout.take(), limits);
    let stderr_handle = DrainHandle::spawn(child.stderr.take(), limits);

    let deadline = spec.limits.timeout.map(|timeout| started + timeout);
    let mut stopped: Option<ExitKind> = None;
    let raw_status: ExitStatus = loop {
        if cancel.is_cancelled() {
            stopped = Some(ExitKind::Cancelled);
            break terminate_and_wait(&containment, &mut child)?;
        }
        if deadline.is_some_and(|deadline| Instant::now() >= deadline) {
            stopped = Some(ExitKind::TimedOut);
            break terminate_and_wait(&containment, &mut child)?;
        }
        match child.try_wait() {
            Ok(Some(status)) => break status,
            Ok(None) => {}
            Err(error) => {
                return Err(ProcessError::Io {
                    message: format!("could not wait for the child: {error}"),
                })
            }
        }
        let nap = match deadline {
            Some(deadline) => POLL.min(deadline.saturating_duration_since(Instant::now())),
            None => POLL,
        };
        if !nap.is_zero() {
            std::thread::sleep(nap);
        }
    };
    let duration_ms = started.elapsed().as_millis() as u64;

    // Terminate anything the child left behind (a tree kill in every case,
    // not only after a timeout) and record honestly what the backend saw.
    let cleanup = containment.finish(stopped.is_some());
    let accounting = containment.accounting();

    if let Some(writer) = stdin_writer {
        writer.join().ok();
    }
    // The child is reaped, so its pipe ends are closed; the drains finish at
    // EOF. A descendant that still holds a pipe only costs the grace period.
    let stdout = stream_output(stdout_handle.finish(DRAIN_GRACE));
    let stderr = stream_output(stderr_handle.finish(DRAIN_GRACE));

    let exit = stopped.unwrap_or_else(|| exit_kind(&raw_status));
    let status = match exit {
        ExitKind::TimedOut => ProcessStatus::TimedOut,
        ExitKind::Cancelled => ProcessStatus::Cancelled,
        ExitKind::Exited(0) => ProcessStatus::Succeeded,
        ExitKind::Exited(_) | ExitKind::Signaled(_) => ProcessStatus::Failed,
    };
    let truncated = stdout.truncated() || stderr.truncated();
    let output_incomplete = stdout.incomplete() || stderr.incomplete();
    let workspace_bytes = spec
        .limits
        .max_workspace_bytes
        .map(|_| directory_bytes(working_directory));
    let workspace_exceeded = matches!(
        (workspace_bytes, spec.limits.max_workspace_bytes),
        (Some(actual), Some(limit)) if actual > limit
    );
    let receipt = ProcessReceipt {
        operation_id: operation_id.clone(),
        program: program_label,
        argument_count: spec.args.len(),
        status,
        exit,
        exit_code: match exit {
            ExitKind::Exited(code) => Some(code),
            _ => None,
        },
        duration_ms,
        stdout_bytes: stdout.total(),
        stdout_kept: stdout.kept(),
        stdout_digest: stdout.digest().to_string(),
        stderr_bytes: stderr.total(),
        stderr_kept: stderr.kept(),
        stderr_digest: stderr.digest().to_string(),
        truncated,
        output_incomplete,
        cleanup,
        accounting,
        enforcement: containment.capabilities(),
        isolation: plan.applied,
        isolation_policy_digest: plan.policy_digest,
        approval,
        binding,
        workspace_bytes,
        workspace_exceeded,
    };
    Ok(ProcessOutcome {
        operation_id,
        status,
        exit,
        stdout,
        stderr,
        receipt,
    })
}

/// A host-registered verification program.
///
/// This is the integration boundary with the verify phase of the edit
/// workflow (ADR 0017, ADR 0018): only the host constructs one, from a
/// trusted executable and an explicit argument vector. Nothing in this type
/// can be produced from model output, a proposal, or a tool-call argument -
/// the model may propose an edit, but never the command that checks it.
///
/// A future verify step binds the outcome to the proposal it checked:
///
/// 1. prepare the proposal ([`crate::tools::edit::prepare`]) and get the
///    owner's decision ([`crate::agent::patch_review`]);
/// 2. apply the approved bytes, or stage them in a disposable copy;
/// 3. run the registered program in a [`DisposableDir`] over that copy;
/// 4. attach the [`ProcessOutcome`] receipt to the proposal as evidence.
///
/// The receipt is evidence, not approval: a passing program never widens
/// what the owner authorized.
#[derive(Debug, Clone)]
pub struct VerificationProgram {
    name: String,
    spec: ProcessSpec,
}

impl VerificationProgram {
    /// Register a trusted program. The specification is validated now, so a
    /// malformed command fails at configuration time, not mid-run.
    pub fn register(name: impl Into<String>, spec: ProcessSpec) -> Result<Self, ProcessError> {
        let name = name.into();
        if name.trim().is_empty() {
            return Err(ProcessError::InvalidSpec {
                message: String::from("a verification program needs a name"),
            });
        }
        spec.validate()?;
        Ok(Self { name, spec })
    }

    pub fn name(&self) -> &str {
        &self.name
    }

    pub fn spec(&self) -> &ProcessSpec {
        &self.spec
    }
}

/// Run a registered verification program in a disposable tree.
///
/// Identical to [`run_process`] with the program's own limits and identity;
/// kept as a named entry point so the integration boundary is explicit.
pub fn run_verification(
    program: &VerificationProgram,
    working_directory: &DisposableDir,
    cancel: &Cancellation,
) -> Result<ProcessOutcome, ProcessError> {
    run_process(&program.spec, working_directory, cancel)
}

fn terminate_and_wait(
    containment: &Containment,
    child: &mut Child,
) -> Result<ExitStatus, ProcessError> {
    // Kill the whole tree; the child is part of it. Waiting then reaps it.
    containment.terminate();
    child.wait().map_err(|error| ProcessError::Io {
        message: format!("could not reap the child: {error}"),
    })
}

/// Process-group creation and hard rlimits for a Unix child.
///
/// The process group makes the child the leader of a group no other process
/// belongs to, so a group kill can never reach an unrelated system process.
/// The rlimits are applied between fork and exec, where only
/// async-signal-safe calls are allowed.
#[cfg(unix)]
fn apply_unix_limits(command: &mut std::process::Command, limits: &ProcessLimits) {
    use std::os::unix::process::CommandExt;
    command.process_group(0);
    let limits = limits.clone();
    unsafe {
        command.pre_exec(move || {
            let set = |resource: libc::c_int, soft: u64, hard: u64| -> std::io::Result<()> {
                let limit = libc::rlimit {
                    rlim_cur: soft as libc::rlim_t,
                    rlim_max: hard as libc::rlim_t,
                };
                // The resource type is u32 on Linux and i32 on macOS/BSD.
                if libc::setrlimit(resource as _, &limit) != 0 {
                    return Err(std::io::Error::last_os_error());
                }
                Ok(())
            };
            if let Some(cpu) = limits.max_cpu_time {
                let seconds = cpu.as_secs().max(1);
                // SIGXCPU at the soft limit, SIGKILL one second later.
                set(libc::RLIMIT_CPU as libc::c_int, seconds, seconds + 1)?;
            }
            if let Some(memory) = limits.max_memory_bytes {
                // macOS cannot lower RLIMIT_AS (reported unavailable there).
                if !cfg!(target_os = "macos") {
                    set(libc::RLIMIT_AS as libc::c_int, memory, memory)?;
                }
            }
            if let Some(processes) = limits.max_processes {
                set(
                    libc::RLIMIT_NPROC as libc::c_int,
                    processes as u64,
                    processes as u64,
                )?;
            }
            if let Some(bytes) = limits.max_file_bytes {
                set(libc::RLIMIT_FSIZE as libc::c_int, bytes, bytes)?;
            }
            Ok(())
        });
    }
}

fn exit_kind(status: &ExitStatus) -> ExitKind {
    match status.code() {
        Some(code) => ExitKind::Exited(code),
        #[cfg(unix)]
        None => {
            use std::os::unix::process::ExitStatusExt;
            ExitKind::Signaled(status.signal().unwrap_or(0))
        }
        #[cfg(not(unix))]
        None => ExitKind::Exited(-1),
    }
}

/// Total bytes of regular files under `root`, without following links.
///
/// Used for workspace storage accounting: a symlink is measured as the link
/// itself, never as its target, and an unreadable entry is skipped rather than
/// failing the whole run.
pub fn directory_bytes(root: &Path) -> u64 {
    let mut total = 0;
    let mut stack = vec![root.to_path_buf()];
    while let Some(directory) = stack.pop() {
        let Ok(entries) = std::fs::read_dir(&directory) else {
            continue;
        };
        for entry in entries.flatten() {
            let Ok(metadata) = entry.metadata() else {
                continue;
            };
            if metadata.is_dir() {
                stack.push(entry.path());
            } else if metadata.is_file() {
                total += metadata.len();
            }
        }
    }
    total
}

fn stream_output(drained: Drained) -> StreamOutput {
    StreamOutput {
        digest: sha256_hex(&drained.bytes),
        kept: drained.bytes.len() as u64,
        bytes: drained.bytes,
        total: drained.total,
        truncated: drained.truncated,
        incomplete: drained.incomplete,
    }
}

/// Unique execution identity: process, counter and clock.
pub fn new_operation_id() -> String {
    static COUNTER: AtomicU64 = AtomicU64::new(1);
    let counter = COUNTER.fetch_add(1, Ordering::SeqCst);
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|duration| duration.as_nanos())
        .unwrap_or(0);
    format!("exec-{:x}-{counter}-{nanos:x}", std::process::id())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_allowlisted_name_is_a_valid_variable() {
        for name in ENV_ALLOWLIST {
            assert!(valid_env_name(name), "{name}");
        }
        assert!(!valid_env_name(""));
        assert!(!valid_env_name("A=B"));
        assert!(!valid_env_name("=C:"));
        assert!(!valid_env_name("A\0B"));
        assert!(!valid_env_name("A\nB"));
        // Windows-style names are legitimate; the old alnum-only rule
        // rejected the very variable that toolchain discovery needs.
        assert!(valid_env_name("ProgramFiles(x86)"));
        assert!(valid_env_name("1_RECALL"));
    }

    #[test]
    fn specs_reject_shell_like_and_malformed_input() {
        assert!(matches!(
            ProcessSpec::new("").validate(),
            Err(ProcessError::InvalidSpec { .. })
        ));
        assert!(matches!(
            ProcessSpec::new("bin/program").validate(),
            Err(ProcessError::InvalidSpec { .. })
        ));
        assert!(ProcessSpec::new("program").validate().is_ok());
        assert!(matches!(
            ProcessSpec::new("program").arg("a\0b").validate(),
            Err(ProcessError::InvalidSpec { .. })
        ));
        assert!(matches!(
            ProcessSpec::new("program").env("A=B", "x").validate(),
            Err(ProcessError::InvalidSpec { .. })
        ));
        let limits = ProcessLimits::defaults();
        assert!(matches!(
            ProcessSpec::new("program")
                .stdin(vec![b'x'; limits.max_stdin_bytes + 1])
                .limits(limits)
                .validate(),
            Err(ProcessError::InvalidSpec { .. })
        ));
    }

    #[test]
    fn arguments_are_kept_separate_and_verbatim() {
        let spec = ProcessSpec::new("program")
            .arg("one; two")
            .args(["three && four", "five"]);
        assert_eq!(
            spec.arguments(),
            ["one; two", "three && four", "five"].map(String::from)
        );
    }

    #[test]
    fn spec_display_and_debug_omit_argument_values() {
        let spec = ProcessSpec::new("program").arg("--secret-value");
        assert!(!spec.to_string().contains("--secret-value"));
        assert!(!format!("{spec:?}").contains("--secret-value"));
        assert!(spec.describe(Path::new("work")).contains("--secret-value"));
    }

    #[test]
    fn operation_ids_are_unique() {
        let first = new_operation_id();
        let second = new_operation_id();
        assert_ne!(first, second);
        assert!(first.starts_with("exec-"));
    }

    #[test]
    fn disposable_dirs_are_isolated_and_removed_on_drop() {
        let dir = DisposableDir::new().unwrap();
        let root = dir.root().to_path_buf();
        dir.write("nested.txt", b"data").unwrap();
        assert_eq!(dir.read("nested.txt").unwrap(), b"data");
        assert!(root.is_dir());
        drop(dir);
        assert!(!root.exists());
    }

    #[test]
    fn stdin_is_bound_by_presence_length_and_digest() {
        let dir = DisposableDir::new().unwrap();
        let spec = ProcessSpec::new("program")
            .stdin(b"secret input")
            .freeze_environment();
        let request = ExecutionRequest::for_spec(
            "project",
            "snapshot",
            &spec,
            &dir,
            ExecutionOperation::Other,
        );
        let binding = request.stdin_binding();
        assert!(binding.is_present());
        assert_eq!(binding.length(), 12);
        assert_eq!(binding.digest(), sha256_hex(b"secret input"));
        // The binding commits to the bytes without storing them.
        assert!(!format!("{binding:?}").contains("secret input"));

        // The same command with different input is not the approved process -
        // even when the length is identical.
        let other = ProcessSpec::new("program")
            .stdin(b"other input!")
            .freeze_environment();
        assert!(!request_matches_spec(&request, &other, dir.work()));
        // Nor is it the same command without input.
        let closed = ProcessSpec::new("program").freeze_environment();
        assert!(!request_matches_spec(&request, &closed, dir.work()));
        // The exact spec still matches.
        assert!(request_matches_spec(&request, &spec, dir.work()));
    }

    #[test]
    fn the_effective_environment_is_frozen_before_approval() {
        let first = ProcessSpec::new("program").freeze_environment();
        let second = ProcessSpec::new("program").freeze_environment();
        assert!(first.environment_is_frozen());
        assert_eq!(
            first.effective_environment_digest(),
            second.effective_environment_digest()
        );
        let changed = ProcessSpec::new("program")
            .env("RECALL_TEST_EXTRA", "a-value")
            .freeze_environment();
        assert_ne!(
            first.effective_environment_digest(),
            changed.effective_environment_digest()
        );
        // The identity is digests, never values.
        assert!(!changed.effective_environment_digest().contains("a-value"));
        // Freezing is idempotent.
        assert_eq!(
            changed.effective_environment_digest(),
            changed
                .clone()
                .freeze_environment()
                .effective_environment_digest()
        );
    }

    #[test]
    fn an_authorized_execution_requires_a_frozen_environment() {
        let dir = DisposableDir::new().unwrap();
        let spec = ProcessSpec::new("recall-definitely-not-a-real-program");
        let request = ExecutionRequest::for_spec(
            "project",
            "snapshot",
            &spec,
            &dir,
            ExecutionOperation::Other,
        );
        let authority = ExecutionAuthority::new();
        let mut grant = authority.approve_once(&request);
        assert!(matches!(
            run_authorized(
                &authority,
                &request,
                Some(&mut grant),
                &spec,
                dir.work(),
                &Cancellation::new()
            ),
            Err(ProcessError::InvalidSpec { .. })
        ));
    }

    #[test]
    fn verification_programs_are_registered_and_validated() {
        let program = VerificationProgram::register("demo", ProcessSpec::new("program")).unwrap();
        assert_eq!(program.name(), "demo");
        assert!(VerificationProgram::register("", ProcessSpec::new("program")).is_err());
        assert!(VerificationProgram::register("x", ProcessSpec::new("")).is_err());
    }
}
