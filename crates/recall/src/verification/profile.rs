//! Host-owned verification profiles.
//!
//! The model may ask for a capability ("compile this", "run the tests"); it
//! never supplies a program, an argument, an environment variable or a working
//! directory. This module owns the mapping from a capability to an exact,
//! host-built [`ProcessSpec`], the toolchain it was discovered from, and the
//! frozen identity the owner approves (ADR 0018, ADR 0020).
//!
//! Rust is the mandatory end-to-end profile. Its programs are `cargo`
//! subcommands with fixed arguments; project-controlled build scripts,
//! procedural macros and test code are still executable code, so the profile
//! declares the isolation it requests and the caller decides whether that
//! isolation is enforceable before anything runs.
//!
//! Discovery is explicit and platform-aware: `cargo` and `rustc` are found on
//! the controlled `PATH`, their versions are observed by running them once in a
//! disposable directory, and the resulting identity (paths and version
//! strings) is bound into the approval. Nothing is installed and no network
//! access is initiated.

use crate::process_runtime::{
    run_process, DisposableDir, IsolationCapabilities, IsolationPolicy, ProcessLimits, ProcessSpec,
};
use crate::sha256::sha256_hex;
use crate::tools::Cancellation;
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::time::Duration;

/// What the model may ask for. Names are the only thing it can produce.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum VerificationCapability {
    /// Type-check without producing binaries.
    Check,
    /// Compile.
    Build,
    /// Compile the test harness and run the test suite.
    Test,
    /// Check formatting (`cargo fmt --check`).
    Format,
    /// Static analysis with warnings denied (`cargo clippy`).
    Lint,
}

impl VerificationCapability {
    pub const ALL: [VerificationCapability; 5] = [
        VerificationCapability::Check,
        VerificationCapability::Build,
        VerificationCapability::Test,
        VerificationCapability::Format,
        VerificationCapability::Lint,
    ];

    pub fn label(self) -> &'static str {
        match self {
            VerificationCapability::Check => "compile check",
            VerificationCapability::Build => "build",
            VerificationCapability::Test => "tests",
            VerificationCapability::Format => "formatting",
            VerificationCapability::Lint => "lint",
        }
    }

    /// The stable name a model uses in a tool call.
    pub fn name(self) -> &'static str {
        match self {
            VerificationCapability::Check => "check",
            VerificationCapability::Build => "build",
            VerificationCapability::Test => "test",
            VerificationCapability::Format => "format",
            VerificationCapability::Lint => "lint",
        }
    }

    pub fn parse(name: &str) -> Option<Self> {
        Self::ALL
            .into_iter()
            .find(|capability| capability.name() == name)
    }

    pub fn operation(self) -> crate::process_runtime::ExecutionOperation {
        use crate::process_runtime::ExecutionOperation;
        match self {
            VerificationCapability::Check => ExecutionOperation::TypeCheck,
            VerificationCapability::Build => ExecutionOperation::Build,
            VerificationCapability::Test => ExecutionOperation::Test,
            VerificationCapability::Format => ExecutionOperation::Format,
            VerificationCapability::Lint => ExecutionOperation::Lint,
        }
    }

    /// Whether the program emits cargo's JSON message stream.
    pub fn emits_cargo_json(self) -> bool {
        !matches!(self, VerificationCapability::Format)
    }
}

/// How much isolation a profile requests.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum IsolationMode {
    /// The host-trusted default: no filesystem confinement, network
    /// inherited. Only for a project the owner already trusts.
    TrustedHost,
    /// Workspace-confined filesystem and denied network. Refused where the
    /// host cannot enforce it.
    Confined,
}

impl IsolationMode {
    pub fn label(self) -> &'static str {
        match self {
            IsolationMode::TrustedHost => "trusted host (no confinement)",
            IsolationMode::Confined => "confined",
        }
    }
}

/// Why a toolchain could not be discovered.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ToolchainError {
    /// No `cargo` on the controlled `PATH`.
    CargoNotFound,
    /// A tool was found but could not be started or reported failure.
    Probe { program: String, message: String },
}

impl ToolchainError {
    pub fn label(&self) -> &'static str {
        match self {
            ToolchainError::CargoNotFound => "cargo not found",
            ToolchainError::Probe { .. } => "toolchain probe failed",
        }
    }
}

impl std::fmt::Display for ToolchainError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            ToolchainError::CargoNotFound => {
                write!(f, "cargo was not found on the controlled PATH")
            }
            ToolchainError::Probe { program, message } => {
                write!(f, "could not query {program}: {message}")
            }
        }
    }
}

impl std::error::Error for ToolchainError {}

/// The resolved toolchain an approval is bound to.
///
/// Paths are stored so the exact program is identifiable, but
/// [`ToolchainIdentity::digest`] is what verification evidence carries.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ToolchainIdentity {
    cargo: PathBuf,
    rustc: Option<PathBuf>,
    cargo_version: String,
    rustc_version: Option<String>,
    cargo_home: Option<PathBuf>,
    rustup_home: Option<PathBuf>,
}

impl ToolchainIdentity {
    /// Find the toolchain and observe its versions. Two short host-owned
    /// probes run in a disposable directory; no project code is involved.
    pub fn discover() -> Result<Self, ToolchainError> {
        let cargo = find_program("cargo").ok_or(ToolchainError::CargoNotFound)?;
        let cargo = resolve(&cargo);
        let cargo_version = probe(&cargo, &["--version"])?;
        let rustc = find_program("rustc").map(|path| resolve(&path));
        let rustc_version = match &rustc {
            Some(rustc) => Some(probe(rustc, &["--version"])?),
            None => None,
        };
        let home = home_directory();
        let cargo_home = std::env::var_os("CARGO_HOME")
            .map(PathBuf::from)
            .or_else(|| home.as_ref().map(|home| home.join(".cargo")))
            .filter(|path| path.is_dir());
        let rustup_home = std::env::var_os("RUSTUP_HOME")
            .map(PathBuf::from)
            .or_else(|| home.as_ref().map(|home| home.join(".rustup")))
            .filter(|path| path.is_dir());
        Ok(Self {
            cargo,
            rustc,
            cargo_version,
            rustc_version,
            cargo_home,
            rustup_home,
        })
    }

    pub fn cargo(&self) -> &Path {
        &self.cargo
    }

    pub fn rustc(&self) -> Option<&Path> {
        self.rustc.as_deref()
    }

    pub fn cargo_version(&self) -> &str {
        &self.cargo_version
    }

    pub fn rustc_version(&self) -> Option<&str> {
        self.rustc_version.as_deref()
    }

    pub fn cargo_home(&self) -> Option<&Path> {
        self.cargo_home.as_deref()
    }

    pub fn rustup_home(&self) -> Option<&Path> {
        self.rustup_home.as_deref()
    }

    /// Content-free identity: paths and observed versions hashed.
    pub fn digest(&self) -> String {
        let mut text = String::new();
        text.push_str(&format!(
            "cargo={}|{}\n",
            self.cargo.display(),
            self.cargo_version
        ));
        if let Some(rustc) = &self.rustc {
            text.push_str(&format!(
                "rustc={}|{}\n",
                rustc.display(),
                self.rustc_version.as_deref().unwrap_or("unknown")
            ));
        }
        if let Some(home) = &self.cargo_home {
            text.push_str(&format!("cargo_home={}\n", home.display()));
        }
        if let Some(home) = &self.rustup_home {
            text.push_str(&format!("rustup_home={}\n", home.display()));
        }
        sha256_hex(text.as_bytes())
    }

    /// Owner-facing description; paths and versions, never secrets.
    pub fn describe(&self) -> String {
        let mut lines = vec![
            format!("cargo: {}", self.cargo.display()),
            format!("cargo version: {}", self.cargo_version),
        ];
        if let Some(rustc) = &self.rustc {
            lines.push(format!("rustc: {}", rustc.display()));
        }
        if let Some(version) = &self.rustc_version {
            lines.push(format!("rustc version: {version}"));
        }
        lines.join("\n")
    }
}

fn find_program(name: &str) -> Option<PathBuf> {
    let path = std::env::var_os("PATH")?;
    let candidates: Vec<String> = if cfg!(windows) {
        vec![format!("{name}.exe"), name.to_string()]
    } else {
        vec![name.to_string()]
    };
    for directory in std::env::split_paths(&path) {
        for candidate in &candidates {
            let path = directory.join(candidate);
            if path.is_file() {
                return Some(path);
            }
        }
    }
    None
}

/// Make a discovered program absolute without resolving links.
///
/// Canonicalizing would be wrong: on many Unix installs `cargo` is a symlink
/// to the multi-call `rustup` binary, which chooses its behavior from the name
/// it was invoked as. Resolving the link would run `rustup check --offline`
/// instead of `cargo check --offline`. The invoked path (and therefore the
/// program name) is kept exactly.
fn resolve(path: &Path) -> PathBuf {
    std::path::absolute(path).unwrap_or_else(|_| path.to_path_buf())
}

fn home_directory() -> Option<PathBuf> {
    if cfg!(windows) {
        std::env::var_os("USERPROFILE").map(PathBuf::from)
    } else {
        std::env::var_os("HOME").map(PathBuf::from)
    }
}

/// Run one host-owned tool with `--version` in a disposable tree.
fn probe(program: &Path, arguments: &[&str]) -> Result<String, ToolchainError> {
    let dir = DisposableDir::new().map_err(|error| ToolchainError::Probe {
        program: program.display().to_string(),
        message: error.to_string(),
    })?;
    let spec = ProcessSpec::new(program)
        .args(arguments.iter().copied())
        .limits(ProcessLimits::defaults().with_timeout(Duration::from_secs(15)));
    let outcome =
        run_process(&spec, &dir, &Cancellation::new()).map_err(|error| ToolchainError::Probe {
            program: program.display().to_string(),
            message: error.to_string(),
        })?;
    if !outcome.status.is_success() {
        return Err(ToolchainError::Probe {
            program: program.display().to_string(),
            message: format!("exited with {}", outcome.exit.label()),
        });
    }
    Ok(outcome.stdout.text().trim().to_string())
}

/// One host-selected stage of a verification plan.
#[derive(Debug, Clone)]
pub struct PlannedStage {
    pub capability: VerificationCapability,
    /// The exact process the owner approves. Environment frozen.
    pub spec: ProcessSpec,
    /// `program:digest-of-arguments` - no argument text in evidence.
    pub program_identity: String,
}

/// The exact set of programs a verification request will run.
#[derive(Debug, Clone)]
pub struct VerificationPlan {
    pub profile: String,
    pub stages: Vec<PlannedStage>,
    pub isolation: IsolationPolicy,
    pub isolation_mode: IsolationMode,
    /// What the host can really enforce for the requested isolation.
    pub isolation_capabilities: IsolationCapabilities,
}

impl VerificationPlan {
    pub fn capabilities(&self) -> Vec<VerificationCapability> {
        self.stages.iter().map(|stage| stage.capability).collect()
    }

    /// Digest of every program, argument vector, isolation request and limit
    /// in the plan: an approval for one plan never covers another.
    pub fn digest(&self) -> String {
        let mut text = format!("profile={}\n", self.profile);
        for stage in &self.stages {
            text.push_str(&format!(
                "stage={} program={} args={:?} limits={} isolation={}\n",
                stage.capability.name(),
                stage.spec.program().display(),
                stage.spec.arguments(),
                stage.spec.process_limits().binding_text(),
                self.isolation.binding_text()
            ));
        }
        sha256_hex(text.as_bytes())
    }

    /// Owner-facing lines: exact programs and arguments, the operation, the
    /// limits and the isolation guarantees.
    pub fn describe(&self) -> Vec<String> {
        let mut lines = vec![format!(
            "profile: {} · isolation: {} · enforced: {}",
            self.profile,
            self.isolation_mode.label(),
            self.isolation_capabilities.summary()
        )];
        for stage in &self.stages {
            lines.push(format!("[{}]", stage.capability.label()));
            lines.push(format!("program: {}", stage.spec.program().display()));
            lines.push(format!("arguments: {:?}", stage.spec.arguments()));
            lines.push(format!(
                "limits: {}",
                limits_line(stage.spec.process_limits())
            ));
        }
        lines
    }
}

fn limits_line(limits: &ProcessLimits) -> String {
    let mut parts = Vec::new();
    if let Some(timeout) = limits.timeout {
        parts.push(format!("{}s wall clock", timeout.as_secs()));
    }
    parts.push(format!("{} KiB per stream", limits.max_stream_bytes / 1024));
    if let Some(processes) = limits.max_processes {
        parts.push(format!("{processes} processes"));
    }
    if let Some(memory) = limits.max_memory_bytes {
        parts.push(format!("{} MiB memory", memory / (1024 * 1024)));
    }
    if let Some(cpu) = limits.max_cpu_time {
        parts.push(format!("{}s CPU", cpu.as_secs()));
    }
    if let Some(workspace) = limits.max_workspace_bytes {
        parts.push(format!("{} MiB workspace", workspace / (1024 * 1024)));
    }
    parts.join(" · ")
}

/// A host-registered verification profile.
///
/// Nothing here is constructible from model output: the profile is created by
/// host code from a discovered toolchain, and every program and argument is
/// chosen by this module.
#[derive(Debug, Clone)]
pub struct VerificationProfile {
    name: String,
    language: &'static str,
    toolchain: ToolchainIdentity,
    isolation: IsolationPolicy,
    isolation_mode: IsolationMode,
    limits: ProcessLimits,
    environment: BTreeMap<String, String>,
}

impl VerificationProfile {
    /// The Rust profile.
    ///
    /// In confined mode the toolchain directories are explicit read-only
    /// inputs and the build happens only inside the disposable workspace.
    pub fn rust(toolchain: ToolchainIdentity, mode: IsolationMode) -> Self {
        let mut isolation = match mode {
            IsolationMode::TrustedHost => IsolationPolicy::trusted_host(),
            IsolationMode::Confined => IsolationPolicy::confined(),
        };
        if mode == IsolationMode::Confined {
            if let Some(directory) = toolchain.cargo().parent() {
                isolation = isolation.with_read_only(directory);
            }
            if let Some(directory) = toolchain.rustc().and_then(Path::parent) {
                isolation = isolation.with_read_only(directory);
            }
            if let Some(home) = toolchain.cargo_home() {
                isolation = isolation.with_read_only(home);
            }
            if let Some(home) = toolchain.rustup_home() {
                isolation = isolation.with_read_only(home);
            }
        }
        let mut environment = BTreeMap::new();
        environment.insert(String::from("CARGO_NET_OFFLINE"), String::from("true"));
        environment.insert(String::from("CARGO_TERM_COLOR"), String::from("never"));
        environment.insert(String::from("RUST_BACKTRACE"), String::from("0"));
        if let Some(home) = toolchain.cargo_home() {
            environment.insert(String::from("CARGO_HOME"), home.display().to_string());
        }
        if let Some(home) = toolchain.rustup_home() {
            environment.insert(String::from("RUSTUP_HOME"), home.display().to_string());
        }
        let limits = ProcessLimits::defaults()
            .with_timeout(Duration::from_secs(120))
            .with_stream_bytes(2 * 1024 * 1024)
            .with_memory_bytes(4 * 1024 * 1024 * 1024)
            .with_cpu_time(Duration::from_secs(300))
            .with_workspace_bytes(2 * 1024 * 1024 * 1024)
            .with_cleanup_deadline(Duration::from_secs(10));
        // A process-count cap is a hard per-job limit only on Windows. On Unix
        // RLIMIT_NPROC counts every process of the user, so a small cap would
        // break an ordinary cargo build on a busy machine - it is not set.
        #[cfg(windows)]
        let limits = limits.with_max_processes(64);
        Self {
            name: String::from("rust-cargo"),
            language: "rust",
            toolchain,
            isolation,
            isolation_mode: mode,
            limits,
            environment,
        }
    }

    /// The mode agent-generated code runs in unless the owner makes a separate,
    /// informed decision: enforced confinement, always. A host that cannot
    /// enforce it surfaces `Unsupported`; it is never silently downgraded.
    pub fn default_isolation_mode() -> IsolationMode {
        IsolationMode::Confined
    }

    /// Whether this host can really enforce both confinement guarantees.
    pub fn host_supports_confined() -> bool {
        let capabilities = crate::process_runtime::isolation_capabilities();
        capabilities.filesystem.is_available() && capabilities.network.is_available()
    }

    /// Rebuild this profile with a different isolation mode, keeping the same
    /// toolchain, limits and name. Only an explicit owner opt-in may ask for
    /// [`IsolationMode::TrustedHost`].
    pub fn with_isolation_mode(&self, mode: IsolationMode) -> Self {
        let mut next = Self::rust(self.toolchain.clone(), mode).with_limits(self.limits.clone());
        next.name = self.name.clone();
        next
    }

    /// Discover the toolchain and build the Rust profile for this host.
    pub fn discover_rust(mode: IsolationMode) -> Result<Self, ToolchainError> {
        Ok(Self::rust(ToolchainIdentity::discover()?, mode))
    }

    pub fn name(&self) -> &str {
        &self.name
    }

    pub fn language(&self) -> &'static str {
        self.language
    }

    pub fn toolchain(&self) -> &ToolchainIdentity {
        &self.toolchain
    }

    pub fn isolation_mode(&self) -> IsolationMode {
        self.isolation_mode
    }

    pub fn limits(&self) -> &ProcessLimits {
        &self.limits
    }

    /// Replace the resource envelope (tests use a tighter one).
    pub fn with_limits(mut self, limits: ProcessLimits) -> Self {
        self.limits = limits;
        self
    }

    /// Whether a project of this shape is supported at all: a Rust profile
    /// needs a `Cargo.toml` at the snapshot root.
    pub fn supports_project(&self, has_manifest: bool) -> bool {
        has_manifest
    }

    /// Map requested capability names to registered ones. Unknown names are
    /// an explicit error, never silently ignored.
    pub fn select(
        &self,
        requested: &[VerificationCapability],
    ) -> Result<Vec<VerificationCapability>, crate::verification::VerificationError> {
        Ok(VerificationCapability::ALL
            .into_iter()
            .filter(|capability| requested.contains(capability))
            .collect())
    }

    /// Build the exact plan for the selected capabilities.
    ///
    /// `has_lockfile` adds `--locked`, so cargo can never rewrite the lock
    /// file during verification; the argument is part of the approved plan.
    pub fn plan(
        &self,
        capabilities: &[VerificationCapability],
        has_lockfile: bool,
    ) -> Result<VerificationPlan, crate::verification::VerificationError> {
        let selected = self.select(capabilities)?;
        let mut stages = Vec::new();
        for capability in selected {
            let spec = self.stage_spec(capability, has_lockfile)?;
            let identity = format!(
                "{}:{}",
                spec.program()
                    .file_name()
                    .map(|name| name.to_string_lossy().into_owned())
                    .unwrap_or_else(|| spec.program().display().to_string()),
                sha256_hex(spec.arguments().join("\u{0}").as_bytes())
            );
            stages.push(PlannedStage {
                capability,
                spec,
                program_identity: identity,
            });
        }
        Ok(VerificationPlan {
            profile: self.name.clone(),
            stages,
            isolation: self.isolation.clone(),
            isolation_mode: self.isolation_mode,
            isolation_capabilities: crate::process_runtime::isolation_capabilities(),
        })
    }

    fn stage_spec(
        &self,
        capability: VerificationCapability,
        has_lockfile: bool,
    ) -> Result<ProcessSpec, crate::verification::VerificationError> {
        let arguments = stage_arguments(capability, has_lockfile);
        let mut spec = ProcessSpec::new(self.toolchain.cargo())
            .args(arguments)
            .limits(self.limits.clone())
            .isolation(self.isolation.clone());
        for (name, value) in &self.environment {
            spec = spec.env(name.clone(), value.clone());
        }
        Ok(spec.freeze_environment())
    }
}

/// The exact cargo argument vector for one capability.
///
/// Cargo's own options (`--offline`, `--message-format`, `--color`, `--locked`)
/// always precede the `--` separator: everything after it belongs to the lint
/// driver, which rejects cargo's options as its own ("unexpected argument").
/// A regression here turned a lint stage into an invalid invocation.
pub fn stage_arguments(capability: VerificationCapability, has_lockfile: bool) -> Vec<String> {
    let mut arguments: Vec<String> = match capability {
        VerificationCapability::Check => vec![String::from("check"), String::from("--offline")],
        VerificationCapability::Build => vec![String::from("build"), String::from("--offline")],
        VerificationCapability::Test => vec![
            String::from("test"),
            String::from("--offline"),
            String::from("--no-fail-fast"),
        ],
        VerificationCapability::Format => vec![String::from("fmt"), String::from("--check")],
        VerificationCapability::Lint => vec![String::from("clippy"), String::from("--offline")],
    };
    if capability.emits_cargo_json() {
        arguments.push(String::from("--message-format=json"));
        arguments.push(String::from("--color=never"));
    }
    if has_lockfile && capability.emits_cargo_json() {
        arguments.push(String::from("--locked"));
    }
    if capability == VerificationCapability::Lint {
        arguments.push(String::from("--"));
        arguments.push(String::from("-D"));
        arguments.push(String::from("warnings"));
    }
    arguments
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cargo_options_always_precede_the_lint_separator() {
        assert_eq!(
            stage_arguments(VerificationCapability::Lint, true),
            vec![
                "clippy",
                "--offline",
                "--message-format=json",
                "--color=never",
                "--locked",
                "--",
                "-D",
                "warnings"
            ]
        );
        assert_eq!(
            stage_arguments(VerificationCapability::Lint, false),
            vec![
                "clippy",
                "--offline",
                "--message-format=json",
                "--color=never",
                "--",
                "-D",
                "warnings"
            ]
        );
        // Every other stage has no separator at all.
        for capability in [
            VerificationCapability::Check,
            VerificationCapability::Build,
            VerificationCapability::Test,
            VerificationCapability::Format,
        ] {
            let arguments = stage_arguments(capability, true);
            assert!(
                !arguments.iter().any(|argument| argument == "--"),
                "{capability:?}: {arguments:?}"
            );
        }
        assert_eq!(
            stage_arguments(VerificationCapability::Test, true),
            vec![
                "test",
                "--offline",
                "--no-fail-fast",
                "--message-format=json",
                "--color=never",
                "--locked"
            ]
        );
        assert_eq!(
            stage_arguments(VerificationCapability::Format, true),
            vec!["fmt", "--check"],
            "formatting is not a cargo JSON stage and takes no cargo options"
        );
    }
}
