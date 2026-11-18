//! Platform-specific child-tree termination. On Windows a Job Object with
//! `JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE` guarantees the whole tree dies when the
//! job handle closes. On Unix the equivalent is a process group: each service is
//! spawned as its own group leader, so a single `killpg` reaches every
//! descendant — nginx forks workers that outlive the master otherwise.

use crate::SupervisorError;

#[cfg(windows)]
mod imp {
    use std::ffi::c_void;

    use windows::core::PCWSTR;
    use windows::Win32::Foundation::{CloseHandle, HANDLE};
    use windows::Win32::System::JobObjects::{
        AssignProcessToJobObject, CreateJobObjectW, JobObjectExtendedLimitInformation,
        SetInformationJobObject, JOBOBJECT_EXTENDED_LIMIT_INFORMATION,
        JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE,
    };

    use crate::SupervisorError;

    /// A Windows Job Object that kills every contained process when dropped.
    pub struct JobGroup {
        job: HANDLE,
    }

    // The HANDLE is only used under our own synchronization.
    unsafe impl Send for JobGroup {}
    unsafe impl Sync for JobGroup {}

    impl JobGroup {
        pub fn new() -> Result<Self, SupervisorError> {
            unsafe {
                let job = CreateJobObjectW(None, PCWSTR::null())
                    .map_err(|e| SupervisorError::Other(format!("CreateJobObject: {e}")))?;
                let mut info = JOBOBJECT_EXTENDED_LIMIT_INFORMATION::default();
                info.BasicLimitInformation.LimitFlags = JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE;
                SetInformationJobObject(
                    job,
                    JobObjectExtendedLimitInformation,
                    &info as *const _ as *const c_void,
                    std::mem::size_of::<JOBOBJECT_EXTENDED_LIMIT_INFORMATION>() as u32,
                )
                .map_err(|e| SupervisorError::Other(format!("SetInformationJobObject: {e}")))?;
                Ok(Self { job })
            }
        }

        /// Assign a freshly spawned child to the job. There is a small window
        /// before assignment in which a grandchild could escape; acceptable for
        /// our services, which do not fork in that window.
        pub fn assign(&self, child: &tokio::process::Child) -> Result<(), SupervisorError> {
            let raw = child.raw_handle().ok_or(SupervisorError::NoHandle)?;
            unsafe {
                AssignProcessToJobObject(self.job, HANDLE(raw as _))
                    .map_err(|e| SupervisorError::Other(format!("AssignProcessToJobObject: {e}")))
            }
        }
    }

    impl JobGroup {
        /// Windows has no SIGTERM equivalent for a job, so there is nothing to
        /// ask politely; the caller escalates straight to closing the job.
        pub fn request_terminate(&self) -> bool {
            false
        }

        /// Let the job's processes outlive this one. Leaking the handle is not
        /// enough: Windows closes every handle a process holds when it exits,
        /// and that close is what kill-on-close acts on — so a headless
        /// `create` took the site down the moment the command returned.
        pub fn release(&self) {
            let info = JOBOBJECT_EXTENDED_LIMIT_INFORMATION::default();
            // SAFETY: `job` is a live job handle owned by this value, and
            // `info` is the struct the information class names.
            unsafe {
                let _ = SetInformationJobObject(
                    self.job,
                    JobObjectExtendedLimitInformation,
                    &info as *const _ as *const c_void,
                    std::mem::size_of::<JOBOBJECT_EXTENDED_LIMIT_INFORMATION>() as u32,
                );
            }
        }
    }

    impl Drop for JobGroup {
        fn drop(&mut self) {
            unsafe {
                let _ = CloseHandle(self.job);
            }
        }
    }

    /// Whether a pid from an earlier run is still alive.
    pub fn pid_alive(pid: u32) -> bool {
        use windows::Win32::System::Threading::{OpenProcess, PROCESS_QUERY_LIMITED_INFORMATION};
        unsafe {
            match OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, false, pid) {
                Ok(h) => {
                    let _ = CloseHandle(h);
                    true
                }
                Err(_) => false,
            }
        }
    }

    /// Signal a process this run did not spawn (recorded in a pid file by an
    /// earlier run, whose Job Object died with it). Windows has no graceful
    /// signal, so `graceful` is ignored and the process is terminated.
    pub fn signal_foreign(pid: u32, _graceful: bool) -> bool {
        use windows::Win32::System::Threading::{OpenProcess, TerminateProcess, PROCESS_TERMINATE};
        unsafe {
            match OpenProcess(PROCESS_TERMINATE, false, pid) {
                Ok(h) => {
                    let ok = TerminateProcess(h, 1).is_ok();
                    let _ = CloseHandle(h);
                    ok
                }
                Err(_) => false,
            }
        }
    }

    /// When the process behind `pid` was created, as a token that changes when
    /// the pid is reused. Windows hands out pids aggressively, so this is the
    /// only thing that tells "our service" from "whatever got that pid after a
    /// reboot".
    pub fn pid_start_token(pid: u32) -> Option<u64> {
        use windows::Win32::Foundation::FILETIME;
        use windows::Win32::System::Threading::{
            GetProcessTimes, OpenProcess, PROCESS_QUERY_LIMITED_INFORMATION,
        };
        unsafe {
            let h = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, false, pid).ok()?;
            let mut creation = FILETIME::default();
            let mut exit = FILETIME::default();
            let mut kernel = FILETIME::default();
            let mut user = FILETIME::default();
            let ok = GetProcessTimes(h, &mut creation, &mut exit, &mut kernel, &mut user).is_ok();
            let _ = CloseHandle(h);
            if !ok {
                return None;
            }
            Some(((creation.dwHighDateTime as u64) << 32) | creation.dwLowDateTime as u64)
        }
    }

    /// The image behind `pid`, when Windows will say.
    pub fn pid_exe(pid: u32) -> Option<std::path::PathBuf> {
        use windows::Win32::System::Threading::{
            OpenProcess, QueryFullProcessImageNameW, PROCESS_NAME_FORMAT,
            PROCESS_QUERY_LIMITED_INFORMATION,
        };
        unsafe {
            let h = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, false, pid).ok()?;
            let mut buf = [0u16; 32768];
            let mut len = buf.len() as u32;
            let ok = QueryFullProcessImageNameW(
                h,
                PROCESS_NAME_FORMAT(0),
                windows::core::PWSTR(buf.as_mut_ptr()),
                &mut len,
            )
            .is_ok();
            let _ = CloseHandle(h);
            if !ok {
                return None;
            }
            Some(std::path::PathBuf::from(String::from_utf16_lossy(
                &buf[..len as usize],
            )))
        }
    }

    /// Stop this process's own stdin/stdout/stderr from leaking into the
    /// services it starts.
    ///
    /// Windows hands a child every inheritable handle the parent holds, and
    /// std spawns with inheritance on. The std handles a shell gives a console
    /// program are inheritable, so without this every nginx/PHP/MariaDB a
    /// `wppond create` or `start` leaves running keeps the caller's output pipe
    /// open — and PowerShell, cmd or any script reading that output waits for
    /// EOF forever after the command itself has exited. Children that are
    /// meant to share a std handle still get it: std duplicates those
    /// explicitly as inheritable.
    pub fn keep_std_handles_private() {
        use windows::Win32::Foundation::{SetHandleInformation, HANDLE_FLAGS, HANDLE_FLAG_INHERIT};
        use windows::Win32::System::Console::{
            GetStdHandle, STD_ERROR_HANDLE, STD_INPUT_HANDLE, STD_OUTPUT_HANDLE,
        };
        for which in [STD_INPUT_HANDLE, STD_OUTPUT_HANDLE, STD_ERROR_HANDLE] {
            // SAFETY: querying and re-flagging our own std handles; a process
            // without one (the GUI) just gets an error, which changes nothing.
            if let Ok(h) = unsafe { GetStdHandle(which) } {
                let _ = unsafe { SetHandleInformation(h, HANDLE_FLAG_INHERIT.0, HANDLE_FLAGS(0)) };
            }
        }
    }
}

#[cfg(not(windows))]
mod imp {
    use std::sync::atomic::{AtomicI32, Ordering};

    use crate::SupervisorError;

    /// A Unix process group that is signalled as a unit. The child is spawned
    /// with `process_group(0)`, making it the leader of a new group whose id
    /// equals its pid, so `killpg` reaches the service and everything it forked.
    pub struct JobGroup {
        pgid: AtomicI32,
    }

    impl JobGroup {
        pub fn new() -> Result<Self, SupervisorError> {
            Ok(JobGroup {
                pgid: AtomicI32::new(0),
            })
        }

        /// A process group does not take its members down when this process
        /// exits, so there is nothing to release.
        pub fn release(&self) {}

        pub fn assign(&self, child: &tokio::process::Child) -> Result<(), SupervisorError> {
            let pid = child.id().ok_or(SupervisorError::NoHandle)?;
            self.pgid.store(pid as i32, Ordering::SeqCst);
            Ok(())
        }

        fn signal(&self, sig: i32) -> bool {
            let pgid = self.pgid.load(Ordering::SeqCst);
            if pgid <= 0 {
                return false;
            }
            // SAFETY: killpg on a group we created; a dead group just returns ESRCH.
            unsafe { libc::killpg(pgid, sig) == 0 }
        }

        /// Ask the whole group to shut down cleanly. Returns true if the signal
        /// was delivered, so the caller knows a graceful wait is worthwhile.
        pub fn request_terminate(&self) -> bool {
            self.signal(libc::SIGTERM)
        }
    }

    impl Drop for JobGroup {
        fn drop(&mut self) {
            // The escalation that mirrors JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE.
            self.signal(libc::SIGKILL);
        }
    }

    /// Whether a pid from an earlier run is still alive. Signal 0 performs the
    /// existence check without delivering anything.
    pub fn pid_alive(pid: u32) -> bool {
        pid > 0 && unsafe { libc::kill(pid as i32, 0) == 0 }
    }

    /// Signal a service this run did not spawn: an earlier app run recorded its
    /// pid, and its group leader is that same pid, so the whole tree (nginx
    /// workers included) is reachable with one `killpg`. The bare `kill` covers
    /// a process that never became a group leader.
    pub fn signal_foreign(pid: u32, graceful: bool) -> bool {
        if pid == 0 {
            return false;
        }
        let sig = if graceful {
            libc::SIGTERM
        } else {
            libc::SIGKILL
        };
        let pid = pid as i32;
        // SAFETY: signalling a pid we recorded ourselves; a dead one is ESRCH.
        // The caller has already established that this pid is still the process
        // it recorded — `killpg` first means an unrelated group leader would
        // take its whole group down with it.
        unsafe {
            let group = libc::killpg(pid, sig) == 0;
            let single = libc::kill(pid, sig) == 0;
            group || single
        }
    }

    /// When the process behind `pid` started, as a token that changes when the
    /// pid is reused.
    ///
    /// Field 22 of `/proc/<pid>/stat` — the start time in clock ticks since
    /// boot. It is read from after the last `)` because the second field is the
    /// executable name in parentheses and may itself contain spaces and
    /// parentheses.
    #[cfg(target_os = "linux")]
    pub fn pid_start_token(pid: u32) -> Option<u64> {
        let stat = std::fs::read_to_string(format!("/proc/{pid}/stat")).ok()?;
        let after_comm = &stat[stat.rfind(')')? + 1..];
        // Fields resume at 3 (state), so field 22 is the 20th from here.
        after_comm.split_whitespace().nth(19)?.parse().ok()
    }

    /// Nothing portable to read on the other Unixes, so a pid there cannot be
    /// verified and nothing will be signalled on its say-so.
    #[cfg(not(target_os = "linux"))]
    pub fn pid_start_token(_pid: u32) -> Option<u64> {
        None
    }

    #[cfg(target_os = "linux")]
    pub fn pid_exe(pid: u32) -> Option<std::path::PathBuf> {
        std::fs::read_link(format!("/proc/{pid}/exe")).ok()
    }

    #[cfg(not(target_os = "linux"))]
    pub fn pid_exe(_pid: u32) -> Option<std::path::PathBuf> {
        None
    }

    /// Unix children only receive the descriptors they are given (std sets
    /// close-on-exec on everything else), so there is nothing to do.
    pub fn keep_std_handles_private() {}
}

pub use imp::JobGroup;

/// Construct a job group (or fail with a typed error).
pub fn new_job() -> Result<JobGroup, SupervisorError> {
    JobGroup::new()
}

pub use imp::{keep_std_handles_private, pid_alive, pid_exe, pid_start_token, signal_foreign};
