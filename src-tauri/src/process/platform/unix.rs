//! The platform-specific process code of macOS and Linux: process facts,
//! signals and sessions (`docs/design.md`, section 4.5). `platform.rs` has the
//! shared types and the rules of the platform files.
//!
//! macOS reads the facts with `proc_pidinfo` (spike #18, tested). Linux reads
//! `/proc`. CI builds the Linux code and runs all the tests on it (issue
//! #68), and the release workflow runs them again on the release runner.
//!
//! Wave 0 (#56) ports the tested functions of spike #18, because
//! `signal_group` needs `facts` and `check`, and `cli_env` needs
//! `new_session` and `signal_group`. Issue #68 adds the helpers of the
//! watchdog, the sweep and the exit hooks: [`signal_unreaped_group`],
//! [`ensure_close_on_exec`] and [`exit_signal_pipe`].
//!
//! Linux: the start time in `/proc` counts from the boot of the machine.
//! [`facts`] adds an offset that each boot has for itself (`boot_offset_us`),
//! so an identity of an earlier boot never matches a process of this one.
//!
//! Safety rule of this file: no function sends a signal to a pid or a group
//! that did not pass the identity check directly before. No function sends a
//! signal to pid 0, pid 1, the core itself or the process group of the core.
//! One exception that sends nothing: `check_known` calls `kill` with the
//! signal 0, which the system never delivers, to learn if a pid exists (also
//! pid 1; never pid 0).

use std::collections::BTreeMap;
use std::ffi::OsString;
use std::os::fd::{AsFd, AsRawFd, FromRawFd, IntoRawFd, OwnedFd};
use std::sync::atomic::{AtomicI32, Ordering};

use super::{IdentityCheck, ProcessFacts, ProcessIdentity, Signal, check, open_file_limit_target};

/// The other spellings of the absolute path `path` that name the same file
/// on this system, for a program that compares paths as text. On Unix a
/// path has one spelling (the real path of a link is another path, not
/// another spelling).
pub fn other_spellings(path: &str) -> Vec<String> {
    let _ = path;
    Vec::new()
}

/// The first letter of `path` for which [`other_spellings`] can miss a
/// spelling of the same file. On Unix a path has one spelling, so none.
pub fn uncertain_spelling_letter(path: &str) -> Option<char> {
    let _ = path;
    None
}

/// Tells if the system keeps `name` for a device, so that no file and no
/// folder can have it. Unix has no such name.
pub fn is_reserved_file_name(name: &str) -> bool {
    let _ = name;
    false
}

/// A path that is never a program and that only the system can change: the
/// null device.
pub const NULL_DEVICE: &str = "/dev/null";

/// The `core.hooksPath` of one git run (issue #451): the null device, which
/// is no folder, so git finds no hook in it. `parent` is not used on Unix.
///
/// # Errors
///
/// None on Unix: the result is always `Ok`.
pub fn no_hooks_dir(parent: &std::path::Path) -> std::io::Result<super::NoHooksDir> {
    let _ = parent;
    Ok(super::NoHooksDir {
        path: std::path::PathBuf::from(NULL_DEVICE),
        owned: false,
        hold: None,
    })
}

/// The sweep of the hooks folders of earlier runs at startup (issue #451).
/// Unix makes no such folder, so it does nothing.
pub fn sweep_hooks_dirs(parent: &std::path::Path) {
    let _ = parent;
}

/// This system has a signal that asks a process to end (`SIGTERM`,
/// `SIGINT`): the graceful step of the stop procedure sends it.
pub const GRACEFUL_SIGNAL: bool = true;

/// The login-shell probe of `cli_env` runs on this system: an app that
/// Finder or launchd starts does not have the environment of the shell.
pub const HAS_LOGIN_SHELL: bool = true;

/// The executable names that a CLI with the name `name` can have, in the
/// order of the search. On Unix a CLI has one name.
pub fn executable_names(name: &str) -> Vec<String> {
    vec![name.to_owned()]
}

/// The program and the first arguments that start the executable file
/// `path`. On Unix it is the file itself, for each file: the system reads a
/// `#!` line. `search` (the `PATH` of the environment of the child) has no
/// use here. `None` is only for a system that cannot start each file.
pub fn program_command(
    path: &std::path::Path,
    search: Option<&std::ffi::OsStr>,
) -> Option<(std::path::PathBuf, Vec<std::ffi::OsString>)> {
    let _ = search;
    Some((path.to_path_buf(), Vec::new()))
}

/// The directories of the fallback list of the CLI discovery, after
/// `~/.local/bin` (`docs/design.md`, section 6, "Discovery order").
pub fn cli_fallback_dirs() -> Vec<std::path::PathBuf> {
    ["/opt/homebrew/bin", "/usr/local/bin"]
        .iter()
        .map(std::path::PathBuf::from)
        .collect()
}

/// The name of an environment variable as the system compares it. On Unix
/// each name is itself.
pub fn normalize_env_name(name: std::ffi::OsString) -> std::ffi::OsString {
    name
}

/// The variables that the runtime of an AppImage and its start script set,
/// with no path of the AppImage in the value, or for the runtime only. The
/// start script replaces an earlier value of `GTK_THEME`, of
/// `PYTHONDONTWRITEBYTECODE` and of each variable that names one place in the
/// image (`docs/design-m4.md`, section 11.5, has the list), so the value of
/// the user is not known here.
const APPIMAGE_ONLY_VARIABLES: &[&str] = &[
    "APPDIR",
    "APPIMAGE",
    "ARGV0",
    "OWD",
    "GTK_THEME",
    "PYTHONDONTWRITEBYTECODE",
];

/// The variables to which `AppRun` of an AppImage adds the value of another
/// variable (`QT_PLUGIN_PATH`) by mistake. The rest is no value of the user.
const APPIMAGE_WRONG_REST: &[&str] = &["GST_PLUGIN_SYSTEM_PATH", "GST_PLUGIN_SYSTEM_PATH_1_0"];

/// The changes that give the environment `vars` of the app the form that it
/// had before the package of the app changed it: `None` removes a variable.
/// Each program that is not a part of the app must start with these changes.
///
/// Only an AppImage (Linux) changes the environment. Its runtime and its
/// start script put the folders of the mounted image first in `PATH`,
/// `LD_LIBRARY_PATH`, `XDG_DATA_DIRS` and other lists, and point `PYTHONHOME`
/// and the GTK, GIO and GDK variables into the image. A shell, git or a CLI
/// that gets them loads the libraries of the image, or does not start. The
/// core itself, its watchdog and the processes of the webview need them.
///
/// `exe` is the program of the app. An `APPDIR` that does not hold `exe` is
/// from another AppImage that started the app: it is the environment of the
/// user, and nothing changes.
pub fn package_env_changes(
    vars: &BTreeMap<OsString, OsString>,
    exe: &std::path::Path,
) -> Vec<(OsString, Option<OsString>)> {
    use std::os::unix::ffi::{OsStrExt, OsStringExt};
    let Some(roots) = appimage_roots(vars, exe) else {
        return Vec::new();
    };
    let in_image = |entry: &&[u8]| {
        let entry = std::path::Path::new(std::ffi::OsStr::from_bytes(entry));
        roots.iter().any(|root| entry.starts_with(root))
    };
    let mut changes = Vec::new();
    for (name, value) in vars {
        if APPIMAGE_ONLY_VARIABLES.iter().any(|only| name == only) {
            changes.push((name.clone(), None));
            continue;
        }
        // The scripts put their entries first. What follows them is the value
        // that the app started with.
        let entries: Vec<&[u8]> = value.as_bytes().split(|byte| *byte == b':').collect();
        let own = entries.iter().take_while(|entry| in_image(entry)).count();
        if own == 0 {
            continue;
        }
        let mut rest = entries.get(own..).unwrap_or_default();
        // The start script also adds this one folder to `XDG_DATA_DIRS`.
        if name == "XDG_DATA_DIRS"
            && let Some((&b"/usr/share", after)) = rest.split_first()
        {
            rest = after;
        }
        let rest = rest.join(&b':');
        let wrong = APPIMAGE_WRONG_REST.iter().any(|wrong| name == wrong);
        let restored = (!rest.is_empty() && !wrong).then(|| OsStringExt::from_vec(rest));
        changes.push((name.clone(), restored));
    }
    changes
}

/// The folder in which a program that is not a part of the app starts when it
/// gets no folder of its own. `None`: the folder of the app. `AppRun` starts
/// the app in a folder of the image, and `OWD` holds the folder before that.
pub fn package_start_dir(
    vars: &BTreeMap<OsString, OsString>,
    exe: &std::path::Path,
) -> Option<std::path::PathBuf> {
    appimage_roots(vars, exe)?;
    ["OWD", "HOME"]
        .iter()
        .filter_map(|name| vars.get(std::ffi::OsStr::new(name)))
        .map(std::path::PathBuf::from)
        .find(|dir| dir.is_absolute() && dir.is_dir())
        .or_else(|| Some(std::path::PathBuf::from("/")))
}

/// The spellings of the folder of the mounted image, when `exe` is in it:
/// the text of `APPDIR`, and its real path (`AppRun` uses the real path).
fn appimage_roots(
    vars: &BTreeMap<OsString, OsString>,
    exe: &std::path::Path,
) -> Option<Vec<std::path::PathBuf>> {
    let appdir = std::path::PathBuf::from(vars.get(std::ffi::OsStr::new("APPDIR"))?);
    // `/` as the image would hold each program and each path.
    if !appdir.is_absolute() || appdir.parent().is_none() {
        return None;
    }
    let mut roots = vec![appdir.clone()];
    if let Ok(real) = std::fs::canonicalize(&appdir)
        && real != appdir
    {
        roots.push(real);
    }
    roots
        .iter()
        .any(|root| exe.starts_with(root))
        .then_some(roots)
}

/// The variable that gives the home directory when `HOME` is not set. Unix
/// has only `HOME`.
pub const PROFILE_VARIABLE: Option<&str> = None;

/// The git of the system, for a `PATH` with no git.
pub fn system_git() -> std::path::PathBuf {
    std::path::PathBuf::from("/usr/bin/git")
}

/// Tells if the program at `path` uses the paths of this system. On Unix
/// each program does.
pub fn uses_system_paths(path: &std::path::Path) -> bool {
    let _ = path;
    true
}

/// The real path of `path`: each link followed, as an absolute path.
///
/// # Errors
///
/// Returns the error of the system, for example when `path` does not exist.
pub fn canonicalize(path: impl AsRef<std::path::Path>) -> std::io::Result<std::path::PathBuf> {
    std::fs::canonicalize(path)
}

/// Tells if the system marks the entry as hidden. `meta` is the metadata of
/// the entry itself (`symlink_metadata`, or a `DirEntry`). macOS: the flag
/// `UF_HIDDEN` (`chflags hidden`, for example `~/Library`). Linux has no
/// such mark: only a name with a dot hides a folder there.
pub fn is_hidden_entry(meta: &std::fs::Metadata) -> bool {
    #[cfg(target_os = "macos")]
    {
        use std::os::macos::fs::MetadataExt as _;
        /// `UF_HIDDEN` of `<sys/stat.h>`.
        const UF_HIDDEN: u32 = 0x0000_8000;
        meta.st_flags() & UF_HIDDEN != 0
    }
    #[cfg(not(target_os = "macos"))]
    {
        let _ = meta;
        false
    }
}

/// Tells, by the text only, if the path is a network path or a device path
/// that the folder browser must not open. A Unix path has no such form: a
/// share has a local mount path, and the browser refuses each path outside
/// the roots by its text.
pub fn path_is_remote_or_device(path: &std::path::Path) -> bool {
    let _ = path;
    false
}

/// Tells, by the text only, if the target of a link is a network path or a
/// device path. Always `false` on Unix, as [`path_is_remote_or_device`].
pub fn link_target_is_remote_or_device(target: &std::path::Path) -> bool {
    let _ = target;
    false
}

#[cfg(any(test, feature = "test-support"))]
/// The facts of a file that tell a change, beyond its size and its
/// modification time: the change time of the inode in seconds and
/// nanoseconds, and the inode. The live tests compare them before and after
/// a run.
pub fn change_stamp(meta: &std::fs::Metadata) -> ((i64, i64), u64) {
    use std::os::unix::fs::MetadataExt as _;
    ((meta.ctime(), meta.ctime_nsec()), meta.ino())
}

#[cfg(any(test, feature = "test-support"))]
/// The permissions of a new private directory (mode 0700), for a builder
/// that makes the directory with them.
pub fn private_dir_permissions() -> Option<std::fs::Permissions> {
    use std::os::unix::fs::PermissionsExt;
    Some(std::fs::Permissions::from_mode(0o700))
}

#[cfg(any(test, feature = "test-support"))]
/// A program that reads nothing, writes nothing and exits with 0 for each
/// argument list. Tests use it as a stand-in for a CLI.
pub fn true_program() -> std::path::PathBuf {
    std::path::PathBuf::from("/usr/bin/true")
}

#[cfg(any(test, feature = "test-support"))]
/// A value that is not Unicode, for the tests of such a value in the
/// environment: the byte `a` and the byte 0xff.
pub fn not_unicode_os_string() -> std::ffi::OsString {
    use std::os::unix::ffi::OsStringExt as _;
    std::ffi::OsString::from_vec(vec![b'a', 0xff])
}

#[cfg(any(test, feature = "test-support"))]
/// A tool of the system that a test starts or names in a script, for
/// example `sleep`: `/bin/<name>`.
pub fn posix_tool(name: &str) -> Option<std::path::PathBuf> {
    Some(std::path::Path::new("/bin").join(name))
}

#[cfg(any(test, feature = "test-support"))]
/// The `SIGTERM` signals of this process. A test program that stands in for
/// an agent handles the graceful signal with it.
pub struct TermSignals(tokio::signal::unix::Signal);

#[cfg(any(test, feature = "test-support"))]
impl TermSignals {
    /// Installs the handler. It needs a tokio runtime.
    ///
    /// # Errors
    ///
    /// Returns the error of the system.
    pub fn new() -> std::io::Result<Self> {
        tokio::signal::unix::signal(tokio::signal::unix::SignalKind::terminate()).map(Self)
    }

    /// Waits for the next `SIGTERM`.
    pub async fn recv(&mut self) -> Option<()> {
        self.0.recv().await
    }
}

#[cfg(any(test, feature = "test-support"))]
/// Pauses (`SIGSTOP`) or continues (`SIGCONT`) a process, after the identity
/// check. Never pid 0, pid 1 or the core itself. A test uses it for a
/// watchdog that does not read. Returns `true` when the process got the
/// signal.
#[allow(unsafe_code)]
pub fn set_paused(identity: &ProcessIdentity, paused: bool) -> bool {
    let Some(pid) = libc::pid_t::try_from(identity.pid)
        .ok()
        .filter(|pid| *pid > 1)
    else {
        return false;
    };
    if identity.pid == std::process::id() || check(identity) != IdentityCheck::Same {
        return false;
    }
    let signal = if paused { libc::SIGSTOP } else { libc::SIGCONT };
    // SAFETY: `kill` has no memory precondition. The process passed the
    // identity check directly before.
    unsafe { libc::kill(pid, signal) == 0 }
}

/// The variables that the interpreter of the executable file `path` needs,
/// so that each argument arrives as it is. Unix needs none.
pub fn program_environment(
    path: &std::path::Path,
    search: Option<&std::ffi::OsStr>,
) -> Vec<(&'static str, &'static str)> {
    let _ = (path, search);
    Vec::new()
}

// Facts of the system for the tests. A test of a mechanism that only one
// system has asks here and ends early on the other system. They are public,
// because the integration tests in `tests/` use them too.

#[cfg(any(test, feature = "test-support"))]
/// A path such as `/work/repo` is an absolute path on this system.
pub const UNIX_PATHS: bool = true;

#[cfg(any(test, feature = "test-support"))]
/// This system has signals, sessions and process groups: a process can
/// catch the graceful signal, and an exit status can name a signal.
pub const UNIX_PROCESSES: bool = true;

#[cfg(any(test, feature = "test-support"))]
/// The shell that runs a script with the line `#!/bin/sh`.
pub fn posix_shell() -> Option<std::path::PathBuf> {
    Some(std::path::PathBuf::from("/bin/sh"))
}

/// The number of a signal.
fn signal_number(signal: Signal) -> libc::c_int {
    match signal {
        Signal::Term => libc::SIGTERM,
        Signal::Int => libc::SIGINT,
        Signal::Kill => libc::SIGKILL,
    }
}

/// Starts the child as the leader of a new process group. The stop procedure
/// stops the group with [`signal_group`] and [`signal_unreaped_group`].
///
/// # Errors
///
/// Returns the error of the spawn.
pub fn spawn_group_leader(
    command: &mut tokio::process::Command,
) -> std::io::Result<tokio::process::Child> {
    new_process_group(command);
    command.spawn()
}

/// The live members of the process group `pgid`. The caller checks the
/// leader first: a group ID alone is not an identity.
pub fn group_members(leader: &ProcessIdentity, pgid: u32) -> Vec<ProcessIdentity> {
    let _ = leader;
    all_processes()
        .into_iter()
        .filter(|process| process.pgid == pgid)
        .map(|process| process.identity())
        .collect()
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
        started_at_us: (ticks.checked_mul(1_000_000)? / per_second).checked_add(boot_offset_us())?,
    })
}

/// The offset that this boot adds to each start time. The start time of
/// `/proc` counts from the boot, so after a restart of the machine another
/// process can have the pid and the start time of a recorded one. The offset
/// comes from the random ID of the boot, and it is 0 when the system has no
/// ID. The time of the boot (`btime`) is no choice: it moves with each step
/// of the clock.
#[cfg(target_os = "linux")]
fn boot_offset_us() -> i64 {
    static OFFSET: std::sync::OnceLock<i64> = std::sync::OnceLock::new();
    *OFFSET.get_or_init(|| {
        std::fs::read_to_string("/proc/sys/kernel/random/boot_id")
            .map_or(0, |id| boot_offset_of(&id))
    })
}

/// [`boot_offset_us`] for the text of a boot ID: its first 8 hexadecimal
/// digits, in steps of 1000 s. The largest value is less than half of the
/// range of `i64`.
#[cfg(any(target_os = "linux", test))]
fn boot_offset_of(boot_id: &str) -> i64 {
    boot_id
        .get(..8)
        .and_then(|digits| u32::from_str_radix(digits, 16).ok())
        .map_or(0, |number| i64::from(number) * 1_000_000_000)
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

/// The live children of `parent`, with their identities. Empty when `parent`
/// does not pass `check` after the read: then the pid can belong to another
/// process, and so can its children.
#[cfg(target_os = "macos")]
#[allow(unsafe_code)]
pub fn children_of(parent: &ProcessIdentity) -> Vec<ProcessIdentity> {
    let Some(raw) = libc::pid_t::try_from(parent.pid)
        .ok()
        .filter(|pid| *pid > 1)
    else {
        return Vec::new();
    };
    let mut capacity = 64usize;
    let pids = loop {
        let mut pids: Vec<libc::pid_t> = vec![0; capacity];
        let Ok(bytes) = libc::c_int::try_from(std::mem::size_of_val(pids.as_slice())) else {
            return Vec::new();
        };
        // SAFETY: the buffer has `bytes` bytes. The call writes at most that
        // many and returns the count of pids.
        let count = unsafe {
            libc::proc_listchildpids(raw, pids.as_mut_ptr().cast::<libc::c_void>(), bytes)
        };
        let Ok(count) = usize::try_from(count) else {
            return Vec::new();
        };
        // A full buffer can hide more children: read again with more room.
        if count < capacity || capacity >= 65_536 {
            pids.truncate(count.min(capacity));
            break pids;
        }
        capacity *= 4;
    };
    children_with_parent(
        parent,
        pids.into_iter().filter_map(|pid| u32::try_from(pid).ok()),
    )
}

/// The live children of `parent`, with their identities. Empty when `parent`
/// does not pass `check` after the read.
#[cfg(target_os = "linux")]
pub fn children_of(parent: &ProcessIdentity) -> Vec<ProcessIdentity> {
    children_with_parent(parent, all_pids())
}

/// The processes of `pids` whose parent is `parent`, when `parent` still
/// passes `check` after their facts were read.
fn children_with_parent(
    parent: &ProcessIdentity,
    pids: impl IntoIterator<Item = u32>,
) -> Vec<ProcessIdentity> {
    let children: Vec<ProcessIdentity> = pids
        .into_iter()
        .filter_map(facts)
        .filter(|child| super::is_child_of(child, parent))
        .map(|child| child.identity())
        .collect();
    if check(parent) == IdentityCheck::Same {
        children
    } else {
        Vec::new()
    }
}

// ---------------------------------------------------------------------------
// Issue #561 (#431): the owner of a loopback connection. Keep this block
// together, so that a merge with other additions to this file stays simple.

/// New (#431): the bus runs the peer check on macOS (owner decision O9 of
/// `docs/design-agent-identity.md`, section 13). A rule of the build, never a
/// setting.
#[cfg(target_os = "macos")]
pub const PEER_CHECK_ON: bool = true;

/// New (#431): the bus runs no peer check on Linux in v0.2.0 (owner decision
/// O9, `docs/design-agent-identity.md`, section 12). A rule of the build,
/// never a setting.
#[cfg(target_os = "linux")]
pub const PEER_CHECK_ON: bool = false;

/// The read of the sockets of one process for
/// [`super::loopback_connection_owner`]. Linux has no form yet (issue 9 of
/// `docs/design-agent-identity-issues.md`): `ErrorKind::Unsupported`.
#[cfg(target_os = "linux")]
pub(super) fn loopback_socket_held(
    pid: u32,
    client: std::net::SocketAddrV4,
    server: std::net::SocketAddrV4,
) -> std::io::Result<super::SocketRead> {
    let _ = (pid, client, server);
    Err(std::io::Error::new(
        std::io::ErrorKind::Unsupported,
        "this system has no peer check of the bus",
    ))
}

/// The layout of `struct socket_fdinfo` of `<sys/proc_info.h>` (macOS SDK),
/// down to the TCP part. `libc` declares `proc_fdinfo` and `vinfo_stat`, but
/// not these. Each field is plain data: each bit pattern is a valid value.
/// The assertions below compare each size and each offset that the code
/// reads with the values that the C compiler gives for the SDK header
/// (macOS 27 SDK, arm64; the types have fixed widths, so x86_64 is the
/// same).
#[cfg(target_os = "macos")]
#[allow(
    dead_code,
    reason = "the fields give the layout of the C structs; the code reads only some"
)]
mod socket_info {
    /// `struct proc_fileinfo`.
    #[repr(C)]
    pub struct ProcFileinfo {
        pub fi_openflags: u32,
        pub fi_status: u32,
        pub fi_offset: libc::off_t,
        pub fi_type: i32,
        pub fi_guardflags: u32,
    }

    /// `struct sockbuf_info`.
    #[repr(C)]
    pub struct SockbufInfo {
        pub sbi_cc: u32,
        pub sbi_hiwat: u32,
        pub sbi_mbcnt: u32,
        pub sbi_mbmax: u32,
        pub sbi_lowat: u32,
        pub sbi_flags: libc::c_short,
        pub sbi_timeo: libc::c_short,
    }

    /// The anonymous `insi_v6` part of `struct in_sockinfo`.
    #[repr(C)]
    pub struct InV6 {
        pub in6_hlim: u8,
        pub in6_cksum: libc::c_int,
        pub in6_ifindex: libc::c_ushort,
        pub in6_hops: libc::c_short,
    }

    /// `struct in_sockinfo`. `insi_faddr` and `insi_laddr` are a union of
    /// `struct in4in6_addr` (12 bytes of padding, then the IPv4 address) and
    /// `struct in6_addr`: 16 bytes each, in network byte order.
    #[repr(C)]
    pub struct InSockinfo {
        /// The remote port, in network byte order in the low 16 bits.
        pub insi_fport: libc::c_int,
        /// The local port, in network byte order in the low 16 bits.
        pub insi_lport: libc::c_int,
        pub insi_gencnt: u64,
        pub insi_flags: u32,
        pub insi_flow: u32,
        /// `INI_IPV4` and `INI_IPV6`.
        pub insi_vflag: u8,
        pub insi_ip_ttl: u8,
        pub rfu_1: u32,
        pub insi_faddr: [u8; 16],
        pub insi_laddr: [u8; 16],
        pub insi_v4: u8,
        pub insi_v6: InV6,
    }

    /// `struct tcp_sockinfo`.
    #[repr(C)]
    pub struct TcpSockinfo {
        pub tcpsi_ini: InSockinfo,
        pub tcpsi_state: libc::c_int,
        pub tcpsi_timer: [libc::c_int; 4],
        pub tcpsi_mss: libc::c_int,
        pub tcpsi_flags: u32,
        pub rfu_1: u32,
        pub tcpsi_tp: u64,
    }

    /// The union `soi_proto` of `struct socket_info`: 528 bytes (its largest
    /// member is `struct un_sockinfo`), aligned to 8. Each member starts at
    /// offset 0, so the TCP member is the first field here and the rest is
    /// padding. With no Rust union, the read of the TCP part needs no
    /// `unsafe`.
    #[repr(C)]
    pub struct SoiProto {
        pub pri_tcp: TcpSockinfo,
        pub rest: [u8; 528 - std::mem::size_of::<TcpSockinfo>()],
    }

    /// `struct socket_info`.
    #[repr(C)]
    pub struct SocketInfo {
        pub soi_stat: libc::vinfo_stat,
        pub soi_so: u64,
        pub soi_pcb: u64,
        pub soi_type: libc::c_int,
        pub soi_protocol: libc::c_int,
        pub soi_family: libc::c_int,
        pub soi_options: libc::c_short,
        pub soi_linger: libc::c_short,
        pub soi_state: libc::c_short,
        pub soi_qlen: libc::c_short,
        pub soi_incqlen: libc::c_short,
        pub soi_qlimit: libc::c_short,
        pub soi_timeo: libc::c_short,
        pub soi_error: libc::c_ushort,
        pub soi_oobmark: u32,
        pub soi_rcv: SockbufInfo,
        pub soi_snd: SockbufInfo,
        pub soi_kind: libc::c_int,
        pub rfu_1: u32,
        pub soi_proto: SoiProto,
    }

    /// `struct socket_fdinfo`: the answer of `PROC_PIDFDSOCKETINFO`.
    #[repr(C)]
    pub struct SocketFdinfo {
        pub pfi: ProcFileinfo,
        pub psi: SocketInfo,
    }

    /// `PROC_PIDFDSOCKETINFO` of `<sys/proc_info.h>`.
    pub const PROC_PIDFDSOCKETINFO: libc::c_int = 3;
    /// `SOCKINFO_TCP` of `<sys/proc_info.h>`.
    pub const SOCKINFO_TCP: libc::c_int = 2;
    /// `INI_IPV4` of `<sys/proc_info.h>`.
    pub const INI_IPV4: u8 = 0x1;
    /// `INI_IPV6` of `<sys/proc_info.h>`.
    pub const INI_IPV6: u8 = 0x2;

    // The values of the C compiler for the SDK header (`sizeof`, `offsetof`,
    // `_Alignof`). A build with another layout fails here.
    const _: () = {
        use std::mem::{align_of, offset_of, size_of};
        assert!(size_of::<libc::proc_fdinfo>() == 8);
        assert!(size_of::<ProcFileinfo>() == 24);
        assert!(size_of::<libc::vinfo_stat>() == 136);
        assert!(size_of::<SockbufInfo>() == 24);
        assert!(size_of::<InSockinfo>() == 80);
        assert!(offset_of!(InSockinfo, insi_fport) == 0);
        assert!(offset_of!(InSockinfo, insi_lport) == 4);
        assert!(offset_of!(TcpSockinfo, tcpsi_ini) == 0);
        assert!(offset_of!(SoiProto, pri_tcp) == 0);
        assert!(offset_of!(InSockinfo, insi_vflag) == 24);
        assert!(offset_of!(InSockinfo, insi_faddr) == 32);
        assert!(offset_of!(InSockinfo, insi_laddr) == 48);
        assert!(offset_of!(InSockinfo, insi_v4) == 64);
        assert!(offset_of!(InSockinfo, insi_v6) == 68);
        assert!(size_of::<TcpSockinfo>() == 120);
        assert!(offset_of!(TcpSockinfo, tcpsi_state) == 80);
        assert!(offset_of!(TcpSockinfo, tcpsi_tp) == 112);
        assert!(size_of::<SoiProto>() == 528);
        assert!(size_of::<SocketInfo>() == 768);
        assert!(offset_of!(SocketInfo, soi_so) == 136);
        assert!(offset_of!(SocketInfo, soi_type) == 152);
        assert!(offset_of!(SocketInfo, soi_protocol) == 156);
        assert!(offset_of!(SocketInfo, soi_family) == 160);
        assert!(offset_of!(SocketInfo, soi_oobmark) == 180);
        assert!(offset_of!(SocketInfo, soi_rcv) == 184);
        assert!(offset_of!(SocketInfo, soi_kind) == 232);
        assert!(offset_of!(SocketInfo, soi_proto) == 240);
        assert!(align_of::<SocketInfo>() == 8);
        assert!(size_of::<SocketFdinfo>() == 792);
        assert!(offset_of!(SocketFdinfo, psi) == 24);
        assert!(align_of::<SocketFdinfo>() == 8);
    };
}

/// The most descriptors of one process that the lookup reads. The open file
/// limit of the core is 10240 (`OPEN_FILE_TARGET`); a CLI has far fewer. A
/// process with more gives an error.
#[cfg(target_os = "macos")]
const MAX_DESCRIPTORS: usize = 1 << 18;

/// Sets `errno` of this thread to 0, so that a 0 from a `libproc` call can
/// tell "no data" from an error.
#[cfg(target_os = "macos")]
#[allow(unsafe_code)]
fn clear_errno() {
    // SAFETY: `__error` returns the address of `errno` of the calling
    // thread. It is valid and aligned for the life of the thread.
    unsafe { *libc::__error() = 0 };
}

/// `errno` of this thread.
#[cfg(target_os = "macos")]
fn errno() -> i32 {
    std::io::Error::last_os_error().raw_os_error().unwrap_or(0)
}

/// The read of the sockets of one process for
/// [`super::loopback_connection_owner`]: the descriptor list
/// (`PROC_PIDLISTFDS`), then the socket info of each socket descriptor
/// (`PROC_PIDFDSOCKETINFO`). The caller checks the identity before and after.
#[cfg(target_os = "macos")]
pub(super) fn loopback_socket_held(
    pid: u32,
    client: std::net::SocketAddrV4,
    server: std::net::SocketAddrV4,
) -> std::io::Result<super::SocketRead> {
    let Some(raw) = libc::pid_t::try_from(pid).ok().filter(|pid| *pid > 0) else {
        return Err(std::io::Error::new(
            std::io::ErrorKind::InvalidInput,
            "no process can have this pid",
        ));
    };
    let Some(descriptors) = descriptor_list(raw)? else {
        return Ok(super::SocketRead::Gone);
    };
    let socket_type = u32::try_from(libc::PROX_FDTYPE_SOCKET).unwrap_or(u32::MAX);
    for descriptor in descriptors
        .iter()
        .filter(|descriptor| descriptor.proc_fdtype == socket_type)
    {
        match socket_of(raw, descriptor.proc_fd)? {
            SocketAnswer::Info(info) => {
                if is_connection(&info, client, server)? {
                    return Ok(super::SocketRead::Held);
                }
            }
            SocketAnswer::Closed => {}
            SocketAnswer::Gone => return Ok(super::SocketRead::Gone),
        }
    }
    Ok(super::SocketRead::NotHeld)
}

/// The descriptors of `pid`, or `None` when no process has the pid.
#[cfg(target_os = "macos")]
#[allow(unsafe_code)]
fn descriptor_list(pid: libc::pid_t) -> std::io::Result<Option<Vec<libc::proc_fdinfo>>> {
    let entry = std::mem::size_of::<libc::proc_fdinfo>();
    let mut capacity = 256usize;
    loop {
        let mut list: Vec<libc::proc_fdinfo> = Vec::with_capacity(capacity);
        let bytes = libc::c_int::try_from(capacity.saturating_mul(entry))
            .map_err(|_| std::io::Error::other("the descriptor list is too long"))?;
        clear_errno();
        // SAFETY: the buffer is the spare room of `list`: `capacity` entries
        // of `proc_fdinfo` (`bytes` bytes), aligned for that type. The call
        // writes at most `bytes` bytes and returns the count of bytes that it
        // wrote, or 0 with `errno` on an error.
        let written = unsafe {
            libc::proc_pidinfo(
                pid,
                libc::PROC_PIDLISTFDS,
                0,
                list.as_mut_ptr().cast::<libc::c_void>(),
                bytes,
            )
        };
        if written == 0 {
            match errno() {
                // A process with no descriptor.
                0 => return Ok(Some(Vec::new())),
                libc::ESRCH => return Ok(None),
                code => return Err(std::io::Error::from_raw_os_error(code)),
            }
        }
        let written = usize::try_from(written)
            .ok()
            .filter(|written| *written <= capacity * entry && written % entry == 0)
            .ok_or_else(|| std::io::Error::other("the descriptor list has a wrong length"))?;
        // A full buffer can hide more descriptors (the list grows between
        // two calls): read again with more room.
        if written == capacity * entry {
            if capacity >= MAX_DESCRIPTORS {
                return Err(std::io::Error::other(
                    "the process has too many descriptors",
                ));
            }
            capacity *= 4;
            continue;
        }
        // SAFETY: the call wrote `written / entry` whole entries at the start
        // of the buffer (checked above), and each bit pattern is a valid
        // `proc_fdinfo` (two integers).
        unsafe { list.set_len(written / entry) };
        return Ok(Some(list));
    }
}

/// The answer of one socket read.
#[cfg(target_os = "macos")]
enum SocketAnswer {
    Info(Box<socket_info::SocketFdinfo>),
    /// The descriptor is closed, or it is no socket any more.
    Closed,
    /// No process has the pid.
    Gone,
}

/// The socket info of the descriptor `fd` of `pid`.
#[cfg(target_os = "macos")]
#[allow(unsafe_code)]
fn socket_of(pid: libc::pid_t, fd: i32) -> std::io::Result<SocketAnswer> {
    let size = std::mem::size_of::<socket_info::SocketFdinfo>();
    let bytes = libc::c_int::try_from(size)
        .map_err(|_| std::io::Error::other("the socket info is too large"))?;
    // SAFETY: `SocketFdinfo` is plain data (integers and arrays of
    // integers), so all zero bytes are a valid value.
    let mut info: Box<socket_info::SocketFdinfo> = Box::new(unsafe { std::mem::zeroed() });
    clear_errno();
    // SAFETY: the buffer is one `SocketFdinfo` of `bytes` bytes, with the
    // layout of `struct socket_fdinfo` (the assertions of `socket_info`).
    // The call writes at most `bytes` bytes and returns the count of bytes
    // that it wrote, or 0 with `errno` on an error.
    let written = unsafe {
        libc::proc_pidfdinfo(
            pid,
            fd,
            socket_info::PROC_PIDFDSOCKETINFO,
            (&raw mut *info).cast::<libc::c_void>(),
            bytes,
        )
    };
    if written == bytes {
        return Ok(SocketAnswer::Info(info));
    }
    if written != 0 {
        return Err(std::io::Error::other("the socket info has a wrong length"));
    }
    match errno() {
        libc::EBADF | libc::ENOTSOCK => Ok(SocketAnswer::Closed),
        libc::ESRCH => Ok(SocketAnswer::Gone),
        0 => Err(std::io::Error::other("the socket info is empty")),
        code => Err(std::io::Error::from_raw_os_error(code)),
    }
}

/// True when `info` is a TCP socket of the IPv4 connection from `client` to
/// `server`: the local address and port are `client`, the remote address
/// and port are `server`, and the system reports an IPv4 connection.
#[cfg(target_os = "macos")]
fn is_connection(
    info: &socket_info::SocketFdinfo,
    client: std::net::SocketAddrV4,
    server: std::net::SocketAddrV4,
) -> std::io::Result<bool> {
    let socket = &info.psi;
    if socket.soi_kind != socket_info::SOCKINFO_TCP
        || socket.soi_protocol != libc::IPPROTO_TCP
        || (socket.soi_family != libc::AF_INET && socket.soi_family != libc::AF_INET6)
    {
        return Ok(false);
    }
    let ip = &socket.soi_proto.pri_tcp.tcpsi_ini;
    // An IPv6 connection, or a socket of both families that is not
    // connected: its addresses are no IPv4 pair.
    if ip.insi_vflag & socket_info::INI_IPV4 == 0 || ip.insi_vflag & socket_info::INI_IPV6 != 0 {
        return Ok(false);
    }
    Ok(ipv4_of(&ip.insi_laddr) == *client.ip()
        && port_of(ip.insi_lport)? == client.port()
        && ipv4_of(&ip.insi_faddr) == *server.ip()
        && port_of(ip.insi_fport)? == server.port())
}

/// The IPv4 address of a `struct in4in6_addr`: its last 4 bytes.
#[cfg(target_os = "macos")]
fn ipv4_of(address: &[u8; 16]) -> std::net::Ipv4Addr {
    std::net::Ipv4Addr::new(address[12], address[13], address[14], address[15])
}

/// A port of `struct in_sockinfo`: a value of 16 bits in network byte order.
/// Another value is an error.
#[cfg(target_os = "macos")]
fn port_of(value: libc::c_int) -> std::io::Result<u16> {
    u16::try_from(value)
        .map(u16::from_be)
        .map_err(|_| std::io::Error::other("the socket info has a wrong port"))
}

#[cfg(any(test, feature = "test-support"))]
/// A child process of a test that holds the client end of a loopback
/// connection and waits (#431), for the tests of
/// [`super::loopback_connection_owner`]. The drop ends it through its own
/// handle (its pid) and reaps it. The Windows form answers
/// `ErrorKind::Unsupported` for each start.
#[derive(Debug)]
pub struct LoopbackChild {
    child: std::process::Child,
    identity: ProcessIdentity,
}

#[cfg(any(test, feature = "test-support"))]
impl LoopbackChild {
    /// Starts `/usr/bin/nc`, which opens a connection to `listener` and
    /// waits for its stdin, and accepts that connection. Returns the child
    /// and the server end. The client address of the child is the
    /// `peer_addr` of the server end.
    ///
    /// # Errors
    ///
    /// Returns the error of the start, and `TimedOut` when no connection
    /// comes in 10 s.
    pub fn connect(
        listener: &std::net::TcpListener,
    ) -> std::io::Result<(Self, std::net::TcpStream)> {
        let server = listener.local_addr()?;
        let child = std::process::Command::new("/usr/bin/nc")
            .arg("-n")
            .arg(server.ip().to_string())
            .arg(server.port().to_string())
            .env_clear()
            .stdin(std::process::Stdio::piped())
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::null())
            .spawn()?;
        // A drop of `started` on an error below ends the child.
        let mut started = Self::started(child)?;
        listener.set_nonblocking(true)?;
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(10);
        let accepted = loop {
            match listener.accept() {
                Ok((stream, _)) => break Ok(stream),
                Err(error) if error.kind() == std::io::ErrorKind::WouldBlock => {}
                Err(error) => break Err(error),
            }
            if started.child.try_wait()?.is_some() {
                break Err(std::io::Error::other("nc ended before it connected"));
            }
            if std::time::Instant::now() >= deadline {
                break Err(std::io::Error::new(
                    std::io::ErrorKind::TimedOut,
                    "nc did not connect",
                ));
            }
            std::thread::sleep(std::time::Duration::from_millis(5));
        };
        listener.set_nonblocking(false)?;
        let stream = accepted?;
        stream.set_nonblocking(false)?;
        Ok((started, stream))
    }

    /// Starts `/bin/sleep` with `stream` as its stdin, so that the child
    /// holds the socket of `stream` and waits. A caller that keeps a clone
    /// of `stream` (`try_clone`) also holds it: then two processes hold one
    /// socket.
    ///
    /// # Errors
    ///
    /// Returns the error of the start.
    pub fn hold(stream: std::net::TcpStream) -> std::io::Result<Self> {
        let child = std::process::Command::new("/bin/sleep")
            .arg("600")
            .env_clear()
            .stdin(std::process::Stdio::from(OwnedFd::from(stream)))
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::null())
            .spawn()?;
        Self::started(child)
    }

    /// The identity of the child.
    pub fn identity(&self) -> ProcessIdentity {
        self.identity
    }

    fn started(mut child: std::process::Child) -> std::io::Result<Self> {
        match facts(child.id()) {
            Some(facts) => Ok(Self {
                child,
                identity: facts.identity(),
            }),
            None => {
                let _ = child.kill();
                let _ = child.wait();
                Err(std::io::Error::other("the child ended at once"))
            }
        }
    }
}

#[cfg(any(test, feature = "test-support"))]
impl Drop for LoopbackChild {
    fn drop(&mut self) {
        // The child of this test, through its own handle: the pid is not
        // reaped before `wait`, so no other process can have it.
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

/// This system has a fork watch: [`ForkWatch::new`] gives a watch unless the
/// kqueue does not open.
#[cfg(target_os = "macos")]
pub const HAS_FORK_WATCH: bool = true;

/// This system has no fork watch: [`ForkWatch::new`] always gives `None`.
#[cfg(target_os = "linux")]
pub const HAS_FORK_WATCH: bool = false;

/// A watch of the forks and the exits of processes (issue #454): a kqueue
/// with `EVFILT_PROC`, `NOTE_FORK` and `NOTE_EXIT`, and one `EVFILT_USER`
/// event that [`ForkWatch::wake`] triggers. The kernel sends the event of a
/// fork at once, so the descendant recorder of the manager can read the new
/// child while its parent lives, before the child can leave the tree. A
/// kqueue is not inherited by a child (`fork` and `posix_spawn` do not copy
/// it), so no agent holds it. `kevent` is safe to call from more than one
/// thread on the same kqueue.
#[cfg(target_os = "macos")]
#[derive(Debug)]
pub struct ForkWatch {
    queue: OwnedFd,
}

/// The most events of one wait. More events come at the next wait.
#[cfg(target_os = "macos")]
const FORK_EVENTS: usize = 64;

/// The identifier of the `EVFILT_USER` event of [`ForkWatch::wake`].
#[cfg(target_os = "macos")]
const WAKE_IDENT: libc::uintptr_t = 0;

#[cfg(target_os = "macos")]
impl ForkWatch {
    /// A new watch. `None` when the kqueue does not open.
    #[allow(unsafe_code)]
    pub fn new() -> Option<Self> {
        // SAFETY: `kqueue` has no precondition.
        let raw = unsafe { libc::kqueue() };
        if raw < 0 {
            return None;
        }
        // SAFETY: `raw` is a new descriptor that nothing else owns.
        let watch = Self {
            queue: unsafe { OwnedFd::from_raw_fd(raw) },
        };
        let wake = libc::kevent {
            ident: WAKE_IDENT,
            filter: libc::EVFILT_USER,
            flags: libc::EV_ADD | libc::EV_CLEAR,
            fflags: libc::NOTE_FFNOP,
            data: 0,
            udata: std::ptr::null_mut(),
        };
        watch.apply(&wake).then_some(watch)
    }

    /// One change of the kqueue. Returns `true` on success.
    #[allow(unsafe_code)]
    fn apply(&self, change: &libc::kevent) -> bool {
        // SAFETY: one valid change and no event list. `kevent` reads only
        // the change.
        let code = unsafe {
            libc::kevent(
                self.queue.as_raw_fd(),
                change,
                1,
                std::ptr::null_mut(),
                0,
                std::ptr::null(),
            )
        };
        code >= 0
    }

    /// One change of the watch of `pid`. Returns `true` on success.
    fn change(&self, pid: u32, flags: u16) -> bool {
        let Ok(ident) = libc::uintptr_t::try_from(pid) else {
            return false;
        };
        self.apply(&libc::kevent {
            ident,
            filter: libc::EVFILT_PROC,
            flags,
            fflags: libc::NOTE_FORK | libc::NOTE_EXIT,
            data: 0,
            udata: std::ptr::null_mut(),
        })
    }

    /// Watches `process`. Returns `false` when the add fails (the process is
    /// gone) or when the process does not pass `check` after the add: the
    /// pid then belongs to another process, and the watch is removed. Never
    /// pid 0, pid 1 or the core itself.
    pub fn add(&self, process: &ProcessIdentity) -> bool {
        if process.pid <= 1 || process.pid == std::process::id() {
            return false;
        }
        if !self.change(process.pid, libc::EV_ADD | libc::EV_CLEAR) {
            return false;
        }
        if check(process) == IdentityCheck::Same {
            return true;
        }
        self.remove(process.pid);
        false
    }

    /// Ends the watch of `pid`. The kernel ends it by itself at the exit.
    pub fn remove(&self, pid: u32) {
        self.change(pid, libc::EV_DELETE);
    }

    /// Ends the current or the next [`ForkWatch::wait`] at once, from any
    /// thread.
    pub fn wake(&self) {
        self.apply(&libc::kevent {
            ident: WAKE_IDENT,
            filter: libc::EVFILT_USER,
            flags: 0,
            fflags: libc::NOTE_TRIGGER,
            data: 0,
            udata: std::ptr::null_mut(),
        });
    }

    /// Waits for events: at most `timeout`, or with no limit for `None`
    /// (until an event or [`ForkWatch::wake`]).
    #[allow(unsafe_code)]
    pub fn wait(&self, timeout: Option<std::time::Duration>) -> super::ForkEvents {
        let mut result = super::ForkEvents::default();
        // SAFETY: `kevent` is plain data, so all zero bytes are a valid value.
        let mut events: [libc::kevent; FORK_EVENTS] = unsafe { std::mem::zeroed() };
        let limit = timeout.map(|timeout| libc::timespec {
            tv_sec: libc::time_t::try_from(timeout.as_secs()).unwrap_or(libc::time_t::MAX),
            tv_nsec: libc::c_long::from(timeout.subsec_nanos()),
        });
        let limit_ptr = limit.as_ref().map_or(std::ptr::null(), std::ptr::from_ref);
        let Ok(capacity) = libc::c_int::try_from(FORK_EVENTS) else {
            return result;
        };
        // SAFETY: no change list, an event list of `capacity` valid entries
        // (`kevent` writes at most that many), and a valid time limit or
        // null.
        let count = unsafe {
            libc::kevent(
                self.queue.as_raw_fd(),
                std::ptr::null(),
                0,
                events.as_mut_ptr(),
                capacity,
                limit_ptr,
            )
        };
        let Ok(count) = usize::try_from(count) else {
            // An error other than a signal would repeat at once: wait here.
            if std::io::Error::last_os_error().kind() != std::io::ErrorKind::Interrupted {
                std::thread::sleep(timeout.unwrap_or(std::time::Duration::from_millis(100)));
            }
            return result;
        };
        for event in events.iter().take(count) {
            if event.filter != libc::EVFILT_PROC || event.flags & libc::EV_ERROR != 0 {
                continue;
            }
            let Ok(pid) = u32::try_from(event.ident) else {
                continue;
            };
            if event.fflags & libc::NOTE_FORK != 0 {
                result.forked.push(pid);
            }
            if event.fflags & libc::NOTE_EXIT != 0 {
                result.exited.push(pid);
            }
        }
        result
    }
}

/// A watch of forks. Linux has none that a normal user can use (the proc
/// connector needs `CAP_NET_ADMIN`): [`ForkWatch::new`] gives `None`, and the
/// descendant recorder only polls.
#[cfg(target_os = "linux")]
#[derive(Debug)]
pub struct ForkWatch(());

#[cfg(target_os = "linux")]
impl ForkWatch {
    /// Always `None` on Linux.
    pub fn new() -> Option<Self> {
        None
    }

    /// Watches nothing on Linux.
    pub fn add(&self, process: &ProcessIdentity) -> bool {
        let _ = process;
        false
    }

    /// Does nothing on Linux.
    pub fn remove(&self, pid: u32) {
        let _ = pid;
    }

    /// Does nothing on Linux.
    pub fn wake(&self) {}

    /// Waits `timeout` (or 1 s for `None`) and gives no event on Linux.
    pub fn wait(&self, timeout: Option<std::time::Duration>) -> super::ForkEvents {
        std::thread::sleep(timeout.unwrap_or(std::time::Duration::from_secs(1)));
        super::ForkEvents::default()
    }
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
    unsafe { libc::kill(pid, signal_number(signal)) == 0 }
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
    unsafe { libc::killpg(group, signal_number(signal)) == 0 }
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
    unsafe { libc::killpg(group, signal_number(signal)) == 0 }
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

// The tray of remote access (`docs/design-phone.md`, section 13.1; phone
// issue 2.3).

/// The libraries that the tray of Tauri loads on Linux, in its order
/// (`libappindicator-sys` 0.10 with its default feature `backcompat`).
#[cfg(target_os = "linux")]
pub const TRAY_LIBRARIES: [&str; 4] = [
    "libayatana-appindicator3.so.1",
    "libappindicator3.so.1",
    "libayatana-appindicator3.so",
    "libappindicator3.so",
];

/// Tells if the tray can load its library. On Linux the tray of Tauri
/// loads `libayatana-appindicator3` at run time and panics when no library
/// of [`TRAY_LIBRARIES`] loads, so the app asks first, with the same search
/// of the dynamic loader. The first library that loads stays loaded, as the
/// tray then needs it. The answer of the first call holds for the run.
#[cfg(target_os = "linux")]
pub fn tray_library_loads() -> bool {
    static LOADS: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *LOADS.get_or_init(|| TRAY_LIBRARIES.iter().any(|name| library_loads(name)))
}

/// `dlopen` of `name`. The handle stays open.
#[cfg(target_os = "linux")]
#[allow(unsafe_code)]
fn library_loads(name: &str) -> bool {
    let Ok(name) = std::ffi::CString::new(name) else {
        return false;
    };
    // SAFETY: `name` is a valid C string for the call. The handle is not
    // closed, so the library and each type it registered stay valid.
    let handle = unsafe { libc::dlopen(name.as_ptr(), libc::RTLD_LAZY | libc::RTLD_LOCAL) };
    !handle.is_null()
}

/// Tells if the tray can load its library. macOS has its tray in the OS.
#[cfg(target_os = "macos")]
pub fn tray_library_loads() -> bool {
    true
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

#[cfg(any(test, feature = "test-support"))]
/// The exit code and the signal of a child that the stop procedure killed.
pub const KILLED_EXIT: (Option<i32>, Option<i32>) = (None, Some(libc::SIGKILL));

#[cfg(any(test, feature = "test-support"))]
/// The session of a process (`getsid`), or `None` when it is gone. Tests
/// check with it that a child leads its own session.
#[allow(unsafe_code)]
pub fn session_id(pid: u32) -> Option<u32> {
    let pid = libc::pid_t::try_from(pid).ok()?;
    // SAFETY: `getsid` only reads.
    let session = unsafe { libc::getsid(pid) };
    u32::try_from(session).ok()
}

#[cfg(any(test, feature = "test-support"))]
/// Sets the permission bits of a file. Tests make fake CLIs with it.
pub fn set_mode(path: &std::path::Path, mode: u32) -> std::io::Result<()> {
    use std::os::unix::fs::PermissionsExt;
    std::fs::set_permissions(path, std::fs::Permissions::from_mode(mode))
}

#[cfg(any(test, feature = "test-support"))]
/// The permission bits of a file (no link is followed). Tests check the
/// mode of the database files with it.
pub fn mode_of(path: &std::path::Path) -> std::io::Result<u32> {
    use std::os::unix::fs::PermissionsExt;
    Ok(std::fs::symlink_metadata(path)?.permissions().mode() & 0o7777)
}

#[cfg(any(test, feature = "test-support"))]
/// Makes a link to the directory `target` at `link`, in the form that each
/// user can make: a symbolic link. Tests of a link to a folder use it.
#[cfg(any(test, feature = "test-support"))]
pub fn dir_link(target: &std::path::Path, link: &std::path::Path) -> std::io::Result<()> {
    std::os::unix::fs::symlink(target, link)
}

/// Makes a symbolic link at `link` to `target`. Tests use it.
pub fn symlink(target: &std::path::Path, link: &std::path::Path) -> std::io::Result<()> {
    std::os::unix::fs::symlink(target, link)
}

// ---------------------------------------------------------------------------
// Issue #68: the pipe of the watchdog and the exit signals. Keep this block
// together, so that a merge with other additions to this file stays simple.

/// Tells if the child runs. The handle is not reaped, so its pid is its own;
/// `facts` reads a process that runs and fails for a zombie.
pub fn child_runs(child: &tokio::process::Child) -> bool {
    child.id().and_then(facts).is_some()
}

/// The last step for a group that is not empty at the limit of the group
/// signal. A process group has no handle: there is nothing to release.
pub fn release_unreaped_group(child: &tokio::process::Child) {
    let _ = child;
}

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

/// The updater (`docs/design-updater.md`, section 6): `Ok(true)` when the
/// user can write `path` (`access(W_OK)`), `Ok(false)` when the system
/// refuses it (`EACCES` or `EPERM`). The call changes nothing.
///
/// # Errors
///
/// An error of the kind `ReadOnlyFilesystem` when `path` is on a read-only
/// volume (`EROFS`: a mounted disk image, a translocated app). Another error
/// of the system call, for example `NotFound`.
#[allow(unsafe_code)]
pub fn can_write(path: &std::path::Path) -> std::io::Result<bool> {
    use std::os::unix::ffi::OsStrExt;
    let name = std::ffi::CString::new(path.as_os_str().as_bytes()).map_err(|_| {
        std::io::Error::new(std::io::ErrorKind::InvalidInput, "the path has a NUL byte")
    })?;
    // SAFETY: `name` is a C string that lives until the call returns, and
    // `access` only reads it.
    if unsafe { libc::access(name.as_ptr(), libc::W_OK) } == 0 {
        return Ok(true);
    }
    let error = std::io::Error::last_os_error();
    match error.raw_os_error() {
        Some(libc::EACCES | libc::EPERM) => Ok(false),
        _ => Err(error),
    }
}

/// The updater (`docs/design-updater.md`, section 6, "Other accounts"): why
/// an account other than the user of the core (and root) can change the
/// entry `path` or put another entry at its name, or `None`. `path` is the
/// entry that the update replaces or that the restart starts: the program
/// in a macOS bundle, or the AppImage. The call reads the facts of the entry
/// and of each folder above it (`lstat`, `statfs`, the access lists) and
/// gives them to [`part_reason`], which holds the rules.
///
/// On macOS the call also reads the access control list of each part
/// ([`mac_list_reason`], issue #572). The call changes nothing. Not checked:
/// another account with the private group of the user as its primary group.
///
/// # Errors
///
/// `InvalidInput` for a path that is not absolute or that has `..`. The
/// error of `lstat` or `statfs` for a part of the path.
#[allow(unsafe_code)]
pub fn others_can_change(path: &std::path::Path) -> std::io::Result<Option<String>> {
    use std::os::unix::fs::MetadataExt;
    use std::path::Component;
    if !path.is_absolute() || path.components().any(|part| part == Component::ParentDir) {
        return Err(std::io::Error::new(
            std::io::ErrorKind::InvalidInput,
            "the path must be absolute, with no `..`",
        ));
    }
    // SAFETY: `geteuid` has no precondition and cannot fail.
    let me = unsafe { libc::geteuid() };
    let account = Account {
        me,
        private_group: user_private_group(me),
        mac: cfg!(target_os = "macos"),
    };
    for (depth, part) in path.ancestors().enumerate() {
        let meta = std::fs::symlink_metadata(part)?;
        let link = meta.file_type().is_symlink();
        let facts = PartFacts {
            depth,
            link,
            dir: meta.is_dir(),
            owner: meta.uid(),
            group: meta.gid(),
            mode: meta.mode(),
            // A link is refused before these facts count.
            volume_keeps_owners: link || volume_keeps_owners(part)?,
            access_list: !link && has_list(part, ListKind::Access),
            default_list: !link && depth == 1 && has_list(part, ListKind::Default),
        };
        if let Some(reason) = part_reason(&facts, &account) {
            return Ok(Some(format!("{}: {reason}", part.display())));
        }
        // A link returned a reason above, so `part` is not a link here.
        #[cfg(target_os = "macos")]
        if let Some(reason) = mac_list_reason(part, &facts, &account) {
            return Ok(Some(format!("{}: {reason}", part.display())));
        }
    }
    Ok(None)
}

/// The facts of one part of a path for [`part_reason`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct PartFacts {
    /// 0 for the entry, 1 for its folder, and so on.
    depth: usize,
    link: bool,
    dir: bool,
    owner: u32,
    group: u32,
    /// The mode bits of `lstat`.
    mode: u32,
    /// The volume keeps true owners ([`volume_keeps_owners`]).
    volume_keeps_owners: bool,
    /// A POSIX access control list (Linux).
    access_list: bool,
    /// A default access control list on the folder of the entry (Linux).
    default_list: bool,
}

/// The account of the core for [`part_reason`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct Account {
    me: u32,
    /// The private group of the user ([`user_private_group`]).
    private_group: Option<u32>,
    /// The rules of macOS: the group `admin` of a folder of root.
    mac: bool,
}

/// The group `admin` of macOS. A test checks it against the group database.
const MACOS_ADMIN_GROUP: u32 = 80;

/// The rules of `others_can_change` for one part of the path, from its facts
/// alone (no system call), so that a test gives each branch:
///
/// - No link: a link is a reason (the plugin and the restart use the name).
/// - The volume keeps true owners. A macOS volume with "Ignore ownership" or
///   a volume that is not local, and on Linux each file system that is not
///   in the list of [`linux_type_keeps_owners`], show owners that prove
///   nothing.
/// - The entry belongs to the user. Each folder belongs to the user or to
///   root.
/// - No write for each account (`o+w`). A folder two or more levels above
///   the entry may have it with the sticky bit: then other accounts cannot
///   rename or remove the folder below, which belongs to the user or root.
///   The folder of the entry never: the AppImage install frees the name for
///   a moment, and a sticky folder lets each account make a new entry.
/// - No write for the group (`g+w`), with the same sticky exception, unless
///   the group has only the user (a private group of the user) or, on macOS,
///   the group `admin` of a folder of root, such as `/Applications`: its
///   members can act as root. With a Linux access control list, `g+w` is
///   always a reason: the group bits are then the mask of the list.
/// - The folder of the entry has no default access control list: the plugin
///   writes the new AppImage as a new file there, and the new file would
///   take that list.
fn part_reason(part: &PartFacts, account: &Account) -> Option<String> {
    if part.link {
        return Some("a link".to_owned());
    }
    if !part.volume_keeps_owners {
        return Some("a volume that does not keep the owners of its files".to_owned());
    }
    if !(part.owner == account.me || (part.depth > 0 && part.owner == 0)) {
        return Some(format!("it belongs to the account {}", part.owner));
    }
    let sticky = part.depth >= 2 && part.dir && part.mode & 0o1000 != 0;
    if part.mode & 0o002 != 0 && !sticky {
        return Some("each account can write it".to_owned());
    }
    if part.mode & 0o020 != 0 && !sticky {
        let admin = account.mac && part.group == MACOS_ADMIN_GROUP && part.owner == 0;
        let private = account.private_group == Some(part.group);
        if !(admin || private) || part.access_list {
            return Some(format!("the group {} can write it", part.group));
        }
    }
    if part.default_list {
        return Some("it has a default access control list".to_owned());
    }
    None
}

/// `true` when the volume of `path` keeps true owners (the rule of
/// [`part_reason`]).
#[allow(unsafe_code)]
fn volume_keeps_owners(path: &std::path::Path) -> std::io::Result<bool> {
    use std::os::unix::ffi::OsStrExt;
    let name = std::ffi::CString::new(path.as_os_str().as_bytes()).map_err(|_| {
        std::io::Error::new(std::io::ErrorKind::InvalidInput, "the path has a NUL byte")
    })?;
    // SAFETY: a `statfs` of zeros is a valid value of plain numbers.
    let mut stats: libc::statfs = unsafe { std::mem::zeroed() };
    // SAFETY: `name` ends with a NUL, and `stats` is a valid place for the
    // answer.
    if unsafe { libc::statfs(name.as_ptr(), &raw mut stats) } != 0 {
        return Err(std::io::Error::last_os_error());
    }
    #[cfg(target_os = "macos")]
    {
        Ok(mac_flags_keep_owners(stats.f_flags))
    }
    #[cfg(target_os = "linux")]
    {
        Ok(linux_type_keeps_owners(i128::from(stats.f_type)))
    }
    #[cfg(not(any(target_os = "macos", target_os = "linux")))]
    {
        let _ = stats;
        Ok(false)
    }
}

/// macOS: a local volume without "Ignore ownership on this volume". An
/// external disk often has that setting, and then each account sees itself
/// as the owner of each file. A network volume shows modes that do not tell
/// who can change the files on the server.
#[cfg(target_os = "macos")]
fn mac_flags_keep_owners(flags: u32) -> bool {
    let local = libc::MNT_LOCAL.cast_unsigned();
    let ignore = libc::MNT_IGNORE_OWNERSHIP.cast_unsigned();
    flags & local != 0 && flags & ignore == 0
}

/// Linux: only the local file systems that keep owners and modes. Each
/// other type is refused, also FAT, exFAT, NTFS through FUSE, NFS, SMB and
/// ZFS (the `libc` crate has no constant for it): a refusal that is not
/// needed is better than a gap.
#[cfg(target_os = "linux")]
fn linux_type_keeps_owners(kind: i128) -> bool {
    [
        libc::EXT4_SUPER_MAGIC, // also ext2 and ext3
        libc::BTRFS_SUPER_MAGIC,
        libc::XFS_SUPER_MAGIC,
        libc::F2FS_SUPER_MAGIC,
        libc::BCACHEFS_SUPER_MAGIC,
        libc::REISERFS_SUPER_MAGIC,
        libc::NILFS_SUPER_MAGIC,
        libc::TMPFS_MAGIC,
        libc::OVERLAYFS_SUPER_MAGIC,
        libc::ECRYPTFS_SUPER_MAGIC,
    ]
    .into_iter()
    .any(|known| i128::from(known) == kind)
}

/// The private group of the account `me`: its primary group, when the group
/// has the name of the account and lists no other member. `None` when the
/// system does not tell it.
#[allow(unsafe_code)]
fn user_private_group(me: libc::uid_t) -> Option<libc::gid_t> {
    let mut buffer = vec![0 as libc::c_char; 16 * 1024];
    // SAFETY: a `passwd` of zeros is a valid value: null pointers and zero
    // numbers.
    let mut entry: libc::passwd = unsafe { std::mem::zeroed() };
    let mut found: *mut libc::passwd = std::ptr::null_mut();
    // SAFETY: each pointer is valid for the call, and the buffer has
    // `buffer.len()` bytes.
    let code = unsafe {
        libc::getpwuid_r(
            me,
            &raw mut entry,
            buffer.as_mut_ptr(),
            buffer.len(),
            &raw mut found,
        )
    };
    if code != 0 || found.is_null() || entry.pw_name.is_null() {
        return None;
    }
    // SAFETY: `pw_name` is a C string in `buffer`, which lives here.
    let name = unsafe { std::ffi::CStr::from_ptr(entry.pw_name) }
        .to_bytes()
        .to_vec();
    let gid = entry.pw_gid;
    let mut group_buffer = vec![0 as libc::c_char; 64 * 1024];
    // SAFETY: as for `passwd`.
    let mut group: libc::group = unsafe { std::mem::zeroed() };
    let mut group_found: *mut libc::group = std::ptr::null_mut();
    // SAFETY: as for `getpwuid_r`.
    let code = unsafe {
        libc::getgrgid_r(
            gid,
            &raw mut group,
            group_buffer.as_mut_ptr(),
            group_buffer.len(),
            &raw mut group_found,
        )
    };
    if code != 0 || group_found.is_null() || group.gr_name.is_null() {
        return None;
    }
    // SAFETY: `gr_name` is a C string in `group_buffer`.
    if unsafe { std::ffi::CStr::from_ptr(group.gr_name) }.to_bytes() != name.as_slice() {
        return None;
    }
    if !group.gr_mem.is_null() {
        let mut index = 0;
        loop {
            // SAFETY: `gr_mem` is an array of C strings that ends with a
            // null pointer, in `group_buffer`.
            let member = unsafe { *group.gr_mem.add(index) };
            if member.is_null() {
                break;
            }
            // SAFETY: as above.
            if unsafe { std::ffi::CStr::from_ptr(member) }.to_bytes() != name.as_slice() {
                return None;
            }
            index += 1;
        }
    }
    Some(gid)
}

/// The two POSIX access control lists of Linux.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum ListKind {
    /// The list of the file or folder itself.
    Access,
    /// The list that a new file in the folder takes.
    Default,
}

/// `true` when `path` has the access control list `kind` (Linux), also when
/// the system cannot tell. Each other system: `false`.
#[allow(unsafe_code)]
fn has_list(path: &std::path::Path, kind: ListKind) -> bool {
    #[cfg(target_os = "linux")]
    {
        use std::os::unix::ffi::OsStrExt;
        let Ok(name) = std::ffi::CString::new(path.as_os_str().as_bytes()) else {
            return true;
        };
        let attribute = match kind {
            ListKind::Access => c"system.posix_acl_access",
            ListKind::Default => c"system.posix_acl_default",
        };
        // SAFETY: both strings end with a NUL and live until the call
        // returns. A null buffer with size 0 asks only for the size.
        let size =
            unsafe { libc::lgetxattr(name.as_ptr(), attribute.as_ptr(), std::ptr::null_mut(), 0) };
        if size >= 0 {
            return true;
        }
        let error = std::io::Error::last_os_error();
        // No list (`ENODATA`), or a file system with no lists.
        !matches!(error.raw_os_error(), Some(libc::ENODATA | libc::ENOTSUP))
    }
    #[cfg(not(target_os = "linux"))]
    {
        let _ = (path, kind);
        false
    }
}

/// macOS: the permissions of an access control list that let an account
/// change an entry, or the entries of a folder (`sys/acl.h`): write and
/// append data (on a folder: add a file, add a folder), delete, delete a
/// child, write the attributes, write the extended attributes, write the
/// list, and change the owner. The write bit of the mode also lets an
/// account write the data and the extended attributes; the last four are
/// powers of the owner.
#[cfg(any(target_os = "macos", test))]
const MAC_CHANGE_PERMISSIONS: u64 = (1 << 2) // ACL_WRITE_DATA, ACL_ADD_FILE
    | (1 << 4) // ACL_DELETE
    | (1 << 5) // ACL_APPEND_DATA, ACL_ADD_SUBDIRECTORY
    | (1 << 6) // ACL_DELETE_CHILD
    | (1 << 8) // ACL_WRITE_ATTRIBUTES
    | (1 << 10) // ACL_WRITE_EXTATTRIBUTES
    | (1 << 12) // ACL_WRITE_SECURITY
    | (1 << 13); // ACL_CHANGE_OWNER

/// macOS: who an entry of an access control list names.
#[cfg(any(target_os = "macos", test))]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum ListHolder {
    Account(u32),
    Group(u32),
    /// The system cannot tell the account or the group of the entry.
    Unknown,
}

/// macOS: one entry of an access control list, for [`mac_entry_reason`].
#[cfg(any(target_os = "macos", test))]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct MacEntry {
    /// `false` only for a deny entry. A tag that the call does not know
    /// counts as an allow entry.
    allow: bool,
    /// The permission bits of the entry.
    permissions: u64,
    holder: ListHolder,
}

/// macOS: why the entry `entry` of the access control list of `part` lets
/// another account change it, or `None`. The rule for "another account" is
/// the one of the group bits in [`part_reason`]: the user and root are not
/// other accounts, and a group counts unless it is the private group of the
/// user or the group `admin` of a folder of root. A deny entry only takes a
/// right away, so it is never a reason. Two differences from the mode rule
/// make the list rule stricter: the sticky bit does not help, and an entry
/// that only a new entry inherits (`only_inherit`) counts too.
#[cfg(any(target_os = "macos", test))]
fn mac_entry_reason(entry: &MacEntry, part: &PartFacts, account: &Account) -> Option<String> {
    if !entry.allow || entry.permissions & MAC_CHANGE_PERMISSIONS == 0 {
        return None;
    }
    match entry.holder {
        ListHolder::Account(id) if id == account.me || id == 0 => None,
        ListHolder::Group(id)
            if account.private_group == Some(id)
                || (account.mac && id == MACOS_ADMIN_GROUP && part.owner == 0) =>
        {
            None
        }
        ListHolder::Account(id) => Some(format!(
            "an access control list lets the account {id} change it"
        )),
        ListHolder::Group(id) => Some(format!(
            "an access control list lets the group {id} change it"
        )),
        ListHolder::Unknown => {
            Some("an access control list lets an unknown account change it".to_owned())
        }
    }
}

/// macOS: why the access control list of `part` lets another account
/// change it ([`mac_entry_reason`]), or `None`. A list that the call cannot
/// read is a reason, for each error but "no list": the safe answer.
#[cfg(target_os = "macos")]
fn mac_list_reason(part: &std::path::Path, facts: &PartFacts, account: &Account) -> Option<String> {
    match mac_list(part) {
        Ok(entries) => entries
            .iter()
            .find_map(|entry| mac_entry_reason(entry, facts, account)),
        Err(error) => Some(format!("the access control list cannot be read ({error})")),
    }
}

// The access control lists of macOS (`sys/acl.h`, `membership.h`). The
// functions are in the system library; the `libc` crate does not have them.
#[cfg(target_os = "macos")]
#[allow(unsafe_code)]
unsafe extern "C" {
    fn acl_get_link_np(path: *const libc::c_char, kind: libc::c_int) -> *mut libc::c_void;
    fn acl_get_entry(
        list: *mut libc::c_void,
        which: libc::c_int,
        entry: *mut *mut libc::c_void,
    ) -> libc::c_int;
    fn acl_get_tag_type(entry: *mut libc::c_void, tag: *mut libc::c_int) -> libc::c_int;
    fn acl_get_permset_mask_np(entry: *mut libc::c_void, mask: *mut u64) -> libc::c_int;
    fn acl_get_qualifier(entry: *mut libc::c_void) -> *mut libc::c_void;
    fn acl_free(object: *mut libc::c_void) -> libc::c_int;
    fn mbr_uuid_to_id(uuid: *const u8, id: *mut libc::id_t, kind: *mut libc::c_int) -> libc::c_int;
}

/// An object of the list functions, freed with `acl_free`.
#[cfg(target_os = "macos")]
struct ListObject(*mut libc::c_void);

#[cfg(target_os = "macos")]
impl Drop for ListObject {
    #[allow(unsafe_code)]
    fn drop(&mut self) {
        // SAFETY: the pointer came from `acl_get_link_np` or
        // `acl_get_qualifier`, is not null, and is freed only here.
        unsafe { acl_free(self.0) };
    }
}

/// macOS: the entries of the extended access control list of `path`, with
/// no link followed. An empty list when the entry has none (`ENOENT`).
///
/// # Errors
///
/// Each other error of the system.
#[cfg(target_os = "macos")]
#[allow(unsafe_code)]
fn mac_list(path: &std::path::Path) -> std::io::Result<Vec<MacEntry>> {
    use std::os::unix::ffi::OsStrExt;
    const ACL_TYPE_EXTENDED: libc::c_int = 0x0100;
    const ACL_FIRST_ENTRY: libc::c_int = 0;
    const ACL_NEXT_ENTRY: libc::c_int = -1;
    const ACL_EXTENDED_DENY: libc::c_int = 2;
    const ID_TYPE_UID: libc::c_int = 0;
    const ID_TYPE_GID: libc::c_int = 1;
    let name = std::ffi::CString::new(path.as_os_str().as_bytes()).map_err(|_| {
        std::io::Error::new(std::io::ErrorKind::InvalidInput, "the path has a NUL byte")
    })?;
    // SAFETY: `name` ends with a NUL and lives until the call returns.
    let raw = unsafe { acl_get_link_np(name.as_ptr(), ACL_TYPE_EXTENDED) };
    if raw.is_null() {
        let error = std::io::Error::last_os_error();
        return match error.raw_os_error() {
            Some(libc::ENOENT) => Ok(Vec::new()),
            _ => Err(error),
        };
    }
    let list = ListObject(raw);
    let mut entries = Vec::new();
    let mut which = ACL_FIRST_ENTRY;
    loop {
        let mut entry: *mut libc::c_void = std::ptr::null_mut();
        // SAFETY: `list.0` is a live list, and `entry` is a valid place
        // for the answer. The entry lives as long as the list.
        if unsafe { acl_get_entry(list.0, which, &raw mut entry) } != 0 {
            let error = std::io::Error::last_os_error();
            // `EINVAL` after the last entry.
            return match error.raw_os_error() {
                Some(libc::EINVAL) => Ok(entries),
                _ => Err(error),
            };
        }
        which = ACL_NEXT_ENTRY;
        let mut tag: libc::c_int = 0;
        let mut permissions: u64 = 0;
        // SAFETY: `entry` is an entry of the live list, and each answer
        // has a valid place.
        let read = unsafe {
            acl_get_tag_type(entry, &raw mut tag) == 0
                && acl_get_permset_mask_np(entry, &raw mut permissions) == 0
        };
        if !read {
            return Err(std::io::Error::last_os_error());
        }
        // SAFETY: `entry` is an entry of the live list.
        let qualifier = unsafe { acl_get_qualifier(entry) };
        let holder = if qualifier.is_null() {
            ListHolder::Unknown
        } else {
            let qualifier = ListObject(qualifier);
            let mut id: libc::id_t = 0;
            let mut kind: libc::c_int = -1;
            // SAFETY: the qualifier of an extended entry is a `guid_t` of
            // 16 bytes, which `mbr_uuid_to_id` reads as a `uuid_t`. It
            // lives until the drop of `qualifier`.
            let code =
                unsafe { mbr_uuid_to_id(qualifier.0.cast::<u8>(), &raw mut id, &raw mut kind) };
            match (code, kind) {
                (0, ID_TYPE_UID) => ListHolder::Account(id),
                (0, ID_TYPE_GID) => ListHolder::Group(id),
                _ => ListHolder::Unknown,
            }
        };
        entries.push(MacEntry {
            allow: tag != ACL_EXTENDED_DENY,
            permissions,
            holder,
        });
    }
}

/// The most descriptors that [`start_detached`] marks close-on-exec one by
/// one. The soft limit of open files can be "unlimited"; a loop to such a
/// limit would not end.
const MOST_DESCRIPTORS_TO_MARK: u64 = 1 << 20;

/// The updater (`docs/design-updater.md`, sections 6.3 and 6.4): starts the
/// new AppImage at `path` after the core stopped. The process outlives the
/// core (owner decision D9): it has no record and no watchdog entry, and it
/// leads a new session. It gets
/// [`environment_for_programs`](super::environment_for_programs) and no
/// other variable, the start folder of
/// [`own_package_start_dir`](super::own_package_start_dir), no standard
/// stream, and each descriptor from 3 up is close-on-exec. A thread waits
/// for its end, so that a core that still runs leaves no zombie.
///
/// The call first checks `path` with [`others_can_change`], the rule of the
/// place (section 6): it starts only a file that no other account can
/// change.
///
/// # Errors
///
/// `InvalidInput` for a path that is not absolute; `PermissionDenied` when
/// another account can change the file; else the error of the start.
pub fn start_app_image(path: &std::path::Path) -> std::io::Result<()> {
    if let Some(reason) = others_can_change(path)? {
        return Err(std::io::Error::new(
            std::io::ErrorKind::PermissionDenied,
            format!("the app does not start the AppImage: {reason}"),
        ));
    }
    let env = super::environment_for_programs();
    let dir = super::own_package_start_dir();
    let mut child = start_detached(path, &env, dir.as_deref())?;
    let reaper = std::thread::Builder::new()
        .name("app-image-reaper".to_owned())
        .spawn(move || {
            let _ = child.wait();
        });
    if let Err(error) = reaper {
        tracing::warn!(%error, "no thread waits for the new AppImage");
    }
    Ok(())
}

/// Starts `path` with exactly the variables `env`, in `dir` when it is
/// given, in a new session, with no standard stream and each descriptor from
/// 3 up close-on-exec. The core of [`start_app_image`]; the tests give their
/// own `env`.
#[allow(unsafe_code)]
fn start_detached(
    path: &std::path::Path,
    env: &BTreeMap<OsString, OsString>,
    dir: Option<&std::path::Path>,
) -> std::io::Result<std::process::Child> {
    use std::os::unix::process::CommandExt;
    if !path.is_absolute() {
        return Err(std::io::Error::new(
            std::io::ErrorKind::InvalidInput,
            "the path of the AppImage is not absolute",
        ));
    }
    let mut command = std::process::Command::new(path);
    command
        .env_clear()
        .envs(env)
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null());
    if let Some(dir) = dir {
        command.current_dir(dir);
    }
    // Read the limit before the fork: the closure must call only
    // async-signal-safe functions.
    let last = open_file_soft_limit().min(MOST_DESCRIPTORS_TO_MARK);
    // SAFETY: the closure runs in the child between `fork` and `exec`. It
    // calls only `setsid`, `fcntl` and the system call `close_range`, which
    // are async-signal-safe, and allocates nothing.
    unsafe {
        command.pre_exec(move || {
            if libc::setsid() < 0 {
                return Err(std::io::Error::last_os_error());
            }
            mark_close_on_exec_from_3(last);
            Ok(())
        });
    }
    command.spawn()
}

/// The soft limit of open files of this process, or
/// [`MOST_DESCRIPTORS_TO_MARK`] when the call fails.
#[allow(unsafe_code)]
fn open_file_soft_limit() -> u64 {
    let mut limit = libc::rlimit {
        rlim_cur: 0,
        rlim_max: 0,
    };
    // SAFETY: `limit` is a valid `rlimit` for the call to write.
    if unsafe { libc::getrlimit(libc::RLIMIT_NOFILE, &raw mut limit) } != 0 {
        return MOST_DESCRIPTORS_TO_MARK;
    }
    limit.rlim_cur
}

/// Sets close-on-exec on each open descriptor from 3 to `last` (not
/// included). Linux first tries one system call for all of them. Only
/// async-signal-safe calls: it runs between `fork` and `exec`.
#[allow(unsafe_code)]
fn mark_close_on_exec_from_3(last: u64) {
    #[cfg(target_os = "linux")]
    {
        // SAFETY: `close_range` with `CLOSE_RANGE_CLOEXEC` closes nothing; it
        // only sets the flag. A kernel before 5.11 answers an error, and the
        // loop below then does the work.
        let done = unsafe {
            libc::syscall(
                libc::SYS_close_range,
                3_u32,
                u32::MAX,
                libc::CLOSE_RANGE_CLOEXEC,
            )
        };
        if done == 0 {
            return;
        }
    }
    let last = libc::c_int::try_from(last).unwrap_or(libc::c_int::MAX);
    for fd in 3..last {
        // SAFETY: `fcntl` on a descriptor number. A number that is not open
        // gives `EBADF` and changes nothing.
        unsafe {
            let flags = libc::fcntl(fd, libc::F_GETFD);
            if flags >= 0 && flags & libc::FD_CLOEXEC == 0 {
                libc::fcntl(fd, libc::F_SETFD, flags | libc::FD_CLOEXEC);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use std::time::Duration;

    use super::super::{OPEN_FILE_TARGET, descendants};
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

    fn env_map(pairs: &[(&str, &str)]) -> BTreeMap<OsString, OsString> {
        pairs
            .iter()
            .map(|(name, value)| ((*name).into(), (*value).into()))
            .collect()
    }

    /// The environment `start` after the runtime, the GTK hook and `AppRun`
    /// of a Tauri AppImage at `image`, in their order.
    fn in_appimage(start: &[(&str, &str)], image: &str) -> BTreeMap<OsString, OsString> {
        let mut vars = env_map(start);
        let old = |vars: &BTreeMap<_, _>, name: &str| -> String {
            vars.get(std::ffi::OsStr::new(name))
                .map_or_else(String::new, |value: &OsString| {
                    value.to_string_lossy().into_owned()
                })
        };
        let data = format!(
            "{image}/usr/share:/usr/share:{}",
            old(&vars, "XDG_DATA_DIRS")
        );
        let hook = [
            ("APPIMAGE", "/home/user/AI-Chatrooms.AppImage".to_owned()),
            ("ARGV0", "./AI-Chatrooms.AppImage".to_owned()),
            ("APPDIR", image.to_owned()),
            ("OWD", "/".to_owned()),
            ("GTK_DATA_PREFIX", image.to_owned()),
            ("GTK_THEME", "Adwaita:light".to_owned()),
            ("XDG_DATA_DIRS", data),
            (
                "GSETTINGS_SCHEMA_DIR",
                format!("{image}//usr/share/schemas"),
            ),
            (
                "GI_TYPELIB_PATH",
                format!("{image}//usr/lib/girepository-1.0"),
            ),
            ("GIO_MODULE_DIR", format!("{image}//usr/lib/gio/modules")),
            ("GTK_EXE_PREFIX", format!("{image}//usr")),
            ("GTK_PATH", format!("{image}//usr/lib/gtk-3.0")),
            (
                "GTK_IM_MODULE_FILE",
                format!("{image}//usr/lib/immodules.cache"),
            ),
            (
                "GDK_PIXBUF_MODULE_FILE",
                format!("{image}//usr/lib/loaders.cache"),
            ),
        ];
        for (name, value) in hook {
            vars.insert(name.into(), value.into());
        }
        let qt = old(&vars, "QT_PLUGIN_PATH");
        let lists = [
            ("PATH", "usr/bin/ usr/sbin/ usr/games/ bin/ sbin/"),
            ("LD_LIBRARY_PATH", "usr/lib/ usr/lib/x86_64-linux-gnu/ lib/"),
            ("PYTHONPATH", "usr/share/pyshared/"),
            ("XDG_DATA_DIRS", "usr/share/"),
            ("PERLLIB", "usr/share/perl5/ usr/lib/perl5/"),
            ("GSETTINGS_SCHEMA_DIR", "usr/share/glib-2.0/schemas/"),
            (
                "QT_PLUGIN_PATH",
                "usr/lib/qt4/plugins/ usr/lib/qt5/plugins/",
            ),
        ];
        for (name, folders) in lists {
            let mut value = String::new();
            for folder in folders.split(' ') {
                value.push_str(&format!("{image}/{folder}:"));
            }
            value.push_str(&old(&vars, name));
            vars.insert(name.into(), value.into());
        }
        for (name, value) in [
            (
                "GST_PLUGIN_SYSTEM_PATH",
                format!("{image}/usr/lib/gst:{qt}"),
            ),
            ("PYTHONHOME", format!("{image}/usr/")),
            ("PYTHONDONTWRITEBYTECODE", "1".to_owned()),
        ] {
            vars.insert(name.into(), value.into());
        }
        vars
    }

    const IMAGE: &str = "/tmp/.mount_AI-Chabcdef";
    const IMAGE_EXE: &str = "/tmp/.mount_AI-Chabcdef/usr/bin/ai-chatrooms";

    #[test]
    fn a_program_outside_an_appimage_gets_the_environment_before_the_image() {
        let starts: [&[(&str, &str)]; 3] = [
            // A desktop session with no list variable but `PATH`.
            &[("HOME", "/home/user"), ("PATH", "/usr/bin:/bin")],
            // Each list has a value of the user. It comes back as it was,
            // also with an empty entry and with `/usr/share`.
            &[
                ("HOME", "/home/user"),
                ("LD_LIBRARY_PATH", "/opt/a/lib::/opt/b/lib"),
                ("PATH", "/home/user/bin:/usr/bin"),
                ("PERLLIB", "/opt/perl"),
                ("PYTHONPATH", "/opt/python"),
                ("QT_PLUGIN_PATH", "/opt/qt/plugins"),
                ("XDG_DATA_DIRS", "/usr/share:/usr/local/share"),
            ],
            // A value that only looks like a list stays as it is.
            &[
                ("DBUS_SESSION_BUS_ADDRESS", "unix:path=/run/user/1000/bus"),
                ("PATH", "/usr/bin"),
                ("XDG_DATA_DIRS", "/home/user/share"),
            ],
        ];
        for start in starts {
            let mut vars = in_appimage(start, IMAGE);
            for (name, value) in package_env_changes(&vars, std::path::Path::new(IMAGE_EXE)) {
                match value {
                    Some(value) => vars.insert(name, value),
                    None => vars.remove(&name),
                };
            }
            assert_eq!(vars, env_map(start));
        }
    }

    #[test]
    fn an_app_that_is_not_in_the_appimage_keeps_its_environment() {
        // The package of the system, started from a terminal in an AppImage.
        let vars = in_appimage(&[("PATH", "/usr/bin")], IMAGE);
        let exe = std::path::Path::new("/usr/bin/ai-chatrooms");
        assert_eq!(package_env_changes(&vars, exe), []);
        assert_eq!(package_start_dir(&vars, exe), None);
        // No AppImage, and an `APPDIR` that is no folder of an image.
        for appdir in [None, Some(""), Some("/"), Some("usr")] {
            let mut vars = env_map(&[("PATH", "/usr/bin"), ("GTK_THEME", "Custom")]);
            if let Some(appdir) = appdir {
                vars.insert("APPDIR".into(), appdir.into());
            }
            assert_eq!(package_env_changes(&vars, exe), [], "{appdir:?}");
            assert_eq!(package_start_dir(&vars, exe), None, "{appdir:?}");
        }
    }

    /// `APPDIR` names a link, and `AppRun` writes the real path of it.
    #[test]
    fn the_real_path_of_the_appimage_folder_is_also_removed() {
        let dir = tempfile::tempdir().unwrap();
        let real = std::fs::canonicalize(dir.path()).unwrap().join("image");
        std::fs::create_dir(&real).unwrap();
        let link = dir.path().join("link");
        std::os::unix::fs::symlink(&real, &link).unwrap();
        let mut vars = env_map(&[("PATH", "/usr/bin")]);
        vars.insert("APPDIR".into(), link.clone().into());
        vars.insert(
            "PATH".into(),
            format!(
                "{}/usr/bin/:{}/bin:/usr/bin",
                real.display(),
                link.display()
            )
            .into(),
        );
        let exe = real.join("usr/bin/ai-chatrooms");
        assert_eq!(
            package_env_changes(&vars, &exe),
            [
                ("APPDIR".into(), None),
                ("PATH".into(), Some("/usr/bin".into()))
            ]
        );
    }

    #[test]
    fn a_program_of_an_appimage_starts_in_the_folder_before_the_image() {
        let dir = tempfile::tempdir().unwrap();
        let folder = dir.path().to_str().unwrap();
        let exe = std::path::Path::new(IMAGE_EXE);
        for (owd, home, expected) in [
            (Some(folder), "/", folder),
            (Some("/no/such/folder"), folder, folder),
            (None, folder, folder),
            (None, "/no/such/folder", "/"),
        ] {
            let mut vars = env_map(&[("APPDIR", IMAGE), ("HOME", home)]);
            if let Some(owd) = owd {
                vars.insert("OWD".into(), owd.into());
            }
            assert_eq!(package_start_dir(&vars, exe), Some(expected.into()));
        }
    }

    #[test]
    fn each_boot_has_its_own_offset_of_the_start_times() {
        let one = boot_offset_of("0f3c9a1e-7a54-4b1f-9a77-3f1f0c2d4e5f\n");
        let two = boot_offset_of("0f3c9a1f-7a54-4b1f-9a77-3f1f0c2d4e5f\n");
        assert_eq!(two - one, 1_000_000_000);
        // Room for the longest run of a machine.
        assert!(boot_offset_of("ffffffff-") < i64::MAX / 2);
        for text in ["", "0f3c", "not a boot id"] {
            assert_eq!(boot_offset_of(text), 0, "{text}");
        }
    }

    /// The start time of `facts` is the one of `/proc` plus the offset of
    /// this boot, so an identity of another boot does not match.
    #[cfg(target_os = "linux")]
    #[test]
    #[allow(unsafe_code)]
    fn the_start_time_of_facts_has_the_offset_of_the_boot() {
        let stat = std::fs::read_to_string("/proc/self/stat").unwrap();
        let after_name = &stat[stat.rfind(')').unwrap() + 1..];
        let ticks: i64 = after_name
            .split_whitespace()
            .nth(19)
            .unwrap()
            .parse()
            .unwrap();
        // SAFETY: `sysconf` reads a constant of the system.
        #[allow(
            clippy::useless_conversion,
            reason = "c_long is i64 on 64-bit Linux and i32 on 32-bit Linux."
        )]
        let per_second = i64::from(unsafe { libc::sysconf(libc::_SC_CLK_TCK) });
        let boot_id = std::fs::read_to_string("/proc/sys/kernel/random/boot_id").unwrap();
        let offset = boot_offset_of(&boot_id);
        assert_ne!(offset, 0, "with no offset the test proves nothing");
        assert_eq!(
            own_identity().started_at_us,
            ticks * 1_000_000 / per_second + offset
        );
    }

    /// A shell with a `sleep` child, both killed on drop also when the test
    /// fails.
    struct ShellWithChild {
        shell: std::process::Child,
        identity: ProcessIdentity,
        child: ProcessIdentity,
    }

    impl ShellWithChild {
        fn start() -> Self {
            let mut shell = std::process::Command::new("/bin/sh")
                .args(["-c", "/bin/sleep 30 & echo $!; read line"])
                .stdin(std::process::Stdio::piped())
                .stdout(std::process::Stdio::piped())
                .spawn()
                .unwrap();
            let identity = facts(shell.id()).unwrap().identity();
            let mut line = String::new();
            std::io::BufRead::read_line(
                &mut std::io::BufReader::new(shell.stdout.take().unwrap()),
                &mut line,
            )
            .unwrap();
            let child = facts(line.trim().parse().unwrap()).unwrap().identity();
            Self {
                shell,
                identity,
                child,
            }
        }

        /// The identity of the shell with a start time 1 µs later: the pid
        /// as if another process had it now.
        fn reused(&self) -> ProcessIdentity {
            ProcessIdentity {
                started_at_us: self.identity.started_at_us + 1,
                ..self.identity
            }
        }
    }

    impl Drop for ShellWithChild {
        fn drop(&mut self) {
            signal(&self.child, Signal::Kill);
            signal(&self.identity, Signal::Kill);
            let _ = self.shell.wait();
        }
    }

    /// #454: the children of a pid whose process is not the recorded one
    /// are never read as children of the recorded process.
    #[test]
    fn children_of_gives_nothing_for_a_parent_that_is_not_the_recorded_process() {
        let shell = ShellWithChild::start();
        assert_eq!(children_of(&shell.identity), vec![shell.child]);
        assert!(children_of(&shell.reused()).is_empty());
    }

    /// #454: the fork watch refuses a pid whose process is not the recorded
    /// one, and watches the recorded one.
    #[test]
    fn the_fork_watch_refuses_a_process_that_is_not_the_recorded_one() {
        if !HAS_FORK_WATCH {
            println!("skipped: this system has no fork watch");
            return;
        }
        let shell = ShellWithChild::start();
        let watch = ForkWatch::new().unwrap();
        assert!(!watch.add(&shell.reused()));
        assert!(watch.add(&shell.identity));
        assert!(!watch.add(&own_identity()));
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

    #[test]
    #[allow(unsafe_code)]
    fn can_write_tells_a_refusal_from_a_permission() {
        let dir = tempfile::tempdir().unwrap();
        assert!(can_write(dir.path()).unwrap());
        let file = dir.path().join("file");
        std::fs::write(&file, b"x").unwrap();
        assert!(can_write(&file).unwrap());
        let missing = can_write(&dir.path().join("missing")).unwrap_err();
        assert_eq!(missing.kind(), std::io::ErrorKind::NotFound);

        // A folder with no write bit. The user root may write each folder,
        // so the check of the refusal needs another user.
        let closed = dir.path().join("closed");
        std::fs::create_dir(&closed).unwrap();
        set_mode(&closed, 0o555).unwrap();
        set_mode(&file, 0o444).unwrap();
        // SAFETY: `geteuid` has no precondition.
        let root = unsafe { libc::geteuid() } == 0;
        if !root {
            assert!(!can_write(&closed).unwrap());
            assert!(!can_write(&file).unwrap());
        }
        // The check changed nothing.
        assert_eq!(mode_of(&closed).unwrap() & 0o777, 0o555);
        assert_eq!(std::fs::read(&file).unwrap(), b"x");
        set_mode(&closed, 0o755).unwrap();
    }

    /// The lines of the file at `path`, when the stand-in wrote it.
    fn wait_for_file(path: &std::path::Path) -> String {
        let deadline = std::time::Instant::now() + Duration::from_secs(10);
        loop {
            if let Ok(text) = std::fs::read_to_string(path) {
                return text;
            }
            assert!(
                std::time::Instant::now() < deadline,
                "the stand-in wrote no {}",
                path.display()
            );
            std::thread::sleep(Duration::from_millis(20));
        }
    }

    /// A stand-in AppImage: a script that writes its variables to `env.txt`
    /// and then `open` or `closed` for the descriptor `fd` to `fd.txt`, in
    /// `out`.
    fn stand_in_app_image(out: &std::path::Path, fd: libc::c_int) -> std::path::PathBuf {
        let script = out.join("New.AppImage");
        let env = out.join("env.txt");
        let result = out.join("fd.txt");
        let partial = out.join("fd.partial");
        let text = format!(
            "#!/bin/sh\nenv > '{env}'\nif [ -e /dev/fd/{fd} ]; then echo open; else echo closed; fi > '{partial}'\nmv '{partial}' '{result}'\n",
            env = env.display(),
            partial = partial.display(),
            result = result.display(),
        );
        std::fs::write(&script, text).unwrap();
        set_mode(&script, 0o755).unwrap();
        script
    }

    /// Issue U3, acceptance: the new AppImage gets no variable of the image
    /// and no descriptor from 3 up (`docs/design-updater.md`, section 6.3).
    #[test]
    #[allow(unsafe_code)]
    fn start_app_image_gives_no_variable_of_the_image_and_no_descriptor() {
        let dir = tempfile::tempdir().unwrap();
        // A descriptor with no close-on-exec, as a runtime of an image can
        // leave one. 200 is above the descriptors that a shell uses for its
        // script and below the soft limit of each system (256 on macOS).
        let held = std::fs::File::open(dir.path()).unwrap();
        // SAFETY: `fcntl` with `F_DUPFD` on an open descriptor. The new
        // descriptor has no close-on-exec; `OwnedFd` closes it at the end.
        let leaked = unsafe {
            let raw = libc::fcntl(held.as_raw_fd(), libc::F_DUPFD, 200);
            assert!(raw >= 200, "{}", std::io::Error::last_os_error());
            OwnedFd::from_raw_fd(raw)
        };
        let fd = leaked.as_raw_fd();

        // The control: a plain start gives the descriptor to the child, so
        // the stand-in can see it.
        let control = dir.path().join("control");
        std::fs::create_dir(&control).unwrap();
        let script = stand_in_app_image(&control, fd);
        let status = std::process::Command::new(&script).status().unwrap();
        assert!(status.success());
        assert_eq!(wait_for_file(&control.join("fd.txt")).trim(), "open");

        // The environment of an app in an AppImage, and the changes that
        // `environment_for_programs` makes for it.
        let image = dir.path().join(".mount_AiChat");
        std::fs::create_dir_all(image.join("usr/bin")).unwrap();
        let exe = image.join("usr/bin/ai-chatrooms");
        let image_text = image.display().to_string();
        let vars: BTreeMap<OsString, OsString> = [
            ("APPDIR", image_text.clone()),
            ("APPIMAGE", "/home/user/AI-Chatrooms.AppImage".to_owned()),
            ("ARGV0", "AI-Chatrooms.AppImage".to_owned()),
            ("PATH", format!("{image_text}/usr/bin:/usr/bin:/bin")),
            ("LD_LIBRARY_PATH", format!("{image_text}/usr/lib")),
            ("KEEP_ME", "yes".to_owned()),
        ]
        .into_iter()
        .map(|(name, value)| (OsString::from(name), OsString::from(value)))
        .collect();
        let env =
            super::super::environment_with_changes(vars.clone(), package_env_changes(&vars, &exe));

        let started = dir.path().join("started");
        std::fs::create_dir(&started).unwrap();
        let script = stand_in_app_image(&started, fd);
        let mut child = start_detached(&script, &env, Some(dir.path())).unwrap();
        let fd_state = wait_for_file(&started.join("fd.txt"));
        assert!(child.wait().unwrap().success());
        assert_eq!(
            fd_state.trim(),
            "closed",
            "the descriptor {fd} reached the new app"
        );

        let seen = std::fs::read_to_string(started.join("env.txt")).unwrap();
        let names: Vec<&str> = seen
            .lines()
            .filter_map(|line| line.split_once('=').map(|(name, _)| name))
            .collect();
        for name in ["APPDIR", "APPIMAGE", "ARGV0", "LD_LIBRARY_PATH"] {
            assert!(!names.contains(&name), "{name} reached the new app: {seen}");
        }
        assert!(seen.lines().any(|line| line == "KEEP_ME=yes"), "{seen}");
        assert!(
            seen.lines().any(|line| line == "PATH=/usr/bin:/bin"),
            "{seen}"
        );
        assert!(!seen.contains(".mount_AiChat"), "{seen}");
        // Only the variables of `env`: none of the test process.
        if std::env::var_os("CARGO_MANIFEST_DIR").is_some() {
            assert!(!names.contains(&"CARGO_MANIFEST_DIR"), "{seen}");
        }
        drop(leaked);
    }

    /// A new temporary folder and its path with no link (on macOS the
    /// temporary folder is below the link `/var`).
    fn real_temp_dir() -> (tempfile::TempDir, std::path::PathBuf) {
        let dir = tempfile::tempdir().unwrap();
        let real = std::fs::canonicalize(dir.path()).unwrap();
        (dir, real)
    }

    #[test]
    fn start_app_image_refuses_a_relative_path_and_starts_an_absolute_one() {
        let error = start_app_image(std::path::Path::new("New.AppImage")).unwrap_err();
        assert_eq!(error.kind(), std::io::ErrorKind::InvalidInput);

        let (_dir, real) = real_temp_dir();
        let script = stand_in_app_image(&real, 200);
        start_app_image(&script).unwrap();
        // The reaper thread waits for the end of the stand-in.
        assert!(!wait_for_file(&real.join("fd.txt")).is_empty());
    }

    /// Review of PR #542, P1-2: the restart starts only a file that the
    /// rule of the place covers.
    #[test]
    fn start_app_image_refuses_a_file_that_other_accounts_can_change() {
        let (_dir, real) = real_temp_dir();
        let shared = real.join("shared");
        std::fs::create_dir(&shared).unwrap();
        let script = stand_in_app_image(&shared, 200);
        set_mode(&shared, 0o777).unwrap();
        let error = start_app_image(&script).unwrap_err();
        assert_eq!(error.kind(), std::io::ErrorKind::PermissionDenied);
        assert!(
            error.to_string().contains("each account can write"),
            "{error}"
        );
        std::thread::sleep(Duration::from_millis(300));
        assert!(!shared.join("fd.txt").exists(), "the stand-in started");
        set_mode(&shared, 0o755).unwrap();
    }

    /// Review of PR #542, P1-2: each rule of `others_can_change`.
    #[test]
    #[allow(unsafe_code)]
    fn others_can_change_follows_each_rule() {
        use std::os::unix::fs::MetadataExt;
        let (_dir, real) = real_temp_dir();
        // real (0700) / top / folder / file
        let top = real.join("top");
        let folder = top.join("folder");
        std::fs::create_dir_all(&folder).unwrap();
        set_mode(&top, 0o755).unwrap();
        set_mode(&folder, 0o755).unwrap();
        let file = folder.join("AI-Chatrooms.AppImage");
        std::fs::write(&file, b"image").unwrap();
        set_mode(&file, 0o755).unwrap();
        let reason = |path: &std::path::Path| others_can_change(path).unwrap();

        // A private place.
        assert_eq!(reason(&file), None);

        // Each account can write the file, or its folder.
        set_mode(&file, 0o757).unwrap();
        assert!(reason(&file).unwrap().contains("each account can write"));
        set_mode(&file, 0o755).unwrap();
        set_mode(&folder, 0o777).unwrap();
        assert!(reason(&file).unwrap().contains("each account can write"));
        // The sticky bit does not help on the folder of the entry.
        set_mode(&folder, 0o1777).unwrap();
        assert!(reason(&file).unwrap().contains("each account can write"));
        set_mode(&folder, 0o755).unwrap();
        // Two levels up, a sticky folder (such as /tmp) is permitted, and
        // a folder with no sticky bit is not.
        set_mode(&top, 0o1777).unwrap();
        assert_eq!(reason(&file), None);
        set_mode(&top, 0o777).unwrap();
        assert!(reason(&file).unwrap().contains("each account can write"));
        set_mode(&top, 0o755).unwrap();

        // The group: permitted only for a private group of the user.
        set_mode(&folder, 0o775).unwrap();
        // SAFETY: `geteuid` has no precondition.
        let me = unsafe { libc::geteuid() };
        let gid = std::fs::metadata(&folder).unwrap().gid();
        let private = user_private_group(me) == Some(gid) && !has_list(&folder, ListKind::Access);
        assert_eq!(reason(&file).is_none(), private, "{:?}", reason(&file));
        set_mode(&folder, 0o755).unwrap();

        // A link: the entry itself, or a folder above it.
        let link = folder.join("Link.AppImage");
        std::os::unix::fs::symlink(&file, &link).unwrap();
        assert!(reason(&link).unwrap().contains("a link"));
        let folder_link = real.join("folder-link");
        std::os::unix::fs::symlink(&folder, &folder_link).unwrap();
        assert!(
            reason(&folder_link.join("AI-Chatrooms.AppImage"))
                .unwrap()
                .contains("a link")
        );

        // An entry of another account (root).
        if me != 0 {
            let other = std::path::Path::new("/usr/bin/env");
            let shown = reason(other).unwrap();
            assert!(shown.contains("belongs to the account 0"), "{shown}");
        }

        // A relative path, a path with `..`, a missing entry.
        for bad in ["AI-Chatrooms.AppImage", "/usr/../usr/bin/env"] {
            let error = others_can_change(std::path::Path::new(bad)).unwrap_err();
            assert_eq!(error.kind(), std::io::ErrorKind::InvalidInput, "{bad}");
        }
        let missing = others_can_change(&folder.join("missing")).unwrap_err();
        assert_eq!(missing.kind(), std::io::ErrorKind::NotFound);
    }

    /// Issue #572: the rule of an entry of a macOS access control list,
    /// from its facts alone. "Another account" is the rule of the group
    /// bits of `part_reason`.
    #[test]
    fn a_mac_list_entry_follows_the_rule_of_the_group_bits() {
        let me = 501;
        let account = Account {
            me,
            private_group: Some(20_501),
            mac: true,
        };
        let folder = private_part(1, me);
        let root_folder = PartFacts {
            owner: 0,
            ..private_part(2, me)
        };
        let entry = |allow, permissions, holder| MacEntry {
            allow,
            permissions,
            holder,
        };
        let write = 1 << 2;
        let reason = |entry: MacEntry, part: &PartFacts| mac_entry_reason(&entry, part, &account);

        // Another account, another group, or an account that the system
        // cannot tell: each permission that changes the entry is a reason.
        for permission in [
            1 << 2,
            1 << 4,
            1 << 5,
            1 << 6,
            1 << 8,
            1 << 10,
            1 << 12,
            1 << 13,
        ] {
            let shown = reason(entry(true, permission, ListHolder::Account(502)), &folder);
            assert!(shown.unwrap().contains("the account 502"), "{permission}");
        }
        let shown = reason(entry(true, write, ListHolder::Group(12)), &folder).unwrap();
        assert!(shown.contains("the group 12"), "{shown}");
        let shown = reason(entry(true, write, ListHolder::Unknown), &folder).unwrap();
        assert!(shown.contains("unknown account"), "{shown}");

        // A deny entry, and an entry that only reads, are never a reason.
        assert_eq!(
            reason(entry(false, u64::MAX, ListHolder::Group(12)), &folder),
            None
        );
        let read_only = (1 << 1) | (1 << 3) | (1 << 7) | (1 << 9) | (1 << 11) | (1 << 20);
        assert_eq!(
            reason(entry(true, read_only, ListHolder::Group(12)), &folder),
            None
        );

        // The user, root, the private group of the user, and `admin` on a
        // folder of root are not other accounts. `admin` on a folder of the
        // user is.
        assert_eq!(
            reason(entry(true, write, ListHolder::Account(me)), &folder),
            None
        );
        assert_eq!(
            reason(entry(true, write, ListHolder::Account(0)), &folder),
            None
        );
        assert_eq!(
            reason(entry(true, write, ListHolder::Group(20_501)), &folder),
            None
        );
        let admin = entry(true, write, ListHolder::Group(MACOS_ADMIN_GROUP));
        assert_eq!(reason(admin, &root_folder), None);
        assert!(reason(admin, &folder).is_some());
        // On Linux the exception of `admin` does not exist.
        let linux = Account {
            mac: false,
            ..account
        };
        assert!(mac_entry_reason(&admin, &root_folder, &linux).is_some());
    }

    /// Review of PR #580, P3-2: a list that cannot be read is a reason (the
    /// safe answer). A path with a NUL byte makes the read fail.
    #[cfg(target_os = "macos")]
    #[test]
    fn a_mac_list_that_cannot_be_read_is_a_reason() {
        let account = Account {
            me: 501,
            private_group: None,
            mac: true,
        };
        let bad = std::path::Path::new("/tmp/with\0nul");
        assert!(mac_list(bad).is_err());
        let shown = mac_list_reason(bad, &private_part(0, 501), &account).unwrap();
        assert!(shown.contains("cannot be read"), "{shown}");
    }

    /// Issue #572: the macOS check reads the access control list of each
    /// part of the path. The test sets each list with `/bin/chmod +a` on its
    /// own temporary folder; `everyone` needs no other account.
    #[cfg(target_os = "macos")]
    #[test]
    fn others_can_change_reads_the_mac_access_control_lists() {
        let (_dir, real) = real_temp_dir();
        let top = real.join("top");
        let folder = top.join("AI Chatrooms.app");
        std::fs::create_dir_all(&folder).unwrap();
        set_mode(&top, 0o755).unwrap();
        set_mode(&folder, 0o755).unwrap();
        let file = folder.join("ai-chatrooms");
        std::fs::write(&file, b"program").unwrap();
        set_mode(&file, 0o755).unwrap();
        let chmod = |args: &[&str], path: &std::path::Path| {
            let status = std::process::Command::new("/bin/chmod")
                .args(args)
                .arg(path)
                .status()
                .unwrap();
            assert!(status.success(), "chmod {args:?}");
        };
        let reason = |path: &std::path::Path| others_can_change(path).unwrap();
        // Review of PR #580, P3-3: a deny entry for `delete` also stops the
        // owner, so the guard removes each list before the temporary folder
        // goes, also when an assertion fails. It drops before `_dir`.
        struct NoLists(Vec<std::path::PathBuf>);
        impl Drop for NoLists {
            fn drop(&mut self) {
                for path in &self.0 {
                    let _ = std::process::Command::new("/bin/chmod")
                        .arg("-N")
                        .arg(path)
                        .status();
                }
            }
        }
        let _no_lists = NoLists(vec![file.clone(), folder.clone(), top.clone()]);

        // No list.
        assert!(mac_list(&file).unwrap().is_empty());
        assert_eq!(reason(&file), None);

        // A deny entry only, and an allow entry that only reads.
        chmod(&["+a", "everyone deny delete"], &folder);
        chmod(&["+a", "everyone allow read"], &file);
        assert_eq!(mac_list(&folder).unwrap().len(), 1);
        assert_eq!(reason(&file), None);

        // An allow entry that lets each account write the program, or add
        // an entry to a folder above it (two levels up too).
        chmod(&["+a", "everyone allow write"], &file);
        let shown = reason(&file).unwrap();
        assert!(
            shown.contains("access control list lets the group"),
            "{shown}"
        );
        chmod(&["-N"], &file);
        assert_eq!(reason(&file), None);
        chmod(&["+a", "everyone allow add_file"], &folder);
        let shown = reason(&file).unwrap();
        assert!(shown.starts_with(&folder.display().to_string()), "{shown}");
        chmod(&["-N"], &folder);
        chmod(&["+a", "everyone allow delete_child"], &top);
        let shown = reason(&file).unwrap();
        assert!(shown.starts_with(&top.display().to_string()), "{shown}");
        chmod(&["-N"], &top);
        assert_eq!(reason(&file), None);

        // An entry for the user itself is not another account.
        let user = std::process::Command::new("/usr/bin/id")
            .arg("-un")
            .output()
            .unwrap();
        let user = String::from_utf8(user.stdout).unwrap();
        chmod(&["+a", &format!("user:{} allow write", user.trim())], &file);
        assert_eq!(reason(&file), None);
    }

    /// The facts of a private folder of the user at `depth`, for the tests
    /// of `part_reason`.
    fn private_part(depth: usize, me: u32) -> PartFacts {
        PartFacts {
            depth,
            link: false,
            dir: depth > 0,
            owner: me,
            group: 1000,
            mode: if depth > 0 { 0o40755 } else { 0o100755 },
            volume_keeps_owners: true,
            access_list: false,
            default_list: false,
        }
    }

    /// Review round 2 of PR #542, P3: each branch of `part_reason`, with the
    /// facts as input, so that a removed branch fails on each system.
    #[test]
    fn part_reason_follows_each_rule() {
        let me = 1000;
        let linux = Account {
            me,
            private_group: Some(1000),
            mac: false,
        };
        let mac = Account {
            me: 501,
            private_group: None,
            mac: true,
        };
        let pass = |part: PartFacts, account: &Account| {
            assert_eq!(part_reason(&part, account), None, "{part:?} {account:?}");
        };
        let fail = |part: PartFacts, account: &Account, text: &str| {
            let reason = part_reason(&part, account);
            assert!(
                reason
                    .as_deref()
                    .is_some_and(|reason| reason.contains(text)),
                "{part:?} {account:?}: {reason:?}"
            );
        };

        // An Ubuntu home folder: `/home/user` 0750 and an AppImage folder of
        // 0775 with the private group of the user, an AppImage of 0775.
        pass(private_part(0, me), &linux);
        pass(
            PartFacts {
                mode: 0o100775,
                ..private_part(0, me)
            },
            &linux,
        );
        pass(
            PartFacts {
                mode: 0o40775,
                ..private_part(1, me)
            },
            &linux,
        );
        pass(
            PartFacts {
                mode: 0o40750,
                ..private_part(2, me)
            },
            &linux,
        );
        pass(
            PartFacts {
                owner: 0,
                group: 0,
                ..private_part(3, me)
            },
            &linux,
        );
        // The same group without the private group is a reason.
        let no_private = Account {
            private_group: None,
            ..linux
        };
        fail(
            PartFacts {
                mode: 0o40775,
                ..private_part(1, me)
            },
            &no_private,
            "the group 1000",
        );
        fail(
            PartFacts {
                mode: 0o40775,
                group: 27,
                ..private_part(1, me)
            },
            &linux,
            "the group 27",
        );
        // A Linux access list: `g+w` is the mask, so it is a reason.
        fail(
            PartFacts {
                mode: 0o40775,
                access_list: true,
                ..private_part(1, me)
            },
            &linux,
            "the group 1000",
        );
        // A list with no `g+w` is no reason.
        pass(
            PartFacts {
                access_list: true,
                ..private_part(1, me)
            },
            &linux,
        );
        // A default list on the folder of the entry.
        fail(
            PartFacts {
                default_list: true,
                ..private_part(1, me)
            },
            &linux,
            "default access control list",
        );

        // macOS: `/Applications` is `root:admin 0775`, the bundle belongs
        // to the user.
        let applications = PartFacts {
            owner: 0,
            group: MACOS_ADMIN_GROUP,
            mode: 0o40775,
            ..private_part(4, 501)
        };
        pass(applications, &mac);
        // The group `admin` only counts on macOS and on a folder of root.
        fail(applications, &Account { mac: false, ..mac }, "the group 80");
        fail(
            PartFacts {
                owner: 501,
                ..applications
            },
            &mac,
            "the group 80",
        );

        // The owner: the entry belongs to the user; a folder to the user
        // or root.
        fail(
            PartFacts {
                owner: 0,
                ..private_part(0, me)
            },
            &linux,
            "account 0",
        );
        fail(
            PartFacts {
                owner: 1001,
                ..private_part(2, me)
            },
            &linux,
            "account 1001",
        );

        // Each account can write: never on the entry or its folder, also
        // with the sticky bit; two levels up only with the sticky bit.
        fail(
            PartFacts {
                mode: 0o100757,
                ..private_part(0, me)
            },
            &linux,
            "each account",
        );
        fail(
            PartFacts {
                mode: 0o41777,
                ..private_part(1, me)
            },
            &linux,
            "each account",
        );
        pass(
            PartFacts {
                owner: 0,
                mode: 0o41777,
                ..private_part(2, me)
            },
            &linux,
        );
        fail(
            PartFacts {
                owner: 0,
                mode: 0o40777,
                ..private_part(2, me)
            },
            &linux,
            "each account",
        );
        // The sticky exception also covers the group two levels up.
        pass(
            PartFacts {
                owner: 0,
                group: 27,
                mode: 0o41775,
                ..private_part(2, me)
            },
            &linux,
        );

        // A link, and a volume that does not keep owners.
        fail(
            PartFacts {
                link: true,
                ..private_part(1, me)
            },
            &linux,
            "a link",
        );
        fail(
            PartFacts {
                volume_keeps_owners: false,
                ..private_part(0, me)
            },
            &linux,
            "does not keep the owners",
        );
    }

    /// Review round 2 of PR #542, P2: the volume rule of macOS, with the
    /// flags of `statfs` as input (a test cannot mount a volume).
    #[cfg(target_os = "macos")]
    #[test]
    fn mac_volume_flags_keep_owners_only_on_a_local_volume_with_owners() {
        let local = libc::MNT_LOCAL.cast_unsigned();
        let ignore = libc::MNT_IGNORE_OWNERSHIP.cast_unsigned();
        assert!(mac_flags_keep_owners(local));
        assert!(!mac_flags_keep_owners(local | ignore));
        assert!(!mac_flags_keep_owners(0));
        assert!(!mac_flags_keep_owners(ignore));
        // The real temporary folder is on a local volume with owners.
        let (_dir, real) = real_temp_dir();
        assert!(volume_keeps_owners(&real).unwrap());
    }

    /// Review round 2 of PR #542, P2: the volume rule of Linux, with the
    /// type of `statfs` as input.
    #[cfg(target_os = "linux")]
    #[test]
    fn linux_volume_types_keep_owners_only_for_known_local_types() {
        for known in [
            libc::EXT4_SUPER_MAGIC,
            libc::BTRFS_SUPER_MAGIC,
            libc::TMPFS_MAGIC,
        ] {
            assert!(linux_type_keeps_owners(i128::from(known)));
        }
        for other in [
            libc::MSDOS_SUPER_MAGIC,
            libc::NFS_SUPER_MAGIC,
            libc::FUSE_SUPER_MAGIC,
            libc::SMB_SUPER_MAGIC,
            libc::ISOFS_SUPER_MAGIC,
        ] {
            assert!(!linux_type_keeps_owners(i128::from(other)));
        }
        let (_dir, real) = real_temp_dir();
        assert!(
            volume_keeps_owners(&real).unwrap(),
            "the type of {}",
            real.display()
        );
    }

    /// The group `admin` of the group database is `MACOS_ADMIN_GROUP`.
    #[cfg(target_os = "macos")]
    #[test]
    #[allow(unsafe_code)]
    fn the_macos_admin_group_is_80() {
        let mut buffer = vec![0 as libc::c_char; 64 * 1024];
        // SAFETY: a `group` of zeros is a valid value.
        let mut group: libc::group = unsafe { std::mem::zeroed() };
        let mut found: *mut libc::group = std::ptr::null_mut();
        // SAFETY: each pointer is valid for the call.
        let code = unsafe {
            libc::getgrnam_r(
                c"admin".as_ptr(),
                &raw mut group,
                buffer.as_mut_ptr(),
                buffer.len(),
                &raw mut found,
            )
        };
        assert_eq!(code, 0);
        assert!(!found.is_null());
        assert_eq!(group.gr_gid, MACOS_ADMIN_GROUP);
    }
}

/// Issue #561 (#431): the owner of a loopback connection on macOS
/// (`docs/design-agent-identity.md`, section 11.1, "Platform"). Each test
/// starts only its own children and ends them through their handles.
#[cfg(test)]
#[cfg(target_os = "macos")]
mod loopback_owner {
    use std::net::{
        Ipv4Addr, Ipv6Addr, SocketAddr, SocketAddrV4, SocketAddrV6, TcpListener, TcpStream,
    };
    use std::time::{Duration, Instant};

    use super::super::loopback_connection_owner as owner;
    use super::*;

    fn me() -> ProcessIdentity {
        facts(std::process::id()).unwrap().identity()
    }

    fn v4(address: SocketAddr) -> SocketAddrV4 {
        match address {
            SocketAddr::V4(address) => address,
            SocketAddr::V6(address) => panic!("not IPv4: {address}"),
        }
    }

    fn listener() -> TcpListener {
        TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).unwrap()
    }

    /// A connection of the test process: the client end, the server end,
    /// and the two addresses of the client end (local, remote).
    fn own_connection(
        listener: &TcpListener,
    ) -> (TcpStream, TcpStream, SocketAddrV4, SocketAddrV4) {
        let client = TcpStream::connect(listener.local_addr().unwrap()).unwrap();
        let (server, _) = listener.accept().unwrap();
        let local = v4(client.local_addr().unwrap());
        let remote = v4(client.peer_addr().unwrap());
        (client, server, local, remote)
    }

    /// A child of the test that ended and was reaped: its identity is gone.
    fn ended_identity() -> ProcessIdentity {
        let mut child = std::process::Command::new("/bin/sleep")
            .arg("600")
            .spawn()
            .unwrap();
        let identity = facts(child.id()).unwrap().identity();
        child.kill().unwrap();
        child.wait().unwrap();
        assert_eq!(check(&identity), IdentityCheck::Gone);
        identity
    }

    /// Children of the test that only wait. The drop ends each one through
    /// its handle.
    struct Sleepers(Vec<std::process::Child>);

    impl Sleepers {
        fn start(count: usize) -> Self {
            Self(
                (0..count)
                    .map(|_| {
                        std::process::Command::new("/bin/sleep")
                            .arg("600")
                            .stdin(std::process::Stdio::null())
                            .spawn()
                            .unwrap()
                    })
                    .collect(),
            )
        }

        fn identities(&self) -> Vec<ProcessIdentity> {
            self.0
                .iter()
                .map(|child| facts(child.id()).unwrap().identity())
                .collect()
        }
    }

    impl Drop for Sleepers {
        fn drop(&mut self) {
            for child in &mut self.0 {
                let _ = child.kill();
                let _ = child.wait();
            }
        }
    }

    #[test]
    fn the_test_process_is_the_owner_of_its_own_connection() {
        let listener = listener();
        let (_client, _server, local, remote) = own_connection(&listener);
        assert_eq!(owner(&[me()], local, remote).unwrap(), Some(me()));
        // No candidate: no owner.
        assert_eq!(owner(&[], local, remote).unwrap(), None);
    }

    #[test]
    fn a_child_that_opened_the_connection_is_the_owner_and_the_parent_is_not() {
        let listener = listener();
        let (child, server) = LoopbackChild::connect(&listener).unwrap();
        let client = v4(server.peer_addr().unwrap());
        let bus = v4(listener.local_addr().unwrap());
        assert_eq!(
            owner(&[me(), child.identity()], client, bus).unwrap(),
            Some(child.identity())
        );
        assert_eq!(
            owner(&[child.identity(), me()], client, bus).unwrap(),
            Some(child.identity())
        );
        // The test process holds only the server end: its local and remote
        // addresses are the other way round, so it is not the owner.
        assert_eq!(owner(&[me()], client, bus).unwrap(), None);
    }

    #[test]
    fn a_closed_connection_has_no_owner() {
        let listener = listener();
        let (client, _server, local, remote) = own_connection(&listener);
        drop(client);
        assert_eq!(owner(&[me()], local, remote).unwrap(), None);

        // A child that held the connection and ended.
        let (child, server) = LoopbackChild::connect(&listener).unwrap();
        let client = v4(server.peer_addr().unwrap());
        let bus = v4(listener.local_addr().unwrap());
        let identity = child.identity();
        drop(child);
        assert_eq!(check(&identity), IdentityCheck::Gone);
        assert_eq!(owner(&[identity, me()], client, bus).unwrap(), None);
    }

    /// Spike S1, run 1: a candidate that ended between the list and the
    /// lookup is skipped, and the others still decide.
    #[test]
    fn an_ended_candidate_is_skipped_and_the_others_decide() {
        let listener = listener();
        let (_client, _server, local, remote) = own_connection(&listener);
        let ended = ended_identity();
        assert_eq!(owner(&[ended, me()], local, remote).unwrap(), Some(me()));
        assert_eq!(owner(&[me(), ended], local, remote).unwrap(), Some(me()));
        assert_eq!(owner(&[ended], local, remote).unwrap(), None);
    }

    /// Section 7.6: a pid with another start time is another process. It is
    /// never named, also when the process with the pid holds the socket.
    #[test]
    fn a_reused_pid_is_never_named() {
        let listener = listener();
        let (_client, _server, local, remote) = own_connection(&listener);
        let mut wrong = me();
        wrong.started_at_us += 1;
        assert_eq!(check(&wrong), IdentityCheck::Reused);
        assert_eq!(owner(&[wrong], local, remote).unwrap(), None);

        let (child, server) = LoopbackChild::connect(&listener).unwrap();
        let client = v4(server.peer_addr().unwrap());
        let bus = v4(listener.local_addr().unwrap());
        let mut wrong = child.identity();
        wrong.started_at_us -= 1;
        assert_eq!(owner(&[wrong], client, bus).unwrap(), None);
        assert_eq!(
            owner(&[wrong, child.identity()], client, bus).unwrap(),
            Some(child.identity())
        );
    }

    /// Both ends must match exactly: each wrong address or port, and a port
    /// that nobody holds, gives no owner.
    #[test]
    fn a_wrong_address_or_port_gives_no_owner() {
        let listener = listener();
        let (_client, _server, local, remote) = own_connection(&listener);
        let other_ip = Ipv4Addr::new(127, 0, 0, 2);
        let cases = [
            (SocketAddrV4::new(*local.ip(), local.port() ^ 1), remote),
            (local, SocketAddrV4::new(*remote.ip(), remote.port() ^ 1)),
            (SocketAddrV4::new(other_ip, local.port()), remote),
            (local, SocketAddrV4::new(other_ip, remote.port())),
            (remote, remote),
            (local, local),
        ];
        for (client, server) in cases {
            assert_eq!(
                owner(&[me()], client, server).unwrap(),
                None,
                "{client} -> {server}"
            );
        }
        // A port that nobody holds.
        let free = v4(listener_port_nobody_holds());
        assert_eq!(owner(&[me()], free, remote).unwrap(), None);
        assert_eq!(owner(&[me()], local, free).unwrap(), None);
    }

    /// The bus binds `127.0.0.1` only: an address that is not loopback is
    /// an error of the caller, never a lookup.
    #[test]
    fn an_address_that_is_not_loopback_is_an_error() {
        let loopback = SocketAddrV4::new(Ipv4Addr::LOCALHOST, 40_000);
        let other = SocketAddrV4::new(Ipv4Addr::new(192, 0, 2, 1), 40_001);
        for (client, server) in [(other, loopback), (loopback, other)] {
            let error = owner(&[me()], client, server).unwrap_err();
            assert_eq!(error.kind(), std::io::ErrorKind::InvalidInput);
        }
    }

    /// A loopback address with a port that no socket holds now.
    fn listener_port_nobody_holds() -> SocketAddr {
        let spare = listener();
        let address = spare.local_addr().unwrap();
        drop(spare);
        address
    }

    /// The bus binds `127.0.0.1` only. An IPv6 loopback connection with the
    /// same ports is no IPv4 connection, so it never matches.
    #[test]
    fn an_ipv6_loopback_connection_never_matches() {
        let listener = TcpListener::bind((Ipv6Addr::LOCALHOST, 0)).unwrap();
        let client = TcpStream::connect(listener.local_addr().unwrap()).unwrap();
        let (_server, _) = listener.accept().unwrap();
        let local = SocketAddrV4::new(Ipv4Addr::LOCALHOST, client.local_addr().unwrap().port());
        let remote = SocketAddrV4::new(Ipv4Addr::LOCALHOST, client.peer_addr().unwrap().port());
        assert_eq!(owner(&[me()], local, remote).unwrap(), None);
    }

    /// A socket of the IPv6 family that connects to the mapped form of
    /// `127.0.0.1` makes an IPv4 connection (the system says so): it
    /// matches, and the server sees an IPv4 peer.
    #[test]
    fn an_ipv4_connection_from_an_ipv6_socket_matches() {
        let listener = listener();
        let bus = v4(listener.local_addr().unwrap());
        let mapped = SocketAddrV6::new(Ipv4Addr::LOCALHOST.to_ipv6_mapped(), bus.port(), 0, 0);
        let _client = TcpStream::connect(mapped).unwrap();
        let (server, _) = listener.accept().unwrap();
        let client = v4(server.peer_addr().unwrap());
        assert_eq!(owner(&[me()], client, bus).unwrap(), Some(me()));
    }

    /// A socket that two candidates hold (a descriptor that a child
    /// inherited) gives "cannot tell" (section 7.3), not the first match.
    #[test]
    fn a_socket_that_two_candidates_hold_cannot_tell() {
        let listener = listener();
        let (client, _server, local, remote) = own_connection(&listener);
        let child = LoopbackChild::hold(client.try_clone().unwrap()).unwrap();
        for candidates in [[me(), child.identity()], [child.identity(), me()]] {
            let error = owner(&candidates, local, remote).unwrap_err();
            assert_eq!(error.kind(), std::io::ErrorKind::Other, "{error}");
        }
        // Each one alone holds it.
        assert_eq!(owner(&[me()], local, remote).unwrap(), Some(me()));
        assert_eq!(
            owner(&[child.identity()], local, remote).unwrap(),
            Some(child.identity())
        );
        // When the test process closes its copy, the child alone holds it.
        drop(client);
        assert_eq!(
            owner(&[me(), child.identity()], local, remote).unwrap(),
            Some(child.identity())
        );
    }

    #[test]
    fn a_candidate_that_is_twice_in_the_list_counts_one_time() {
        let listener = listener();
        let (_client, _server, local, remote) = own_connection(&listener);
        assert_eq!(owner(&[me(), me()], local, remote).unwrap(), Some(me()));
    }

    /// The socket info of the descriptor `fd` of the test process.
    fn own_socket_info(fd: i32) -> Box<socket_info::SocketFdinfo> {
        let pid = libc::pid_t::try_from(std::process::id()).unwrap();
        match socket_of(pid, fd).unwrap() {
            SocketAnswer::Info(info) => info,
            SocketAnswer::Closed | SocketAnswer::Gone => panic!("no socket info"),
        }
    }

    /// P2-1 of the review: only a TCP socket that the system reports as an
    /// IPv4 connection matches. The test reads the real info of a
    /// connection, changes one field at a time, and expects no match. The
    /// addresses and the ports stay right, so only the rule of that field
    /// can refuse it.
    #[test]
    fn only_a_tcp_socket_of_an_ipv4_connection_matches() {
        let listener = listener();
        let (client, _server, local, remote) = own_connection(&listener);
        let fd = client.as_raw_fd();
        assert!(is_connection(&own_socket_info(fd), local, remote).unwrap());
        type Change = fn(&mut socket_info::SocketFdinfo);
        let changes: [(&str, Change); 8] = [
            ("kind: generic", |info| info.psi.soi_kind = 0),
            ("kind: IP, not TCP", |info| info.psi.soi_kind = 1),
            ("kind: Unix", |info| info.psi.soi_kind = 3),
            ("protocol: UDP", |info| {
                info.psi.soi_protocol = libc::IPPROTO_UDP;
            }),
            ("family: Unix", |info| info.psi.soi_family = libc::AF_UNIX),
            ("vflag: IPv6", |info| {
                info.psi.soi_proto.pri_tcp.tcpsi_ini.insi_vflag = socket_info::INI_IPV6;
            }),
            ("vflag: both", |info| {
                info.psi.soi_proto.pri_tcp.tcpsi_ini.insi_vflag =
                    socket_info::INI_IPV4 | socket_info::INI_IPV6;
            }),
            ("vflag: none", |info| {
                info.psi.soi_proto.pri_tcp.tcpsi_ini.insi_vflag = 0;
            }),
        ];
        for (name, change) in changes {
            let mut info = own_socket_info(fd);
            change(&mut info);
            assert!(!is_connection(&info, local, remote).unwrap(), "{name}");
        }
    }

    /// P2-1 of the review: a connected UDP socket can have the same local
    /// and remote pair as a live TCP connection, and the system puts its IP
    /// part at the same place. It is never a holder: the child that holds
    /// the TCP connection is the one owner, not "cannot tell".
    #[test]
    fn a_udp_socket_with_the_same_pair_is_never_the_owner() {
        let listener = listener();
        // Another process can hold a UDP socket on the port of the TCP
        // client by chance: then a new connection gives a new port. Only
        // `AddrInUse` is tried again, at most 20 times.
        const TRIES: usize = 20;
        let mut found = None;
        for _ in 0..TRIES {
            let (client, server, local, remote) = own_connection(&listener);
            match std::net::UdpSocket::bind(local) {
                Ok(udp) => {
                    found = Some((client, server, local, remote, udp));
                    break;
                }
                Err(error) if error.kind() == std::io::ErrorKind::AddrInUse => {}
                Err(error) => panic!("bind of the UDP socket: {error}"),
            }
        }
        let Some((client, _server, local, remote, udp)) = found else {
            panic!("each of {TRIES} UDP ports of a new TCP connection was in use");
        };
        let child = LoopbackChild::hold(client).unwrap();
        udp.connect(remote).unwrap();
        assert_eq!(v4(udp.local_addr().unwrap()), local);
        assert_eq!(v4(udp.peer_addr().unwrap()), remote);
        assert_eq!(owner(&[me()], local, remote).unwrap(), None);
        assert_eq!(
            owner(&[me(), child.identity()], local, remote).unwrap(),
            Some(child.identity())
        );
    }

    /// P2-3 of the review: a holder with more descriptors than the first
    /// buffer of the list (256 entries). Its socket is at descriptor 400,
    /// behind about 320 others, so only the second read of the list finds
    /// it. The child (`/bin/sh`, then `sleep`) opens its descriptors itself;
    /// they end with it.
    #[test]
    fn a_holder_with_more_than_256_descriptors_is_found() {
        let listener = listener();
        let (client, _server, local, remote) = own_connection(&listener);
        let script = "ulimit -n 1024 && exec 400<&0 0</dev/null && i=10 && \
            while [ $i -lt 330 ]; do eval \"exec $i</dev/null\"; i=$((i+1)); done; \
            exec /bin/sleep 600";
        let child = std::process::Command::new("/bin/sh")
            .arg("-c")
            .arg(script)
            .env_clear()
            .stdin(std::process::Stdio::from(OwnedFd::from(client)))
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::null())
            .spawn()
            .unwrap();
        let child = LoopbackChild::started(child).unwrap();
        let pid = libc::pid_t::try_from(child.identity().pid).unwrap();
        let deadline = Instant::now() + Duration::from_secs(10);
        loop {
            let list = descriptor_list(pid).unwrap().unwrap_or_default();
            if list.len() > 300 && list.iter().any(|entry| entry.proc_fd == 400) {
                break;
            }
            assert!(Instant::now() < deadline, "{} descriptors", list.len());
            std::thread::sleep(Duration::from_millis(10));
        }
        assert_eq!(
            owner(&[me(), child.identity()], local, remote).unwrap(),
            Some(child.identity())
        );
        let list = descriptor_list(pid).unwrap().unwrap();
        assert!(list.len() > 300, "{}", list.len());
    }

    /// A process of another user (`launchd`, pid 1, of the root user): the
    /// system gives this user no facts of it, so it never passes `check`
    /// and is never named. The bus then refuses (no owner). The identity of
    /// the test has the start time 0, so `check` fails for each reason: the
    /// test shows the skip of a candidate that does not pass `check`, not
    /// the refusal of the system to read the descriptors of the process
    /// (that needs an admin right; the fakes of `platform.rs` test the
    /// error of a live candidate whose read fails).
    #[test]
    fn a_process_of_another_user_is_never_named() {
        let listener = listener();
        let (_client, _server, local, remote) = own_connection(&listener);
        if std::process::id() == 1 || facts(1).is_some() {
            return;
        }
        let launchd = ProcessIdentity {
            pid: 1,
            started_at_us: 0,
        };
        assert_eq!(owner(&[launchd], local, remote).unwrap(), None);
        assert_eq!(owner(&[launchd, me()], local, remote).unwrap(), Some(me()));
    }

    /// The time of one lookup, with few and with many candidates. It prints
    /// the median and the worst of 200 lookups (run with `--nocapture`).
    #[test]
    fn the_time_of_one_lookup() {
        let listener = listener();
        let (client, _server, local, remote) = own_connection(&listener);
        let child = LoopbackChild::hold(client).unwrap();
        let sleepers = Sleepers::start(64);
        let few = vec![me(), child.identity()];
        let mut many = sleepers.identities();
        many.push(child.identity());
        for (name, candidates) in [("few", few), ("many", many)] {
            let mut times = Vec::with_capacity(200);
            for _ in 0..200 {
                let start = Instant::now();
                let found = owner(&candidates, local, remote).unwrap();
                times.push(start.elapsed());
                assert_eq!(found, Some(child.identity()));
            }
            times.sort();
            let median = times[times.len() / 2];
            let worst = times[times.len() - 1];
            println!(
                "lookup with {} candidates ({name}): median {median:?}, worst {worst:?}",
                candidates.len()
            );
            // `LOOKUP_LIMIT` of the bus (design section 7.4) is 1 s.
            assert!(worst < Duration::from_secs(1), "{worst:?}");
        }
    }
}
