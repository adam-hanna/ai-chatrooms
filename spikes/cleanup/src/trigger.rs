//! Three ways for a helper process to see the death of its parent.

use std::time::Duration;

use anyhow::{Result, bail};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Trigger {
    /// Poll `getppid`. When the parent dies, the system gives the process a
    /// new parent (launchd, pid 1), and the value changes.
    Ppid,
    /// Read a pipe whose write end only the parent holds. The read returns
    /// EOF when the parent dies, by any cause.
    Pipe,
    /// `kqueue` with `EVFILT_PROC` and `NOTE_EXIT` on the pid of the parent.
    Kqueue,
}

impl Trigger {
    pub fn parse(text: &str) -> Option<Self> {
        match text {
            "ppid" => Some(Self::Ppid),
            "pipe" => Some(Self::Pipe),
            "kqueue" => Some(Self::Kqueue),
            _ => None,
        }
    }

    pub fn name(self) -> &'static str {
        match self {
            Self::Ppid => "ppid",
            Self::Pipe => "pipe",
            Self::Kqueue => "kqueue",
        }
    }
}

fn parent_is(parent: i32) -> bool {
    // SAFETY: `getppid` reads only.
    unsafe { libc::getppid() == parent }
}

/// Block until the parent process `parent` is dead. `pipe_fd` is the read end
/// for `Trigger::Pipe`.
pub fn wait_parent_death(trigger: Trigger, parent: i32, pipe_fd: i32) -> Result<()> {
    match trigger {
        Trigger::Ppid => {
            while parent_is(parent) {
                std::thread::sleep(Duration::from_millis(100));
            }
            Ok(())
        }
        Trigger::Pipe => {
            let mut buf = [0u8; 64];
            loop {
                // SAFETY: `read` into a buffer of the given size.
                let n = unsafe { libc::read(pipe_fd, buf.as_mut_ptr().cast(), buf.len()) };
                if n == 0 {
                    return Ok(());
                }
                if n < 0 {
                    let err = std::io::Error::last_os_error();
                    if err.kind() != std::io::ErrorKind::Interrupted {
                        bail!("read of the pipe failed: {err}");
                    }
                }
            }
        }
        Trigger::Kqueue => kqueue_wait(parent),
    }
}

#[cfg(target_os = "macos")]
fn kqueue_wait(parent: i32) -> Result<()> {
    // SAFETY: plain system calls with values that this function owns.
    unsafe {
        let kq = libc::kqueue();
        if kq < 0 {
            bail!("kqueue failed: {}", std::io::Error::last_os_error());
        }
        let mut change: libc::kevent = std::mem::zeroed();
        change.ident = parent as libc::uintptr_t;
        change.filter = libc::EVFILT_PROC;
        change.flags = libc::EV_ADD | libc::EV_ONESHOT;
        change.fflags = libc::NOTE_EXIT;
        let rc = libc::kevent(kq, &change, 1, std::ptr::null_mut(), 0, std::ptr::null());
        if rc < 0 {
            let err = std::io::Error::last_os_error();
            libc::close(kq);
            // ESRCH: the parent died before the registration.
            if err.raw_os_error() == Some(libc::ESRCH) {
                return Ok(());
            }
            bail!("kevent registration failed: {err}");
        }
        // The parent can die, and another process can get its pid, before
        // the registration. The parent ID shows that.
        if !parent_is(parent) {
            libc::close(kq);
            return Ok(());
        }
        let mut event: libc::kevent = std::mem::zeroed();
        loop {
            let n = libc::kevent(kq, std::ptr::null(), 0, &mut event, 1, std::ptr::null());
            if n > 0 {
                libc::close(kq);
                return Ok(());
            }
            if n < 0 {
                let err = std::io::Error::last_os_error();
                if err.kind() != std::io::ErrorKind::Interrupted {
                    libc::close(kq);
                    bail!("kevent wait failed: {err}");
                }
            }
        }
    }
}

#[cfg(not(target_os = "macos"))]
fn kqueue_wait(_parent: i32) -> Result<()> {
    bail!("the kqueue trigger is only for macOS in this spike")
}
