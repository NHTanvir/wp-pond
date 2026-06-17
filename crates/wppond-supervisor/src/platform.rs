//! Platform-specific child-tree termination. On Windows a Job Object with
//! `JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE` guarantees the whole tree dies when the
//! job handle closes. On Unix this is a no-op placeholder (process groups land
//! with the cross-platform port).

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
    use crate::SupervisorError;

    pub struct JobGroup;

    impl JobGroup {
        pub fn new() -> Result<Self, SupervisorError> {
            Ok(JobGroup)
        }
        pub fn assign(&self, _child: &tokio::process::Child) -> Result<(), SupervisorError> {
            Ok(()) // process-group kill lands with the Unix port
        }
    }
}

pub use imp::JobGroup;

/// Construct a job group (or fail with a typed error).
pub fn new_job() -> Result<JobGroup, SupervisorError> {
    JobGroup::new()
}
