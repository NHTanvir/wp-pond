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
    }

    impl Drop for JobGroup {
        fn drop(&mut self) {
            unsafe {
                let _ = CloseHandle(self.job);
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
}

pub use imp::JobGroup;

/// Construct a job group (or fail with a typed error).
pub fn new_job() -> Result<JobGroup, SupervisorError> {
    JobGroup::new()
}
