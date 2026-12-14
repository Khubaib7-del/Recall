//! Process-tree containment and hard resource limits.
//!
//! A disposable working directory organizes a run, but it does not by itself
//! stop a program from leaving work behind: a compiler driver, a build system
//! or a test harness spawns descendants, and killing only the direct child
//! lets them survive. This module owns the lifecycle guarantee around the
//! child and everything it starts.
//!
//! Backends, and what each one actually guarantees:
//!
//! | Host    | Mechanism                                  | Guarantee |
//! |---------|--------------------------------------------|-----------|
//! | Windows | Job object, kill-on-close, assigned before any descendant exists | The whole tree is terminated on stop, and the OS terminates it even if Recall itself dies. Hard. |
//! | Unix    | Child in its own process group; `SIGKILL` to the group | Every member still in the group is terminated. A descendant that deliberately leaves the group (a daemon) can survive. |
//!
//! Limits are split the same way: a Job Object enforces process count,
//! memory and CPU time on Windows; `setrlimit` enforces CPU time, address
//! space, process count (per-user, approximate) and file size on Unix. What a
//! host cannot enforce is reported as [`Enforcement::Unavailable`], never
//! silently ignored.

use super::ProcessLimits;
use std::process::Child;

/// What a host can actually enforce for one aspect of an execution.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Enforcement {
    /// The operating system enforces it.
    Enforced(&'static str),
    /// The runtime observes or reacts, but the OS does not enforce it.
    Cooperative(&'static str),
    /// Not available on this host; a request that requires it is refused.
    Unavailable,
}

impl Enforcement {
    pub fn is_enforced(self) -> bool {
        matches!(self, Enforcement::Enforced(_))
    }

    pub fn is_available(self) -> bool {
        !matches!(self, Enforcement::Unavailable)
    }

    pub fn label(self) -> &'static str {
        match self {
            Enforcement::Enforced(mechanism) => mechanism,
            Enforcement::Cooperative(mechanism) => mechanism,
            Enforcement::Unavailable => "unavailable",
        }
    }
}

/// The enforcement matrix for the current host. Reported in receipts and in
/// the documentation; a policy that requires an unavailable entry is refused
/// before anything runs.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ContainmentCapabilities {
    pub process_tree: Enforcement,
    pub process_count: Enforcement,
    pub memory: Enforcement,
    pub cpu_time: Enforcement,
    pub workspace_bytes: Enforcement,
    pub concurrency: Enforcement,
}

pub fn capabilities() -> ContainmentCapabilities {
    platform::capabilities()
}

/// What happened to the process tree when an execution ended.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct CleanupOutcome {
    /// The host provides a tree-wide kill (a job or a process group).
    pub tree_contained: bool,
    /// The tree was terminated after the child ended or was stopped.
    pub terminated: bool,
    /// Descendants could have escaped containment (a Unix daemon that left
    /// the process group).
    pub survivors_possible: bool,
    /// Processes still alive after the cleanup deadline, when the host can
    /// count them. `None` means the host cannot tell.
    pub survivors_observed: Option<u32>,
    /// The cleanup did not finish within its deadline.
    pub incomplete: bool,
}

impl CleanupOutcome {
    /// The honest one-line summary used by receipts.
    pub fn label(&self) -> &'static str {
        if self.incomplete {
            "cleanup incomplete"
        } else if self.survivors_possible {
            "tree terminated (group-scoped)"
        } else if self.terminated {
            "tree terminated"
        } else {
            "child reaped"
        }
    }
}

/// Accounting the host can report for one contained execution.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct ExecutionAccounting {
    /// Processes that ever belonged to the tree, when the host counts them.
    pub total_processes: Option<u32>,
    /// Peak memory in bytes, when the host measures it.
    pub peak_memory_bytes: Option<u64>,
    /// CPU time consumed, in milliseconds, when the host measures it.
    pub cpu_ms: Option<u64>,
}

/// A live containment object for one spawned child.
///
/// It is created immediately after the spawn and before anything else runs,
/// so no descendant can exist outside it. Dropping it releases the backend
/// (on Windows, closing the last job handle also terminates the tree, which
/// is why the job is kept alive until the outcome is recorded).
pub struct Containment {
    inner: platform::Containment,
    capabilities: ContainmentCapabilities,
    limits: ProcessLimits,
}

/// Arrange the spawn so the child cannot execute before containment exists.
///
/// On Windows the child is created suspended; [`Containment::attach`] puts it
/// in the job object and only then resumes it. On Unix the containment (a
/// process group) is established by the spawn itself, between fork and exec.
pub fn prepare_spawn(command: &mut std::process::Command) {
    #[cfg(windows)]
    platform::prepare_spawn(command);
    #[cfg(not(windows))]
    let _ = command;
}

impl Containment {
    /// Attach to a just-spawned child. Fails closed: when the backend cannot
    /// be established the child is terminated and an error is returned.
    pub fn attach(child: &mut Child, limits: &ProcessLimits) -> Result<Self, super::ProcessError> {
        let capabilities = capabilities();
        let inner = platform::Containment::attach(child, limits)?;
        Ok(Self {
            inner,
            capabilities,
            limits: limits.clone(),
        })
    }

    pub fn capabilities(&self) -> ContainmentCapabilities {
        self.capabilities
    }

    /// Kill everything the backend contains. Safe to call more than once.
    pub fn terminate(&self) {
        self.inner.terminate();
    }

    /// Finish the execution: terminate any survivors, wait for the tree to
    /// disappear within the cleanup deadline, and report what happened.
    ///
    /// `stopped` says whether the runtime had already killed the child
    /// (timeout or cancellation); the tree is terminated in every case, so a
    /// normally exiting child never leaves background descendants behind.
    pub fn finish(&self, stopped: bool) -> CleanupOutcome {
        self.inner.finish(stopped, self.limits.cleanup_deadline)
    }

    /// Measured accounting, available after [`Containment::finish`].
    pub fn accounting(&self) -> ExecutionAccounting {
        self.inner.accounting()
    }
}

#[cfg(windows)]
mod platform {
    use super::{
        CleanupOutcome, ContainmentCapabilities, Enforcement, ExecutionAccounting, ProcessLimits,
    };
    use crate::process_runtime::ProcessError;
    use std::os::windows::io::AsRawHandle;
    use std::process::Child;
    use std::time::{Duration, Instant};
    use windows_sys::Win32::Foundation::{CloseHandle, HANDLE};
    use windows_sys::Win32::System::Diagnostics::ToolHelp::{
        CreateToolhelp32Snapshot, Thread32First, Thread32Next, TH32CS_SNAPTHREAD, THREADENTRY32,
    };
    use windows_sys::Win32::System::JobObjects::{
        AssignProcessToJobObject, CreateJobObjectW, IsProcessInJob,
        JobObjectBasicAccountingInformation, JobObjectExtendedLimitInformation,
        QueryInformationJobObject, SetInformationJobObject, TerminateJobObject,
        JOBOBJECT_BASIC_ACCOUNTING_INFORMATION, JOBOBJECT_EXTENDED_LIMIT_INFORMATION,
        JOB_OBJECT_LIMIT_ACTIVE_PROCESS, JOB_OBJECT_LIMIT_JOB_MEMORY,
        JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE, JOB_OBJECT_LIMIT_PROCESS_MEMORY,
        JOB_OBJECT_LIMIT_PROCESS_TIME,
    };
    use windows_sys::Win32::System::Threading::{
        OpenThread, ResumeThread, THREAD_QUERY_INFORMATION, THREAD_SUSPEND_RESUME,
    };

    /// The child is created suspended (`CREATE_SUSPENDED`), so it cannot run -
    /// and cannot create a descendant outside the job - before assignment.
    const CREATE_SUSPENDED: u32 = 0x0000_0004;

    pub fn prepare_spawn(command: &mut std::process::Command) {
        use std::os::windows::process::CommandExt;
        command.creation_flags(CREATE_SUSPENDED);
    }

    /// Resume the child's primary thread after it has been placed in the job.
    ///
    /// A suspended process has exactly the threads it was created with (it
    /// cannot have created more), so resuming every thread owned by it is
    /// complete. Thread handles come from the documented Tool Help API; the
    /// resume count is checked rather than assumed.
    fn resume_after_containment(child: &Child) -> Result<(), String> {
        let pid = child.id();
        let snapshot = unsafe { CreateToolhelp32Snapshot(TH32CS_SNAPTHREAD, 0) };
        if snapshot.is_null() || snapshot as isize == -1 {
            return Err(format!(
                "could not enumerate threads to resume the child: {}",
                std::io::Error::last_os_error()
            ));
        }
        let mut entry: THREADENTRY32 = unsafe { std::mem::zeroed() };
        entry.dwSize = std::mem::size_of::<THREADENTRY32>() as u32;
        let mut resumed = 0u32;
        let mut present = unsafe { Thread32First(snapshot, &mut entry) } != 0;
        while present {
            if entry.th32OwnerProcessID == pid {
                let thread = unsafe {
                    OpenThread(
                        THREAD_SUSPEND_RESUME | THREAD_QUERY_INFORMATION,
                        0,
                        entry.th32ThreadID,
                    )
                };
                if !thread.is_null() {
                    let previous = unsafe { ResumeThread(thread) };
                    unsafe { CloseHandle(thread) };
                    if previous == u32::MAX {
                        let error = std::io::Error::last_os_error();
                        unsafe { CloseHandle(snapshot) };
                        return Err(format!("could not resume the suspended child: {error}"));
                    }
                    resumed += 1;
                }
            }
            present = unsafe { Thread32Next(snapshot, &mut entry) } != 0;
        }
        unsafe { CloseHandle(snapshot) };
        if resumed == 0 {
            return Err(String::from(
                "the suspended child had no thread to resume; it never ran",
            ));
        }
        Ok(())
    }

    pub fn capabilities() -> ContainmentCapabilities {
        ContainmentCapabilities {
            process_tree: Enforcement::Enforced("windows job object"),
            process_count: Enforcement::Enforced("job active process limit"),
            memory: Enforcement::Enforced("job memory limit"),
            cpu_time: Enforcement::Enforced("job per-process user time limit"),
            workspace_bytes: Enforcement::Unavailable,
            concurrency: Enforcement::Cooperative("runtime gate"),
        }
    }

    pub struct Containment {
        job: HANDLE,
        terminated: std::sync::atomic::AtomicBool,
        accounting: std::sync::Mutex<ExecutionAccounting>,
    }

    // The job handle is an owned kernel handle; the struct moves between
    // threads but is never aliased unsafely.
    unsafe impl Send for Containment {}
    unsafe impl Sync for Containment {}

    impl Containment {
        pub fn attach(child: &mut Child, limits: &ProcessLimits) -> Result<Self, ProcessError> {
            let job = unsafe { CreateJobObjectW(std::ptr::null(), std::ptr::null()) };
            if job.is_null() {
                let error = std::io::Error::last_os_error();
                child.kill().ok();
                child.wait().ok();
                return Err(ProcessError::Containment {
                    message: format!("could not create a job object: {error}"),
                });
            }
            let containment = Self {
                job,
                terminated: std::sync::atomic::AtomicBool::new(false),
                accounting: std::sync::Mutex::new(ExecutionAccounting::default()),
            };
            if let Err(message) = containment.configure(limits) {
                containment.terminate();
                child.kill().ok();
                child.wait().ok();
                return Err(ProcessError::Containment { message });
            }
            let process = child.as_raw_handle() as HANDLE;
            if unsafe { AssignProcessToJobObject(job, process) } == 0 {
                let error = std::io::Error::last_os_error();
                containment.terminate();
                child.kill().ok();
                child.wait().ok();
                return Err(ProcessError::Containment {
                    message: format!("could not put the child in a job object: {error}"),
                });
            }
            // Verify instead of assuming: a child already inside a job that
            // does not allow nesting would not be contained.
            let mut in_job = 0;
            if unsafe { IsProcessInJob(process, job, &mut in_job) } == 0 || in_job == 0 {
                containment.terminate();
                child.kill().ok();
                child.wait().ok();
                return Err(ProcessError::Containment {
                    message: String::from("the child was not in the job object after assignment"),
                });
            }
            // Only now may the child execute: containment is verified and
            // the process was created suspended.
            if let Err(message) = resume_after_containment(child) {
                containment.terminate();
                child.kill().ok();
                child.wait().ok();
                return Err(ProcessError::Containment { message });
            }
            Ok(containment)
        }

        fn configure(&self, limits: &ProcessLimits) -> Result<(), String> {
            let mut info: JOBOBJECT_EXTENDED_LIMIT_INFORMATION = unsafe { std::mem::zeroed() };
            // Closing the last handle (including when Recall is killed)
            // terminates every process in the job: no orphans.
            info.BasicLimitInformation.LimitFlags = JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE;
            if let Some(processes) = limits.max_processes {
                info.BasicLimitInformation.ActiveProcessLimit = processes;
                info.BasicLimitInformation.LimitFlags |= JOB_OBJECT_LIMIT_ACTIVE_PROCESS;
            }
            if let Some(memory) = limits.max_memory_bytes {
                let bytes = memory.min(usize::MAX as u64) as usize;
                info.ProcessMemoryLimit = bytes;
                info.JobMemoryLimit = bytes;
                info.BasicLimitInformation.LimitFlags |=
                    JOB_OBJECT_LIMIT_PROCESS_MEMORY | JOB_OBJECT_LIMIT_JOB_MEMORY;
            }
            if let Some(cpu) = limits.max_cpu_time {
                // 100-nanosecond units, as the job API expects.
                info.BasicLimitInformation.PerProcessUserTimeLimit =
                    cpu.as_nanos().div_ceil(100).min(i64::MAX as u128) as i64;
                info.BasicLimitInformation.LimitFlags |= JOB_OBJECT_LIMIT_PROCESS_TIME;
            }
            let ok = unsafe {
                SetInformationJobObject(
                    self.job,
                    JobObjectExtendedLimitInformation,
                    &info as *const _ as *const std::ffi::c_void,
                    std::mem::size_of::<JOBOBJECT_EXTENDED_LIMIT_INFORMATION>() as u32,
                )
            };
            if ok == 0 {
                return Err(format!(
                    "could not configure the job object: {}",
                    std::io::Error::last_os_error()
                ));
            }
            Ok(())
        }

        fn query_accounting(&self) -> Option<JOBOBJECT_BASIC_ACCOUNTING_INFORMATION> {
            let mut info: JOBOBJECT_BASIC_ACCOUNTING_INFORMATION = unsafe { std::mem::zeroed() };
            let ok = unsafe {
                QueryInformationJobObject(
                    self.job,
                    JobObjectBasicAccountingInformation,
                    &mut info as *mut _ as *mut std::ffi::c_void,
                    std::mem::size_of::<JOBOBJECT_BASIC_ACCOUNTING_INFORMATION>() as u32,
                    std::ptr::null_mut(),
                )
            };
            (ok != 0).then_some(info)
        }

        pub fn terminate(&self) {
            if !self
                .terminated
                .swap(true, std::sync::atomic::Ordering::SeqCst)
            {
                unsafe { TerminateJobObject(self.job, 1) };
            }
        }

        pub fn finish(&self, _stopped: bool, deadline: Duration) -> CleanupOutcome {
            // Any process still in the job after the child ended is a
            // descendant that would otherwise survive.
            let before = self.query_accounting();
            self.terminate();
            let started = Instant::now();
            loop {
                match self.query_accounting().map(|info| info.ActiveProcesses) {
                    Some(0) | None => break,
                    Some(_) if started.elapsed() >= deadline => break,
                    Some(_) => std::thread::sleep(Duration::from_millis(10)),
                }
            }
            let survivors = self.query_accounting().map(|info| info.ActiveProcesses);
            let after = self.query_accounting().or(before);
            if let Some(info) = after {
                let mut accounting = self.accounting.lock().unwrap_or_else(|p| p.into_inner());
                accounting.total_processes = Some(info.TotalProcesses);
                accounting.cpu_ms =
                    Some(((info.TotalUserTime as u64) + (info.TotalKernelTime as u64)) / 10_000);
            }
            let incomplete = survivors.is_some_and(|count| count > 0);
            CleanupOutcome {
                tree_contained: true,
                terminated: true,
                survivors_possible: false,
                survivors_observed: survivors,
                incomplete,
            }
        }

        pub fn accounting(&self) -> ExecutionAccounting {
            *self.accounting.lock().unwrap_or_else(|p| p.into_inner())
        }
    }

    impl Drop for Containment {
        fn drop(&mut self) {
            self.terminate();
            unsafe { CloseHandle(self.job) };
        }
    }
}

#[cfg(unix)]
mod platform {
    use super::{
        CleanupOutcome, ContainmentCapabilities, Enforcement, ExecutionAccounting, ProcessLimits,
    };
    use crate::process_runtime::ProcessError;
    use std::process::Child;
    use std::sync::atomic::{AtomicBool, Ordering};
    use std::time::Duration;

    pub fn capabilities() -> ContainmentCapabilities {
        ContainmentCapabilities {
            // The group is killed, but a daemon that calls setsid() escapes.
            process_tree: Enforcement::Enforced("unix process group"),
            process_count: Enforcement::Cooperative("rlimit NPROC (per user, approximate)"),
            // Darwin's address space is enormous (shared cache, per-thread
            // reservations), so RLIMIT_AS cannot be lowered below current
            // usage there; it is not claimed.
            memory: if cfg!(target_os = "macos") {
                Enforcement::Unavailable
            } else {
                Enforcement::Enforced("rlimit AS")
            },
            cpu_time: Enforcement::Enforced("rlimit CPU"),
            workspace_bytes: Enforcement::Cooperative("rlimit FSIZE (per file) + measurement"),
            concurrency: Enforcement::Cooperative("runtime gate"),
        }
    }

    pub struct Containment {
        group: i32,
        terminated: AtomicBool,
        accounting: ExecutionAccounting,
    }

    impl Containment {
        pub fn attach(child: &mut Child, _limits: &ProcessLimits) -> Result<Self, ProcessError> {
            // The child was spawned with `process_group(0)`, so its process
            // group id equals its pid and no unrelated process shares it.
            let pid = child.id();
            if pid > i32::MAX as u32 {
                child.kill().ok();
                child.wait().ok();
                return Err(ProcessError::Containment {
                    message: String::from("the child pid does not fit a process group id"),
                });
            }
            Ok(Self {
                group: pid as i32,
                terminated: AtomicBool::new(false),
                accounting: ExecutionAccounting::default(),
            })
        }

        pub fn terminate(&self) {
            if !self.terminated.swap(true, Ordering::SeqCst) {
                // Negative pid: every process in the group. The group id was
                // created for this child alone, never a system group.
                unsafe {
                    libc::kill(-self.group, libc::SIGKILL);
                }
            }
        }

        pub fn finish(&self, _stopped: bool, _deadline: Duration) -> CleanupOutcome {
            self.terminate();
            CleanupOutcome {
                tree_contained: true,
                terminated: true,
                // A descendant that left the group cannot be seen or killed.
                survivors_possible: true,
                survivors_observed: None,
                incomplete: false,
            }
        }

        pub fn accounting(&self) -> ExecutionAccounting {
            self.accounting
        }
    }

    impl Drop for Containment {
        fn drop(&mut self) {
            self.terminate();
        }
    }
}

#[cfg(all(test, windows))]
mod tests {
    use super::{prepare_spawn, Containment};
    use crate::process_runtime::ProcessLimits;
    use std::process::{Command, Stdio};
    use std::time::Duration;

    /// The child is created suspended: it must not execute a single command
    /// before the job object is attached, and must run normally afterwards.
    #[test]
    fn the_child_cannot_run_before_the_job_is_attached() {
        let dir = std::env::temp_dir().join(format!(
            "recall-containment-{}-{:x}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map(|duration| duration.as_nanos())
                .unwrap_or(0)
        ));
        std::fs::create_dir_all(&dir).unwrap();
        let mut command = Command::new("cmd");
        command
            .args(["/C", "echo ran>marker.txt"])
            .current_dir(&dir)
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());
        prepare_spawn(&mut command);
        let mut child = command.spawn().unwrap();
        // Suspended: the shell has had ample time to write the marker if it
        // had been allowed to run at all.
        std::thread::sleep(Duration::from_millis(300));
        assert!(
            !dir.join("marker.txt").exists(),
            "the child executed before containment was attached"
        );
        let containment = Containment::attach(&mut child, &ProcessLimits::defaults()).unwrap();
        let status = child.wait().unwrap();
        let cleanup = containment.finish(false);
        assert!(status.success());
        assert!(cleanup.tree_contained);
        assert!(
            dir.join("marker.txt").exists(),
            "the child runs once the job is attached"
        );
        std::fs::remove_dir_all(&dir).ok();
    }
}

#[cfg(not(any(windows, unix)))]
mod platform {
    use super::{
        CleanupOutcome, ContainmentCapabilities, Enforcement, ExecutionAccounting, ProcessLimits,
    };
    use crate::process_runtime::ProcessError;
    use std::process::Child;
    use std::time::Duration;

    pub fn capabilities() -> ContainmentCapabilities {
        ContainmentCapabilities {
            process_tree: Enforcement::Unavailable,
            process_count: Enforcement::Unavailable,
            memory: Enforcement::Unavailable,
            cpu_time: Enforcement::Unavailable,
            workspace_bytes: Enforcement::Unavailable,
            concurrency: Enforcement::Cooperative("runtime gate"),
        }
    }

    pub struct Containment;

    impl Containment {
        pub fn attach(child: &mut Child, _limits: &ProcessLimits) -> Result<Self, ProcessError> {
            child.kill().ok();
            child.wait().ok();
            Err(ProcessError::Containment {
                message: String::from("no process containment backend exists for this platform"),
            })
        }

        pub fn terminate(&self) {}

        pub fn finish(&self, _stopped: bool, _deadline: Duration) -> CleanupOutcome {
            CleanupOutcome {
                tree_contained: false,
                terminated: false,
                survivors_possible: true,
                survivors_observed: None,
                incomplete: true,
            }
        }

        pub fn accounting(&self) -> ExecutionAccounting {
            ExecutionAccounting::default()
        }
    }
}
