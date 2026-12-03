//! A child process together with what it starts (hooks, helpers, transports), so a
//! deadline ends all of them rather than leaving orphans holding locks.

use std::process::{Child, Command};

/// Starts `command`'s process in a process group of its own on unix, so `Tree::kill`
/// reaches everything it starts. Call before spawning.
pub(crate) fn isolate(command: &mut Command) {
    #[cfg(unix)]
    {
        use std::os::unix::process::CommandExt;
        command.process_group(0);
    }
    #[cfg(not(unix))]
    let _ = command;
}

/// The processes a child started from an `isolate`d command belongs with: its process
/// group on unix, a job on Windows.
pub(crate) struct Tree {
    #[cfg(windows)]
    job: Option<std::os::windows::io::OwnedHandle>,
}

impl Tree {
    /// A tree that also ends when it is dropped (on Windows, where a job can do that), so
    /// nothing the child started outlives its caller.
    pub(crate) fn of(child: &Child) -> Self {
        #[cfg(not(windows))]
        let _ = child;
        Self {
            #[cfg(windows)]
            job: unsafe { crate::conpty::create_kill_on_close_job(child) }.ok(),
        }
    }

    /// A tree only `kill` ends: what the child leaves running after it exits on its own
    /// (git's detached `gc --auto`, its fsmonitor daemon) keeps running.
    pub(crate) fn detached(child: &Child) -> Self {
        #[cfg(not(windows))]
        let _ = child;
        Self {
            #[cfg(windows)]
            job: unsafe { plain_job(child) }.ok(),
        }
    }

    /// Ends `child` and every process in its tree. The caller still reaps `child`.
    pub(crate) fn kill(&mut self, child: &mut Child) {
        #[cfg(unix)]
        unsafe {
            libc::kill(-(child.id() as libc::pid_t), libc::SIGKILL);
        }
        #[cfg(windows)]
        if let Some(job) = self.job.take() {
            use std::os::windows::io::AsRawHandle;
            use windows::Win32::Foundation::HANDLE;
            let _ = unsafe {
                windows::Win32::System::JobObjects::TerminateJobObject(
                    HANDLE(job.as_raw_handle()),
                    1,
                )
            };
        }
        let _ = child.kill();
    }
}

/// A job holding `process` with no limits, so closing its handle leaves its processes be.
#[cfg(windows)]
unsafe fn plain_job(
    process: &impl std::os::windows::io::AsRawHandle,
) -> windows::core::Result<std::os::windows::io::OwnedHandle> {
    use std::os::windows::io::{AsRawHandle, FromRawHandle, OwnedHandle};
    use windows::Win32::Foundation::HANDLE;
    use windows::Win32::System::JobObjects::{AssignProcessToJobObject, CreateJobObjectW};
    use windows::core::PCWSTR;
    let job = unsafe { CreateJobObjectW(None, PCWSTR::null())? };
    let job = unsafe { OwnedHandle::from_raw_handle(job.0) };
    unsafe {
        AssignProcessToJobObject(HANDLE(job.as_raw_handle()), HANDLE(process.as_raw_handle()))?;
    }
    Ok(job)
}
