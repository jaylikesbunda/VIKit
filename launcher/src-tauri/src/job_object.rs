//! Windows Job Object ownership for a preparation's child tree.
//!
//! The launcher creates one job per preparation with
//! `JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE`, assigns the child immediately after
//! spawn, and keeps the handle for the job's lifetime. Cancel and launcher
//! close therefore terminate every descendant (the driver's helper threads
//! are in-process, but a relaunched title or wrapper is not) without leaving
//! an orphan holding GPU state or cache files.

#[cfg(windows)]
use std::sync::Arc;

#[cfg(windows)]
use windows_sys::Win32::Foundation::{CloseHandle, HANDLE};
#[cfg(windows)]
use windows_sys::Win32::System::JobObjects::{
    AssignProcessToJobObject, CreateJobObjectW, JOBOBJECT_EXTENDED_LIMIT_INFORMATION,
    JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE, JobObjectExtendedLimitInformation, SetInformationJobObject,
    TerminateJobObject,
};
#[cfg(windows)]
use windows_sys::Win32::System::Threading::{
    OpenProcess, PROCESS_SET_QUOTA, PROCESS_TERMINATE,
};

#[cfg(windows)]
pub struct JobHandle {
    handle: HANDLE,
}

// SAFETY: a job object handle is kernel-owned and the Windows API is
// thread-safe for these calls.
#[cfg(windows)]
unsafe impl Send for JobHandle {}
#[cfg(windows)]
unsafe impl Sync for JobHandle {}

#[cfg(windows)]
impl JobHandle {
    pub fn new() -> Result<Arc<JobHandle>, String> {
        // SAFETY: a plain kernel object creation with no inherited handle.
        let handle = unsafe { CreateJobObjectW(std::ptr::null(), std::ptr::null()) };
        if handle.is_null() {
            return Err(format!(
                "creating a Windows Job Object failed: {}",
                std::io::Error::last_os_error()
            ));
        }
        let job = Arc::new(JobHandle { handle });
        let mut info: JOBOBJECT_EXTENDED_LIMIT_INFORMATION = unsafe { std::mem::zeroed() };
        info.BasicLimitInformation.LimitFlags = JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE;
        // SAFETY: `info` is a valid structure for the requested class.
        let ok = unsafe {
            SetInformationJobObject(
                job.handle,
                JobObjectExtendedLimitInformation,
                (&raw const info).cast(),
                std::mem::size_of_val(&info) as u32,
            )
        };
        if ok == 0 {
            return Err(format!(
                "configuring kill-on-close for the preparation Job Object failed: {}",
                std::io::Error::last_os_error()
            ));
        }
        Ok(job)
    }

    pub fn assign(&self, pid: u32) -> Result<(), String> {
        // SAFETY: the PID names the child just spawned; access is closed
        // immediately after assignment.
        unsafe {
            let process = OpenProcess(PROCESS_SET_QUOTA | PROCESS_TERMINATE, 0, pid);
            if process.is_null() {
                return Err(format!(
                    "opening child process {pid} for Job Object assignment failed: {}",
                    std::io::Error::last_os_error()
                ));
            }
            let ok = AssignProcessToJobObject(self.handle, process);
            let error = std::io::Error::last_os_error();
            CloseHandle(process);
            if ok == 0 {
                return Err(format!(
                    "assigning child process {pid} to the preparation Job Object failed: {error}"
                ));
            }
        }
        Ok(())
    }

    pub fn terminate(&self, exit_code: u32) {
        // SAFETY: the job handle is live for this call.
        unsafe {
            let _ = TerminateJobObject(self.handle, exit_code);
        }
    }
}

#[cfg(windows)]
impl Drop for JobHandle {
    fn drop(&mut self) {
        // SAFETY: the handle is owned by this object and closed once.
        unsafe {
            let _ = CloseHandle(self.handle);
        }
    }
}

#[cfg(not(windows))]
pub struct JobHandle;

#[cfg(not(windows))]
impl JobHandle {
    pub fn new() -> Result<std::sync::Arc<JobHandle>, String> {
        Ok(std::sync::Arc::new(JobHandle))
    }

    pub fn assign(&self, _pid: u32) -> Result<(), String> {
        Ok(())
    }

    pub fn terminate(&self, _exit_code: u32) {}
}
