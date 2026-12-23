//! A program together with everything it starts, so that a cancel ends all of it.

use std::process::Child;

/// Windows: a job object. It also has the programs that start while the others are being ended.
#[cfg(windows)]
pub(super) struct Group(*mut std::ffi::c_void);

#[cfg(windows)]
#[link(name = "kernel32")]
extern "system" {
    fn CreateJobObjectW(security: *const std::ffi::c_void, name: *const u16) -> *mut std::ffi::c_void;
    fn AssignProcessToJobObject(job: *mut std::ffi::c_void, process: *mut std::ffi::c_void) -> i32;
    fn TerminateJobObject(job: *mut std::ffi::c_void, exit: u32) -> i32;
    fn CloseHandle(handle: *mut std::ffi::c_void) -> i32;
}

#[cfg(windows)]
impl Group {
    pub fn of(child: &Child) -> Self {
        use std::os::windows::io::AsRawHandle;
        // SAFETY: a job of our own without a name, and the handle of a child that `child` keeps open.
        // Without a job, `end` still ends the child itself.
        unsafe {
            let job = CreateJobObjectW(std::ptr::null(), std::ptr::null());
            if !job.is_null() {
                AssignProcessToJobObject(job, child.as_raw_handle());
            }
            Group(job)
        }
    }

    pub fn end(&self, child: &mut Child) {
        if !self.0.is_null() {
            // SAFETY: the job is open until this value goes.
            unsafe { TerminateJobObject(self.0, 1) };
        }
        let _ = child.kill();
        let _ = child.wait();
    }
}

#[cfg(windows)]
impl Drop for Group {
    fn drop(&mut self) {
        if !self.0.is_null() {
            // SAFETY: closed once, and not used again.
            unsafe { CloseHandle(self.0) };
        }
    }
}

/// Elsewhere: a process group, which the caller asked for when it started the program.
#[cfg(not(windows))]
pub(super) struct Group(u32);

#[cfg(not(windows))]
impl Group {
    pub fn of(child: &Child) -> Self {
        Group(child.id())
    }

    pub fn end(&self, child: &mut Child) {
        use std::process::{Command, Stdio};
        // Not `-KILL`: with that form dash takes the `--` for a process.
        let _ = Command::new("sh")
            .args(["-c", &format!("kill -s KILL -- -{}", self.0)])
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .status();
        let _ = child.kill();
        let _ = child.wait();
    }
}
