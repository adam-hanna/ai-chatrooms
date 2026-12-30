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

use std::collections::BTreeMap;
use std::ffi::OsString;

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
    /// precision of a clock tick, and it is no time of the calendar: it counts
    /// from the boot and has an offset for the boot. Only equality and the
    /// order of two processes are used.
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

/// The environment for a program that is not a part of the app (the login
/// shell, git, a CLI): the environment of the app, with no change that the
/// package of the app made ([`package_env_changes`]).
pub fn environment_for_programs() -> BTreeMap<OsString, OsString> {
    environment_with_changes(std::env::vars_os().collect(), own_package_env_changes())
}

/// `vars` with the `changes` of [`package_env_changes`]: `None` removes a
/// variable. [`environment_for_programs`] applies the changes of this process
/// to its environment; the tests apply them to an environment of their own.
pub fn environment_with_changes(
    mut vars: BTreeMap<OsString, OsString>,
    changes: Vec<(OsString, Option<OsString>)>,
) -> BTreeMap<OsString, OsString> {
    for (name, value) in changes {
        match value {
            Some(value) => vars.insert(name, value),
            None => vars.remove(&name),
        };
    }
    vars
}

/// [`package_env_changes`] for this process.
pub fn own_package_env_changes() -> Vec<(OsString, Option<OsString>)> {
    std::env::current_exe().map_or_else(
        |_| Vec::new(),
        |exe| package_env_changes(&std::env::vars_os().collect(), &exe),
    )
}

/// [`package_start_dir`] for this process.
pub fn own_package_start_dir() -> Option<std::path::PathBuf> {
    let exe = std::env::current_exe().ok()?;
    package_start_dir(&std::env::vars_os().collect(), &exe)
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

/// Tells if `child` is a child of `parent`: its parent pid is the pid of
/// `parent`, and it did not start before `parent`. A parent pid alone is not
/// proof of descent: a debugger that attaches to a running process becomes
/// its parent (`ptrace`), and that process is older than the debugger. A
/// real child is never older than its parent. A step back of the clock can
/// thus hide a real child, but a foreign process is never a child (#454).
pub fn is_child_of(child: &ProcessFacts, parent: &ProcessIdentity) -> bool {
    child.ppid == parent.pid
        && child.pid != parent.pid
        && child.started_at_us >= parent.started_at_us
}

/// Each live process below `root` in the process tree, without `root`. Empty
/// when `root` does not pass `check`. The walk follows the parent pid, so it
/// finds a process only while each process between it and `root` is alive.
/// Each step follows [`is_child_of`].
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
    let mut parents = vec![*root];
    let mut index = 0;
    while let Some(parent) = parents.get(index).copied() {
        for process in all {
            if is_child_of(process, &parent)
                && !parents.iter().any(|known| known.pid == process.pid)
            {
                parents.push(process.identity());
            }
        }
        index += 1;
    }
    parents.remove(0);
    parents
}

/// What the read of the sockets of one process gave (#431). Each system file
/// gives `loopback_socket_held`, which returns it. Only the macOS form makes
/// the values in v0.2.0; the other forms return `ErrorKind::Unsupported`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[cfg_attr(
    not(target_os = "macos"),
    allow(dead_code, reason = "only the macOS form reads sockets in v0.2.0")
)]
enum SocketRead {
    /// The process holds the client end of the connection.
    Held,
    /// The process holds no such socket.
    NotHeld,
    /// No process has the pid any more: the read has no answer.
    Gone,
}

/// New (#431; `docs/design-agent-identity.md`, sections 7.3, 7.6 and 9.2):
/// the one process of `candidates` that holds a TCP socket with the local
/// address `client` and the remote address `server`, both IPv4 loopback, or
/// `None`. Each candidate is checked with `check` before and after the read
/// of its sockets. An error means "cannot tell": the bus refuses.
///
/// - A socket counts only when its local address and port are `client` and
///   its remote address and port are `server`. The system must report the
///   socket as an IPv4 connection: an IPv6 connection never matches. A
///   socket of the IPv6 family that the system connected to the IPv4
///   address (a mapped address) is an IPv4 connection for the system, and
///   matches.
/// - A candidate that does not pass `check` before or after its read (it
///   ended, or another process has its pid) is skipped: its rows do not
///   count. One ended candidate does not change the answer for the others
///   (spike S1, `docs/drivers.md`, "For issue #561"). A pid that no process
///   can have (0, or a value out of the range of the system) never passes
///   `check`, so it is skipped too.
/// - A candidate that passes `check` and whose sockets the system does not
///   let the app read gives an error. On macOS the system gives no facts of
///   a process of another user, so such a process never passes `check` and
///   is never named.
/// - More than one candidate that holds the socket (a descriptor that a
///   child inherited, or that a process passed) gives an error ("cannot
///   tell"). A candidate that is twice in the list counts one time.
/// - On a system where [`PEER_CHECK_ON`] is false, the answer is
///   `ErrorKind::Unsupported`; the bus does not call it there.
///
/// It starts no program. It reads only the candidates, so its time grows
/// with the number of candidates and of their descriptors. The texts of its
/// errors hold no address, port or pid.
///
/// # Errors
///
/// `ErrorKind::Unsupported` where the check is off, `ErrorKind::InvalidInput`
/// for an address that is not loopback, and each error of the system for a
/// read of a live candidate. `ErrorKind::Other` when more than one candidate
/// holds the socket.
pub fn loopback_connection_owner(
    candidates: &[ProcessIdentity],
    client: std::net::SocketAddrV4,
    server: std::net::SocketAddrV4,
) -> std::io::Result<Option<ProcessIdentity>> {
    if !PEER_CHECK_ON {
        return Err(std::io::Error::new(
            std::io::ErrorKind::Unsupported,
            "this system has no peer check of the bus",
        ));
    }
    owner_by(candidates, client, server, check, loopback_socket_held)
}

/// The body of [`loopback_connection_owner`], with the identity check and
/// the read of the sockets of one process as parameters, so that a test can
/// give fakes for each branch on each system.
fn owner_by(
    candidates: &[ProcessIdentity],
    client: std::net::SocketAddrV4,
    server: std::net::SocketAddrV4,
    mut check: impl FnMut(&ProcessIdentity) -> IdentityCheck,
    mut read_sockets: impl FnMut(
        u32,
        std::net::SocketAddrV4,
        std::net::SocketAddrV4,
    ) -> std::io::Result<SocketRead>,
) -> std::io::Result<Option<ProcessIdentity>> {
    if !client.ip().is_loopback() || !server.ip().is_loopback() {
        return Err(std::io::Error::new(
            std::io::ErrorKind::InvalidInput,
            "the connection is not on IPv4 loopback",
        ));
    }
    let mut read: Vec<ProcessIdentity> = Vec::with_capacity(candidates.len());
    let mut owner: Option<ProcessIdentity> = None;
    for candidate in candidates {
        if read.contains(candidate) {
            continue;
        }
        read.push(*candidate);
        if check(candidate) != IdentityCheck::Same {
            continue;
        }
        let held = match read_sockets(candidate.pid, client, server) {
            Ok(SocketRead::Held) => true,
            Ok(SocketRead::NotHeld) => false,
            Ok(SocketRead::Gone) => continue,
            // The candidate ended during the read: the error says nothing
            // about the socket.
            Err(_) if check(candidate) != IdentityCheck::Same => continue,
            Err(error) => return Err(error),
        };
        // After the read: the rows belong to the candidate only when it
        // still has its pid (section 7.6).
        if check(candidate) != IdentityCheck::Same {
            continue;
        }
        if held {
            if owner.is_some() {
                return Err(std::io::Error::other(
                    "more than one candidate process holds the connection",
                ));
            }
            owner = Some(*candidate);
        }
    }
    Ok(owner)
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

/// The folder of the hooks folders of the git runs in the data directory
/// of the app (issue #451). Only Windows uses it ([`NoHooksDir`]).
pub const HOOKS_DIRS: &str = "git-hooks";

/// The start of the name of the hooks folder of one git run in
/// [`HOOKS_DIRS`]. A random part of 32 hexadecimal digits follows.
pub const HOOKS_DIR_PREFIX: &str = "run-";

/// Tells if `name` is the name of a hooks folder of a git run: the prefix
/// [`HOOKS_DIR_PREFIX`] and 32 lower-case hexadecimal digits. The sweep at
/// startup removes only such folders.
pub fn is_hooks_dir_name(name: &str) -> bool {
    name.strip_prefix(HOOKS_DIR_PREFIX).is_some_and(|rest| {
        rest.len() == 32
            && rest
                .bytes()
                .all(|byte| byte.is_ascii_digit() || (b'a'..=b'f').contains(&byte))
    })
}

/// The device names of Windows: a path component with one of these names,
/// with or without an extension, opens a device and not a file.
const WINDOWS_DEVICE_NAMES: &[&str] = &[
    "CON", "PRN", "AUX", "NUL", "CONIN$", "CONOUT$", "CLOCK$", "COM0", "COM1", "COM2", "COM3",
    "COM4", "COM5", "COM6", "COM7", "COM8", "COM9", "COM¹", "COM²", "COM³", "LPT0", "LPT1", "LPT2",
    "LPT3", "LPT4", "LPT5", "LPT6", "LPT7", "LPT8", "LPT9", "LPT¹", "LPT²", "LPT³",
];

/// Tells, by the text only, if a Windows path is a network path or a device
/// path, or has a part that Windows changes before it opens the path:
///
/// - a network path (`\\host\share`, `//host/share`), a verbatim or device
///   path (`\\?\`, `\\.\`, `//?/`, `//./`) and an object path (`\??\`);
/// - a component with a device name (`CON`, `NUL`, `COM1`, `LPT1.txt`, ...);
/// - a component that ends with a dot or a space (Windows removes them, so
///   two texts name the same folder), or with a `:` after the drive (a data
///   stream).
///
/// The folder browser (`commands/folders.rs`) refuses such a path before any
/// call of the file system, also under a root. The function is the same on
/// each system, so that its tests run on each one; only the Windows file
/// uses it.
pub fn windows_path_is_remote_or_device(text: &str) -> bool {
    let unified = text.replace('/', "\\");
    if unified.starts_with("\\\\") || unified.starts_with("\\??\\") {
        return true;
    }
    let mut parts = unified.split('\\');
    let first = parts.next().unwrap_or_default();
    // The drive (`C:`) is the only component with a `:`.
    let first_is_drive = first.len() == 2
        && first.as_bytes()[0].is_ascii_alphabetic()
        && first.as_bytes()[1] == b':';
    let rest: Vec<&str> = if first_is_drive {
        parts.collect()
    } else {
        std::iter::once(first).chain(parts).collect()
    };
    rest.iter().any(|part| {
        if part.is_empty() {
            return false;
        }
        if part.ends_with('.') && *part != "." && *part != ".." {
            return true;
        }
        if part.ends_with(' ') || part.contains(':') {
            return true;
        }
        let stem = part.split('.').next().unwrap_or_default().trim_end();
        WINDOWS_DEVICE_NAMES
            .iter()
            .any(|name| stem.eq_ignore_ascii_case(name))
    })
}

/// Tells if the attributes of a Windows entry hide it in Explorer: the
/// attribute "hidden" (`FILE_ATTRIBUTE_HIDDEN`). The attribute "system"
/// alone does not hide a folder there (for example a folder that a program
/// marked to give it an icon), so it does not hide it in the folder
/// browser. The function is the same on each system, so that its tests run
/// on each one; only the Windows file uses it.
pub fn windows_attributes_are_hidden(attributes: u32) -> bool {
    /// `FILE_ATTRIBUTE_HIDDEN`.
    const HIDDEN: u32 = 0x2;
    attributes & HIDDEN != 0
}

/// Tells, by the text only, if the target of a Windows link (as
/// `std::fs::read_link` gives it) is a network path or a device path. The
/// system gives a local target with the prefix `\??\` or `\\?\` before the
/// drive: that form counts as local. Each other form is checked by
/// [`windows_path_is_remote_or_device`].
pub fn windows_link_target_is_remote_or_device(text: &str) -> bool {
    for prefix in ["\\??\\", "\\\\?\\"] {
        if let Some(rest) = text.strip_prefix(prefix) {
            let bytes = rest.as_bytes();
            if bytes.len() >= 2 && bytes[0].is_ascii_alphabetic() && bytes[1] == b':' {
                return windows_path_is_remote_or_device(rest);
            }
            return true;
        }
    }
    windows_path_is_remote_or_device(text)
}

/// The value of `core.hooksPath` for one git run of the app, at which git
/// finds no hook (issue #451). Make it with `no_hooks_dir` directly before
/// the run, and drop it after the end of the run.
///
/// - Unix: `/dev/null`, a device that cannot hold a file.
/// - Windows: a new, empty, private folder in the private folder
///   [`HOOKS_DIRS`] of the app, with a random name. The value holds the
///   folder open with no delete sharing for the whole run, so nobody can
///   delete, rename or replace it while git runs. The drop closes the
///   handle and removes the folder. Windows has no path that can hold no
///   file and that git reads as a folder of hooks: a path such as
///   `/dev/null` is a folder below the install folder of Git for Windows,
///   which a program of the user can change in an install for one user.
#[derive(Debug)]
pub struct NoHooksDir {
    path: std::path::PathBuf,
    /// The app made the folder, and the drop removes it.
    owned: bool,
    /// The open handle of the folder (Windows), with no delete sharing.
    hold: Option<std::fs::File>,
}

impl NoHooksDir {
    /// The path for `core.hooksPath`.
    pub fn path(&self) -> &std::path::Path {
        &self.path
    }
}

impl Drop for NoHooksDir {
    fn drop(&mut self) {
        // The handle first: with it open, the folder cannot be removed.
        drop(self.hold.take());
        if !self.owned {
            return;
        }
        if std::fs::remove_dir(&self.path).is_ok() {
            return;
        }
        // Only a program with all the rights of the user can write in the
        // folder (its list gives access to the user, the system and the
        // administrators only). git could then find a hook in it.
        if std::fs::read_dir(&self.path).is_ok_and(|mut entries| entries.next().is_some()) {
            tracing::warn!("a file was in the empty hooks folder of a git run of the app");
        }
        if let Err(error) = std::fs::remove_dir_all(&self.path) {
            tracing::debug!(%error, "cannot remove the hooks folder of a git run");
        }
    }
}

/// The lower-case forms of `text` that a program can make when it compares
/// paths as text and ignores the letter case (issue #450). One form for
/// each method, so the count never grows with the text:
///
/// 1. the ASCII lower-case form (`str::to_ascii_lowercase`; codex-cli
///    0.180.0 uses it);
/// 2. the full lower-case form of Unicode (`str::to_lowercase`, with the
///    final `ς`);
/// 3. the simple lower-case form of each character (`UnicodeData.txt`:
///    `İ` gives `i`), as in the case functions of many languages;
/// 4. the full case folding of Unicode ([`full_fold`]: `ß` gives `ss`);
/// 5. the simple case folding of Unicode ([`simple_fold`]: `ß` stays `ß`,
///    `ς` gives `σ`);
/// 6. the lower-case form of the upper-case form (`ı` gives `i`).
///
/// Each form comes once, in this order. For a text in which
/// [`uncertain_case_letter`] finds no character, each of these methods,
/// also on a newer table of Unicode, gives one of these forms.
pub fn lower_case_forms(text: &str) -> Vec<String> {
    let forms = [
        text.to_ascii_lowercase(),
        text.to_lowercase(),
        text.chars().map(simple_lower).collect(),
        text.chars().map(full_fold).collect(),
        text.chars().map(simple_fold).collect(),
        text.to_uppercase().to_lowercase(),
    ];
    let mut unique: Vec<String> = Vec::new();
    for form in forms {
        if !unique.contains(&form) {
            unique.push(form);
        }
    }
    unique
}

/// The first character of `text` for which [`lower_case_forms`] can miss
/// the form that another program makes (issue #450). `None` when each
/// character is certain:
///
/// - an ASCII character;
/// - a lower-case letter: each method of [`lower_case_forms`] gives one of
///   its forms, also with a table that does not know the letter (the
///   letter then stays as it is, which is its lower-case form);
/// - an upper-case or title-case letter in a block whose lower-case forms
///   are in Unicode 7.0 (Rust 1.0) and later: Latin, Greek, Cyrillic,
///   Armenian, Georgian Asomtavruli, the letter-like symbols, the number
///   forms, the circled letters and the full-width letters
///   ([`OLD_CASE_BLOCKS`]). An upper-case letter of a newer block can have
///   no lower-case form in the tables of an older program;
/// - a character with no case that the tables of the app know: a letter
///   with no case (CJK), a digit, a space, a control character, or a
///   character of a block of marks, signs or private use
///   ([`NO_CASE_BLOCKS`]). Unicode puts no letter with a case in such a
///   block.
///
/// Not certain: an upper-case letter of a newer block (Georgian Mtavruli,
/// Unicode 11), and a code point that the tables of the app do not know (a
/// later Codex, with newer tables, can give it a case).
pub fn uncertain_case_letter(text: &str) -> Option<char> {
    text.chars().find(|letter| !has_certain_case(*letter))
}

/// The blocks whose upper-case letters have their lower-case forms in
/// Unicode 7.0 and later (see [`uncertain_case_letter`]).
const OLD_CASE_BLOCKS: &[(u32, u32)] = &[
    (0x00C0, 0x058F),
    (0x10A0, 0x10CF),
    (0x1E00, 0x1FFF),
    (0x2100, 0x218F),
    (0x24B6, 0x24CF),
    (0xFF21, 0xFF3A),
];

/// The blocks of marks, signs, punctuation, variation selectors and private
/// use (see [`uncertain_case_letter`]).
const NO_CASE_BLOCKS: &[(u32, u32)] = &[
    (0x00A0, 0x00BF),
    (0x00D7, 0x00D7),
    (0x00F7, 0x00F7),
    (0x02B0, 0x036F),
    (0x1AB0, 0x1AFF),
    (0x1DC0, 0x1DFF),
    (0x2000, 0x20FF),
    (0x2190, 0x24B5),
    (0x2500, 0x2BFF),
    (0x3000, 0x303F),
    (0xE000, 0xF8FF),
    (0xFE00, 0xFE0F),
    (0xFE10, 0xFE1F),
    (0xFE20, 0xFE6F),
    (0xFF01, 0xFF20),
    (0xFF3B, 0xFF40),
    (0xFF5B, 0xFF65),
    (0xFFE0, 0xFFEF),
    (0x1F000, 0x1FAFF),
    (0xE0100, 0xE01EF),
    (0xF0000, 0x10FFFF),
];

/// Tells if `letter` is in one of `blocks`.
fn in_blocks(letter: char, blocks: &[(u32, u32)]) -> bool {
    let code = u32::from(letter);
    blocks
        .iter()
        .any(|(first, last)| (*first..=*last).contains(&code))
}

/// Tells if `letter` is a Cherokee letter. The case folding of Unicode
/// gives the upper-case form of Cherokee, not the lower-case form.
fn is_cherokee(letter: char) -> bool {
    matches!(u32::from(letter), 0x13A0..=0x13FF | 0xAB70..=0xABBF)
}

/// The simple lower-case form of `letter` (`UnicodeData.txt`). It is the
/// full form of the standard library for each character but `İ` (U+0130),
/// whose full form has two characters.
fn simple_lower(letter: char) -> char {
    if letter == '\u{130}' {
        return 'i';
    }
    single(letter.to_lowercase()).unwrap_or(letter)
}

/// The full case folding of `letter` (`CaseFolding.txt`, status C and F).
/// With the standard library: the lower-case form of the upper-case form of
/// the lower-case form, for each code point but the dotless `ı` (no
/// folding) and Cherokee (the upper-case form).
fn full_fold(letter: char) -> String {
    if letter == 'ı' {
        return letter.to_string();
    }
    if is_cherokee(letter) {
        return letter.to_uppercase().collect();
    }
    letter
        .to_lowercase()
        .collect::<String>()
        .to_uppercase()
        .to_lowercase()
}

/// The simple case folding of `letter` (`CaseFolding.txt`, status C and S):
/// the full folding when it is one character. Else the simple lower-case
/// form when it is another character (`ẞ` gives `ß`, a Greek capital with
/// prosgegrammeni gives the small letter with ypogegrammeni), else the
/// letter itself (`ß`, `İ`, the ligatures). Four entries of status S map
/// a lower-case letter to another letter: they are a table here. A check of
/// each code point against `CaseFolding.txt` of Unicode 18 (the tables of
/// the toolchain) found no other difference.
fn simple_fold(letter: char) -> char {
    match letter {
        '\u{1FD3}' => return '\u{390}',
        '\u{1FE3}' => return '\u{3B0}',
        '\u{FB05}' => return '\u{FB06}',
        '\u{1DF95}' => return 'ß',
        _ => {}
    }
    let full = full_fold(letter);
    if let Some(one) = single(full.chars()) {
        return one;
    }
    match single(letter.to_lowercase()) {
        Some(lower) if lower != letter => lower,
        _ => letter,
    }
}

/// The one character of `chars`, or `None` for none or more than one.
fn single(mut chars: impl Iterator<Item = char>) -> Option<char> {
    let first = chars.next()?;
    chars.next().is_none().then_some(first)
}

/// See [`uncertain_case_letter`].
fn has_certain_case(letter: char) -> bool {
    if letter.is_ascii() {
        return true;
    }
    let cased = !letter.to_lowercase().eq(std::iter::once(letter))
        || !letter.to_uppercase().eq(std::iter::once(letter));
    if !cased {
        return letter.is_alphabetic()
            || letter.is_numeric()
            || letter.is_whitespace()
            || letter.is_control()
            || in_blocks(letter, NO_CASE_BLOCKS);
    }
    simple_lower(letter) == letter || in_blocks(letter, OLD_CASE_BLOCKS)
}

/// macOS: `Some(has_visible_windows)` for a click on the icon in the Dock
/// (`RunEvent::Reopen`, which Tauri has only on macOS), else `None`
/// (`docs/design-phone.md`, section 13.1; phone issue 2.3). The other
/// systems have no such event.
pub fn dock_reopen(event: &tauri::RunEvent) -> Option<bool> {
    #[cfg(target_os = "macos")]
    if let tauri::RunEvent::Reopen {
        has_visible_windows,
        ..
    } = event
    {
        return Some(*has_visible_windows);
    }
    let _ = event;
    None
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

#[cfg(test)]
mod tests {
    use super::*;

    /// The fake sockets of [`owner_by`]: the addresses of one connection.
    fn pair() -> (std::net::SocketAddrV4, std::net::SocketAddrV4) {
        (
            std::net::SocketAddrV4::new(std::net::Ipv4Addr::LOCALHOST, 50_000),
            std::net::SocketAddrV4::new(std::net::Ipv4Addr::LOCALHOST, 50_001),
        )
    }

    fn candidate(pid: u32) -> ProcessIdentity {
        ProcessIdentity {
            pid,
            started_at_us: i64::from(pid) * 10,
        }
    }

    /// A fake identity check: for each pid, the answers of its checks in
    /// their order (the last answer repeats). It records each call.
    struct FakeChecks {
        answers: std::collections::HashMap<u32, Vec<IdentityCheck>>,
        calls: std::cell::RefCell<Vec<u32>>,
    }

    impl FakeChecks {
        fn new(answers: &[(u32, &[IdentityCheck])]) -> Self {
            Self {
                answers: answers
                    .iter()
                    .map(|(pid, list)| (*pid, list.to_vec()))
                    .collect(),
                calls: std::cell::RefCell::new(Vec::new()),
            }
        }

        fn check(&self, identity: &ProcessIdentity) -> IdentityCheck {
            let mut calls = self.calls.borrow_mut();
            let index = calls.iter().filter(|pid| **pid == identity.pid).count();
            calls.push(identity.pid);
            let list = &self.answers[&identity.pid];
            list[index.min(list.len() - 1)]
        }

        fn count(&self, pid: u32) -> usize {
            self.calls
                .borrow()
                .iter()
                .filter(|call| **call == pid)
                .count()
        }
    }

    fn denied() -> std::io::Error {
        std::io::Error::from(std::io::ErrorKind::PermissionDenied)
    }

    /// #561, P2-2 of the review: a live candidate whose read fails gives an
    /// error ("cannot tell"), never a skip, also when another candidate
    /// holds the socket.
    #[test]
    fn a_read_error_of_a_live_candidate_is_an_error() {
        use IdentityCheck::Same;
        let (client, server) = pair();
        let checks = FakeChecks::new(&[(1, &[Same]), (2, &[Same])]);
        let answer = owner_by(
            &[candidate(1), candidate(2)],
            client,
            server,
            |identity| checks.check(identity),
            |pid, _, _| {
                if pid == 1 {
                    Err(denied())
                } else {
                    Ok(SocketRead::Held)
                }
            },
        );
        assert_eq!(
            answer.unwrap_err().kind(),
            std::io::ErrorKind::PermissionDenied
        );
    }

    /// A read error of a candidate that ended during the read says nothing
    /// about the socket: the candidate is skipped, and the others decide.
    #[test]
    fn a_read_error_of_a_candidate_that_ended_is_a_skip() {
        use IdentityCheck::{Gone, Same};
        let (client, server) = pair();
        let checks = FakeChecks::new(&[(1, &[Same, Gone]), (2, &[Same])]);
        let answer = owner_by(
            &[candidate(1), candidate(2)],
            client,
            server,
            |identity| checks.check(identity),
            |pid, _, _| {
                if pid == 1 {
                    Err(denied())
                } else {
                    Ok(SocketRead::Held)
                }
            },
        );
        assert_eq!(answer.unwrap(), Some(candidate(2)));
    }

    /// The check after the read: a candidate that held the socket but has
    /// another process on its pid after the read is not named (section 7.6).
    #[test]
    fn a_candidate_that_fails_the_check_after_the_read_is_not_named() {
        use IdentityCheck::{Gone, Reused, Same};
        let (client, server) = pair();
        for after in [Reused, Gone] {
            let checks = FakeChecks::new(&[(1, &[Same, after])]);
            let answer = owner_by(
                &[candidate(1)],
                client,
                server,
                |identity| checks.check(identity),
                |_, _, _| Ok(SocketRead::Held),
            );
            assert_eq!(answer.unwrap(), None, "{after:?}");
            assert_eq!(checks.count(1), 2);
        }
        // With a second holder that fails the check after the read, the
        // first holder is named alone.
        let checks = FakeChecks::new(&[(1, &[Same]), (2, &[Same, Reused])]);
        let answer = owner_by(
            &[candidate(1), candidate(2)],
            client,
            server,
            |identity| checks.check(identity),
            |_, _, _| Ok(SocketRead::Held),
        );
        assert_eq!(answer.unwrap(), Some(candidate(1)));
    }

    /// The check before the read: a candidate that fails it is never read
    /// and never named.
    #[test]
    fn a_candidate_that_fails_the_check_before_the_read_is_not_read() {
        use IdentityCheck::{Gone, Reused, Same};
        let (client, server) = pair();
        for before in [Reused, Gone] {
            // A later check would pass: only the check before stops it.
            let checks = FakeChecks::new(&[(1, &[before, Same])]);
            let reads = std::cell::Cell::new(0);
            let answer = owner_by(
                &[candidate(1)],
                client,
                server,
                |identity| checks.check(identity),
                |_, _, _| {
                    reads.set(reads.get() + 1);
                    Ok(SocketRead::Held)
                },
            );
            assert_eq!(answer.unwrap(), None, "{before:?}");
            assert_eq!(reads.get(), 0, "{before:?}");
        }
    }

    /// A read that finds the pid gone is a skip, and the others decide.
    #[test]
    fn a_read_that_finds_the_process_gone_is_a_skip() {
        use IdentityCheck::Same;
        let (client, server) = pair();
        let checks = FakeChecks::new(&[(1, &[Same]), (2, &[Same])]);
        let read = |pid: u32, _, _| {
            Ok(if pid == 1 {
                SocketRead::Gone
            } else {
                SocketRead::Held
            })
        };
        let answer = owner_by(
            &[candidate(1), candidate(2)],
            client,
            server,
            |identity| checks.check(identity),
            read,
        );
        assert_eq!(answer.unwrap(), Some(candidate(2)));
        let answer = owner_by(&[candidate(1)], client, server, |_| Same, read);
        assert_eq!(answer.unwrap(), None);
    }

    /// Two holders give "cannot tell" in each order; a duplicate counts one
    /// time; an address that is not loopback is an error before any read.
    #[test]
    fn two_holders_duplicates_and_input_of_the_shared_body() {
        use IdentityCheck::Same;
        let (client, server) = pair();
        for list in [[candidate(1), candidate(2)], [candidate(2), candidate(1)]] {
            let answer = owner_by(
                &list,
                client,
                server,
                |_| Same,
                |_, _, _| Ok(SocketRead::Held),
            );
            assert_eq!(answer.unwrap_err().kind(), std::io::ErrorKind::Other);
        }
        let answer = owner_by(
            &[candidate(1), candidate(1)],
            client,
            server,
            |_| Same,
            |_, _, _| Ok(SocketRead::Held),
        );
        assert_eq!(answer.unwrap(), Some(candidate(1)));
        let only_two = |pid: u32, _, _| {
            Ok(if pid == 2 {
                SocketRead::Held
            } else {
                SocketRead::NotHeld
            })
        };
        let answer = owner_by(
            &[candidate(1), candidate(2)],
            client,
            server,
            |_| Same,
            only_two,
        );
        assert_eq!(answer.unwrap(), Some(candidate(2)));
        let other = std::net::SocketAddrV4::new(std::net::Ipv4Addr::new(192, 0, 2, 1), 1);
        for (client, server) in [(other, server), (client, other)] {
            let answer = owner_by(
                &[candidate(1)],
                client,
                server,
                |_| Same,
                |_, _, _| Err(denied()),
            );
            assert_eq!(answer.unwrap_err().kind(), std::io::ErrorKind::InvalidInput);
        }
    }

    /// #431, owner decision O9: the peer check is on only on macOS in
    /// v0.2.0. On the other systems the lookup answers `Unsupported`, also
    /// with no candidate. The tests of the macOS form are in
    /// `platform/unix.rs` (`loopback_owner`).
    #[test]
    fn the_lookup_is_unsupported_where_the_peer_check_is_off() {
        assert_eq!(PEER_CHECK_ON, cfg!(target_os = "macos"));
        let me = facts(std::process::id()).unwrap().identity();
        let client = std::net::SocketAddrV4::new(std::net::Ipv4Addr::LOCALHOST, 50_000);
        let server = std::net::SocketAddrV4::new(std::net::Ipv4Addr::LOCALHOST, 50_001);
        for candidates in [&[][..], &[me][..]] {
            let answer = loopback_connection_owner(candidates, client, server);
            if PEER_CHECK_ON {
                assert_eq!(answer.unwrap(), None);
            } else {
                assert_eq!(answer.unwrap_err().kind(), std::io::ErrorKind::Unsupported);
            }
        }
    }

    /// Issue #451: the hooks path of a git run can hold no hook. On Unix it
    /// is the null device. On Windows it is a new, empty, private folder for
    /// each run in the private folder of the app. Nobody can delete or
    /// rename it while the value lives, and the drop removes it, also with a
    /// file in it.
    #[test]
    fn the_hooks_path_of_a_git_run_holds_no_hook_and_goes_away() {
        let temp = tempfile::tempdir().unwrap();
        let parent = temp.path().join("git-hooks");
        let first = no_hooks_dir(&parent).unwrap();
        if !first.owned {
            assert_eq!(first.path(), std::path::Path::new(NULL_DEVICE));
            assert!(!first.path().is_dir());
            assert!(!parent.exists(), "Unix makes no folder");
            return;
        }
        assert!(super::is_own_private_dir(&parent), "{}", parent.display());
        let path = first.path().to_path_buf();
        assert!(path.is_dir(), "{}", path.display());
        assert!(super::is_own_private_dir(&path), "{}", path.display());
        assert_eq!(std::fs::read_dir(&path).unwrap().count(), 0);
        assert_eq!(path.parent(), Some(parent.as_path()));
        let name = path.file_name().unwrap().to_str().unwrap();
        assert!(is_hooks_dir_name(name), "{name}");
        // The open handle has no delete sharing: no delete, no rename.
        assert!(std::fs::remove_dir(&path).is_err());
        assert!(std::fs::rename(&path, parent.join("moved")).is_err());
        // The sweep removes no folder of a run that lives.
        sweep_hooks_dirs(&parent);
        assert!(path.is_dir());
        let second = no_hooks_dir(&parent).unwrap();
        assert_ne!(second.path(), path.as_path());
        drop(first);
        assert!(!path.exists(), "{}", path.display());
        let other = second.path().to_path_buf();
        std::fs::write(other.join("post-checkout"), "#!/bin/sh\n").unwrap();
        drop(second);
        assert!(!other.exists(), "{}", other.display());
    }

    /// Issue #451: the sweep at startup removes each empty folder of an
    /// earlier run, and nothing else: no folder with another name, no file,
    /// no folder with content.
    #[test]
    fn the_sweep_removes_only_the_empty_folders_of_earlier_runs() {
        let temp = tempfile::tempdir().unwrap();
        let parent = temp.path().join("git-hooks");
        let Ok(made) = no_hooks_dir(&parent) else {
            panic!("no hooks folder");
        };
        if !made.owned {
            sweep_hooks_dirs(&parent);
            return;
        }
        drop(made);
        let old = parent.join(format!("{HOOKS_DIR_PREFIX}{}", "0".repeat(32)));
        let full = parent.join(format!("{HOOKS_DIR_PREFIX}{}", "1".repeat(32)));
        let other = parent.join("other");
        std::fs::create_dir(&old).unwrap();
        std::fs::create_dir(&full).unwrap();
        std::fs::write(full.join("post-checkout"), "x").unwrap();
        std::fs::create_dir(&other).unwrap();
        sweep_hooks_dirs(&parent);
        assert!(!old.exists());
        assert!(full.join("post-checkout").is_file());
        assert!(other.is_dir());
    }

    #[test]
    fn the_name_of_a_hooks_folder_has_the_prefix_and_32_hex_digits() {
        assert!(is_hooks_dir_name(&format!("run-{}", "0a".repeat(16))));
        for name in [
            "run-".to_owned(),
            format!("run-{}", "0".repeat(31)),
            format!("run-{}", "A".repeat(32)),
            format!("run-{}x", "0".repeat(32)),
            format!("other-{}", "0".repeat(32)),
        ] {
            assert!(!is_hooks_dir_name(&name), "{name}");
        }
    }

    /// The forms of a fold of the letter case (issue #450): an ASCII path
    /// has one form, a path with other letters has one form for each
    /// method that gives another text.
    #[test]
    fn each_lower_case_form_of_a_path_comes_once() {
        assert_eq!(lower_case_forms(r"C:\Users\Me\Repo"), [r"c:\users\me\repo"]);
        assert_eq!(
            lower_case_forms(r"C:\Users\Ärger\Ölmühle"),
            [r"c:\users\Ärger\Ölmühle", r"c:\users\ärger\ölmühle"]
        );
        // The final sigma: the full lower-case form differs from the form of
        // each character alone.
        assert_eq!(
            lower_case_forms(r"C:\ΟΔΟΣ"),
            [r"c:\ΟΔΟΣ", r"c:\οδος", r"c:\οδοσ"]
        );
        assert_eq!(
            lower_case_forms(r"C:\Users\Weiß"),
            [r"c:\users\weiß", r"c:\users\weiss"]
        );
        assert_eq!(
            lower_case_forms(r"C:\İ\ı"),
            [r"c:\İ\ı", "c:\\i\u{307}\\ı", r"c:\i\ı", "c:\\i\u{307}\\i"]
        );
        // At most six forms, also for a long text.
        let long = "ΣßİıſµK\u{212A}ǅᏸ".repeat(50);
        assert!(lower_case_forms(&long).len() <= 6);
    }

    /// The forms of single characters, against the values of
    /// `UnicodeData.txt` and `CaseFolding.txt`.
    #[test]
    fn each_method_gives_the_form_of_the_unicode_tables() {
        for (letter, lower, full, simple) in [
            ('ß', 'ß', "ss", 'ß'),
            ('ẞ', 'ß', "ss", 'ß'),
            ('İ', 'i', "i\u{307}", 'İ'),
            ('ı', 'ı', "ı", 'ı'),
            ('ς', 'ς', "σ", 'σ'),
            ('Σ', 'σ', "σ", 'σ'),
            ('ſ', 'ſ', "s", 's'),
            ('µ', 'µ', "μ", 'μ'),
            ('\u{212A}', 'k', "k", 'k'),
            ('ǅ', 'ǆ', "ǆ", 'ǆ'),
            ('ﬁ', 'ﬁ', "fi", 'ﬁ'),
            ('ᾈ', 'ᾀ', "ἀι", 'ᾀ'),
            ('ﬅ', 'ﬅ', "st", 'ﬆ'),
            ('\u{1FD3}', '\u{1FD3}', "\u{3B9}\u{308}\u{301}", '\u{390}'),
            ('Ꭰ', 'ꭰ', "Ꭰ", 'Ꭰ'),
            ('ꭰ', 'ꭰ', "Ꭰ", 'Ꭰ'),
            ('ᏸ', 'ᏸ', "Ᏸ", 'Ᏸ'),
            ('Ä', 'ä', "ä", 'ä'),
            ('张', '张', "张", '张'),
        ] {
            assert_eq!(simple_lower(letter), lower, "{letter}");
            assert_eq!(full_fold(letter), full, "{letter}");
            assert_eq!(simple_fold(letter), simple, "{letter}");
        }
    }

    /// The characters whose fold is certain, and examples of characters
    /// whose fold is not.
    #[test]
    fn a_letter_whose_fold_depends_on_the_method_is_found() {
        for certain in [
            r"C:\Users\Me\Repo",
            r"C:\Users\Jürgen\Ärger\Ölmühle",
            r"C:\Пользователи\Иван",
            r"C:\ΟΔΟΣ\οδος",
            r"C:\Users\张三\项目",
            r"C:\Հայ\Ա",
            r"C:\Users\Weiß\Yıldız\İstanbul",
            "C:\\x\u{17F}\u{B5}\u{212A}\u{1C5}\u{AB70}\u{10D0}",
            "C:\\caf\u{65}\u{301} \u{2014} \u{20AC} \u{1F600}\u{FE0F}\u{200D}",
        ] {
            assert_eq!(uncertain_case_letter(certain), None, "{certain}");
        }
        for (text, letter) in [
            // An upper-case letter of a newer block (Georgian Mtavruli,
            // Unicode 11; Cherokee capitals got their lower-case forms in
            // Unicode 8).
            ("C:\\\u{1C90}", '\u{1C90}'),
            ("C:\\\u{13A0}", '\u{13A0}'),
            // Code points that the tables of the app do not know.
            ("C:\\\u{378}", '\u{378}'),
            ("C:\\\u{50000}", '\u{50000}'),
        ] {
            assert_eq!(uncertain_case_letter(text), Some(letter), "{text}");
        }
    }

    fn process(pid: u32, ppid: u32, started_at_us: i64) -> ProcessFacts {
        ProcessFacts {
            pid,
            ppid,
            pgid: pid,
            started_at_us,
        }
    }

    /// #454: a process whose parent pid points into the tree, but that is
    /// older than that parent (a debugger attached to it), is not a
    /// descendant, and neither are its children.
    #[test]
    fn a_process_older_than_its_parent_is_not_a_descendant() {
        let root = process(100, 1, 1_000);
        let child = process(101, 100, 1_000);
        let grandchild = process(102, 101, 2_000);
        let attached = process(50, 101, 500);
        let below_attached = process(103, 50, 3_000);
        let all = [root, child, grandchild, attached, below_attached];
        assert_eq!(
            descendants_in(&all, &root.identity()),
            vec![child.identity(), grandchild.identity()]
        );
        assert!(is_child_of(&child, &root.identity()));
        assert!(!is_child_of(&attached, &child.identity()));
        assert!(!is_child_of(&root, &root.identity()));
    }
}
