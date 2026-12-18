//! The platform-specific process code: process facts, signals and sessions
//! (`docs/design.md`, section 4.5).
//!
//! This file is the only file of the crate with `unsafe` code or a `cfg` on
//! the target OS (`tests/architecture.rs` checks it). Each function with an
//! `unsafe` block has `#[allow(unsafe_code)]`.
//!
//! macOS reads the facts with `proc_pidinfo` (spike #18, tested). Linux reads
//! `/proc`. Linux is not a release target. CI builds the Linux code and runs
//! the tests of `tests/process_cleanup.rs` on it (issue #68).
//!
//! Wave 0 (#56) ports the tested functions of spike #18, because
//! `signal_group` needs `facts` and `check`, and `cli_env` needs
//! `new_session` and `signal_group`. Issue #68 adds the helpers of the
//! watchdog, the sweep and the exit hooks: [`signal_unreaped_group`],
//! [`descendants_in`], [`ensure_close_on_exec`] and [`exit_signal_pipe`].
//!
//! Linux: the start time counts from the boot of the machine, so a recorded
//! identity is not unique across a restart of the machine. Linux is not a
//! release target.
//!
//! Safety rule of this file: no function sends a signal to a pid or a group
//! that did not pass the identity check directly before. No function sends a
//! signal to pid 0, pid 1, the core itself or the process group of the core.
//! One exception that sends nothing: `check_known` calls `kill` with the
//! signal 0, which the system never delivers, to learn if a pid exists (also
//! pid 1; never pid 0).

use std::os::fd::{AsFd, AsRawFd, FromRawFd, IntoRawFd, OwnedFd};
use std::sync::atomic::{AtomicI32, Ordering};

use serde::{Deserialize, Serialize};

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
    pub ppid: u32,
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

/// A signal that the core sends.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Signal {
    Term,
    Int,
    Kill,
}

impl Signal {
    fn number(self) -> libc::c_int {
        match self {
            Self::Term => libc::SIGTERM,
            Self::Int => libc::SIGINT,
            Self::Kill => libc::SIGKILL,
        }
    }
}

/// The facts about `pid`, or `None` when no live process has it. A zombie
/// counts as gone: `proc_pidinfo` fails for a zombie (`ESRCH`, tested on
/// macOS 27).
#[cfg(target_os = "macos")]
#[allow(unsafe_code)]
pub fn facts(pid: u32) -> Option<ProcessFacts> {
    let raw = libc::pid_t::try_from(pid).ok().filter(|pid| *pid > 0)?;
    // SAFETY: `proc_bsdinfo` is plain data, so all zero bytes are a valid
    // value. `proc_pidinfo` writes at most `size` bytes into it.
    let mut info: libc::proc_bsdinfo = unsafe { std::mem::zeroed() };
    let size = libc::c_int::try_from(std::mem::size_of::<libc::proc_bsdinfo>()).ok()?;
    // SAFETY: the buffer is a valid `proc_bsdinfo` of `size` bytes.
    let written = unsafe {
        libc::proc_pidinfo(
            raw,
            libc::PROC_PIDTBSDINFO,
            0,
            (&raw mut info).cast::<libc::c_void>(),
            size,
        )
    };
    /// `SZOMB` of `<sys/proc.h>`.
    const ZOMBIE: u32 = 5;
    if written != size || info.pbi_status == ZOMBIE {
        return None;
    }
    let seconds = i64::try_from(info.pbi_start_tvsec).ok()?;
    let micros = i64::try_from(info.pbi_start_tvusec).ok()?;
    Some(ProcessFacts {
        pid,
        ppid: info.pbi_ppid,
        pgid: info.pbi_pgid,
        started_at_us: seconds.checked_mul(1_000_000)?.checked_add(micros)?,
    })
}

/// The facts about `pid`, or `None` when no live process has it. A zombie
/// counts as gone.
#[cfg(target_os = "linux")]
#[allow(unsafe_code)]
pub fn facts(pid: u32) -> Option<ProcessFacts> {
    if pid == 0 {
        return None;
    }
    // `/proc/<pid>/stat`: "pid (comm) state ppid pgrp session ... starttime".
    // The name can hold spaces and parentheses, so read after the last ')'.
    let stat = std::fs::read_to_string(format!("/proc/{pid}/stat")).ok()?;
    let close = stat.rfind(')')?;
    let fields: Vec<&str> = stat.get(close + 1..)?.split_whitespace().collect();
    if fields.first() == Some(&"Z") || fields.first() == Some(&"X") {
        return None;
    }
    let ticks: i64 = fields.get(19)?.parse().ok()?;
    // SAFETY: `sysconf` reads a constant of the system.
    #[allow(
        clippy::useless_conversion,
        reason = "c_long is i64 on 64-bit Linux and i32 on 32-bit Linux."
    )]
    let per_second = i64::from(unsafe { libc::sysconf(libc::_SC_CLK_TCK) });
    if per_second <= 0 {
        return None;
    }
    Some(ProcessFacts {
        pid,
        ppid: fields.get(1)?.parse().ok()?,
        pgid: fields.get(2)?.parse().ok()?,
        started_at_us: ticks.checked_mul(1_000_000)? / per_second,
    })
}

/// The pids of all processes.
#[cfg(target_os = "macos")]
#[allow(unsafe_code)]
fn all_pids() -> Vec<u32> {
    // SAFETY: with a null buffer, `proc_listallpids` returns only the count.
    let count = unsafe { libc::proc_listallpids(std::ptr::null_mut(), 0) };
    let Ok(count) = usize::try_from(count) else {
        return Vec::new();
    };
    // Room for processes that start between the two calls.
    let mut pids: Vec<libc::c_int> = vec![0; count + 256];
    let Ok(bytes) = libc::c_int::try_from(std::mem::size_of_val(pids.as_slice())) else {
        return Vec::new();
    };
    // SAFETY: the buffer has `bytes` bytes.
    let written =
        unsafe { libc::proc_listallpids(pids.as_mut_ptr().cast::<libc::c_void>(), bytes) };
    pids.truncate(usize::try_from(written).unwrap_or(0));
    pids.into_iter()
        .filter_map(|pid| u32::try_from(pid).ok())
        .filter(|pid| *pid > 0)
        .collect()
}

/// The pids of all processes.
#[cfg(target_os = "linux")]
fn all_pids() -> Vec<u32> {
    std::fs::read_dir("/proc")
        .map(|dir| {
            dir.filter_map(|entry| entry.ok()?.file_name().to_str()?.parse().ok())
                .collect()
        })
        .unwrap_or_default()
}

/// The facts about each live process that this user can read.
pub fn all_processes() -> Vec<ProcessFacts> {
    all_pids().into_iter().filter_map(facts).collect()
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

/// The pid and the process group of the core itself.
#[allow(unsafe_code)]
fn own_pid_and_group() -> (u32, u32) {
    // SAFETY: `getpgrp` only reads.
    let group = unsafe { libc::getpgrp() };
    (std::process::id(), u32::try_from(group).unwrap_or(0))
}

/// Sends the signal only if `check` gives `Same`. Never to pid 0, pid 1 or the
/// core itself. Returns `true` when the signal was sent.
#[allow(unsafe_code)]
pub fn signal(identity: &ProcessIdentity, signal: Signal) -> bool {
    let (me, _) = own_pid_and_group();
    if identity.pid <= 1 || identity.pid == me || check(identity) != IdentityCheck::Same {
        return false;
    }
    let Ok(pid) = libc::pid_t::try_from(identity.pid) else {
        return false;
    };
    // SAFETY: `kill` with a pid that passed the identity check.
    unsafe { libc::kill(pid, signal.number()) == 0 }
}

/// Sends the signal to the process group `pgid` only if the leader passes
/// `check` and leads `pgid`. While the leader lives, no other group can have
/// its ID. A leader that is gone gives no group signal: a group ID alone is
/// not an identity. Never to the group of the core. Returns `true` when the
/// signal was sent.
#[allow(unsafe_code)]
pub fn signal_group(leader: &ProcessIdentity, pgid: u32, signal: Signal) -> bool {
    let (_, own_group) = own_pid_and_group();
    if pgid <= 1 || pgid == own_group || leader.pid != pgid {
        return false;
    }
    let leads = facts(leader.pid)
        .is_some_and(|live| live.started_at_us == leader.started_at_us && live.pgid == pgid);
    if !leads {
        return false;
    }
    let Ok(group) = libc::pid_t::try_from(pgid) else {
        return false;
    };
    // SAFETY: `killpg` with a group whose leader passed the identity check.
    unsafe { libc::killpg(group, signal.number()) == 0 }
}

/// Sends the signal to the process group of a child that the caller started
/// as the leader of a new group (`new_process_group`) and did not reap. The
/// identity is the handle: tokio gives the pid only until the reap, and until
/// the reap (also as a zombie) the pid stays the pid of the child, so no other
/// process can lead a group with that ID. This works after the child exited,
/// when `signal_group` cannot check the leader any more. Never to the group of
/// the core. Returns `true` when the signal was sent, and `false` when the
/// group has no member left (`ESRCH`; a zombie is not a member).
#[allow(unsafe_code)]
pub fn signal_unreaped_group(child: &tokio::process::Child, signal: Signal) -> bool {
    let Some(pid) = child.id() else {
        return false;
    };
    let (me, own_group) = own_pid_and_group();
    if pid <= 1 || pid == me || pid == own_group {
        return false;
    }
    let Ok(group) = libc::pid_t::try_from(pid) else {
        return false;
    };
    // SAFETY: `killpg` with the group of a child that is not reaped.
    unsafe { libc::killpg(group, signal.number()) == 0 }
}

/// Makes the child call `setsid`, so that it leads a new session and a new
/// process group. A child in its own session gets no signal of the terminal of
/// the core.
#[allow(unsafe_code)]
pub fn new_session(command: &mut tokio::process::Command) {
    // SAFETY: the closure runs in the child between `fork` and `exec`. It
    // calls only `setsid`, which is async-signal-safe, and allocates nothing.
    unsafe {
        command.pre_exec(|| {
            if libc::setsid() < 0 {
                Err(std::io::Error::last_os_error())
            } else {
                Ok(())
            }
        });
    }
}

/// Makes the child the leader of a new process group (with no new session).
pub fn new_process_group(command: &mut tokio::process::Command) {
    command.process_group(0);
}

/// Makes the directory `path` with mode 0700: only the owner can list it or
/// open a file in it. The parent must exist, and `path` must not exist. The
/// Claude driver keeps the MCP configuration file with the member token in
/// such a directory (PRD 12).
pub fn create_private_dir(path: &std::path::Path) -> std::io::Result<()> {
    use std::os::unix::fs::DirBuilderExt;
    std::fs::DirBuilder::new().mode(0o700).create(path)
}

/// M5 (`docs/design-m5.md`, section 10.1): `path` is a directory, not a
/// symbolic link, that the user of the core owns and that no other user can
/// open (no permission bit for the group or the others). The supervisor
/// uses a folder in the shared temporary folder only when this is true.
#[allow(unsafe_code)]
pub fn is_own_private_dir(path: &std::path::Path) -> bool {
    use std::os::unix::fs::MetadataExt;
    let Ok(meta) = std::fs::symlink_metadata(path) else {
        return false;
    };
    // SAFETY: `geteuid` only reads.
    let uid = unsafe { libc::geteuid() };
    meta.is_dir() && meta.uid() == uid && meta.mode() & 0o077 == 0
}

/// Makes the new file `path` with mode 0600 and writes `bytes`. The file is
/// never readable by another user: the mode is set when the file is made, in
/// one step (`O_CREAT | O_EXCL`). The call fails when `path` exists, also as
/// a symbolic link.
pub fn write_private_file(path: &std::path::Path, bytes: &[u8]) -> std::io::Result<()> {
    use std::io::Write;
    use std::os::unix::fs::OpenOptionsExt;
    let mut file = std::fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .mode(0o600)
        .open(path)?;
    file.write_all(bytes)?;
    file.flush()
}

/// M4 (`docs/design-m4.md`, section 8.1): makes the new file `path` with
/// mode 0600 and opens it for writing, for a write in more than one step.
/// The mode is set when the file is made (`O_CREAT | O_EXCL`), and a
/// symbolic link at `path` is refused (`O_NOFOLLOW`), also a link to a
/// missing file: the call never writes through a link.
pub fn create_private_file(path: &std::path::Path) -> std::io::Result<std::fs::File> {
    use std::os::unix::fs::OpenOptionsExt;
    std::fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .mode(0o600)
        .custom_flags(libc::O_NOFOLLOW)
        .open(path)
}

/// Issue #360: reads the regular file `path`, at most `max` bytes. A
/// symbolic link at `path` is refused (`O_NOFOLLOW`). A FIFO or a device
/// does not block the open (`O_NONBLOCK`) and is refused after it. A file
/// with more than `max` bytes is an error. The worktree manager reads the
/// `.git` file of an agent worktree with it: the agent can replace that
/// file at any time.
pub fn read_regular_file(path: &std::path::Path, max: usize) -> std::io::Result<Vec<u8>> {
    use std::io::Read;
    use std::os::unix::fs::OpenOptionsExt;
    let file = std::fs::OpenOptions::new()
        .read(true)
        .custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK)
        .open(path)?;
    if !file.metadata()?.is_file() {
        return Err(std::io::Error::new(
            std::io::ErrorKind::InvalidInput,
            "not a regular file",
        ));
    }
    let mut bytes = Vec::new();
    let limit = u64::try_from(max).unwrap_or(u64::MAX).saturating_add(1);
    file.take(limit).read_to_end(&mut bytes)?;
    if bytes.len() > max {
        return Err(std::io::Error::new(
            std::io::ErrorKind::InvalidData,
            "the file is too large",
        ));
    }
    Ok(bytes)
}

/// Makes the directory `path` and each missing parent with mode 0700 (less
/// the bits of the umask). A directory that exists keeps its mode: the data
/// directory can be any folder (`AICHATROOMS_DATA_DIR`), and the app does
/// not change the mode of a folder that it did not make.
pub fn create_private_dir_all(path: &std::path::Path) -> std::io::Result<()> {
    use std::os::unix::fs::DirBuilderExt;
    std::fs::DirBuilder::new()
        .recursive(true)
        .mode(0o700)
        .create(path)
}

/// Opens the lock file `path` for reading and writing, and makes it with
/// mode 0600 when it does not exist. An older file with a wider mode gets
/// mode 0600 (best effort: the owner can change it). A symbolic link at
/// `path` is refused (`O_NOFOLLOW`), also a link to a missing file: the
/// lock never locks, changes or makes a file at another place.
pub fn open_private_lock_file(path: &std::path::Path) -> std::io::Result<std::fs::File> {
    use std::os::unix::fs::{OpenOptionsExt, PermissionsExt};
    let file = std::fs::OpenOptions::new()
        .read(true)
        .write(true)
        .create(true)
        .truncate(false)
        .mode(0o600)
        .custom_flags(libc::O_NOFOLLOW)
        .open(path)?;
    if file.metadata()?.permissions().mode() & 0o077 != 0 {
        let _ = file.set_permissions(std::fs::Permissions::from_mode(0o600));
    }
    Ok(file)
}

/// Issue #319: opens the log file `path` for appending, and makes it with
/// mode 0600 when it does not exist. An older file with a wider mode gets
/// mode 0600 (best effort). A symbolic link at `path` is refused
/// (`O_NOFOLLOW`). Each write goes to the end of the file, also after the
/// user empties it.
pub fn open_private_append_file(path: &std::path::Path) -> std::io::Result<std::fs::File> {
    use std::os::unix::fs::{OpenOptionsExt, PermissionsExt};
    let file = std::fs::OpenOptions::new()
        .append(true)
        .create(true)
        .mode(0o600)
        .custom_flags(libc::O_NOFOLLOW)
        .open(path)?;
    if file.metadata()?.permissions().mode() & 0o077 != 0 {
        let _ = file.set_permissions(std::fs::Permissions::from_mode(0o600));
    }
    Ok(file)
}

/// Issue #361 (PRD 12, F5 of the review): makes the database file `path`
/// with mode 0600 when it does not exist, and gives mode 0600 to the
/// database file and to its `-wal` and `-shm` files when their mode is
/// wider. Call it before SQLite opens the database.
///
/// SQLite makes the `-wal` and `-shm` files itself, also again after a
/// checkpoint or a close removes them. The Unix VFS gives each new one
/// exactly the permission bits of the database file: it reads them
/// (`findCreateFileMode`, and the shared memory open) and sets them with
/// `fchmod`, so the umask does not change them. A database file with mode
/// 0600 thus gives a `-wal` and a `-shm` with mode 0600 each time, with no
/// step after the open. SQLite keeps the mode of an existing `-wal` or
/// `-shm` that has content (for example after a crash of an older build):
/// this call tightens it.
///
/// A database file that is a symbolic link is followed, as SQLite follows
/// it: the mode of the target and of the `-wal` and `-shm` next to the
/// target are set. A data directory that is a link works as any folder. A
/// missing `-wal` or `-shm` is not an error.
pub fn prepare_private_database(path: &std::path::Path) -> std::io::Result<()> {
    use std::os::unix::fs::{OpenOptionsExt, PermissionsExt};
    let tighten = |file: &std::fs::File| -> std::io::Result<()> {
        if file.metadata()?.permissions().mode() & 0o077 != 0 {
            file.set_permissions(std::fs::Permissions::from_mode(0o600))?;
        }
        Ok(())
    };
    // SQLite opens the target of a link and puts its `-wal` and `-shm`
    // next to the target.
    let path = match std::fs::canonicalize(path) {
        Ok(target) => target,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => path.to_path_buf(),
        Err(error) => return Err(error),
    };
    // `create(true)` with no truncate: an existing database keeps its
    // content. A new empty file is a new database for SQLite.
    let database = std::fs::OpenOptions::new()
        .read(true)
        .write(true)
        .create(true)
        .truncate(false)
        .mode(0o600)
        .open(&path)?;
    tighten(&database)?;
    for suffix in ["-wal", "-shm"] {
        let mut name = path.as_os_str().to_owned();
        name.push(suffix);
        match std::fs::File::open(std::path::PathBuf::from(name)) {
            Ok(file) => tighten(&file)?,
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
            Err(error) => return Err(error),
        }
    }
    Ok(())
}

/// Issue #319: gives the directory `path`, which the app owns, mode 0700
/// when its mode is wider (best effort). Do not use it for a folder that
/// the user chose, such as the data directory.
pub fn restrict_own_dir(path: &std::path::Path) {
    use std::os::unix::fs::PermissionsExt;
    if let Ok(meta) = std::fs::symlink_metadata(path)
        && meta.is_dir()
        && meta.permissions().mode() & 0o077 != 0
    {
        let _ = std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o700));
    }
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

/// Raises the soft limit of open files of this process to
/// [`OPEN_FILE_TARGET`] (at most the hard limit). Child processes get the
/// new limit. Gives the old and the new soft limit, or `None` when no change
/// was necessary.
///
/// # Errors
///
/// Returns the error of `getrlimit` or `setrlimit`.
#[allow(unsafe_code)]
pub fn raise_open_file_limit() -> std::io::Result<Option<(u64, u64)>> {
    let mut limit = libc::rlimit {
        rlim_cur: 0,
        rlim_max: 0,
    };
    // SAFETY: `limit` is a valid `rlimit` for the call to write.
    if unsafe { libc::getrlimit(libc::RLIMIT_NOFILE, &raw mut limit) } != 0 {
        return Err(std::io::Error::last_os_error());
    }
    let old = limit.rlim_cur;
    let Some(target) = open_file_limit_target(old, limit.rlim_max) else {
        return Ok(None);
    };
    limit.rlim_cur = target;
    // SAFETY: `limit` is a valid `rlimit`; `setrlimit` only reads it.
    if unsafe { libc::setrlimit(libc::RLIMIT_NOFILE, &raw const limit) } != 0 {
        return Err(std::io::Error::last_os_error());
    }
    Ok(Some((old, target)))
}

/// The login shell of the account of the core, from the user database
/// (`getpwuid_r`). `cli_env` uses it when `SHELL` is not set
/// (`docs/design.md`, section 6, "Probe"). `None` when the account has no
/// shell entry.
#[allow(unsafe_code)]
pub fn account_shell() -> Option<std::path::PathBuf> {
    use std::os::unix::ffi::OsStrExt;

    // SAFETY: `getuid` only reads.
    let uid = unsafe { libc::getuid() };
    let mut buffer: Vec<libc::c_char> = vec![0; 1024];
    loop {
        // SAFETY: `passwd` is plain data, so all zero bytes are a valid value.
        let mut entry: libc::passwd = unsafe { std::mem::zeroed() };
        let mut result: *mut libc::passwd = std::ptr::null_mut();
        // SAFETY: each pointer is valid for the call, and `buffer.len()` is
        // the size of the buffer.
        let code = unsafe {
            libc::getpwuid_r(
                uid,
                &raw mut entry,
                buffer.as_mut_ptr(),
                buffer.len(),
                &raw mut result,
            )
        };
        if code == libc::ERANGE && buffer.len() < 1 << 20 {
            buffer.resize(buffer.len() * 2, 0);
            continue;
        }
        if code != 0 || result.is_null() || entry.pw_shell.is_null() {
            return None;
        }
        // SAFETY: `pw_shell` points into `buffer`, which lives here, and it
        // ends with a NUL.
        let shell = unsafe { std::ffi::CStr::from_ptr(entry.pw_shell) };
        let bytes = shell.to_bytes();
        if bytes.is_empty() {
            return None;
        }
        return Some(std::path::PathBuf::from(std::ffi::OsStr::from_bytes(bytes)));
    }
}

/// The signal that ended a process, if a signal ended it.
pub fn exit_signal(status: &std::process::ExitStatus) -> Option<i32> {
    use std::os::unix::process::ExitStatusExt;
    status.signal()
}

// The texts of git for the worktree manager (issue #216). The code of
// `worktree/` is portable. The text that names a tool of one system is here.

/// How to install git, for the text of `WorktreeError::GitNotFound`.
#[cfg(target_os = "macos")]
pub const GIT_INSTALL_HINT: &str = "install the command line tools with: xcode-select --install";

/// How to install git, for the text of `WorktreeError::GitNotFound`.
#[cfg(not(target_os = "macos"))]
pub const GIT_INSTALL_HINT: &str = "install git with the package manager of the system";

/// Tells if the error output of a git run says that git is not installed.
/// On macOS, `/usr/bin/git` is a stub that fails until the command line tools
/// are installed.
#[cfg(target_os = "macos")]
pub fn git_stub_without_tools(stderr: &str) -> bool {
    stderr.contains("xcrun: error") || stderr.contains("No developer tools were found")
}

/// Tells if the error output of a git run says that git is not installed.
/// Only macOS has a stub git.
#[cfg(not(target_os = "macos"))]
pub fn git_stub_without_tools(stderr: &str) -> bool {
    let _ = stderr;
    false
}

// File and byte helpers of `cli_env` (issue #58): the bytes of an `OsString`,
// the check that a file is executable, and helpers of its tests. The block
// of issue #68 below has the descriptor code of the watchdog pipe.

/// An `OsString` from raw bytes, for example a name or a value of the output
/// of `env -0`. On Unix each byte sequence is a valid `OsString`.
pub fn os_string_from_bytes(bytes: Vec<u8>) -> std::ffi::OsString {
    use std::os::unix::ffi::OsStringExt;
    std::ffi::OsString::from_vec(bytes)
}

/// Tells if `path` is a file that this user can execute (`access` with
/// `X_OK`). The check follows symbolic links. A directory is not an
/// executable file.
#[allow(unsafe_code)]
pub fn is_executable_file(path: &std::path::Path) -> bool {
    use std::os::unix::ffi::OsStrExt;
    if !std::fs::metadata(path).is_ok_and(|meta| meta.is_file()) {
        return false;
    }
    let Ok(path) = std::ffi::CString::new(path.as_os_str().as_bytes()) else {
        return false;
    };
    // SAFETY: `path` is a valid string that ends with a NUL. `access` only
    // reads it.
    unsafe { libc::access(path.as_ptr(), libc::X_OK) == 0 }
}

/// The session of a process (`getsid`), or `None` when it is gone. Tests
/// check with it that a child leads its own session.
#[cfg(test)]
#[allow(unsafe_code)]
pub(crate) fn session_id(pid: u32) -> Option<u32> {
    let pid = libc::pid_t::try_from(pid).ok()?;
    // SAFETY: `getsid` only reads.
    let session = unsafe { libc::getsid(pid) };
    u32::try_from(session).ok()
}

/// Sets the permission bits of a file. Tests make fake CLIs with it.
#[cfg(test)]
pub(crate) fn set_mode(path: &std::path::Path, mode: u32) -> std::io::Result<()> {
    use std::os::unix::fs::PermissionsExt;
    std::fs::set_permissions(path, std::fs::Permissions::from_mode(mode))
}

/// The permission bits of a file (no link is followed). Tests check the
/// mode of the database files with it.
#[cfg(test)]
pub(crate) fn mode_of(path: &std::path::Path) -> std::io::Result<u32> {
    use std::os::unix::fs::PermissionsExt;
    Ok(std::fs::symlink_metadata(path)?.permissions().mode() & 0o7777)
}

/// Makes a symbolic link at `link` to `target`. Tests use it.
#[cfg(test)]
pub(crate) fn symlink(target: &std::path::Path, link: &std::path::Path) -> std::io::Result<()> {
    std::os::unix::fs::symlink(target, link)
}

// ---------------------------------------------------------------------------
// Issue #68: the pipe of the watchdog and the exit signals. Keep this block
// together, so that a merge with other additions to this file stays simple.

/// The identity check with three answers and "unknown" (#131). `check` gives
/// `Gone` for each failure to read the facts. This one gives `Gone` only when
/// the system says that no process has the pid (`kill` with the signal 0
/// fails with `ESRCH`; the signal 0 is never delivered). A process of another
/// user (`EPERM`) gives `Reused`: the sweep uses this function for the core of
/// a row, and that core ran as this user, so the pid now belongs to another
/// process. Any other process that cannot be read (for example a zombie,
/// which `facts` cannot read on macOS) gives `None`: a core that the sweep
/// cannot identify counts as alive.
#[allow(unsafe_code)]
pub fn check_known(identity: &ProcessIdentity) -> Option<IdentityCheck> {
    if let Some(live) = facts(identity.pid) {
        return Some(if live.started_at_us == identity.started_at_us {
            IdentityCheck::Same
        } else {
            IdentityCheck::Reused
        });
    }
    // Never pid 0: `kill(0, ..)` names the group of the caller.
    let pid = libc::pid_t::try_from(identity.pid)
        .ok()
        .filter(|pid| *pid > 0)?;
    // SAFETY: `kill` with the signal 0 only checks that the pid exists.
    if unsafe { libc::kill(pid, 0) } == 0 {
        return None;
    }
    match std::io::Error::last_os_error().raw_os_error() {
        Some(libc::ESRCH) => Some(IdentityCheck::Gone),
        Some(libc::EPERM) => Some(IdentityCheck::Reused),
        _ => None,
    }
}

/// Sets close-on-exec on the descriptor if it is not set, so that no child
/// that starts later gets a copy. The standard library sets it on each pipe
/// that it makes. This is a check that does not depend on that.
///
/// # Errors
///
/// Returns the error of `fcntl`.
#[allow(unsafe_code)]
pub fn ensure_close_on_exec(fd: impl AsFd) -> std::io::Result<()> {
    let raw = fd.as_fd().as_raw_fd();
    // SAFETY: `fcntl` on a descriptor that `fd` borrows, so it is open.
    let flags = unsafe { libc::fcntl(raw, libc::F_GETFD) };
    if flags < 0 {
        return Err(std::io::Error::last_os_error());
    }
    if flags & libc::FD_CLOEXEC != 0 {
        return Ok(());
    }
    // SAFETY: as above.
    if unsafe { libc::fcntl(raw, libc::F_SETFD, flags | libc::FD_CLOEXEC) } < 0 {
        return Err(std::io::Error::last_os_error());
    }
    Ok(())
}

/// The signals that make the core stop its children and exit.
const EXIT_SIGNALS: [libc::c_int; 3] = [libc::SIGTERM, libc::SIGINT, libc::SIGHUP];

/// The write end of the pipe of [`exit_signal_pipe`], or -1.
static EXIT_SIGNAL_FD: AtomicI32 = AtomicI32::new(-1);

/// The location of `errno` of the current thread.
#[cfg(target_os = "macos")]
#[allow(unsafe_code)]
fn errno_location() -> *mut libc::c_int {
    // SAFETY: `__error` has no precondition.
    unsafe { libc::__error() }
}

/// The location of `errno` of the current thread.
#[cfg(target_os = "linux")]
#[allow(unsafe_code)]
fn errno_location() -> *mut libc::c_int {
    // SAFETY: `__errno_location` has no precondition.
    unsafe { libc::__errno_location() }
}

/// The signal handler of [`exit_signal_pipe`]. It only writes the signal
/// number to the pipe. `write` is async-signal-safe. The handler keeps the
/// `errno` of the thread that it interrupts.
#[allow(unsafe_code)]
extern "C" fn on_exit_signal(signal: libc::c_int) {
    let fd = EXIT_SIGNAL_FD.load(Ordering::Relaxed);
    if fd < 0 {
        return;
    }
    let byte = u8::try_from(signal).unwrap_or(0);
    let errno = errno_location();
    // SAFETY: `errno` points to the `errno` of this thread. The buffer is one
    // byte that lives on the stack. The write end is non-blocking: when the
    // pipe is full, the byte is lost, and an earlier byte is still unread.
    unsafe {
        let saved = *errno;
        libc::write(fd, (&raw const byte).cast::<libc::c_void>(), 1);
        *errno = saved;
    }
}

/// Sets close-on-exec, and `O_NONBLOCK` if `nonblocking`, on `fd`.
#[allow(unsafe_code)]
fn set_pipe_flags(fd: &OwnedFd, nonblocking: bool) -> std::io::Result<()> {
    ensure_close_on_exec(fd)?;
    if nonblocking {
        let raw = fd.as_raw_fd();
        // SAFETY: `fcntl` on an open descriptor that `fd` owns.
        let flags = unsafe { libc::fcntl(raw, libc::F_GETFL) };
        // SAFETY: as above.
        if flags < 0 || unsafe { libc::fcntl(raw, libc::F_SETFL, flags | libc::O_NONBLOCK) } < 0 {
            return Err(std::io::Error::last_os_error());
        }
    }
    Ok(())
}

/// Installs a handler for `SIGTERM`, `SIGINT` and `SIGHUP`, and returns the
/// read end of a pipe. For each signal, the handler writes one byte with the
/// signal number to the pipe. The caller reads the pipe on a thread of its
/// own, so that the stop needs no async runtime and no code runs in the
/// signal handler itself. After this call these signals no longer end the
/// process: the reader must end it.
///
/// It works one time for each process.
///
/// # Errors
///
/// Returns an error when the pipe or a handler cannot be made, or
/// `AlreadyExists` on a second call.
#[allow(unsafe_code)]
pub fn exit_signal_pipe() -> std::io::Result<std::fs::File> {
    let mut fds: [libc::c_int; 2] = [-1, -1];
    // SAFETY: `fds` has room for the two descriptors.
    if unsafe { libc::pipe(fds.as_mut_ptr()) } != 0 {
        return Err(std::io::Error::last_os_error());
    }
    // SAFETY: `pipe` returned two new descriptors that nothing else owns.
    let (read, write) = unsafe { (OwnedFd::from_raw_fd(fds[0]), OwnedFd::from_raw_fd(fds[1])) };
    set_pipe_flags(&read, false)?;
    set_pipe_flags(&write, true)?;
    let raw_write = write.as_raw_fd();
    if EXIT_SIGNAL_FD
        .compare_exchange(-1, raw_write, Ordering::SeqCst, Ordering::SeqCst)
        .is_err()
    {
        return Err(std::io::Error::new(
            std::io::ErrorKind::AlreadyExists,
            "the exit signal pipe exists",
        ));
    }
    // The write end lives until the process ends: the handler can run at
    // any time.
    let _ = write.into_raw_fd();
    for signal in EXIT_SIGNALS {
        // SAFETY: `sigaction` is plain data, so all zero bytes are a valid
        // value.
        let mut action: libc::sigaction = unsafe { std::mem::zeroed() };
        action.sa_sigaction = on_exit_signal as extern "C" fn(libc::c_int) as libc::sighandler_t;
        action.sa_flags = libc::SA_RESTART;
        // SAFETY: each pointer is valid for the call. The handler is
        // async-signal-safe.
        let installed = unsafe {
            libc::sigemptyset(&raw mut action.sa_mask);
            libc::sigaction(signal, &raw const action, std::ptr::null_mut())
        };
        if installed != 0 {
            return Err(std::io::Error::last_os_error());
        }
    }
    Ok(std::fs::File::from(read))
}

#[cfg(test)]
mod tests {
    use std::time::Duration;

    use super::*;

    fn own_identity() -> ProcessIdentity {
        facts(std::process::id()).unwrap().identity()
    }

    #[test]
    fn facts_of_the_own_process_are_found() {
        let me = facts(std::process::id()).unwrap();
        assert_eq!(me.pid, std::process::id());
        assert!(me.started_at_us > 0);
        assert!(all_processes().iter().any(|p| p.pid == me.pid));
    }

    #[test]
    fn check_compares_the_start_time_exactly() {
        let me = own_identity();
        assert_eq!(check(&me), IdentityCheck::Same);
        let other_start = ProcessIdentity {
            started_at_us: me.started_at_us + 1,
            ..me
        };
        assert_eq!(check(&other_start), IdentityCheck::Reused);
        let no_process = ProcessIdentity {
            pid: 0,
            started_at_us: 1,
        };
        assert_eq!(check(&no_process), IdentityCheck::Gone);
    }

    #[tokio::test]
    async fn the_group_of_an_unreaped_child_gets_the_signal_after_its_exit() {
        // The shell leads a group, starts a `sleep` in it and exits. The test
        // does not reap it at first.
        let mut command = tokio::process::Command::new("/bin/sh");
        command
            .args(["-c", "/bin/sleep 30 & echo $!; read line"])
            .stdin(std::process::Stdio::piped())
            .stdout(std::process::Stdio::piped())
            .kill_on_drop(true);
        new_process_group(&mut command);
        let mut shell = command.spawn().unwrap();
        let leader = facts(shell.id().unwrap()).unwrap().identity();
        let mut stdout = shell.stdout.take().unwrap();
        let mut text = String::new();
        let mut byte = [0u8; 1];
        while byte[0] != b'\n' {
            tokio::io::AsyncReadExt::read_exact(&mut stdout, &mut byte)
                .await
                .unwrap();
            text.push(char::from(byte[0]));
        }
        let member = facts(text.trim().parse().unwrap()).unwrap().identity();
        drop(shell.stdin.take());
        let deadline = std::time::Instant::now() + Duration::from_secs(5);
        while check(&leader) == IdentityCheck::Same {
            assert!(std::time::Instant::now() < deadline, "the shell lives");
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        // The leader exited: the identity check refuses the group, the
        // handle that is not reaped gives it.
        assert!(!signal_group(&leader, leader.pid, Signal::Kill));
        assert_eq!(check(&member), IdentityCheck::Same);
        assert!(signal_unreaped_group(&shell, Signal::Kill));
        let deadline = std::time::Instant::now() + Duration::from_secs(5);
        while check(&member) == IdentityCheck::Same {
            assert!(std::time::Instant::now() < deadline, "the member lives");
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        shell.wait().await.unwrap();
        // Reaped: no pid, no signal.
        assert!(!signal_unreaped_group(&shell, Signal::Kill));
    }

    #[tokio::test]
    async fn check_known_says_unknown_when_the_system_gives_no_facts() {
        let me = own_identity();
        assert_eq!(check_known(&me), Some(IdentityCheck::Same));
        let other_start = ProcessIdentity {
            started_at_us: me.started_at_us + 1,
            ..me
        };
        assert_eq!(check_known(&other_start), Some(IdentityCheck::Reused));
        assert_eq!(
            check_known(&ProcessIdentity {
                pid: 0,
                started_at_us: 1
            }),
            None
        );
        // Pid 1 is a process of another user: its pid is not a core of this
        // user. Nothing is sent (signal 0).
        assert_eq!(
            check_known(&ProcessIdentity {
                pid: 1,
                started_at_us: 1
            }),
            Some(IdentityCheck::Reused)
        );

        // A zombie: the pid exists, `facts` cannot read it.
        let mut child = tokio::process::Command::new("/bin/sh")
            .args(["-c", "exit 0"])
            .kill_on_drop(true)
            .spawn()
            .unwrap();
        let pid = child.id().unwrap();
        let identity = ProcessIdentity {
            pid,
            started_at_us: 1,
        };
        let deadline = std::time::Instant::now() + Duration::from_secs(5);
        while facts(pid).is_some() {
            assert!(std::time::Instant::now() < deadline, "no exit");
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
        assert_eq!(check(&identity), IdentityCheck::Gone);
        assert_eq!(check_known(&identity), None);
        // Reaped: no process has the pid.
        child.wait().await.unwrap();
        assert_eq!(check_known(&identity), Some(IdentityCheck::Gone));
    }

    #[test]
    fn a_new_pipe_end_gets_close_on_exec() {
        let (read, _write) = std::io::pipe().unwrap();
        ensure_close_on_exec(&read).unwrap();
        // SAFETY: `fcntl` reads the flags of a descriptor that `read` owns.
        #[allow(unsafe_code)]
        let flags = unsafe { libc::fcntl(read.as_raw_fd(), libc::F_GETFD) };
        assert_ne!(flags & libc::FD_CLOEXEC, 0);
    }

    #[test]
    fn account_shell_is_an_absolute_path_that_exists() {
        let shell = account_shell().expect("the account has a shell");
        assert!(shell.is_absolute(), "{}", shell.display());
        assert!(shell.exists(), "{}", shell.display());
    }

    /// Issue #167: the soft limit goes up to the target, never above the
    /// hard limit, and never down.
    #[test]
    fn the_open_file_limit_only_goes_up_and_stays_under_the_hard_limit() {
        assert_eq!(
            open_file_limit_target(256, u64::MAX),
            Some(OPEN_FILE_TARGET)
        );
        assert_eq!(open_file_limit_target(256, 1024), Some(1024));
        assert_eq!(open_file_limit_target(1024, 1024), None);
        assert_eq!(open_file_limit_target(1_048_576, u64::MAX), None);
        // The process keeps a soft limit of at least the target, or the
        // hard limit.
        raise_open_file_limit().unwrap();
        assert_eq!(raise_open_file_limit().unwrap(), None);
    }

    #[test]
    fn the_core_never_signals_itself_or_its_group() {
        let me = own_identity();
        assert!(!signal(&me, Signal::Term));
        let (_, group) = own_pid_and_group();
        assert!(!signal_group(&me, group, Signal::Term));
    }

    async fn spawn_sleeper(session: bool) -> (tokio::process::Child, ProcessIdentity) {
        let mut command = tokio::process::Command::new("/bin/sleep");
        command.arg("30").kill_on_drop(true);
        if session {
            new_session(&mut command);
        } else {
            new_process_group(&mut command);
        }
        let child = command.spawn().unwrap();
        let pid = child.id().unwrap();
        // The child is visible to `proc_pidinfo` directly after `spawn`.
        let identity = facts(pid).unwrap().identity();
        (child, identity)
    }

    #[tokio::test]
    async fn signal_group_stops_a_child_that_leads_its_group() {
        for session in [true, false] {
            let (mut child, identity) = spawn_sleeper(session).await;
            assert_eq!(facts(identity.pid).unwrap().pgid, identity.pid);

            // A wrong start time or a wrong group is refused.
            let wrong = ProcessIdentity {
                started_at_us: identity.started_at_us - 1,
                ..identity
            };
            assert!(!signal_group(&wrong, identity.pid, Signal::Kill));
            assert!(!signal_group(&identity, identity.pid + 1, Signal::Kill));

            assert!(signal_group(&identity, identity.pid, Signal::Kill));
            let status = tokio::time::timeout(Duration::from_secs(5), child.wait())
                .await
                .unwrap()
                .unwrap();
            assert!(!status.success());
            assert_eq!(check(&identity), IdentityCheck::Gone);
            // The process is gone, so a second signal is refused.
            assert!(!signal_group(&identity, identity.pid, Signal::Kill));
        }
    }

    #[tokio::test]
    async fn descendants_finds_the_child_of_a_shell() {
        let mut command = tokio::process::Command::new("/bin/sh");
        command
            .args(["-c", "/bin/sleep 30 & wait"])
            .kill_on_drop(true);
        new_process_group(&mut command);
        let mut child = command.spawn().unwrap();
        let root = facts(child.id().unwrap()).unwrap().identity();

        let deadline = std::time::Instant::now() + Duration::from_secs(5);
        let found = loop {
            let found = descendants(&root);
            if !found.is_empty() || std::time::Instant::now() > deadline {
                break found;
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
        };
        assert_eq!(found.len(), 1, "{found:?}");
        assert_eq!(facts(found[0].pid).unwrap().ppid, root.pid);

        assert!(signal_group(&root, root.pid, Signal::Kill));
        child.wait().await.unwrap();
    }
}
