//! A Job Object that ends its processes when the app closes or crashes: the
//! kernel terminates them once the last handle to the job is gone.
use std::{
    io,
    os::windows::io::{AsRawHandle, FromRawHandle, OwnedHandle, RawHandle},
    time::{Duration, Instant},
};
use windows_sys::Win32::{
    Foundation::HANDLE,
    System::JobObjects::{
        AssignProcessToJobObject, CreateJobObjectW, JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE,
        JOBOBJECT_BASIC_ACCOUNTING_INFORMATION, JOBOBJECT_EXTENDED_LIMIT_INFORMATION,
        JobObjectBasicAccountingInformation, JobObjectExtendedLimitInformation,
        QueryInformationJobObject, SetInformationJobObject, TerminateJobObject,
    },
};

pub struct Job(OwnedHandle);
impl Job {
    pub fn kill_on_close() -> io::Result<Self> {
        // SAFETY: an unnamed job with default security. A non-null result is a
        // new handle owned here, and the information structure has its exact type.
        unsafe {
            let handle = CreateJobObjectW(std::ptr::null(), std::ptr::null());
            if handle.is_null() {
                return Err(io::Error::last_os_error());
            }
            let job = Self(OwnedHandle::from_raw_handle(handle as RawHandle));
            let mut limits = std::mem::zeroed::<JOBOBJECT_EXTENDED_LIMIT_INFORMATION>();
            limits.BasicLimitInformation.LimitFlags = JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE;
            if SetInformationJobObject(
                handle,
                JobObjectExtendedLimitInformation,
                (&raw const limits).cast(),
                size_of::<JOBOBJECT_EXTENDED_LIMIT_INFORMATION>() as u32,
            ) == 0
            {
                return Err(io::Error::last_os_error());
            }
            Ok(job)
        }
    }
    fn handle(&self) -> HANDLE {
        self.0.as_raw_handle() as HANDLE
    }
    /// Add a running process. Processes it starts from now on join as well.
    pub fn assign(&self, process: RawHandle) -> io::Result<()> {
        // SAFETY: the caller's process handle and this job handle are live.
        if unsafe { AssignProcessToJobObject(self.handle(), process as HANDLE) } == 0 {
            return Err(io::Error::last_os_error());
        }
        Ok(())
    }
    /// Terminate every process of the job.
    pub fn terminate(&self) -> io::Result<()> {
        // SAFETY: the job handle is live.
        if unsafe { TerminateJobObject(self.handle(), 1) } == 0 {
            return Err(io::Error::last_os_error());
        }
        Ok(())
    }
    fn active_processes(&self) -> io::Result<u32> {
        // SAFETY: the buffer has the queried type and is written on success.
        unsafe {
            let mut info = std::mem::zeroed::<JOBOBJECT_BASIC_ACCOUNTING_INFORMATION>();
            if QueryInformationJobObject(
                self.handle(),
                JobObjectBasicAccountingInformation,
                (&raw mut info).cast(),
                size_of::<JOBOBJECT_BASIC_ACCOUNTING_INFORMATION>() as u32,
                std::ptr::null_mut(),
            ) == 0
            {
                return Err(io::Error::last_os_error());
            }
            Ok(info.ActiveProcesses)
        }
    }
    /// Wait until no process is left. Termination is asynchronous, and a dying
    /// process still holds its files open.
    pub async fn wait_empty(&self, limit: Duration) -> io::Result<bool> {
        let deadline = Instant::now() + limit;
        while self.active_processes()? > 0 {
            if Instant::now() >= deadline {
                return Ok(false);
            }
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
        Ok(true)
    }
}
