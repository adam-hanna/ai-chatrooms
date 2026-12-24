//! The platform-specific process code: process facts, signals, groups and
//! private files (`docs/design.md`, section 4.5).
//!
//! This file and the files in `platform/` are the only files of the crate
//! with `unsafe` code or a `cfg` on the target OS (`tests/architecture.rs`
//! checks it). Each function with an `unsafe` block has
//! `#[allow(unsafe_code)]`.
//!
//! - `platform/unix.rs`: macOS and Linux. Signals, sessions and process
//!   groups.
//! - `platform/windows.rs`: Windows. A job object for each child that leads a
//!   group, `TerminateProcess` after the identity check, and access control
//!   lists for the private files.
//!
//! This file has the types and the functions that are the same on each
//! system. Each system file gives the same public functions, so the other
//! modules have no `cfg`.
//!
//! Safety rule of each system file: no function stops a process or a group
//! that did not pass the identity check directly before. No function stops
//! pid 0, pid 1, the core itself or the group of the core.

use serde::{Deserialize, Serialize};

#[cfg(unix)]
mod unix;
#[cfg(unix)]
pub use unix::*;

#[cfg(windows)]
mod windows;
#[cfg(windows)]
pub use windows::*;

/// A process, identified by its pid and its start time. A pid alone is not an
/// identity: the OS gives a free pid to a new process.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct ProcessIdentity {
    pub pid: u32,
    /// The start time from the OS, in microseconds. On Linux it has the
    /// precision of a clock tick. Only equality is used.
    pub started_at_us: i64,
}

/// The facts about one live process.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ProcessFacts {
    pub pid: u32,
    /// The parent. On Windows it is 0 when the parent is gone or when
    /// another process has its pid now.
    pub ppid: u32,
    /// The process group. On Windows it is the pid for a child that leads a
    /// job of the core, and 0 for each other process.
    pub pgid: u32,
    pub started_at_us: i64,
}

impl ProcessFacts {
    /// The identity of the process.
    pub fn identity(&self) -> ProcessIdentity {
        ProcessIdentity {
            pid: self.pid,
            started_at_us: self.started_at_us,
        }
    }
}

/// The result of the identity check.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum IdentityCheck {
    /// The pid is alive and has the recorded start time.
    Same,
    /// No live process has the pid. A zombie counts as gone.
    Gone,
    /// The pid is alive with a different start time: another process has it.
    Reused,
}

/// A signal that the core sends. Windows has only [`Signal::Kill`]: the two
/// others send nothing there, and the stop procedure then has no graceful
/// step.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Signal {
    Term,
    Int,
    Kill,
}

/// What one wait of a [`ForkWatch`] gave: the pids of the watched processes
/// that forked, and of those that exited (issue #454).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ForkEvents {
    pub forked: Vec<u32>,
    pub exited: Vec<u32>,
}

/// Compares the live process with the recorded identity. Equality of the start
/// time, with no tolerance.
pub fn check(identity: &ProcessIdentity) -> IdentityCheck {
    match facts(identity.pid) {
        None => IdentityCheck::Gone,
        Some(live) if live.started_at_us == identity.started_at_us => IdentityCheck::Same,
        Some(_) => IdentityCheck::Reused,
    }
}

/// Each live process below `root` in the process tree, without `root`. Empty
/// when `root` does not pass `check`. The walk follows the parent pid, so it
/// finds a process only while each process between it and `root` is alive.
pub fn descendants(root: &ProcessIdentity) -> Vec<ProcessIdentity> {
    descendants_in(&all_processes(), root)
}

/// [`descendants`] on a list of processes that the caller read one time
/// ([`all_processes`]), for more than one root. Empty when `root` is not in
/// the list with its recorded start time.
pub fn descendants_in(all: &[ProcessFacts], root: &ProcessIdentity) -> Vec<ProcessIdentity> {
    if !all.iter().any(|process| process.identity() == *root) {
        return Vec::new();
    }
    let mut parents = vec![root.pid];
    let mut found = Vec::new();
    let mut index = 0;
    while let Some(parent) = parents.get(index).copied() {
        for process in all {
            if process.ppid == parent && !parents.contains(&process.pid) {
                parents.push(process.pid);
                found.push(process.identity());
            }
        }
        index += 1;
    }
    found
}

/// The soft limit of open files that the core asks for at startup. An app
/// that Finder starts gets a soft limit of 256 on macOS, and each agent
/// holds pipes, a bus connection and database files. 10240 is `OPEN_MAX` of
/// macOS, the highest value that `setrlimit` takes there.
pub const OPEN_FILE_TARGET: u64 = 10_240;

/// The new soft limit of open files for the limits `soft` and `hard`, or
/// `None` when the soft limit is already high enough. It never lowers a
/// limit and never goes above `hard`.
pub fn open_file_limit_target(soft: u64, hard: u64) -> Option<u64> {
    let target = OPEN_FILE_TARGET.min(hard);
    (soft < target).then_some(target)
}

/// [`program_command`] with the `PATH` of this process, for a test that
/// starts an executable file itself. A file that the system cannot start
/// gives the file itself: the start then fails with the error of the system.
#[cfg(any(test, feature = "test-support"))]
pub fn test_program_command(
    path: &std::path::Path,
) -> (std::path::PathBuf, Vec<std::ffi::OsString>) {
    program_command(path, std::env::var_os("PATH").as_deref())
        .unwrap_or_else(|| (path.to_path_buf(), Vec::new()))
}

/// Makes a symbolic link at `link` to `target` for a test. `Ok(false)` on a
/// Windows that cannot make a link (no developer mode): the test then ends
/// early. For a link to a folder, use `dir_link`: it works on each machine.
///
/// # Errors
///
/// Returns each other error of the system.
#[cfg(any(test, feature = "test-support"))]
pub fn symlink_if_possible(
    target: &std::path::Path,
    link: &std::path::Path,
) -> std::io::Result<bool> {
    match symlink(target, link) {
        Ok(()) => Ok(true),
        Err(_) if !UNIX_PATHS => Ok(false),
        Err(error) => Err(error),
    }
}
