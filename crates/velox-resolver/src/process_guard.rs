use std::process::ExitStatus;
use std::time::Duration;
use tokio::process::{Child, Command};

use crate::error::{ResolverError, Result};

/// Cross-platform child process lifecycle guard preventing orphan sidecar processes.
///
/// - **Windows**: Attaches the child to a Win32 Job Object configured with
///   `JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE`. Dropping the guard (or crashing the parent)
///   terminates the entire child process tree immediately.
/// - **Unix**: Places the child in its own process group (`process_group(0)`) and sets
///   `PR_SET_PDEATHSIG` on Linux. Dropping the guard sends `SIGTERM` followed by `SIGKILL`
///   to the entire process group.
pub struct ProcessGuard {
    child: Child,
    pid: Option<u32>,
    exited: bool,
    #[cfg(windows)]
    job_handle: WindowsJobHandle,
}

#[cfg(windows)]
struct WindowsJobHandle {
    handle: windows_sys::Win32::Foundation::HANDLE,
}

#[cfg(windows)]
// SAFETY: Win32 Job Object handles are kernel handles safe to transfer across threads.
unsafe impl Send for WindowsJobHandle {}

#[cfg(windows)]
impl WindowsJobHandle {
    fn create_and_assign(child_raw_handle: *mut std::ffi::c_void) -> Result<Self> {
        use std::mem::size_of;
        use windows_sys::Win32::Foundation::CloseHandle;
        use windows_sys::Win32::System::JobObjects::{
            AssignProcessToJobObject, CreateJobObjectW, JobObjectExtendedLimitInformation,
            SetInformationJobObject, JOBOBJECT_EXTENDED_LIMIT_INFORMATION,
            JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE,
        };

        // SAFETY: Passing null security attributes and null name creates an anonymous Job Object.
        let job = unsafe { CreateJobObjectW(std::ptr::null(), std::ptr::null()) };
        if job.is_null() {
            return Err(ResolverError::ProcessGuard(format!(
                "CreateJobObjectW failed: {}",
                std::io::Error::last_os_error()
            )));
        }

        let mut info: JOBOBJECT_EXTENDED_LIMIT_INFORMATION = unsafe { std::mem::zeroed() };
        info.BasicLimitInformation.LimitFlags = JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE;

        // SAFETY: `info` is properly initialized and sized for JobObjectExtendedLimitInformation.
        let set_ok = unsafe {
            SetInformationJobObject(
                job,
                JobObjectExtendedLimitInformation,
                (&raw const info).cast(),
                size_of::<JOBOBJECT_EXTENDED_LIMIT_INFORMATION>() as u32,
            )
        };
        if set_ok == 0 {
            let err = std::io::Error::last_os_error();
            unsafe { CloseHandle(job) };
            return Err(ResolverError::ProcessGuard(format!(
                "SetInformationJobObject failed: {err}"
            )));
        }

        // SAFETY: `child_raw_handle` is a valid Win32 process handle owned by `Child`.
        let assign_ok = unsafe { AssignProcessToJobObject(job, child_raw_handle) };
        if assign_ok == 0 {
            let err = std::io::Error::last_os_error();
            unsafe { CloseHandle(job) };
            return Err(ResolverError::ProcessGuard(format!(
                "AssignProcessToJobObject failed: {err}"
            )));
        }

        Ok(Self { handle: job })
    }

    fn terminate_and_close(&mut self) {
        use windows_sys::Win32::Foundation::CloseHandle;
        use windows_sys::Win32::System::JobObjects::TerminateJobObject;

        if !self.handle.is_null() {
            // SAFETY: Valid job handle owned exclusively by this struct.
            unsafe {
                TerminateJobObject(self.handle, 1);
                CloseHandle(self.handle);
            }
            self.handle = std::ptr::null_mut();
        }
    }

    fn close_only(&mut self) {
        use windows_sys::Win32::Foundation::CloseHandle;

        if !self.handle.is_null() {
            // SAFETY: Valid job handle owned exclusively by this struct.
            unsafe {
                CloseHandle(self.handle);
            }
            self.handle = std::ptr::null_mut();
        }
    }
}

#[cfg(windows)]
impl Drop for WindowsJobHandle {
    fn drop(&mut self) {
        self.close_only();
    }
}

impl ProcessGuard {
    /// Spawn `command` bound to an orphan-proof lifecycle guard.
    pub fn spawn(mut command: Command) -> Result<Self> {
        #[cfg(windows)]
        {
            const CREATE_NO_WINDOW: u32 = 0x0800_0000;
            command.creation_flags(CREATE_NO_WINDOW);
        }

        #[cfg(unix)]
        {
            command.process_group(0);
            #[cfg(target_os = "linux")]
            // SAFETY: `prctl(PR_SET_PDEATHSIG, SIGKILL)` is async-signal-safe.
            unsafe {
                command.pre_exec(|| {
                    libc::prctl(libc::PR_SET_PDEATHSIG, libc::SIGKILL);
                    Ok(())
                });
            }
        }

        command.kill_on_drop(true);
        let child = command.spawn()?;
        let pid = child.id();

        #[cfg(windows)]
        let job_handle = {
            let raw = child.raw_handle().ok_or_else(|| {
                ResolverError::ProcessGuard("child process handle unavailable".into())
            })?;
            WindowsJobHandle::create_and_assign(raw)?
        };

        Ok(Self {
            child,
            pid,
            exited: false,
            #[cfg(windows)]
            job_handle,
        })
    }

    pub fn pid(&self) -> Option<u32> {
        self.pid
    }

    pub fn child_mut(&mut self) -> &mut Child {
        &mut self.child
    }

    /// Wait for the child to exit cleanly, returning its `ExitStatus`.
    pub async fn wait(&mut self) -> Result<ExitStatus> {
        let status = self.child.wait().await?;
        self.exited = true;
        Ok(status)
    }

    /// Wait for output with an explicit timeout; kills the process tree cleanly on timeout.
    pub async fn wait_with_output_timeout(
        mut self,
        timeout: Duration,
    ) -> Result<std::process::Output> {
        use tokio::io::AsyncReadExt;

        let mut stdout_pipe = self.child.stdout.take();
        let mut stderr_pipe = self.child.stderr.take();

        let stdout_task = tokio::spawn(async move {
            let mut buf = Vec::new();
            if let Some(ref mut out) = stdout_pipe {
                let _ = out.read_to_end(&mut buf).await;
            }
            buf
        });

        let stderr_task = tokio::spawn(async move {
            let mut buf = Vec::new();
            if let Some(ref mut err) = stderr_pipe {
                let _ = err.read_to_end(&mut buf).await;
            }
            buf
        });

        let status = match tokio::time::timeout(timeout, self.child.wait()).await {
            Ok(Ok(status)) => {
                self.exited = true;
                status
            }
            Ok(Err(e)) => {
                self.terminate_now();
                return Err(e.into());
            }
            Err(_) => {
                self.terminate_now();
                return Err(ResolverError::Timeout {
                    secs: timeout.as_secs(),
                });
            }
        };

        let stdout = stdout_task.await.unwrap_or_default();
        let stderr = stderr_task.await.unwrap_or_default();

        Ok(std::process::Output {
            status,
            stdout,
            stderr,
        })
    }

    /// Terminate the guarded process tree immediately.
    pub fn terminate_now(&mut self) {
        if self.exited {
            return;
        }
        self.exited = true;

        #[cfg(windows)]
        {
            self.job_handle.terminate_and_close();
            let _ = self.child.start_kill();
        }

        #[cfg(unix)]
        {
            if let Some(pid) = self.pid {
                let pgid = -(pid as i32);
                // SAFETY: Sending SIGTERM/SIGKILL to our own child's process group.
                unsafe {
                    libc::kill(pgid, libc::SIGTERM);
                }
                for _ in 0..10 {
                    if let Ok(Some(_)) = self.child.try_wait() {
                        return;
                    }
                    std::thread::sleep(Duration::from_millis(20));
                }
                unsafe {
                    libc::kill(pgid, libc::SIGKILL);
                }
            }
            let _ = self.child.start_kill();
        }
    }
}

impl Drop for ProcessGuard {
    fn drop(&mut self) {
        if !self.exited {
            self.terminate_now();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[cfg(windows)]
    fn is_process_alive(pid: u32) -> bool {
        use windows_sys::Win32::Foundation::{CloseHandle, STILL_ACTIVE};
        use windows_sys::Win32::System::Threading::{
            GetExitCodeProcess, OpenProcess, PROCESS_QUERY_LIMITED_INFORMATION,
        };

        unsafe {
            let handle = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, 0, pid);
            if handle.is_null() {
                return false;
            }
            let mut exit_code: u32 = 0;
            let ok = GetExitCodeProcess(handle, &mut exit_code);
            CloseHandle(handle);
            ok != 0 && exit_code == (STILL_ACTIVE as u32)
        }
    }

    #[cfg(unix)]
    fn is_process_alive(pid: u32) -> bool {
        unsafe { libc::kill(pid as i32, 0) == 0 }
    }

    #[tokio::test]
    async fn dropping_process_guard_kills_long_running_child_within_one_second() {
        #[cfg(windows)]
        let mut cmd = {
            let mut c = Command::new("powershell");
            c.args(["-NoProfile", "-Command", "Start-Sleep -Seconds 60"]);
            c
        };
        #[cfg(unix)]
        let mut cmd = {
            let mut c = Command::new("sleep");
            c.arg("60");
            c
        };

        cmd.stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::null());

        let guard = ProcessGuard::spawn(cmd).unwrap();
        let pid = guard.pid().unwrap();
        assert!(is_process_alive(pid), "child process should be running");

        let drop_start = std::time::Instant::now();
        drop(guard);

        let mut terminated = false;
        while drop_start.elapsed() < Duration::from_secs(1) {
            if !is_process_alive(pid) {
                terminated = true;
                break;
            }
            tokio::time::sleep(Duration::from_millis(25)).await;
        }

        assert!(
            terminated,
            "child process (pid={pid}) must terminate within 1 second after dropping ProcessGuard"
        );
    }
}
