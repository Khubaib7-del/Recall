//! Filesystem and network isolation policy.
//!
//! A disposable working directory is organization, not a sandbox: the child
//! still sees the user's whole filesystem and the network unless the host
//! isolates it. This module owns that policy and the per-platform answer to
//! "what can this host actually enforce?".
//!
//! Nothing is silently downgraded. A policy that requires a guarantee the host
//! cannot provide is refused before anything starts, with a typed
//! [`ProcessError::Unsupported`] naming the missing guarantee.
//!
//! Enforced backends:
//!
//! | Host    | Filesystem | Network |
//! |---------|------------|---------|
//! | Linux   | Landlock LSM (read confinement, when the kernel supports it) | Network namespace (when the host permits creating one) |
//! | macOS   | `sandbox-exec` write confinement | `sandbox-exec` network denial |
//! | Windows | None implemented (fail closed) | None implemented (fail closed) |
//!
//! Process-tree containment is separate ([`super::containment`]); it never
//! substitutes for these guarantees.

use super::containment::Enforcement;
use super::ProcessError;
use std::path::{Path, PathBuf};

/// Which parts of the filesystem a child may touch.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum FilesystemPolicy {
    /// The host-trusted default: the child sees what the user sees. Only for
    /// programs the host already trusts.
    Unrestricted,
    /// The child may read trusted system locations, the workspace and the
    /// listed read-only inputs, and may write only inside the workspace and
    /// the listed writable locations.
    Confined {
        read_only: Vec<PathBuf>,
        read_write: Vec<PathBuf>,
    },
}

impl FilesystemPolicy {
    pub fn confined() -> Self {
        FilesystemPolicy::Confined {
            read_only: Vec::new(),
            read_write: Vec::new(),
        }
    }

    pub fn is_confined(&self) -> bool {
        matches!(self, FilesystemPolicy::Confined { .. })
    }

    pub fn read_only_paths(&self) -> &[PathBuf] {
        match self {
            FilesystemPolicy::Unrestricted => &[],
            FilesystemPolicy::Confined { read_only, .. } => read_only,
        }
    }

    pub fn read_write_paths(&self) -> &[PathBuf] {
        match self {
            FilesystemPolicy::Unrestricted => &[],
            FilesystemPolicy::Confined { read_write, .. } => read_write,
        }
    }

    /// No path in the policy may escape into a relative or non-UTF-8 form: the
    /// policy is built by the host, and a relative path would silently resolve
    /// against the child's working directory.
    fn validate(&self) -> Result<(), ProcessError> {
        if let FilesystemPolicy::Confined {
            read_only,
            read_write,
        } = self
        {
            for path in read_only.iter().chain(read_write) {
                if !path.is_absolute() {
                    return Err(ProcessError::InvalidSpec {
                        message: format!("an isolation path must be absolute: {}", path.display()),
                    });
                }
            }
        }
        Ok(())
    }
}

/// Whether the child may use the network.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum NetworkPolicy {
    /// The host-trusted default.
    Inherit,
    Deny,
}

/// The isolation requested for one execution.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct IsolationPolicy {
    pub filesystem: FilesystemPolicy,
    pub network: NetworkPolicy,
}

impl IsolationPolicy {
    /// No isolation: for host-trusted programs only.
    pub fn trusted_host() -> Self {
        Self {
            filesystem: FilesystemPolicy::Unrestricted,
            network: NetworkPolicy::Inherit,
        }
    }

    /// Least privilege for verification: workspace-confined, no network.
    pub fn confined() -> Self {
        Self {
            filesystem: FilesystemPolicy::confined(),
            network: NetworkPolicy::Deny,
        }
    }

    pub fn with_read_only(mut self, path: impl Into<PathBuf>) -> Self {
        if let FilesystemPolicy::Confined { read_only, .. } = &mut self.filesystem {
            read_only.push(path.into());
        }
        self
    }

    pub fn with_read_write(mut self, path: impl Into<PathBuf>) -> Self {
        if let FilesystemPolicy::Confined { read_write, .. } = &mut self.filesystem {
            read_write.push(path.into());
        }
        self
    }

    pub fn requires_filesystem_isolation(&self) -> bool {
        self.filesystem.is_confined()
    }

    pub fn requires_network_isolation(&self) -> bool {
        self.network == NetworkPolicy::Deny
    }

    /// Whether anything beyond the trusted-host default is requested.
    pub fn is_isolated(&self) -> bool {
        self.requires_filesystem_isolation() || self.requires_network_isolation()
    }

    /// Canonical text for the authorization fingerprint.
    pub fn binding_text(&self) -> String {
        let (read_only, read_write) = match &self.filesystem {
            FilesystemPolicy::Unrestricted => (String::from("unrestricted"), String::new()),
            FilesystemPolicy::Confined {
                read_only,
                read_write,
            } => (
                read_only
                    .iter()
                    .map(|path| path.display().to_string())
                    .collect::<Vec<_>>()
                    .join("|"),
                read_write
                    .iter()
                    .map(|path| path.display().to_string())
                    .collect::<Vec<_>>()
                    .join("|"),
            ),
        };
        format!(
            "fs={read_only};rw={read_write};net={}",
            match self.network {
                NetworkPolicy::Inherit => "inherit",
                NetworkPolicy::Deny => "deny",
            }
        )
    }

    fn validate(&self) -> Result<(), ProcessError> {
        self.filesystem.validate()
    }
}

/// What this host can enforce for filesystem and network isolation.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct IsolationCapabilities {
    pub filesystem: Enforcement,
    pub network: Enforcement,
}

impl IsolationCapabilities {
    /// One line for a receipt or a capabilities table.
    pub fn summary(&self) -> String {
        format!(
            "filesystem: {} · network: {}",
            self.filesystem.label(),
            self.network.label()
        )
    }
}

pub fn capabilities() -> IsolationCapabilities {
    platform::capabilities()
}

/// Refuse a policy the host cannot honor, naming what is missing.
fn require(
    policy: &IsolationPolicy,
    capabilities: IsolationCapabilities,
) -> Result<(), ProcessError> {
    if policy.requires_filesystem_isolation() && !capabilities.filesystem.is_available() {
        return Err(ProcessError::Unsupported {
            what: String::from("filesystem isolation"),
            reason: format!(
                "this host has no filesystem isolation backend ({}); refusing to run with unrestricted access",
                std::env::consts::OS
            ),
        });
    }
    if policy.requires_network_isolation() && !capabilities.network.is_available() {
        return Err(ProcessError::Unsupported {
            what: String::from("network isolation"),
            reason: format!(
                "this host has no network isolation backend ({}); refusing to run with network access",
                std::env::consts::OS
            ),
        });
    }
    Ok(())
}

/// A prepared enforcement plan for one spawn.
pub(crate) struct SandboxPlan {
    /// Program to spawn (the original, or a platform wrapper).
    pub(crate) program: PathBuf,
    /// Arguments (the original vector, or wrapper arguments including it).
    pub(crate) arguments: Vec<String>,
    /// Extra work to run between fork and exec.
    #[cfg_attr(not(unix), allow(dead_code))]
    pub(crate) pre_exec: Option<PreExec>,
    /// What this plan actually enforces.
    pub(crate) applied: IsolationCapabilities,
    /// Digest of the policy, safe to store in a receipt.
    pub(crate) policy_digest: String,
}

pub(crate) type PreExec = Box<dyn FnMut() -> std::io::Result<()> + Send + Sync>;

impl SandboxPlan {
    fn plain(policy: &IsolationPolicy) -> Self {
        let capabilities = capabilities();
        Self {
            program: PathBuf::new(),
            arguments: Vec::new(),
            pre_exec: None,
            applied: IsolationCapabilities {
                filesystem: if policy.requires_filesystem_isolation() {
                    capabilities.filesystem
                } else {
                    Enforcement::Cooperative("host filesystem (no confinement requested)")
                },
                network: if policy.requires_network_isolation() {
                    capabilities.network
                } else {
                    Enforcement::Cooperative("host network (no denial requested)")
                },
            },
            policy_digest: digest(policy),
        }
    }
}

fn digest(policy: &IsolationPolicy) -> String {
    crate::sha256::sha256_hex(policy.binding_text().as_bytes())
}

/// Prepare the enforcement for a policy without running anything.
pub(crate) fn prepare(
    policy: &IsolationPolicy,
    program: &Path,
    arguments: &[String],
    work: &Path,
) -> Result<SandboxPlan, ProcessError> {
    policy.validate()?;
    let capabilities = capabilities();
    let mut plan = SandboxPlan::plain(policy);
    plan.program = program.to_path_buf();
    plan.arguments = arguments.to_vec();
    if !policy.is_isolated() {
        return Ok(plan);
    }
    require(policy, capabilities)?;
    platform::apply(policy, &mut plan, work)?;
    Ok(plan)
}

#[cfg(target_os = "linux")]
mod platform {
    use super::{
        digest, Enforcement, FilesystemPolicy, IsolationCapabilities, IsolationPolicy,
        NetworkPolicy, PreExec, SandboxPlan,
    };
    use crate::process_runtime::ProcessError;
    use std::path::{Path, PathBuf};

    // Landlock syscalls and constants (Linux 5.13+). The numbers are the
    // generic syscall numbers, identical on every architecture.
    const SYS_LANDLOCK_CREATE_RULESET: libc::c_long = 444;
    const SYS_LANDLOCK_ADD_RULE: libc::c_long = 445;
    const SYS_LANDLOCK_RESTRICT_SELF: libc::c_long = 446;
    const LANDLOCK_CREATE_RULESET_VERSION: u32 = 1;
    const LANDLOCK_RULE_PATH_BENEATH: u32 = 1;

    const ACCESS_EXECUTE: u64 = 1 << 0;
    const ACCESS_WRITE_FILE: u64 = 1 << 1;
    const ACCESS_READ_FILE: u64 = 1 << 2;
    const ACCESS_READ_DIR: u64 = 1 << 3;
    const ACCESS_REMOVE_DIR: u64 = 1 << 4;
    const ACCESS_REMOVE_FILE: u64 = 1 << 5;
    const ACCESS_MAKE_CHAR: u64 = 1 << 6;
    const ACCESS_MAKE_DIR: u64 = 1 << 7;
    const ACCESS_MAKE_REG: u64 = 1 << 8;
    const ACCESS_MAKE_SOCK: u64 = 1 << 9;
    const ACCESS_MAKE_FIFO: u64 = 1 << 10;
    const ACCESS_MAKE_BLOCK: u64 = 1 << 11;
    const ACCESS_MAKE_SYM: u64 = 1 << 12;
    const ACCESS_REFER: u64 = 1 << 13;
    const ACCESS_TRUNCATE: u64 = 1 << 14;

    #[repr(C)]
    struct RulesetAttr {
        handled_access_fs: u64,
    }

    #[repr(C, packed)]
    struct PathBeneathAttr {
        allowed_access: u64,
        parent_fd: i32,
    }

    fn abi() -> Option<u32> {
        let version = unsafe {
            libc::syscall(
                SYS_LANDLOCK_CREATE_RULESET,
                std::ptr::null::<RulesetAttr>(),
                0usize,
                LANDLOCK_CREATE_RULESET_VERSION,
            )
        };
        (version >= 1).then_some(version as u32)
    }

    /// Whether this process could create a network namespace right now.
    ///
    /// `unshare(CLONE_NEWNET)` needs CAP_SYS_ADMIN (root or a capability the
    /// runner usually does not grant). The effective capability set is read
    /// rather than guessed, so the capability matrix never promises an
    /// isolation the host will refuse.
    fn can_create_netns() -> bool {
        if unsafe { libc::geteuid() } == 0 {
            return true;
        }
        const CAP_SYS_ADMIN: u32 = 21;
        let Ok(status) = std::fs::read_to_string("/proc/self/status") else {
            return false;
        };
        for line in status.lines() {
            if let Some(value) = line.strip_prefix("CapEff:") {
                let mask = u64::from_str_radix(value.trim(), 16).unwrap_or(0);
                return mask & (1u64 << CAP_SYS_ADMIN) != 0;
            }
        }
        false
    }

    pub fn capabilities() -> IsolationCapabilities {
        IsolationCapabilities {
            filesystem: if abi().is_some() {
                Enforcement::Enforced("landlock")
            } else {
                Enforcement::Unavailable
            },
            network: if can_create_netns() {
                Enforcement::Enforced("network namespace")
            } else {
                Enforcement::Unavailable
            },
        }
    }

    /// Access a read-only location needs: list it, read it, execute from it.
    fn read_access() -> u64 {
        ACCESS_EXECUTE | ACCESS_READ_FILE | ACCESS_READ_DIR
    }

    fn full_access(abi: u32) -> u64 {
        let mut access = read_access()
            | ACCESS_WRITE_FILE
            | ACCESS_REMOVE_DIR
            | ACCESS_REMOVE_FILE
            | ACCESS_MAKE_CHAR
            | ACCESS_MAKE_DIR
            | ACCESS_MAKE_REG
            | ACCESS_MAKE_SOCK
            | ACCESS_MAKE_FIFO
            | ACCESS_MAKE_BLOCK
            | ACCESS_MAKE_SYM;
        if abi >= 2 {
            access |= ACCESS_REFER;
        }
        if abi >= 3 {
            access |= ACCESS_TRUNCATE;
        }
        access
    }

    /// Collect the Landlock rules in the parent process.
    ///
    /// Every path is checked and encoded here: the code that runs between
    /// fork and exec may only make async-signal-safe syscalls, so it must not
    /// allocate.
    fn build_rules(
        work: &Path,
        program: &Path,
        read_only: &[PathBuf],
        read_write: &[PathBuf],
        handled: u64,
    ) -> Vec<(std::ffi::CString, u64)> {
        let mut rules = Vec::new();
        let mut add = |path: &Path, access: u64| {
            // A missing optional path is not fatal: the rule simply does not
            // apply.
            if !path.exists() {
                return;
            }
            if let Ok(text) = std::ffi::CString::new(path.as_os_str().as_encoded_bytes()) {
                rules.push((text, access));
            }
        };
        // The workspace: everything.
        add(work, handled);
        if let Some(root) = work.parent() {
            add(root, handled);
        }
        // System locations every program needs to start.
        for system in [
            "/usr", "/bin", "/sbin", "/lib", "/lib64", "/etc", "/opt", "/proc", "/sys", "/dev",
        ] {
            add(Path::new(system), read_access());
        }
        for device in [
            "/dev/null",
            "/dev/zero",
            "/dev/full",
            "/dev/random",
            "/dev/urandom",
        ] {
            add(device.as_ref(), ACCESS_READ_FILE | ACCESS_WRITE_FILE);
        }
        // The executable itself must be readable.
        if let Some(parent) = program.parent() {
            add(parent, read_access());
        }
        for path in read_only {
            add(path, read_access());
        }
        for path in read_write {
            add(path, handled);
        }
        rules
    }

    /// Install Landlock rules in the calling (child) process. Syscalls only.
    fn install_landlock(rules: &[(std::ffi::CString, u64)], handled: u64) -> std::io::Result<()> {
        let attr = RulesetAttr {
            handled_access_fs: handled,
        };
        let ruleset = unsafe {
            libc::syscall(
                SYS_LANDLOCK_CREATE_RULESET,
                &attr as *const RulesetAttr,
                std::mem::size_of::<RulesetAttr>(),
                0u32,
            )
        };
        if ruleset < 0 {
            return Err(std::io::Error::last_os_error());
        }
        let ruleset = ruleset as i32;

        for (path, access) in rules {
            let fd = unsafe { libc::open(path.as_ptr(), libc::O_PATH | libc::O_CLOEXEC) };
            if fd < 0 {
                let error = std::io::Error::last_os_error();
                unsafe { libc::close(ruleset) };
                return Err(error);
            }
            let rule = PathBeneathAttr {
                allowed_access: *access,
                parent_fd: fd,
            };
            let result = unsafe {
                libc::syscall(
                    SYS_LANDLOCK_ADD_RULE,
                    ruleset,
                    LANDLOCK_RULE_PATH_BENEATH,
                    &rule as *const PathBeneathAttr,
                    0u32,
                )
            };
            unsafe { libc::close(fd) };
            if result < 0 {
                let error = std::io::Error::last_os_error();
                unsafe { libc::close(ruleset) };
                return Err(error);
            }
        }

        if unsafe { libc::prctl(libc::PR_SET_NO_NEW_PRIVS, 1, 0, 0, 0) } != 0 {
            let error = std::io::Error::last_os_error();
            unsafe { libc::close(ruleset) };
            return Err(error);
        }
        if unsafe { libc::syscall(SYS_LANDLOCK_RESTRICT_SELF, ruleset, 0u32) } < 0 {
            let error = std::io::Error::last_os_error();
            unsafe { libc::close(ruleset) };
            return Err(error);
        }
        unsafe { libc::close(ruleset) };
        Ok(())
    }

    pub fn apply(
        policy: &IsolationPolicy,
        plan: &mut SandboxPlan,
        work: &Path,
    ) -> Result<(), ProcessError> {
        let confined = policy.requires_filesystem_isolation();
        let (read_only, read_write) = match &policy.filesystem {
            FilesystemPolicy::Unrestricted => (Vec::new(), Vec::new()),
            FilesystemPolicy::Confined {
                read_only,
                read_write,
            } => (read_only.clone(), read_write.clone()),
        };
        let deny_network = policy.network == NetworkPolicy::Deny;
        let program = plan.program.clone();
        let handled = abi().map(full_access);
        let rules = match handled {
            Some(handled) if confined => {
                build_rules(work, &program, &read_only, &read_write, handled)
            }
            _ => Vec::new(),
        };
        if confined && rules.is_empty() {
            return Err(ProcessError::Unsupported {
                what: String::from("filesystem isolation"),
                reason: String::from("no landlock rule could be built for this workspace"),
            });
        }
        let handled = handled.unwrap_or(0);
        // The closure runs between fork and exec: only syscalls there.
        let apply: PreExec = Box::new(move || {
            if deny_network && unsafe { libc::unshare(libc::CLONE_NEWNET) } != 0 {
                return Err(std::io::Error::last_os_error());
            }
            if confined {
                install_landlock(&rules, handled)?;
            }
            Ok(())
        });
        plan.pre_exec = Some(apply);
        plan.applied.network = if deny_network {
            Enforcement::Enforced("network namespace")
        } else {
            Enforcement::Cooperative("inherited")
        };
        plan.policy_digest = digest(policy);
        Ok(())
    }
}

#[cfg(target_os = "macos")]
mod platform {
    use super::{
        digest, Enforcement, IsolationCapabilities, IsolationPolicy, NetworkPolicy, SandboxPlan,
    };
    use crate::process_runtime::ProcessError;
    use std::path::Path;

    const SANDBOX_EXEC: &str = "/usr/bin/sandbox-exec";

    pub fn capabilities() -> IsolationCapabilities {
        if Path::new(SANDBOX_EXEC).is_file() {
            IsolationCapabilities {
                filesystem: Enforcement::Enforced("sandbox-exec write confinement"),
                network: Enforcement::Enforced("sandbox-exec network denial"),
            }
        } else {
            IsolationCapabilities {
                filesystem: Enforcement::Unavailable,
                network: Enforcement::Unavailable,
            }
        }
    }

    /// Quote one path for the SBPL profile. Paths are host-provided, but a
    /// quote or backslash in a directory name must never break the profile.
    fn quote(path: &Path) -> String {
        let text = path.display().to_string();
        format!("\"{}\"", text.replace('\\', "\\\\").replace('"', "\\\""))
    }

    pub fn apply(
        policy: &IsolationPolicy,
        plan: &mut SandboxPlan,
        work: &Path,
    ) -> Result<(), ProcessError> {
        // Permissive by default (dyld, system services and toolchains keep
        // working), explicit denials on top: writes only inside the workspace
        // and the listed writable locations, no network when denied. This is
        // write confinement, not read confinement - the capability matrix
        // says so.
        let mut profile = String::from(
            "(version 1)\n(allow default)\n(deny file-write*)\n(allow file-write* (subpath \"/dev\"))\n",
        );
        profile.push_str(&format!("(allow file-write* (subpath {}))\n", quote(work)));
        if let super::FilesystemPolicy::Confined {
            read_write,
            read_only,
        } = &policy.filesystem
        {
            for path in read_write {
                profile.push_str(&format!("(allow file-write* (subpath {}))\n", quote(path)));
            }
            for path in read_only {
                profile.push_str(&format!("(allow file-read* (subpath {}))\n", quote(path)));
            }
        }
        if policy.network == NetworkPolicy::Deny {
            profile.push_str("(deny network*)\n");
        }
        let original = plan.program.clone();
        let mut arguments = vec![String::from("-p"), profile, original.display().to_string()];
        arguments.extend(plan.arguments.iter().cloned());
        plan.program = Path::new(SANDBOX_EXEC).to_path_buf();
        plan.arguments = arguments;
        plan.applied.filesystem = Enforcement::Enforced("sandbox-exec write confinement");
        plan.applied.network = if policy.network == NetworkPolicy::Deny {
            Enforcement::Enforced("sandbox-exec network denial")
        } else {
            Enforcement::Cooperative("inherited")
        };
        plan.policy_digest = digest(policy);
        Ok(())
    }
}

#[cfg(windows)]
mod platform {
    use super::{digest, Enforcement, IsolationCapabilities, IsolationPolicy, SandboxPlan};
    use crate::process_runtime::ProcessError;
    use std::path::Path;

    pub fn capabilities() -> IsolationCapabilities {
        // No unprivileged filesystem or network isolation backend is
        // implemented for Windows in this runtime. AppContainer would be the
        // mechanism; until it exists the answer is honest and fail-closed.
        IsolationCapabilities {
            filesystem: Enforcement::Unavailable,
            network: Enforcement::Unavailable,
        }
    }

    pub fn apply(
        policy: &IsolationPolicy,
        plan: &mut SandboxPlan,
        _work: &Path,
    ) -> Result<(), ProcessError> {
        // `prepare` refuses any isolated policy before reaching this point.
        plan.policy_digest = digest(policy);
        Ok(())
    }
}

#[cfg(not(any(target_os = "linux", target_os = "macos", windows)))]
mod platform {
    use super::{Enforcement, IsolationCapabilities, IsolationPolicy, SandboxPlan};
    use crate::process_runtime::ProcessError;
    use std::path::Path;

    pub fn capabilities() -> IsolationCapabilities {
        IsolationCapabilities {
            filesystem: Enforcement::Unavailable,
            network: Enforcement::Unavailable,
        }
    }

    pub fn apply(
        _policy: &IsolationPolicy,
        _plan: &mut SandboxPlan,
        _work: &Path,
    ) -> Result<(), ProcessError> {
        Ok(())
    }
}
