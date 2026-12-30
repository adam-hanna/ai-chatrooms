//! The platform-specific process code of Windows (`docs/design.md`, section
//! 4.5; `docs/windows.md`). `platform.rs` has the shared types and the rules
//! of the platform files.
//!
//! Windows has no signals, no sessions and no process groups that the core
//! can use. The parts map as follows:
//!
//! - **Identity.** The pid and the creation time of the process
//!   (`GetProcessTimes`), in microseconds since the Unix epoch. A process that
//!   exited counts as gone, also while a handle keeps its pid (the Windows
//!   form of a zombie).
//! - **Group.** Each child that leads a group ([`spawn_group_leader`]) starts
//!   suspended, goes into a new job object, and runs only after that. Each
//!   process that it starts is in the job: no process can leave it. The core
//!   keeps the handle of the job. The job has "kill on close", so the kernel
//!   ends each member when the core ends, also after a crash.
//! - **Kill.** `TerminateProcess` on a handle whose creation time was read
//!   from the same handle directly before, and `TerminateJobObject` for a
//!   group.
//! - **Graceful signal.** None. [`signal`] sends nothing for
//!   [`Signal::Term`] and [`Signal::Int`], so the stop procedure has no
//!   graceful step. A driver ends its CLI through stdin before the stop.
//! - **Private files.** A protected access control list with full access for
//!   the user of the core, the system account and the administrators group,
//!   and for nobody else.
//!
//! The watchdog and the startup sweep run in another process and have no
//! handle of a job. They stop each process by its identity only. After the
//! end of the core the kernel has already ended the jobs.

use std::collections::BTreeMap;
use std::ffi::c_void;
use std::os::windows::ffi::OsStrExt;
use std::os::windows::fs::OpenOptionsExt;
use std::os::windows::io::{AsHandle, AsRawHandle, FromRawHandle, OwnedHandle};
use std::path::{Path, PathBuf};
use std::sync::{Mutex, MutexGuard, OnceLock, PoisonError};

use windows_sys::Win32::Foundation::{
    ERROR_INVALID_PARAMETER, GENERIC_READ, GENERIC_WRITE, GetHandleInformation, GetLastError,
    HANDLE, HANDLE_FLAG_INHERIT, INVALID_HANDLE_VALUE, LocalFree, SetHandleInformation,
    WAIT_OBJECT_0, WAIT_TIMEOUT,
};
use windows_sys::Win32::Security::Authorization::{
    ConvertSidToStringSidW, ConvertStringSecurityDescriptorToSecurityDescriptorW, GetSecurityInfo,
    SE_FILE_OBJECT, SetSecurityInfo,
};
use windows_sys::Win32::Security::{
    ACCESS_ALLOWED_ACE, ACE_HEADER, ACL, DACL_SECURITY_INFORMATION, EqualSid, GetAce,
    GetSecurityDescriptorDacl, GetTokenInformation, IsWellKnownSid, OWNER_SECURITY_INFORMATION,
    PROTECTED_DACL_SECURITY_INFORMATION, PSECURITY_DESCRIPTOR, PSID, SECURITY_ATTRIBUTES,
    TOKEN_QUERY, TOKEN_USER, TokenUser, WinBuiltinAdministratorsSid, WinLocalSystemSid,
};
use windows_sys::Win32::Storage::FileSystem::{
    CREATE_NEW, CreateDirectoryW, CreateFileW, FILE_ATTRIBUTE_NORMAL, FILE_FLAG_BACKUP_SEMANTICS,
    FILE_FLAG_OPEN_REPARSE_POINT, FILE_GENERIC_WRITE, FILE_SHARE_DELETE, FILE_SHARE_READ,
    FILE_SHARE_WRITE, FILE_TYPE_DISK, FILE_WRITE_DATA, GetFileType, OPEN_ALWAYS, READ_CONTROL,
    WRITE_DAC,
};
use windows_sys::Win32::System::Console::{
    CTRL_BREAK_EVENT, CTRL_C_EVENT, CTRL_CLOSE_EVENT, SetConsoleCtrlHandler,
};
use windows_sys::Win32::System::Diagnostics::ToolHelp::{
    CreateToolhelp32Snapshot, PROCESSENTRY32W, Process32FirstW, Process32NextW, TH32CS_SNAPPROCESS,
};
use windows_sys::Win32::System::JobObjects::{
    AssignProcessToJobObject, CreateJobObjectW, JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE,
    JOBOBJECT_BASIC_ACCOUNTING_INFORMATION, JOBOBJECT_EXTENDED_LIMIT_INFORMATION,
    JobObjectBasicAccountingInformation, JobObjectBasicProcessIdList,
    JobObjectExtendedLimitInformation, QueryInformationJobObject, SetInformationJobObject,
    TerminateJobObject,
};
use windows_sys::Win32::System::Threading::{
    CREATE_NEW_PROCESS_GROUP, CREATE_NO_WINDOW, CREATE_SUSPENDED, GetCurrentProcess,
    GetProcessTimes, OpenProcess, OpenProcessToken, PROCESS_QUERY_LIMITED_INFORMATION,
    PROCESS_SYNCHRONIZE, PROCESS_TERMINATE, TerminateProcess, WaitForSingleObject,
};

use super::{IdentityCheck, ProcessFacts, ProcessIdentity, Signal};

/// Windows has no signal that asks a process to end: [`signal`] sends
/// nothing for [`Signal::Term`] and [`Signal::Int`], and the stop procedure
/// has no graceful step. A child that can end itself gets its time before
/// the stop (`ChildControl::stop_after_end_request`).
pub const GRACEFUL_SIGNAL: bool = false;

/// Windows has no login shell: a program that the desktop starts has the
/// environment of the user. `cli_env` runs no probe.
pub const HAS_LOGIN_SHELL: bool = false;

/// The name of an environment variable as the system compares it. Windows
/// ignores the case of a name (`Path` and `PATH` are one variable), so each
/// ASCII letter becomes upper case. A check of a name (a route variable to
/// remove, `PATH`) then finds each spelling.
pub fn normalize_env_name(name: std::ffi::OsString) -> std::ffi::OsString {
    match name.into_string() {
        Ok(text) => text.to_ascii_uppercase().into(),
        Err(name) => name,
    }
}

/// The changes that give the environment of the app the form that it had
/// before the package of the app changed it. The Windows installer changes
/// no variable, so none.
pub fn package_env_changes(
    vars: &BTreeMap<std::ffi::OsString, std::ffi::OsString>,
    exe: &Path,
) -> Vec<(std::ffi::OsString, Option<std::ffi::OsString>)> {
    let _ = (vars, exe);
    Vec::new()
}

/// The folder in which a program that is not a part of the app starts when it
/// gets no folder of its own. `None`: the folder of the app.
pub fn package_start_dir(
    vars: &BTreeMap<std::ffi::OsString, std::ffi::OsString>,
    exe: &Path,
) -> Option<PathBuf> {
    let _ = (vars, exe);
    None
}

/// The other spellings of the absolute path `path` that name the same file
/// on this system, for a program that compares paths as text. Windows
/// ignores the case of a name, and each path has a verbatim form
/// (`\\?\C:\..`, `\\?\UNC\server\share\..`), which is the form that the
/// system gives for a real path. The result has each lower-case form of
/// `path` ([`super::lower_case_forms`]: the ASCII form and the forms of
/// Unicode), the verbatim form and each lower-case form of the verbatim
/// form, each one only when it differs from `path` and from the ones before
/// it. A program that folds the case of a letter of
/// [`super::uncertain_case_letter`] in another way is not covered: see
/// [`uncertain_spelling_letter`].
pub fn other_spellings(path: &str) -> Vec<String> {
    let verbatim = if path.starts_with(r"\\?\") {
        None
    } else if let Some(share) = path.strip_prefix(r"\\") {
        Some(format!(r"\\?\UNC\{share}"))
    } else if path.as_bytes().get(1) == Some(&b':') {
        Some(format!(r"\\?\{path}"))
    } else {
        None
    };
    let mut candidates = super::lower_case_forms(path);
    if let Some(verbatim) = verbatim {
        let lower = super::lower_case_forms(&verbatim);
        candidates.push(verbatim);
        candidates.extend(lower);
    }
    let mut spellings: Vec<String> = Vec::new();
    for spelling in candidates {
        if spelling != path && !spellings.contains(&spelling) {
            spellings.push(spelling);
        }
    }
    spellings
}

/// The first letter of `path` for which [`other_spellings`] can miss the
/// spelling that a program makes when it ignores the letter case (issue
/// #450; [`super::uncertain_case_letter`]). Windows ignores the case of a
/// name, so a program can fold the case of each letter.
pub fn uncertain_spelling_letter(path: &str) -> Option<char> {
    super::uncertain_case_letter(path)
}

/// Tells if Windows keeps `name` for a device (`con`, `nul`, `com1`, ..):
/// no file and no folder can have such a name, in each letter case and also
/// with an extension. The name of an agent becomes the name of a folder and
/// of a file of a branch.
pub fn is_reserved_file_name(name: &str) -> bool {
    let stem = name.split('.').next().unwrap_or(name).trim_end_matches(' ');
    let stem = stem.to_ascii_lowercase();
    let port = |prefix: &str| {
        stem.strip_prefix(prefix)
            .is_some_and(|rest| rest.len() == 1 && rest.bytes().all(|byte| byte.is_ascii_digit()))
    };
    matches!(stem.as_str(), "con" | "prn" | "aux" | "nul") || port("com") || port("lpt")
}

/// A path that is never a program and that only the system can change: the
/// null device, in its device form. The plain name `NUL` is not sufficient:
/// a search of the `PATH` could find a file `nul.exe`. A path such as
/// `/dev/null` is a normal path on Windows, which a user can make.
pub const NULL_DEVICE: &str = r"\\.\NUL";

/// The `core.hooksPath` of one git run (issue #451): a new private folder
/// with a random name in `parent`, the private folder of the hooks folders
/// in the data directory of the app (`platform::HOOKS_DIRS`).
///
/// - `parent` is made with the private list when it does not exist, and it
///   must then be a private folder of the user of the core, not a link
///   (`is_own_private_dir`). So no other account, and no sandbox that runs
///   with a restricted token, can delete, add or replace a folder in it.
/// - The system makes the folder of the run with the private list
///   (`create_private_dir`), and the call fails when the path exists, so
///   the folder is empty.
/// - The result holds the folder open for the whole run, with no delete
///   sharing (`FILE_SHARE_READ | FILE_SHARE_WRITE`) and with
///   `FILE_FLAG_BACKUP_SEMANTICS` (needed to open a folder) and
///   `FILE_FLAG_OPEN_REPARSE_POINT` (a link is not followed). Nobody can
///   delete or rename the folder while the handle is open. git only reads
///   the folder, so it needs no delete access.
///
/// The drop of the result closes the handle and removes the folder.
///
/// # Errors
///
/// Returns the error of the system, or an error when `parent` is not a
/// private folder of the user.
pub fn no_hooks_dir(parent: &Path) -> std::io::Result<super::NoHooksDir> {
    create_private_dir_all(parent)?;
    if !is_own_private_dir(parent) {
        return Err(std::io::Error::other(
            "the folder of the hooks folders of the git runs is not a private folder of the user",
        ));
    }
    let mut bytes = [0u8; 16];
    getrandom::fill(&mut bytes).map_err(|error| std::io::Error::other(error.to_string()))?;
    let name: String = bytes.iter().map(|byte| format!("{byte:02x}")).collect();
    let path = parent.join(format!("{}{name}", super::HOOKS_DIR_PREFIX));
    create_private_dir(&path)?;
    let hold = std::fs::OpenOptions::new()
        .read(true)
        .share_mode(FILE_SHARE_READ | FILE_SHARE_WRITE)
        .custom_flags(FILE_FLAG_BACKUP_SEMANTICS | FILE_FLAG_OPEN_REPARSE_POINT)
        .open(&path);
    let hold = match hold {
        Ok(hold) => hold,
        Err(error) => {
            let _ = std::fs::remove_dir(&path);
            return Err(error);
        }
    };
    // The handle names the folder that this call made: a folder, not a
    // link.
    let kind = hold.metadata()?.file_type();
    if !kind.is_dir() || kind.is_symlink() {
        return Err(std::io::Error::other(
            "the hooks folder of a git run is not a folder",
        ));
    }
    Ok(super::NoHooksDir {
        path,
        owned: true,
        hold: Some(hold),
    })
}

/// The sweep of the hooks folders of earlier runs at startup (issue #451).
/// A crash or a kill of the core leaves the folder of each git run that ran
/// then. The sweep removes, only in `parent` and only when `parent` is a
/// private folder of the user, each folder with the name of a run
/// (`platform::is_hooks_dir_name`). It never follows a link and never
/// removes content: `remove_dir` removes only an empty folder. A folder of a
/// run that lives is open with no delete sharing, so it stays. A failure is
/// only logged.
pub fn sweep_hooks_dirs(parent: &Path) {
    if !is_own_private_dir(parent) {
        return;
    }
    let Ok(entries) = std::fs::read_dir(parent) else {
        return;
    };
    for entry in entries.flatten() {
        let is_dir = entry
            .file_type()
            .is_ok_and(|kind| kind.is_dir() && !kind.is_symlink());
        let named = entry
            .file_name()
            .to_str()
            .is_some_and(super::is_hooks_dir_name);
        if !(is_dir && named) {
            continue;
        }
        if let Err(error) = std::fs::remove_dir(entry.path()) {
            tracing::debug!(%error, "a hooks folder of an earlier git run stays");
        }
    }
}

/// The variable that gives the home directory when `HOME` is not set.
pub const PROFILE_VARIABLE: Option<&str> = Some("USERPROFILE");

/// The git of the system, for a `PATH` with no git: Git for Windows.
pub fn system_git() -> PathBuf {
    let programs = std::env::var_os("ProgramFiles")
        .filter(|value| !value.is_empty())
        .map_or_else(|| PathBuf::from(r"C:\Program Files"), PathBuf::from);
    programs.join("Git").join("cmd").join("git.exe")
}

/// Tells if the program at `path` uses the paths of this system. A program
/// of Cygwin or MSYS2 has the library of that system in its folder. It reads
/// and writes paths such as `/cygdrive/c/..`, which a Windows program (a
/// CLI of an agent) cannot open: a worktree that such a git makes is broken
/// for the agent.
pub fn uses_system_paths(path: &Path) -> bool {
    path.parent().is_none_or(|folder| {
        !["cygwin1.dll", "msys-2.0.dll"]
            .iter()
            .any(|library| folder.join(library).is_file())
    })
}

/// The real path of `path`: each link followed, as an absolute path in the
/// normal form of Windows. The system gives the long form with the prefix
/// of a verbatim path, which git and each CLI refuse.
///
/// # Errors
///
/// Returns the error of the system, for example when `path` does not exist.
pub fn canonicalize(path: impl AsRef<Path>) -> std::io::Result<PathBuf> {
    let real = std::fs::canonicalize(path)?;
    let Some(text) = real.to_str() else {
        return Ok(real);
    };
    if let Some(share) = text.strip_prefix(r"\\?\UNC\") {
        return Ok(PathBuf::from(format!(r"\\{share}")));
    }
    match text.strip_prefix(r"\\?\") {
        // Only a drive path has a normal form with the same text.
        Some(rest) if rest.as_bytes().get(1) == Some(&b':') => Ok(PathBuf::from(rest)),
        _ => Ok(real),
    }
}

/// Tells if the system marks the entry as hidden: the attribute "hidden" or
/// "system" (for example `AppData` and the old junctions of a profile, such
/// as "My Documents"). `meta` is the metadata of the entry itself
/// (`symlink_metadata`, or a `DirEntry`).
pub fn is_hidden_entry(meta: &std::fs::Metadata) -> bool {
    use std::os::windows::fs::MetadataExt as _;
    /// `FILE_ATTRIBUTE_HIDDEN | FILE_ATTRIBUTE_SYSTEM`.
    const HIDDEN_OR_SYSTEM: u32 = 0x2 | 0x4;
    meta.file_attributes() & HIDDEN_OR_SYSTEM != 0
}

/// Tells, by the text only, if the path is a network path, a device path or
/// a path with a part that Windows changes
/// ([`super::windows_path_is_remote_or_device`]). The folder browser refuses
/// it before any call of the file system.
pub fn path_is_remote_or_device(path: &Path) -> bool {
    path.to_str()
        .is_none_or(super::windows_path_is_remote_or_device)
}

/// Tells, by the text only, if the target of a link (from
/// `std::fs::read_link`) is a network path or a device path
/// ([`super::windows_link_target_is_remote_or_device`]).
pub fn link_target_is_remote_or_device(target: &Path) -> bool {
    target
        .to_str()
        .is_none_or(super::windows_link_target_is_remote_or_device)
}

#[cfg(any(test, feature = "test-support"))]
/// The facts of a file that tell a change, beyond its size and its
/// modification time. Windows gives no change time and no inode without an
/// open file: the creation time and the attributes stand in for the change
/// time, and the last part is 0. The live tests compare them before and
/// after a run.
pub fn change_stamp(meta: &std::fs::Metadata) -> ((i64, i64), u64) {
    use std::os::windows::fs::MetadataExt as _;
    (
        (
            i64::try_from(meta.creation_time()).unwrap_or(i64::MAX),
            i64::from(meta.file_attributes()),
        ),
        0,
    )
}

#[cfg(any(test, feature = "test-support"))]
/// Windows has no permission bits for a new directory: `None`. Give the
/// directory the private access control list after its creation
/// ([`restrict_own_dir`]).
pub fn private_dir_permissions() -> Option<std::fs::Permissions> {
    None
}

#[cfg(any(test, feature = "test-support"))]
/// A program that reads nothing, writes nothing and exits with 0 for each
/// argument list: `true.exe` of Git for Windows, else `true.exe` on the
/// `PATH`. Tests use it as a stand-in for a CLI. When none is installed, the
/// result names a file that does not exist, and the start fails.
pub fn true_program() -> PathBuf {
    let git_true = system_git()
        .parent()
        .and_then(Path::parent)
        .map(|git| git.join("usr").join("bin").join("true.exe"));
    match git_true {
        Some(program) if program.is_file() => program,
        other => on_core_path("true")
            .or(other)
            .unwrap_or_else(|| PathBuf::from("true.exe")),
    }
}

#[cfg(any(test, feature = "test-support"))]
/// A value that is not Unicode, for the tests of such a value in the
/// environment: the letter `a` and one half of a surrogate pair.
pub fn not_unicode_os_string() -> std::ffi::OsString {
    use std::os::windows::ffi::OsStringExt as _;
    std::ffi::OsString::from_wide(&[0x61, 0xD800])
}

#[cfg(any(test, feature = "test-support"))]
/// A tool that a test starts or names in a script, for example `sleep`: the
/// program `<name>.exe` of Git for Windows. Its `bin\sh.exe` only starts
/// `usr\bin\sh.exe`, and the tools are next to that one. `None` when the
/// tool is not installed.
pub fn posix_tool(name: &str) -> Option<PathBuf> {
    let shell = posix_shell()?;
    let file = format!("{name}.exe");
    shell
        .parent()
        .and_then(Path::parent)
        .map(|root| root.join("usr").join("bin").join(&file))
        .filter(|tool| tool.is_file())
        .or_else(|| Some(shell.with_file_name(&file)).filter(|tool| tool.is_file()))
}

#[cfg(any(test, feature = "test-support"))]
/// Windows has no `SIGTERM`: [`TermSignals::recv`] never returns.
pub struct TermSignals(());

#[cfg(any(test, feature = "test-support"))]
impl TermSignals {
    /// Installs nothing.
    ///
    /// # Errors
    ///
    /// Never.
    pub fn new() -> std::io::Result<Self> {
        Ok(Self(()))
    }

    /// Waits with no end.
    pub async fn recv(&mut self) -> Option<()> {
        std::future::pending().await
    }
}

#[cfg(any(test, feature = "test-support"))]
/// Pauses or continues each thread of a process, after the identity check on
/// the same handle. Never the core itself. A test uses it for a watchdog
/// that does not read. Returns `true` when the system did it.
#[allow(unsafe_code)]
pub fn set_paused(identity: &ProcessIdentity, paused: bool) -> bool {
    use windows_sys::Win32::System::Threading::PROCESS_SUSPEND_RESUME;
    if identity.pid == 0 || identity.pid == std::process::id() {
        return false;
    }
    let Some(process) = open_process(identity.pid, READ_ACCESS | PROCESS_SUSPEND_RESUME) else {
        return false;
    };
    if started_at_us(process.as_raw_handle()) != Some(identity.started_at_us) {
        return false;
    }
    // SAFETY: the handle is open, and its process passed the identity check.
    let status = unsafe {
        if paused {
            NtSuspendProcess(process.as_raw_handle())
        } else {
            NtResumeProcess(process.as_raw_handle())
        }
    };
    status >= 0
}

/// The variables that the interpreter of the executable file `path` needs,
/// so that each argument arrives as it is. The shell of Git for Windows
/// expands an argument of a script as a file pattern (`*`, `{a}`) before the
/// script gets it; `MSYS=noglob` turns that off. Each other file needs none.
/// `search` is the `PATH` of the environment of the child, as for
/// [`program_command`].
pub fn program_environment(
    path: &Path,
    search: Option<&std::ffi::OsStr>,
) -> Vec<(&'static str, &'static str)> {
    if !has_executable_extension(path) && script_interpreter(path, search).is_some() {
        vec![("MSYS", "noglob")]
    } else {
        Vec::new()
    }
}

// Facts of the system for the tests. A test of a mechanism that only one
// system has asks here and ends early on the other system. They are public,
// because the integration tests in `tests/` use them too.

#[cfg(any(test, feature = "test-support"))]
/// A path such as `/work/repo` is not an absolute path on Windows.
pub const UNIX_PATHS: bool = false;

#[cfg(any(test, feature = "test-support"))]
/// Windows has no signals, no sessions and no process groups.
pub const UNIX_PROCESSES: bool = false;

#[cfg(any(test, feature = "test-support"))]
/// The shell that runs a script with the line `#!/bin/sh`: the shell of Git
/// for Windows, else `sh.exe` on the `PATH`. `None` when none is installed:
/// a test with a shell script then cannot run.
pub fn posix_shell() -> Option<PathBuf> {
    git_shell().or_else(|| on_core_path("sh"))
}

/// The exit code of a process that the core ended (`128 + SIGKILL` of Unix,
/// so that a log reads the same).
const KILL_EXIT_CODE: u32 = 137;

/// The microseconds between 1601-01-01 (the epoch of `FILETIME`) and the
/// Unix epoch.
const FILETIME_EPOCH_US: i64 = 11_644_473_600_000_000;

#[link(name = "ntdll")]
#[allow(unsafe_code)]
unsafe extern "system" {
    /// `ProcessBasicInformation` gives the pid of the parent with one call
    /// and with `PROCESS_QUERY_LIMITED_INFORMATION`.
    fn NtQueryInformationProcess(
        process: HANDLE,
        class: u32,
        information: *mut c_void,
        length: u32,
        returned: *mut u32,
    ) -> i32;
    /// Resumes each thread of a process that started suspended.
    fn NtResumeProcess(process: HANDLE) -> i32;
    /// Suspends each thread of a process.
    #[cfg(any(test, feature = "test-support"))]
    fn NtSuspendProcess(process: HANDLE) -> i32;
}

/// `PROCESS_BASIC_INFORMATION` of `winternl.h`.
#[repr(C)]
struct BasicInformation {
    exit_status: i32,
    peb: *mut c_void,
    affinity: usize,
    priority: i32,
    pid: usize,
    parent: usize,
}

/// Opens the process `pid`. `None` for pid 0 and when the open fails.
#[allow(unsafe_code)]
fn open_process(pid: u32, access: u32) -> Option<OwnedHandle> {
    if pid == 0 {
        return None;
    }
    // SAFETY: `OpenProcess` has no precondition.
    let raw = unsafe { OpenProcess(access, 0, pid) };
    if raw.is_null() {
        return None;
    }
    // SAFETY: `raw` is a new handle that nothing else owns.
    Some(unsafe { OwnedHandle::from_raw_handle(raw) })
}

/// Tells if the process of the handle runs. The handle needs `SYNCHRONIZE`.
#[allow(unsafe_code)]
fn runs(process: HANDLE) -> bool {
    // SAFETY: the caller gives an open handle. A wait of 0 ms never blocks.
    unsafe { WaitForSingleObject(process, 0) == WAIT_TIMEOUT }
}

/// The creation time of the process of the handle, in microseconds since the
/// Unix epoch. `None` when the process exited.
#[allow(unsafe_code)]
fn started_at_us(process: HANDLE) -> Option<i64> {
    if !runs(process) {
        return None;
    }
    // SAFETY: `FILETIME` is plain data, so all zero bytes are a valid value.
    let mut times: [windows_sys::Win32::Foundation::FILETIME; 4] = unsafe { std::mem::zeroed() };
    let [creation, exit, kernel, user] = &mut times;
    // SAFETY: each pointer is valid for the call.
    if unsafe { GetProcessTimes(process, creation, exit, kernel, user) } == 0 {
        return None;
    }
    let ticks = (u64::from(creation.dwHighDateTime) << 32) | u64::from(creation.dwLowDateTime);
    i64::try_from(ticks / 10)
        .ok()?
        .checked_sub(FILETIME_EPOCH_US)
}

/// The pid of the process that started the process of the handle. The parent
/// can be gone, and another process can have its pid.
#[allow(unsafe_code)]
fn recorded_parent(process: HANDLE) -> Option<u32> {
    // SAFETY: `BasicInformation` is plain data, so all zero bytes are valid.
    let mut info: BasicInformation = unsafe { std::mem::zeroed() };
    let size = u32::try_from(std::mem::size_of::<BasicInformation>()).ok()?;
    let mut returned = 0u32;
    // SAFETY: the buffer is a valid `BasicInformation` of `size` bytes.
    let status = unsafe {
        NtQueryInformationProcess(
            process,
            0,
            (&raw mut info).cast::<c_void>(),
            size,
            &raw mut returned,
        )
    };
    if status < 0 {
        return None;
    }
    u32::try_from(info.parent).ok()
}

/// The access that [`facts`] needs.
const READ_ACCESS: u32 = PROCESS_QUERY_LIMITED_INFORMATION | PROCESS_SYNCHRONIZE;

/// The facts about `pid`, or `None` when no live process has it. A process
/// that exited counts as gone, also while a handle keeps its pid. A process
/// that this user cannot open (a protected process, a process of another
/// user) also gives `None`.
pub fn facts(pid: u32) -> Option<ProcessFacts> {
    let process = open_process(pid, READ_ACCESS)?;
    let started = started_at_us(process.as_raw_handle())?;
    // The parent counts only while it lives and is older than the child:
    // Windows keeps the pid of a parent that is gone, and can give that pid
    // to a new process.
    let ppid = recorded_parent(process.as_raw_handle())
        .filter(|parent| {
            open_process(*parent, READ_ACCESS)
                .and_then(|parent| started_at_us(parent.as_raw_handle()))
                .is_some_and(|parent_started| parent_started <= started)
        })
        .unwrap_or(0);
    let pgid = if leads_job(pid, started) { pid } else { 0 };
    Some(ProcessFacts {
        pid,
        ppid,
        pgid,
        started_at_us: started,
    })
}

/// The pids of all processes.
#[allow(unsafe_code)]
fn all_pids() -> Vec<u32> {
    // SAFETY: `CreateToolhelp32Snapshot` has no precondition.
    let raw = unsafe { CreateToolhelp32Snapshot(TH32CS_SNAPPROCESS, 0) };
    if raw == INVALID_HANDLE_VALUE || raw.is_null() {
        return Vec::new();
    }
    // SAFETY: `raw` is a new handle that nothing else owns.
    let snapshot = unsafe { OwnedHandle::from_raw_handle(raw) };
    // SAFETY: `PROCESSENTRY32W` is plain data, so all zero bytes are valid.
    let mut entry: PROCESSENTRY32W = unsafe { std::mem::zeroed() };
    entry.dwSize = u32::try_from(std::mem::size_of::<PROCESSENTRY32W>()).unwrap_or(0);
    let mut pids = Vec::new();
    // SAFETY: `entry` is valid and has its size set.
    let mut more = unsafe { Process32FirstW(snapshot.as_raw_handle(), &raw mut entry) } != 0;
    while more {
        if entry.th32ProcessID != 0 {
            pids.push(entry.th32ProcessID);
        }
        // SAFETY: as above.
        more = unsafe { Process32NextW(snapshot.as_raw_handle(), &raw mut entry) } != 0;
    }
    pids
}

/// The facts about each live process that this user can read.
pub fn all_processes() -> Vec<ProcessFacts> {
    all_pids().into_iter().filter_map(facts).collect()
}

/// The live children of `parent`, with their identities. Empty when `parent`
/// does not pass `check` after the read.
pub fn children_of(parent: &ProcessIdentity) -> Vec<ProcessIdentity> {
    let children: Vec<ProcessIdentity> = all_processes()
        .into_iter()
        .filter(|child| super::is_child_of(child, parent))
        .map(|child| child.identity())
        .collect();
    if super::check(parent) == IdentityCheck::Same {
        children
    } else {
        Vec::new()
    }
}

/// This system has no fork watch: [`ForkWatch::new`] always gives `None`.
pub const HAS_FORK_WATCH: bool = false;

/// New (#431): the bus runs no peer check on Windows in v0.2.0 (owner
/// decision O9, `docs/design-agent-identity.md`, section 12). A rule of the
/// build, never a setting.
pub const PEER_CHECK_ON: bool = false;

/// The read of the sockets of one process for
/// [`super::loopback_connection_owner`]. Windows has no form yet (issue 9
/// of `docs/design-agent-identity-issues.md`): `ErrorKind::Unsupported`.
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

#[cfg(any(test, feature = "test-support"))]
/// A child process of a test that holds the client end of a loopback
/// connection (#431). Windows has no peer check in v0.2.0, so no value of
/// this type exists: each start answers `ErrorKind::Unsupported`. The type
/// keeps the public items of the system files the same.
#[derive(Debug)]
pub struct LoopbackChild(std::convert::Infallible);

#[cfg(any(test, feature = "test-support"))]
impl LoopbackChild {
    /// Windows: `ErrorKind::Unsupported`.
    ///
    /// # Errors
    ///
    /// Always `ErrorKind::Unsupported`.
    pub fn connect(
        listener: &std::net::TcpListener,
    ) -> std::io::Result<(Self, std::net::TcpStream)> {
        let _ = listener;
        Err(std::io::Error::new(
            std::io::ErrorKind::Unsupported,
            "this system has no peer check of the bus",
        ))
    }

    /// Windows: `ErrorKind::Unsupported`.
    ///
    /// # Errors
    ///
    /// Always `ErrorKind::Unsupported`.
    pub fn hold(stream: std::net::TcpStream) -> std::io::Result<Self> {
        let _ = stream;
        Err(std::io::Error::new(
            std::io::ErrorKind::Unsupported,
            "this system has no peer check of the bus",
        ))
    }

    /// The identity of the child. No value exists on Windows.
    pub fn identity(&self) -> ProcessIdentity {
        match self.0 {}
    }
}

/// A watch of forks (issue #454). Windows needs none: the job object of a
/// child holds each of its descendants, and a descendant cannot leave the
/// job (the job permits no breakaway). [`ForkWatch::new`] gives `None`.
#[derive(Debug)]
pub struct ForkWatch(());

impl ForkWatch {
    /// Always `None` on Windows.
    pub fn new() -> Option<Self> {
        None
    }

    /// Watches nothing on Windows.
    pub fn add(&self, process: &ProcessIdentity) -> bool {
        let _ = process;
        false
    }

    /// Does nothing on Windows.
    pub fn remove(&self, pid: u32) {
        let _ = pid;
    }

    /// Does nothing on Windows.
    pub fn wake(&self) {}

    /// Waits `timeout` (or 1 s for `None`) and gives no event on Windows.
    pub fn wait(&self, timeout: Option<std::time::Duration>) -> super::ForkEvents {
        std::thread::sleep(timeout.unwrap_or(std::time::Duration::from_secs(1)));
        super::ForkEvents::default()
    }
}

// ---------------------------------------------------------------------------
// The jobs: the Windows form of a process group.

/// The job of one child that leads a group.
struct Job {
    started_at_us: i64,
    handle: OwnedHandle,
    /// The log has the error of the query of this job.
    error_logged: bool,
}

impl Job {
    /// Tells if a process can run in the job. `true` also when the system
    /// does not give the count: the caller must not drop such a job. The
    /// drop closes the only handle of the job, and "kill on close" then ends
    /// each member (issue #480).
    fn can_have_members(&mut self) -> bool {
        match active_in_job(self.handle.as_raw_handle()) {
            Ok(count) => count > 0,
            Err(error) => {
                if !self.error_logged {
                    self.error_logged = true;
                    tracing::warn!(%error, "cannot read the count of the processes of a job");
                }
                true
            }
        }
    }
}

/// The job of each child that [`spawn_group_leader`] started, by the pid of
/// the child. An entry goes when its job is empty.
static JOBS: Mutex<BTreeMap<u32, Job>> = Mutex::new(BTreeMap::new());

fn jobs() -> MutexGuard<'static, BTreeMap<u32, Job>> {
    JOBS.lock().unwrap_or_else(PoisonError::into_inner)
}

/// Tells if the process leads a job of the core.
fn leads_job(pid: u32, started_at_us: i64) -> bool {
    jobs()
        .get(&pid)
        .is_some_and(|job| job.started_at_us == started_at_us)
}

/// The count of the processes that run in the job.
#[allow(unsafe_code)]
fn active_in_job(job: HANDLE) -> std::io::Result<u32> {
    // SAFETY: the struct is plain data, so all zero bytes are a valid value.
    let mut info: JOBOBJECT_BASIC_ACCOUNTING_INFORMATION = unsafe { std::mem::zeroed() };
    let size = u32::try_from(std::mem::size_of_val(&info)).unwrap_or(0);
    // SAFETY: the buffer is valid for `size` bytes.
    let read = unsafe {
        QueryInformationJobObject(
            job,
            JobObjectBasicAccountingInformation,
            (&raw mut info).cast::<c_void>(),
            size,
            std::ptr::null_mut(),
        )
    };
    if read == 0 {
        Err(std::io::Error::last_os_error())
    } else {
        Ok(info.ActiveProcesses)
    }
}

/// `JOBOBJECT_BASIC_PROCESS_ID_LIST` with room for 1024 pids.
#[repr(C)]
struct JobPids {
    assigned: u32,
    in_list: u32,
    pids: [usize; 1024],
}

/// The pids of the processes in the job.
#[allow(unsafe_code)]
fn pids_in_job(job: HANDLE) -> Vec<u32> {
    // SAFETY: the struct is plain data, so all zero bytes are a valid value.
    let mut list: Box<JobPids> = Box::new(unsafe { std::mem::zeroed() });
    let size = u32::try_from(std::mem::size_of::<JobPids>()).unwrap_or(0);
    // SAFETY: the buffer is valid for `size` bytes. With more than 1024
    // members the call fails and fills the room that it has.
    unsafe {
        QueryInformationJobObject(
            job,
            JobObjectBasicProcessIdList,
            (&raw mut *list).cast::<c_void>(),
            size,
            std::ptr::null_mut(),
        );
    }
    let count = usize::try_from(list.in_list)
        .unwrap_or(0)
        .min(list.pids.len());
    list.pids
        .iter()
        .take(count)
        .filter_map(|pid| u32::try_from(*pid).ok())
        .collect()
}

/// Makes a job with "kill on close", puts the suspended child in it, and
/// lets the child run.
#[allow(unsafe_code)]
fn lead_new_job(child: HANDLE, pid: u32) -> std::io::Result<()> {
    // SAFETY: `CreateJobObjectW` with no name and the default security.
    let raw = unsafe { CreateJobObjectW(std::ptr::null(), std::ptr::null()) };
    if raw.is_null() {
        return Err(std::io::Error::last_os_error());
    }
    // SAFETY: `raw` is a new handle that nothing else owns.
    let job = unsafe { OwnedHandle::from_raw_handle(raw) };
    // SAFETY: the struct is plain data, so all zero bytes are a valid value.
    let mut limits: JOBOBJECT_EXTENDED_LIMIT_INFORMATION = unsafe { std::mem::zeroed() };
    limits.BasicLimitInformation.LimitFlags = JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE;
    let size = u32::try_from(std::mem::size_of_val(&limits))
        .map_err(|_| std::io::Error::other("the size of the job limits"))?;
    // SAFETY: the buffer is valid for `size` bytes, and `child` is the open
    // handle of the child, which the caller holds.
    let ready = unsafe {
        SetInformationJobObject(
            job.as_raw_handle(),
            JobObjectExtendedLimitInformation,
            (&raw const limits).cast::<c_void>(),
            size,
        ) != 0
            && AssignProcessToJobObject(job.as_raw_handle(), child) != 0
    };
    if !ready {
        return Err(std::io::Error::last_os_error());
    }
    // The start time is the key of each later use of the job
    // ([`signal_group`], [`group_members`]). A job with no start time would
    // never match its leader, so the stop procedure would not find the
    // members: the child does not run then (the caller ends it).
    let started = started_at_us(child)
        .ok_or_else(|| std::io::Error::other("cannot read the start time of the child"))?;
    {
        let mut jobs = jobs();
        // A job that is empty has no use: its child is gone. A job with an
        // unknown count stays: the end of its child closes it at the limit
        // of the group signal (`release_unreaped_group`).
        jobs.retain(|_, job| job.can_have_members());
        jobs.insert(
            pid,
            Job {
                started_at_us: started,
                handle: job,
                error_logged: false,
            },
        );
    }
    // SAFETY: `child` is the open handle of the child.
    if unsafe { NtResumeProcess(child) } < 0 {
        return Err(std::io::Error::other("cannot resume the child"));
    }
    Ok(())
}

/// Starts the child as the leader of a new group: a new job object. The child
/// starts suspended and runs only after it is in the job, so each process
/// that it starts is in the job too. The child gets no console window.
///
/// # Errors
///
/// Returns the error of the spawn or of the job. The child does not run
/// then.
pub fn spawn_group_leader(
    command: &mut tokio::process::Command,
) -> std::io::Result<tokio::process::Child> {
    command.creation_flags(CREATE_SUSPENDED | CREATE_NO_WINDOW);
    let mut child = command.spawn()?;
    let joined = match (child.raw_handle(), child.id()) {
        (Some(handle), Some(pid)) => lead_new_job(handle, pid),
        _ => Err(std::io::Error::other("the child has no handle")),
    };
    if let Err(error) = joined {
        // The child is suspended or in no job: it must not run.
        let _ = child.start_kill();
        if let Some(pid) = child.id() {
            jobs().remove(&pid);
        }
        return Err(error);
    }
    Ok(child)
}

/// Tells if the child runs, by the handle of the child, which the core holds
/// until the reap. The handle needs no new open of the process: an open can
/// fail while the child runs, and the caller ends the group of a child that
/// does not run (issue #480). Only a wait that says "ended" counts as ended.
#[allow(unsafe_code)]
pub fn child_runs(child: &tokio::process::Child) -> bool {
    // SAFETY: `child` holds the open handle. A wait of 0 ms never blocks.
    child
        .raw_handle()
        .is_some_and(|handle| unsafe { WaitForSingleObject(handle, 0) } != WAIT_OBJECT_0)
}

/// Gives the child no console window. Windows has no session: a child gets
/// no event of the console of the core, because it has no console.
pub fn new_session(command: &mut tokio::process::Command) {
    command.creation_flags(CREATE_NO_WINDOW | CREATE_NEW_PROCESS_GROUP);
}

/// Ends the process only if its creation time, read from the same handle,
/// is the recorded one. Never pid 0 or the core itself. [`Signal::Term`] and
/// [`Signal::Int`] send nothing. Returns `true` when the process got the
/// end.
#[allow(unsafe_code)]
pub fn signal(identity: &ProcessIdentity, signal: Signal) -> bool {
    if signal != Signal::Kill || identity.pid == 0 || identity.pid == std::process::id() {
        return false;
    }
    let Some(process) = open_process(identity.pid, READ_ACCESS | PROCESS_TERMINATE) else {
        return false;
    };
    if started_at_us(process.as_raw_handle()) != Some(identity.started_at_us) {
        return false;
    }
    // SAFETY: the handle is open, and its process passed the identity check.
    unsafe { TerminateProcess(process.as_raw_handle(), KILL_EXIT_CODE) != 0 }
}

/// Ends each process of the job of `leader`, only if the leader passes the
/// identity check and leads a job of the core. A leader that is gone gives no
/// group end here: [`signal_unreaped_group`] does it through the handle.
/// Returns `true` when the job got the end.
#[allow(unsafe_code)]
pub fn signal_group(leader: &ProcessIdentity, pgid: u32, signal: Signal) -> bool {
    if signal != Signal::Kill || pgid == 0 || leader.pid != pgid || pgid == std::process::id() {
        return false;
    }
    if super::check(leader) != IdentityCheck::Same {
        return false;
    }
    let jobs = jobs();
    let Some(job) = jobs
        .get(&pgid)
        .filter(|job| job.started_at_us == leader.started_at_us)
    else {
        return false;
    };
    // SAFETY: the handle of the job is open.
    unsafe { TerminateJobObject(job.handle.as_raw_handle(), KILL_EXIT_CODE) != 0 }
}

/// Ends each process of the job of a child that the caller started with
/// [`spawn_group_leader`] and did not reap. The identity is the handle: until
/// the reap the pid stays the pid of the child. Returns `true` while the job
/// has a member that runs or when the system does not give the count, and
/// `false` when it is empty. An empty job leaves the list.
#[allow(unsafe_code)]
pub fn signal_unreaped_group(child: &tokio::process::Child, signal: Signal) -> bool {
    let Some(pid) = child.id() else {
        return false;
    };
    if signal != Signal::Kill || pid == std::process::id() {
        return false;
    }
    let mut jobs = jobs();
    let Some(job) = jobs.get_mut(&pid) else {
        return false;
    };
    // SAFETY: the handle of the job is open.
    unsafe {
        TerminateJobObject(job.handle.as_raw_handle(), KILL_EXIT_CODE);
    }
    if job.can_have_members() {
        return true;
    }
    jobs.remove(&pid);
    false
}

/// The last step for a job that is not empty at the limit of
/// [`signal_unreaped_group`]: closes the only handle of the job, and "kill on
/// close" then ends each member. No later code asks for this job: a job that
/// stays in the list keeps its handle, and a member that a failed end left,
/// until the core ends.
pub fn release_unreaped_group(child: &tokio::process::Child) {
    if let Some(pid) = child.id()
        && jobs().remove(&pid).is_some()
    {
        tracing::warn!(pid, "a job was not empty in time: its handle is closed");
    }
}

/// The live members of the job of `leader`. Empty when the leader leads no
/// job of the core.
pub fn group_members(leader: &ProcessIdentity, pgid: u32) -> Vec<ProcessIdentity> {
    let pids = {
        let jobs = jobs();
        let Some(job) = jobs
            .get(&pgid)
            .filter(|job| leader.pid == pgid && job.started_at_us == leader.started_at_us)
        else {
            return Vec::new();
        };
        pids_in_job(job.handle.as_raw_handle())
    };
    pids.into_iter()
        .filter_map(facts)
        .map(|process| process.identity())
        .collect()
}

/// The identity check with three answers and "unknown" (#131). `Gone` only
/// when the system says that no process has the pid, or when the process
/// exited. Any failure to open or to read the process gives `None`, also
/// "access denied": a core that the sweep cannot identify counts as alive.
/// That is the safe side. Such a row waits until the process with that pid
/// ends (at the latest the next start of the system).
#[allow(unsafe_code)]
pub fn check_known(identity: &ProcessIdentity) -> Option<IdentityCheck> {
    if identity.pid == 0 {
        return None;
    }
    let Some(process) = open_process(identity.pid, READ_ACCESS) else {
        // SAFETY: `GetLastError` reads the error of this thread.
        return match unsafe { GetLastError() } {
            ERROR_INVALID_PARAMETER => Some(IdentityCheck::Gone),
            _ => None,
        };
    };
    if !runs(process.as_raw_handle()) {
        return Some(IdentityCheck::Gone);
    }
    let started = started_at_us(process.as_raw_handle())?;
    Some(if started == identity.started_at_us {
        IdentityCheck::Same
    } else {
        IdentityCheck::Reused
    })
}

/// Windows ends a process with an exit code, never with a signal.
pub fn exit_signal(status: &std::process::ExitStatus) -> Option<i32> {
    let _ = status;
    None
}

// ---------------------------------------------------------------------------
// The private files: a protected access control list.

/// A wide string with a NUL at the end.
fn wide(text: &std::ffi::OsStr) -> Vec<u16> {
    text.encode_wide().chain(std::iter::once(0)).collect()
}

/// The buffer of `TOKEN_USER` of the core, aligned for the struct.
#[allow(unsafe_code)]
fn token_user() -> std::io::Result<Vec<u64>> {
    let mut token: HANDLE = std::ptr::null_mut();
    // SAFETY: `GetCurrentProcess` gives a pseudo handle, and `token` is a
    // valid place for the new handle.
    if unsafe { OpenProcessToken(GetCurrentProcess(), TOKEN_QUERY, &raw mut token) } == 0 {
        return Err(std::io::Error::last_os_error());
    }
    // SAFETY: `token` is a new handle that nothing else owns.
    let token = unsafe { OwnedHandle::from_raw_handle(token) };
    let mut buffer = vec![0u64; 64];
    let size = u32::try_from(std::mem::size_of_val(buffer.as_slice())).unwrap_or(0);
    let mut returned = 0u32;
    // SAFETY: the buffer is valid for `size` bytes.
    let read = unsafe {
        GetTokenInformation(
            token.as_raw_handle(),
            TokenUser,
            buffer.as_mut_ptr().cast::<c_void>(),
            size,
            &raw mut returned,
        )
    };
    if read == 0 {
        return Err(std::io::Error::last_os_error());
    }
    Ok(buffer)
}

/// The security identifier of a `TOKEN_USER` buffer of [`token_user`].
#[allow(unsafe_code)]
fn user_sid(buffer: &[u64]) -> PSID {
    // SAFETY: `GetTokenInformation` wrote a `TOKEN_USER` at the start of the
    // buffer, which is aligned for it.
    unsafe { (*buffer.as_ptr().cast::<TOKEN_USER>()).User.Sid }
}

/// The security identifier of the user of the core as text (`S-1-5-..`).
#[allow(unsafe_code)]
fn user_sid_text() -> std::io::Result<String> {
    let buffer = token_user()?;
    let mut text: *mut u16 = std::ptr::null_mut();
    // SAFETY: the identifier points into `buffer`, which lives here.
    if unsafe { ConvertSidToStringSidW(user_sid(&buffer), &raw mut text) } == 0 {
        return Err(std::io::Error::last_os_error());
    }
    let mut length = 0;
    // SAFETY: the system wrote a string that ends with a NUL.
    while unsafe { *text.add(length) } != 0 {
        length += 1;
    }
    // SAFETY: `text` has `length` units before the NUL.
    let sid = String::from_utf16_lossy(unsafe { std::slice::from_raw_parts(text, length) });
    // SAFETY: the system made `text` with `LocalAlloc`.
    unsafe {
        LocalFree(text.cast::<c_void>());
    }
    Ok(sid)
}

/// Who has access by an access control list of the app.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Access {
    /// The private list: full access for the user of the core, the system
    /// account and the administrators group, and for nobody else.
    Private,
    /// The private list, and each user can read. Only a test makes it, for
    /// a file that is not private.
    #[cfg(any(test, feature = "test-support"))]
    ReadableByAll,
    /// The private list, and each user has full access. Only a test makes
    /// it, for a folder that other accounts can change.
    #[cfg(test)]
    ChangeableByAll,
    /// The private list, and each user can add a folder (only to this
    /// folder, as in `C:\`). Only a test makes it.
    #[cfg(test)]
    AddFolderByAll,
}

/// A security descriptor with a protected access control list of the app
/// ([`Access`]). "Protected": the file or directory takes no entry from
/// its folder. The list of a directory goes to each new file and folder in
/// it.
struct AccessList {
    descriptor: PSECURITY_DESCRIPTOR,
}

impl AccessList {
    #[allow(unsafe_code)]
    fn new(access: Access, directory: bool) -> std::io::Result<Self> {
        let inherit = if directory { "OICI" } else { "" };
        let sid = user_sid_text()?;
        // `WD` is each user ("world"), and `FR` is the read access.
        let others = match access {
            Access::Private => String::new(),
            #[cfg(any(test, feature = "test-support"))]
            Access::ReadableByAll => format!("(A;{inherit};FR;;;WD)"),
            #[cfg(test)]
            Access::ChangeableByAll => format!("(A;{inherit};FA;;;WD)"),
            #[cfg(test)]
            Access::AddFolderByAll => "(A;;0x4;;;WD)".to_owned(),
        };
        let text = format!(
            "D:P(A;{inherit};FA;;;SY)(A;{inherit};FA;;;BA)(A;{inherit};FA;;;{sid}){others}"
        );
        let text = wide(std::ffi::OsStr::new(&text));
        let mut descriptor: PSECURITY_DESCRIPTOR = std::ptr::null_mut();
        // SAFETY: `text` ends with a NUL, and `descriptor` is a valid place
        // for the pointer. The revision 1 is `SDDL_REVISION_1`.
        let made = unsafe {
            ConvertStringSecurityDescriptorToSecurityDescriptorW(
                text.as_ptr(),
                1,
                &raw mut descriptor,
                std::ptr::null_mut(),
            )
        };
        if made == 0 {
            return Err(std::io::Error::last_os_error());
        }
        Ok(Self { descriptor })
    }

    /// The attributes that give the list to a file or a directory at its
    /// creation. They borrow the descriptor: use them while `self` lives.
    fn attributes(&self) -> SECURITY_ATTRIBUTES {
        SECURITY_ATTRIBUTES {
            nLength: u32::try_from(std::mem::size_of::<SECURITY_ATTRIBUTES>()).unwrap_or(0),
            lpSecurityDescriptor: self.descriptor,
            bInheritHandle: 0,
        }
    }

    /// Gives the list to the file or directory of the handle, which needs
    /// `WRITE_DAC`.
    #[allow(unsafe_code)]
    fn set_on(&self, handle: HANDLE) -> std::io::Result<()> {
        let mut present = 0;
        let mut defaulted = 0;
        let mut dacl: *mut ACL = std::ptr::null_mut();
        // SAFETY: the descriptor is valid while `self` lives, and each other
        // pointer is valid for the call. The list points into the
        // descriptor.
        let code = unsafe {
            if GetSecurityDescriptorDacl(
                self.descriptor,
                &raw mut present,
                &raw mut dacl,
                &raw mut defaulted,
            ) == 0
                || present == 0
            {
                1
            } else {
                SetSecurityInfo(
                    handle,
                    SE_FILE_OBJECT,
                    DACL_SECURITY_INFORMATION | PROTECTED_DACL_SECURITY_INFORMATION,
                    std::ptr::null_mut(),
                    std::ptr::null_mut(),
                    dacl,
                    std::ptr::null(),
                )
            }
        };
        if code == 0 {
            Ok(())
        } else {
            Err(std::io::Error::other(
                "cannot set the access control list of a private file",
            ))
        }
    }
}

impl Drop for AccessList {
    #[allow(unsafe_code)]
    fn drop(&mut self) {
        // SAFETY: the system made the descriptor with `LocalAlloc`, and
        // nothing uses it after this.
        unsafe {
            LocalFree(self.descriptor);
        }
    }
}

/// Gives the file or directory of the handle the private list
/// ([`Access::Private`]). The handle needs `WRITE_DAC`. Use it only for a
/// file that exists: a new file gets the list at its creation
/// ([`open_with_private_list`]).
fn restrict_handle(handle: HANDLE, directory: bool) -> std::io::Result<()> {
    AccessList::new(Access::Private, directory)?.set_on(handle)
}

/// The path as the wide string of a system call. A long absolute path gets
/// the prefix of a verbatim path, as the standard library gives it: without
/// it the system refuses a path of 260 or more units.
fn wide_path(path: &Path) -> std::io::Result<Vec<u16>> {
    let absolute = std::path::absolute(path)?;
    let mut units: Vec<u16> = absolute.as_os_str().encode_wide().collect();
    if units.contains(&0) {
        return Err(std::io::Error::new(
            std::io::ErrorKind::InvalidInput,
            "a path with a NUL",
        ));
    }
    /// `CreateDirectoryW` takes at most 248 units without the prefix.
    const LONG: usize = 240;
    let drive = units.get(1) == Some(&u16::from(b':')) && units.get(2) == Some(&u16::from(b'\\'));
    if units.len() >= LONG && drive {
        let mut long: Vec<u16> = r"\\?\".encode_utf16().collect();
        long.append(&mut units);
        units = long;
    }
    units.push(0);
    Ok(units)
}

/// Opens the file `path` itself (never the target of a link) with the
/// `access` and the creation rule `disposition`. A file that the call makes
/// has the private list from its first moment: the system makes the file
/// with the list, so no other user can open it before the list is there. A
/// file that exists keeps its list.
#[allow(unsafe_code)]
fn open_with_private_list(
    path: &Path,
    access: u32,
    disposition: u32,
) -> std::io::Result<std::fs::File> {
    let list = AccessList::new(Access::Private, false)?;
    let attributes = list.attributes();
    let name = wide_path(path)?;
    // SAFETY: `name` ends with a NUL, and `attributes` and its descriptor
    // live until the call returns.
    let raw = unsafe {
        CreateFileW(
            name.as_ptr(),
            access,
            FILE_SHARE_READ | FILE_SHARE_WRITE | FILE_SHARE_DELETE,
            &raw const attributes,
            disposition,
            FILE_ATTRIBUTE_NORMAL | FILE_FLAG_OPEN_REPARSE_POINT,
            std::ptr::null_mut(),
        )
    };
    if raw == INVALID_HANDLE_VALUE {
        return Err(std::io::Error::last_os_error());
    }
    // SAFETY: `raw` is a new handle that nothing else owns.
    Ok(std::fs::File::from(unsafe {
        OwnedHandle::from_raw_handle(raw)
    }))
}

/// Opens `path` itself (never the target of a link) to read or change its
/// access control list.
fn open_for_security(path: &Path, write: bool) -> std::io::Result<std::fs::File> {
    let access = if write {
        READ_CONTROL | WRITE_DAC
    } else {
        READ_CONTROL
    };
    std::fs::OpenOptions::new()
        .access_mode(access)
        .custom_flags(FILE_FLAG_BACKUP_SEMANTICS | FILE_FLAG_OPEN_REPARSE_POINT)
        .open(path)
}

/// Gives `path` the private access control list. A link at `path` is
/// refused.
fn restrict_path(path: &Path) -> std::io::Result<()> {
    let file = open_for_security(path, true)?;
    let meta = file.metadata()?;
    if meta.file_type().is_symlink() {
        return Err(std::io::Error::new(
            std::io::ErrorKind::InvalidInput,
            "a link, not a file",
        ));
    }
    restrict_handle(file.as_raw_handle(), meta.is_dir())
}

/// Tells if only the user of the core, the system account and the
/// administrators group have access to the file or directory of the handle,
/// and if the user or the administrators group owns it.
#[allow(unsafe_code)]
fn handle_is_private(handle: HANDLE) -> bool {
    let Ok(user) = token_user() else {
        return false;
    };
    let user = user_sid(&user);
    let mut owner: PSID = std::ptr::null_mut();
    let mut dacl: *mut ACL = std::ptr::null_mut();
    let mut descriptor: PSECURITY_DESCRIPTOR = std::ptr::null_mut();
    // SAFETY: each pointer is valid for the call. The owner and the list
    // point into `descriptor`, which lives until `LocalFree`.
    let code = unsafe {
        GetSecurityInfo(
            handle,
            SE_FILE_OBJECT,
            OWNER_SECURITY_INFORMATION | DACL_SECURITY_INFORMATION,
            &raw mut owner,
            std::ptr::null_mut(),
            &raw mut dacl,
            std::ptr::null_mut(),
            &raw mut descriptor,
        )
    };
    if code != 0 {
        return false;
    }
    // SAFETY: an identifier of this function is valid while `descriptor` or
    // the token buffer lives.
    let trusted = |sid: PSID| unsafe {
        EqualSid(sid, user) != 0
            || IsWellKnownSid(sid, WinLocalSystemSid) != 0
            || IsWellKnownSid(sid, WinBuiltinAdministratorsSid) != 0
    };
    // SAFETY: as above.
    let owned = !owner.is_null()
        && unsafe {
            EqualSid(owner, user) != 0 || IsWellKnownSid(owner, WinBuiltinAdministratorsSid) != 0
        };
    // No list at all gives access to each user.
    let mut private = owned && !dacl.is_null();
    if private {
        // SAFETY: `dacl` is a valid list in `descriptor`.
        let count = u32::from(unsafe { (*dacl).AceCount });
        for index in 0..count {
            let mut ace: *mut c_void = std::ptr::null_mut();
            // SAFETY: `index` is below the count of the list.
            if unsafe { GetAce(dacl, index, &raw mut ace) } == 0 {
                private = false;
                break;
            }
            // SAFETY: each entry starts with an `ACE_HEADER`.
            let kind = unsafe { (*ace.cast::<ACE_HEADER>()).AceType };
            /// `ACCESS_ALLOWED_ACE_TYPE` and `ACCESS_DENIED_ACE_TYPE`.
            const ALLOWED: u8 = 0;
            const DENIED: u8 = 1;
            let ok = match kind {
                DENIED => true,
                ALLOWED => {
                    // SAFETY: an allowed entry is an `ACCESS_ALLOWED_ACE`,
                    // and its identifier starts at `SidStart`.
                    let sid = unsafe { &raw mut (*ace.cast::<ACCESS_ALLOWED_ACE>()).SidStart };
                    trusted(sid.cast::<c_void>())
                }
                _ => false,
            };
            if !ok {
                private = false;
                break;
            }
        }
    }
    // SAFETY: the system made `descriptor` with `LocalAlloc`.
    unsafe {
        LocalFree(descriptor);
    }
    private
}

/// A link (a symbolic link or a junction) is never a file or a directory of
/// the app.
fn refuse_link(file: &std::fs::File) -> std::io::Result<()> {
    if file.metadata()?.file_type().is_symlink() {
        return Err(std::io::Error::new(
            std::io::ErrorKind::InvalidInput,
            "a link, not a file",
        ));
    }
    Ok(())
}

/// Makes the directory `path` with the private access control list: only
/// the user of the core (and the system) can list it or open a file in it,
/// and each new file in it gets the same list. The parent must exist, and
/// `path` must not exist. The system makes the directory with the list, so
/// no other user can open it before the list is there.
#[allow(unsafe_code)]
pub fn create_private_dir(path: &Path) -> std::io::Result<()> {
    let list = AccessList::new(Access::Private, true)?;
    let attributes = list.attributes();
    let name = wide_path(path)?;
    // SAFETY: `name` ends with a NUL, and `attributes` and its descriptor
    // live until the call returns.
    if unsafe { CreateDirectoryW(name.as_ptr(), &raw const attributes) } == 0 {
        return Err(std::io::Error::last_os_error());
    }
    Ok(())
}

/// M5 (`docs/design-m5.md`, section 10.1): `path` is a directory, not a
/// link, that the user of the core owns and that no other user can open.
pub fn is_own_private_dir(path: &Path) -> bool {
    let Ok(meta) = std::fs::symlink_metadata(path) else {
        return false;
    };
    if !meta.is_dir() || meta.file_type().is_symlink() {
        return false;
    }
    open_for_security(path, false).is_ok_and(|dir| handle_is_private(dir.as_raw_handle()))
}

/// The access of a new private file: write, and the right to set its access
/// control list.
const PRIVATE_WRITE: u32 = GENERIC_WRITE | READ_CONTROL | WRITE_DAC;

/// Makes the new file `path` with the private access control list and
/// writes `bytes`. The file has the list from its creation. The call fails
/// when `path` exists, also as a link.
pub fn write_private_file(path: &Path, bytes: &[u8]) -> std::io::Result<()> {
    use std::io::Write;
    let mut file = create_private_file(path)?;
    file.write_all(bytes)?;
    file.flush()
}

/// M4 (`docs/design-m4.md`, section 8.1): makes the new file `path` with the
/// private access control list and opens it for writing. A link at `path` is
/// refused, also a link to a missing file: the call never writes through a
/// link.
pub fn create_private_file(path: &Path) -> std::io::Result<std::fs::File> {
    open_with_private_list(path, PRIVATE_WRITE, CREATE_NEW)
}

/// Issue #360: reads the regular file `path`, at most `max` bytes. A link
/// at `path` is refused. A pipe or a device is refused. A file with more
/// than `max` bytes is an error.
#[allow(unsafe_code)]
pub fn read_regular_file(path: &Path, max: usize) -> std::io::Result<Vec<u8>> {
    use std::io::Read;
    let file = std::fs::OpenOptions::new()
        .read(true)
        .custom_flags(FILE_FLAG_OPEN_REPARSE_POINT)
        .open(path)?;
    // SAFETY: the handle of `file` is open.
    let disk = unsafe { GetFileType(file.as_raw_handle()) } == FILE_TYPE_DISK;
    let meta = file.metadata()?;
    if !disk || !meta.is_file() || meta.file_type().is_symlink() {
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

/// Makes the directory `path` and each missing parent. Each directory that
/// the call makes gets the private access control list. A directory that
/// exists keeps its list: the data directory can be any folder
/// (`AICHATROOMS_DATA_DIR`), and the app does not change a folder that it did
/// not make.
pub fn create_private_dir_all(path: &Path) -> std::io::Result<()> {
    if path.is_dir() {
        return Ok(());
    }
    if let Some(parent) = path.parent()
        && !parent.as_os_str().is_empty()
    {
        create_private_dir_all(parent)?;
    }
    match create_private_dir(path) {
        Err(error) if error.kind() == std::io::ErrorKind::AlreadyExists && path.is_dir() => Ok(()),
        other => other,
    }
}

/// Opens the lock file `path` for reading and writing, and makes it when it
/// does not exist. A new file has the private access control list from its
/// creation, and a file that exists gets it (best effort). A link at `path`
/// is refused.
pub fn open_private_lock_file(path: &Path) -> std::io::Result<std::fs::File> {
    let file = open_with_private_list(path, GENERIC_READ | PRIVATE_WRITE, OPEN_ALWAYS)?;
    refuse_link(&file)?;
    let _ = restrict_handle(file.as_raw_handle(), false);
    Ok(file)
}

/// Issue #319: opens the log file `path` for appending, and makes it when it
/// does not exist. A new file has the private access control list from its
/// creation, and a file that exists gets it (best effort). A link at `path`
/// is refused. Each write goes to the end of the file, also after the user
/// empties it.
pub fn open_private_append_file(path: &Path) -> std::io::Result<std::fs::File> {
    // The access of an append, as the standard library gives it: each write
    // right but the write at a position.
    let file = open_with_private_list(path, FILE_GENERIC_WRITE & !FILE_WRITE_DATA, OPEN_ALWAYS)?;
    refuse_link(&file)?;
    let _ = restrict_path(path);
    Ok(file)
}

/// Issue #361 (PRD 12): makes the database file `path` when it does not
/// exist, and gives the private access control list to the database file and
/// to its `-wal` and `-shm` files. Call it before SQLite opens the database.
///
/// SQLite makes the `-wal` and `-shm` files itself, and on Windows a new file
/// gets the list of its folder. Thus this call makes an empty `-wal` and an
/// empty `-shm` with the private list when they do not exist: SQLite uses a
/// file that exists. The data directory that the app makes also has the
/// private list ([`create_private_dir_all`]). In a folder that the user
/// chose, a `-wal` or `-shm` that SQLite removes and makes again while the
/// app runs has the list of that folder until the next start.
pub fn prepare_private_database(path: &Path) -> std::io::Result<()> {
    let path = match std::fs::canonicalize(path) {
        Ok(target) => target,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => path.to_path_buf(),
        Err(error) => return Err(error),
    };
    // No truncate: an existing database keeps its content. A new empty file
    // is a new database for SQLite, and it has the private list from its
    // creation. A database that exists gets the list here.
    drop(open_with_private_list(
        &path,
        GENERIC_READ | GENERIC_WRITE,
        OPEN_ALWAYS,
    )?);
    restrict_path(&path)?;
    for suffix in ["-wal", "-shm"] {
        let mut name = path.as_os_str().to_owned();
        name.push(suffix);
        let name = PathBuf::from(name);
        private_side_file(&name)?;
    }
    Ok(())
}

/// The longest wait of [`private_side_file`] for a file that goes away: 50
/// tries, 10 ms apart.
const SIDE_FILE_TRIES: u32 = 50;

/// Makes the `-wal` or `-shm` file `name` with the private list, or gives
/// the list to the file that exists. An empty `-wal` or `-shm` is valid for
/// SQLite: it then uses the file that exists, and makes no new one.
///
/// SQLite deletes these files when its last connection closes. While another
/// handle of such a file is open (a connection of a store that closes at
/// this moment, a scanner), Windows keeps the name and refuses each open
/// with "access denied". The file goes away when that handle closes, so the
/// call tries again for a short time.
fn private_side_file(name: &Path) -> std::io::Result<()> {
    let mut tries = 0;
    loop {
        let result = match create_private_file(name) {
            Ok(_) => Ok(()),
            Err(error) if error.kind() == std::io::ErrorKind::AlreadyExists => restrict_path(name),
            Err(error) => Err(error),
        };
        match result {
            Err(error)
                if tries < SIDE_FILE_TRIES
                    && matches!(
                        error.kind(),
                        std::io::ErrorKind::PermissionDenied | std::io::ErrorKind::NotFound
                    ) =>
            {
                tries += 1;
                std::thread::sleep(std::time::Duration::from_millis(10));
            }
            other => return other,
        }
    }
}

/// Issue #319: gives the directory `path`, which the app owns, the private
/// access control list (best effort). Do not use it for a folder that the
/// user chose, such as the data directory.
pub fn restrict_own_dir(path: &Path) {
    if std::fs::symlink_metadata(path)
        .is_ok_and(|meta| meta.is_dir() && !meta.file_type().is_symlink())
        && !is_own_private_dir(path)
    {
        let _ = restrict_path(path);
    }
}

/// Windows has no limit of open files that the core must raise.
///
/// # Errors
///
/// None on Windows.
pub fn raise_open_file_limit() -> std::io::Result<Option<(u64, u64)>> {
    Ok(None)
}

/// Windows has no login shell.
pub fn account_shell() -> Option<PathBuf> {
    None
}

// The texts of git for the worktree manager (issue #216).

/// How to install git, for the text of `WorktreeError::GitNotFound`.
pub const GIT_INSTALL_HINT: &str = "install Git for Windows from https://git-scm.com/download/win";

/// Tells if the error output of a git run says that git is not installed.
/// Only macOS has a stub git.
pub fn git_stub_without_tools(stderr: &str) -> bool {
    let _ = stderr;
    false
}

// The tray of remote access (`docs/design-phone.md`, section 13.1; phone
// issue 2.3).

/// Tells if the tray can load its library. Windows has its tray in the OS.
pub fn tray_library_loads() -> bool {
    true
}

// File and byte helpers of `cli_env`.

/// An `OsString` from raw bytes. On Windows the bytes must be UTF-8: each
/// other byte becomes the replacement character.
pub fn os_string_from_bytes(bytes: Vec<u8>) -> std::ffi::OsString {
    String::from_utf8_lossy(&bytes).into_owned().into()
}

/// The extensions of a file that Windows can start, in the order of the
/// search: the order of the default `PATHEXT` (`.COM;.EXE;.BAT;.CMD`), so
/// that a folder with two such files gives the file that the shell gives.
const EXECUTABLE_EXTENSIONS: [&str; 4] = ["com", "exe", "bat", "cmd"];

fn has_executable_extension(path: &Path) -> bool {
    path.extension()
        .and_then(|extension| extension.to_str())
        .is_some_and(|extension| {
            EXECUTABLE_EXTENSIONS
                .iter()
                .any(|known| extension.eq_ignore_ascii_case(known))
        })
}

/// Tells if `path` is a file that the core can start: [`program_command`]
/// gives a program for it. That is a program (`exe`, `com`), a command
/// script of npm, or a script with a `#!` line whose interpreter is
/// installed. A command script of another form is not such a file: the
/// discovery of a CLI skips it, and a configured path to it is refused. The
/// check follows links. It looks for an interpreter on the `PATH` of the
/// core.
pub fn is_executable_file(path: &Path) -> bool {
    std::fs::metadata(path).is_ok_and(|meta| meta.is_file())
        && program_command(path, std::env::var_os("PATH").as_deref()).is_some()
}

/// The executable names that a CLI with the name `name` can have, in the
/// order of the search: `name.com`, `name.exe`, `name.bat`, `name.cmd`, and
/// then `name` itself (a script with a `#!` line). A name with one of these
/// extensions stays as it is.
pub fn executable_names(name: &str) -> Vec<String> {
    if has_executable_extension(Path::new(name)) {
        return vec![name.to_owned()];
    }
    EXECUTABLE_EXTENSIONS
        .iter()
        .map(|extension| format!("{name}.{extension}"))
        .chain(std::iter::once(name.to_owned()))
        .collect()
}

/// The longest command script that [`program_command`] reads.
const SHIM_MAX: usize = 64 * 1024;

/// The longest `#!` line that [`program_command`] reads.
const SHEBANG_MAX: usize = 256;

/// The first file `name.exe` in the absolute folders of `search`, a value
/// of `PATH`.
fn on_path(name: &str, search: Option<&std::ffi::OsStr>) -> Option<PathBuf> {
    let file = format!("{name}.exe");
    std::env::split_paths(search?)
        .filter(|folder| folder.is_absolute())
        .map(|folder| folder.join(&file))
        .find(|candidate| candidate.is_file())
}

/// [`on_path`] with the `PATH` of the core. Only the test helpers use it.
#[cfg(any(test, feature = "test-support"))]
fn on_core_path(name: &str) -> Option<PathBuf> {
    on_path(name, std::env::var_os("PATH").as_deref())
}

/// The shell of Git for Windows (`bin\sh.exe`), when it is installed.
fn git_shell() -> Option<PathBuf> {
    system_git()
        .parent()
        .and_then(Path::parent)
        .map(|git| git.join("bin").join("sh.exe"))
        .filter(|shell| shell.is_file())
}

/// The interpreter of a script with a `#!` line, for example `#!/bin/sh` or
/// `#!/usr/bin/env node`. Windows has no such rule itself. The core uses the
/// rule of Git for Windows: the name of the interpreter counts, not its Unix
/// path. `sh` and `bash` come from Git for Windows when it is installed,
/// else, as each other interpreter, from `search` (a value of `PATH`).
/// `None` for a file with no `#!` line or with an interpreter that is not
/// installed.
fn script_interpreter(path: &Path, search: Option<&std::ffi::OsStr>) -> Option<PathBuf> {
    use std::io::Read;
    let mut start = Vec::new();
    std::fs::File::open(path)
        .ok()?
        .take(u64::try_from(SHEBANG_MAX).unwrap_or(u64::MAX))
        .read_to_end(&mut start)
        .ok()?;
    let line = start
        .strip_prefix(b"#!")?
        .split(|byte| *byte == b'\n')
        .next()?;
    let line = std::str::from_utf8(line).ok()?;
    let mut words = line.split_whitespace();
    let mut name = words.next()?.rsplit(['/', '\\']).next()?;
    if name == "env" {
        name = words.find(|word| !word.starts_with('-'))?;
    }
    let name = name.strip_suffix(".exe").unwrap_or(name);
    if name.is_empty()
        || !name
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || "._-".contains(c))
    {
        return None;
    }
    if matches!(name, "sh" | "bash" | "dash") {
        // `bash.exe` is next to `sh.exe` in Git for Windows.
        let shell = git_shell().or_else(|| on_path("sh", search))?;
        let bash = shell.with_file_name("bash.exe");
        return Some(if name == "bash" && bash.is_file() {
            bash
        } else {
            shell
        });
    }
    on_path(name, search)
}

/// The program and the first arguments that start the executable file
/// `path`, or `None` when the core cannot start the file. The arguments of
/// the caller follow them. `search` is the `PATH` of the environment that
/// the child gets: an interpreter that is not next to the file comes from
/// there, as it does when a shell of that environment starts the file.
///
/// The core never starts a program through the command interpreter
/// (`cmd.exe`). An argument of a CLI holds quotes, line breaks and `%` (the
/// protocol card, JSON), and `cmd.exe` reads such text as commands: the
/// standard library refuses the start then. So each file must give a real
/// program:
///
/// - A program (`.exe`, `.com`): the file itself.
/// - A command script of npm (`name.cmd`). npm installs a CLI as a script
///   that starts the real program. When the script names exactly one `.exe`
///   or `.js` file below its own folder
///   (`"%dp0%\node_modules\<package>\bin\name.exe" %*`), the program is
///   that `.exe` file, or `node.exe` (next to the script, else from
///   `search`: the rule of the script itself) with that `.js` file. A
///   target with `..` in its path is not accepted. The program starts
///   without the variables that the script sets; the script of npm sets
///   none that its program reads.
/// - Any other command script: `None`. This install form is not supported.
/// - A script with a `#!` line: its interpreter with the script
///   ([`script_interpreter`]), else `None`.
pub fn program_command(
    path: &Path,
    search: Option<&std::ffi::OsStr>,
) -> Option<(PathBuf, Vec<std::ffi::OsString>)> {
    if !has_executable_extension(path) {
        let interpreter = script_interpreter(path, search)?;
        return Some((interpreter, vec![path.as_os_str().to_owned()]));
    }
    let is_script = path
        .extension()
        .and_then(|extension| extension.to_str())
        .is_some_and(|extension| {
            extension.eq_ignore_ascii_case("cmd") || extension.eq_ignore_ascii_case("bat")
        });
    if !is_script {
        return Some((path.to_path_buf(), Vec::new()));
    }
    let folder = path.parent()?;
    let bytes = read_regular_file(path, SHIM_MAX).ok()?;
    let script = String::from_utf8_lossy(&bytes);
    let lower = script.to_ascii_lowercase();
    const MARK: &str = "\"%dp0%\\";
    let mut targets: Vec<PathBuf> = Vec::new();
    let mut from = 0;
    while let Some(found) = lower.get(from..).and_then(|rest| rest.find(MARK)) {
        let start = from + found + MARK.len();
        let Some(length) = script.get(start..).and_then(|rest| rest.find('"')) else {
            break;
        };
        let relative = script.get(start..start + length).unwrap_or_default();
        let kind = relative.to_ascii_lowercase();
        // `node.exe` next to the script is the interpreter, not the target.
        if (kind.ends_with(".exe") || kind.ends_with(".js"))
            && kind != "node.exe"
            && !relative.contains("..")
        {
            let target = folder.join(relative);
            if !targets.contains(&target) {
                targets.push(target);
            }
        }
        from = start + length;
    }
    let [target] = targets.as_slice() else {
        return None;
    };
    if !target.is_file() {
        return None;
    }
    if has_executable_extension(target) {
        return Some((target.clone(), Vec::new()));
    }
    let local_node = folder.join("node.exe");
    let node = if local_node.is_file() {
        local_node
    } else {
        on_path("node", search)?
    };
    Some((node, vec![target.as_os_str().to_owned()]))
}

/// The directories of the fallback list of the CLI discovery, after
/// `~/.local/bin`: the folder of the global packages of npm, and the folder
/// of Node.js.
pub fn cli_fallback_dirs() -> Vec<PathBuf> {
    let mut dirs = Vec::new();
    if let Some(roaming) = std::env::var_os("APPDATA").filter(|value| !value.is_empty()) {
        dirs.push(PathBuf::from(roaming).join("npm"));
    }
    if let Some(programs) = std::env::var_os("ProgramFiles").filter(|value| !value.is_empty()) {
        dirs.push(PathBuf::from(programs).join("nodejs"));
    }
    dirs
}

/// Gives the child no console window. It leads no group: only
/// [`spawn_group_leader`] makes a job.
pub fn new_process_group(command: &mut tokio::process::Command) {
    command.creation_flags(CREATE_NO_WINDOW);
}

#[cfg(any(test, feature = "test-support"))]
/// The exit code and the signal of a child that the stop procedure killed.
pub const KILLED_EXIT: (Option<i32>, Option<i32>) = (Some(137), None);

#[cfg(any(test, feature = "test-support"))]
/// Windows has no session of a process.
pub fn session_id(pid: u32) -> Option<u32> {
    let _ = pid;
    None
}

#[cfg(any(test, feature = "test-support"))]
/// Gives a file or a directory the access that the permission bits `mode`
/// name, as far as Windows has it. With a bit for the group or for others
/// (`mode & 0o077`), each user can read: [`mode_of`] then gives 0644 or
/// 0755. With no such bit, the file gets the private list. The execute bits
/// have no meaning: each file with an executable extension can start. Tests
/// make a file that is not private with it, and call it for each fake CLI.
pub fn set_mode(path: &Path, mode: u32) -> std::io::Result<()> {
    let file = open_for_security(path, true)?;
    let meta = file.metadata()?;
    if meta.file_type().is_symlink() {
        return Err(std::io::Error::new(
            std::io::ErrorKind::InvalidInput,
            "a link, not a file",
        ));
    }
    let access = if mode & 0o077 == 0 {
        Access::Private
    } else {
        Access::ReadableByAll
    };
    AccessList::new(access, meta.is_dir())?.set_on(file.as_raw_handle())
}

#[cfg(any(test, feature = "test-support"))]
/// The permission bits that Unix would show: 0600 or 0700 for a file or a
/// directory with the private access control list, and 0644 or 0755 for
/// each other one. Tests check the private files with it.
pub fn mode_of(path: &Path) -> std::io::Result<u32> {
    let file = open_for_security(path, false)?;
    let directory = file.metadata()?.is_dir();
    Ok(match (handle_is_private(file.as_raw_handle()), directory) {
        (true, true) => 0o700,
        (true, false) => 0o600,
        (false, true) => 0o755,
        (false, false) => 0o644,
    })
}

#[cfg(any(test, feature = "test-support"))]
/// Makes a link to the directory `target` at `link`, in the form that each
/// user can make: a junction. A symbolic link needs the developer mode of
/// Windows or an administrator, so an agent on a normal machine makes a
/// junction. Tests of a link to a folder use it, so that they run on each
/// machine. `mklink` is a command of the command interpreter.
#[cfg(any(test, feature = "test-support"))]
pub fn dir_link(target: &Path, link: &Path) -> std::io::Result<()> {
    // `mklink` reads `/` as the start of an option: both paths get `\`.
    let target = std::path::absolute(target)?;
    let link = std::path::absolute(link)?;
    let interpreter = std::env::var_os("SystemRoot")
        .map_or_else(|| PathBuf::from(r"C:\Windows"), PathBuf::from)
        .join("System32")
        .join("cmd.exe");
    let status = std::process::Command::new(interpreter)
        .args(["/d", "/c", "mklink", "/J"])
        .arg(link)
        .arg(target)
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .status()?;
    if status.success() {
        Ok(())
    } else {
        Err(std::io::Error::other("cannot make the junction"))
    }
}

/// Makes a symbolic link at `link` to `target`. Tests use it. It needs the
/// developer mode of Windows or an administrator.
pub fn symlink(target: &Path, link: &Path) -> std::io::Result<()> {
    let resolved = link
        .parent()
        .map_or_else(|| target.to_path_buf(), |parent| parent.join(target));
    if resolved.is_dir() {
        std::os::windows::fs::symlink_dir(target, link)
    } else {
        std::os::windows::fs::symlink_file(target, link)
    }
}

// ---------------------------------------------------------------------------
// The handle of the watchdog pipe and the exit events of the console.

/// Makes the handle not inheritable if it is, so that no child that starts
/// later gets a copy. The standard library makes each pipe that way. This is
/// a check that does not depend on that.
///
/// # Errors
///
/// Returns the error of the system call.
#[allow(unsafe_code)]
pub fn ensure_close_on_exec(handle: impl AsHandle) -> std::io::Result<()> {
    let raw = handle.as_handle().as_raw_handle();
    let mut flags = 0u32;
    // SAFETY: `handle` borrows the handle, so it is open.
    if unsafe { GetHandleInformation(raw, &raw mut flags) } == 0 {
        return Err(std::io::Error::last_os_error());
    }
    if flags & HANDLE_FLAG_INHERIT == 0 {
        return Ok(());
    }
    // SAFETY: as above.
    if unsafe { SetHandleInformation(raw, HANDLE_FLAG_INHERIT, 0) } == 0 {
        return Err(std::io::Error::last_os_error());
    }
    Ok(())
}

/// The write end of the pipe of [`exit_signal_pipe`].
static EXIT_EVENT_PIPE: OnceLock<Mutex<std::io::PipeWriter>> = OnceLock::new();

/// The time that the handler keeps a close event of the console, so that the
/// reader can stop the children. Windows ends the process when the handler
/// of a close event returns, and after 5 s at the latest.
const CLOSE_EVENT_WAIT: std::time::Duration = std::time::Duration::from_millis(4500);

/// The byte that the handler writes for a console event, and if the handler
/// must wait after it: the number of the Unix signal with the same meaning.
/// 2 (`SIGINT`) for Ctrl+C and Ctrl+Break, with no wait. 1 (`SIGHUP`) for
/// the close of the console, a logoff and a shutdown, with the wait: Windows
/// ends the process when the handler of such an event returns.
fn console_event_signal(event: u32) -> (u8, bool) {
    match event {
        CTRL_C_EVENT | CTRL_BREAK_EVENT => (2, false),
        other => (1, other >= CTRL_CLOSE_EVENT),
    }
}

/// The handler of the console events. Windows calls it on a new thread, so
/// it can lock and write. It writes the byte of [`console_event_signal`].
#[allow(unsafe_code)]
unsafe extern "system" fn on_console_event(event: u32) -> i32 {
    use std::io::Write;
    let (signal, wait) = console_event_signal(event);
    if let Some(pipe) = EXIT_EVENT_PIPE.get() {
        let _ = pipe
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .write_all(&[signal]);
    }
    if wait {
        std::thread::sleep(CLOSE_EVENT_WAIT);
    }
    1
}

/// Installs a handler for the exit events of the console (Ctrl+C,
/// Ctrl+Break, the close of the console, a logoff, a shutdown), and returns
/// the read end of a pipe. For each event, the handler writes one byte with
/// the number of the Unix signal of the same meaning. The caller reads the
/// pipe on a thread of its own. After this call these events no longer end
/// the process: the reader must end it. An app with no console gets no
/// event: the window system ends it through the exit events of the app.
///
/// It works one time for each process.
///
/// # Errors
///
/// Returns an error when the pipe or the handler cannot be made, or
/// `AlreadyExists` on a second call.
#[allow(unsafe_code)]
pub fn exit_signal_pipe() -> std::io::Result<std::fs::File> {
    let (read, write) = std::io::pipe()?;
    ensure_close_on_exec(&read)?;
    ensure_close_on_exec(&write)?;
    if EXIT_EVENT_PIPE.set(Mutex::new(write)).is_err() {
        return Err(std::io::Error::new(
            std::io::ErrorKind::AlreadyExists,
            "the exit signal pipe exists",
        ));
    }
    // SAFETY: the handler is a function that lives as long as the process.
    if unsafe { SetConsoleCtrlHandler(Some(on_console_event), 1) } == 0 {
        return Err(std::io::Error::last_os_error());
    }
    Ok(std::fs::File::from(OwnedHandle::from(read)))
}

/// The updater (`docs/design-updater.md`, section 6): `Ok(true)` when the
/// user can write `path`, `Ok(false)` when the system refuses it. The same
/// function as in `unix.rs`.
///
/// Windows has no `access(W_OK)` that reads the access control list. So the
/// function opens `path` with the rights to write data and to append data,
/// and closes it at once: for a folder these are the rights to make a file
/// and a folder in it. The open asks the system the same question as a
/// write, writes nothing and changes no time of the file.
///
/// # Errors
///
/// An error of the kind `ReadOnlyFilesystem` when the volume is write
/// protected. Another error of the open, for example `NotFound`, or a
/// sharing violation for a program that runs.
pub fn can_write(path: &Path) -> std::io::Result<bool> {
    use windows_sys::Win32::Foundation::{ERROR_ACCESS_DENIED, ERROR_WRITE_PROTECT};
    use windows_sys::Win32::Storage::FileSystem::FILE_APPEND_DATA;
    let opened = std::fs::OpenOptions::new()
        .access_mode(FILE_WRITE_DATA | FILE_APPEND_DATA)
        .custom_flags(FILE_FLAG_BACKUP_SEMANTICS)
        .open(path);
    match opened {
        Ok(_) => Ok(true),
        Err(error) => match error
            .raw_os_error()
            .and_then(|code| u32::try_from(code).ok())
        {
            Some(ERROR_ACCESS_DENIED) => Ok(false),
            Some(ERROR_WRITE_PROTECT) => Err(std::io::Error::new(
                std::io::ErrorKind::ReadOnlyFilesystem,
                error,
            )),
            _ => Err(error),
        },
    }
}

/// The rights that let an account rename or remove an entry, remove an
/// entry from a folder, or change the access or the owner.
const RENAME_RIGHTS: u32 = windows_sys::Win32::Storage::FileSystem::DELETE
    | windows_sys::Win32::Storage::FileSystem::FILE_DELETE_CHILD
    | WRITE_DAC
    | windows_sys::Win32::Storage::FileSystem::WRITE_OWNER
    | windows_sys::Win32::Foundation::GENERIC_ALL;

/// [`RENAME_RIGHTS`], and the rights that let an account write the entry or
/// add an entry to the folder.
const CHANGE_RIGHTS: u32 = RENAME_RIGHTS
    | FILE_WRITE_DATA // also FILE_ADD_FILE
    | windows_sys::Win32::Storage::FileSystem::FILE_APPEND_DATA // also FILE_ADD_SUBDIRECTORY
    | GENERIC_WRITE;

/// The security identifier of `NT SERVICE\TrustedInstaller`, the owner of
/// the folders of the system (`C:\` on Windows 10 and 11). A service
/// identifier is `S-1-5-80-` and the SHA-1 of the upper-case service name
/// in UTF-16LE, as five little-endian numbers. A test compares it with the
/// identifier that Windows gives for the name.
const TRUSTED_INSTALLER: &str = "S-1-5-80-956008885-3418522649-1831038044-1853292631-2271478464";

/// A security identifier that the system made from text.
struct SidFromText(PSID);

impl SidFromText {
    #[allow(unsafe_code)]
    fn new(text: &str) -> std::io::Result<Self> {
        use windows_sys::Win32::Security::Authorization::ConvertStringSidToSidW;
        let text = wide(std::ffi::OsStr::new(text));
        let mut sid: PSID = std::ptr::null_mut();
        // SAFETY: `text` ends with a NUL, and `sid` is a valid place for the
        // pointer.
        if unsafe { ConvertStringSidToSidW(text.as_ptr(), &raw mut sid) } == 0 {
            return Err(std::io::Error::last_os_error());
        }
        Ok(Self(sid))
    }
}

impl Drop for SidFromText {
    #[allow(unsafe_code)]
    fn drop(&mut self) {
        // SAFETY: the system made the identifier with `LocalAlloc`.
        unsafe {
            LocalFree(self.0);
        }
    }
}

/// The updater (`docs/design-updater.md`, section 6, "Other accounts"): why
/// an account other than the user of the core can change the entry `path`
/// or put another entry at its name, or `None`. The same function as in
/// `unix.rs`. The trusted accounts are the user, the system account, the
/// administrators group and `TrustedInstaller` (and `CREATOR OWNER` and
/// `OWNER RIGHTS`, which stand for an owner that is itself trusted). The
/// rules, for the entry and each folder above it:
///
/// - No link and no junction.
/// - A trusted owner (an owner can always change the access list).
/// - A list of access; no list gives access to each account.
/// - For the entry and its folder: no allowed entry of the list gives
///   another account a right of [`CHANGE_RIGHTS`], also an entry that only
///   new files and folders inherit (the installer writes new files in the
///   folder of the program).
/// - For each higher folder: no allowed entry that applies to the folder
///   itself gives another account a right of [`RENAME_RIGHTS`]. Another
///   account may add a new folder there (as each user can in `C:\`), but
///   not rename or remove the folder below.
/// - An allowed entry of another type (an object or a callback entry) is
///   a reason. A deny entry is ignored, so a list can be refused that a
///   full check would permit.
///
/// # Errors
///
/// `InvalidInput` for a path that is not absolute or that has `..`. The
/// error of the open of a part of the path.
pub fn others_can_change(path: &Path) -> std::io::Result<Option<String>> {
    use std::path::Component;
    if !path.is_absolute() || path.components().any(|part| part == Component::ParentDir) {
        return Err(std::io::Error::new(
            std::io::ErrorKind::InvalidInput,
            "the path must be absolute, with no `..`",
        ));
    }
    let user = token_user()?;
    let installer = SidFromText::new(TRUSTED_INSTALLER)?;
    for (depth, part) in path.ancestors().enumerate() {
        let file = open_for_security(part, false)?;
        let shown = part.display();
        if file.metadata()?.file_type().is_symlink() {
            return Ok(Some(format!("{shown} is a link")));
        }
        let near = depth < 2;
        let rights = if near { CHANGE_RIGHTS } else { RENAME_RIGHTS };
        let found = untrusted_access(
            file.as_raw_handle(),
            user_sid(&user),
            installer.0,
            rights,
            near,
        );
        if let Some(reason) = found {
            return Ok(Some(format!("{shown}: {reason}")));
        }
    }
    Ok(None)
}

/// Why the owner or the access list of the handle lets an account that is
/// not trusted change the entry (the rules of [`others_can_change`]), or
/// `None`.
#[allow(unsafe_code)]
fn untrusted_access(
    handle: HANDLE,
    user: PSID,
    installer: PSID,
    rights: u32,
    inherited_too: bool,
) -> Option<String> {
    use windows_sys::Win32::Security::{
        INHERIT_ONLY_ACE, WinCreatorOwnerRightsSid, WinCreatorOwnerSid,
    };
    /// The types of an allowed entry (`ACCESS_ALLOWED_ACE_TYPE`) and of each
    /// deny entry (`ACCESS_DENIED_ACE_TYPE`, `.._OBJECT_ACE_TYPE`,
    /// `.._CALLBACK_ACE_TYPE`, `.._CALLBACK_OBJECT_ACE_TYPE`), as in
    /// `windows-sys` 0.61.2, `Win32::System::SystemServices` (a feature that
    /// the app does not turn on).
    const ALLOWED: u8 = 0;
    const DENIED: [u8; 4] = [1, 6, 10, 12];
    let mut owner: PSID = std::ptr::null_mut();
    let mut dacl: *mut ACL = std::ptr::null_mut();
    let mut descriptor: PSECURITY_DESCRIPTOR = std::ptr::null_mut();
    // SAFETY: each pointer is valid for the call. The owner and the list
    // point into `descriptor`, which lives until `LocalFree`.
    let code = unsafe {
        GetSecurityInfo(
            handle,
            SE_FILE_OBJECT,
            OWNER_SECURITY_INFORMATION | DACL_SECURITY_INFORMATION,
            &raw mut owner,
            std::ptr::null_mut(),
            &raw mut dacl,
            std::ptr::null_mut(),
            &raw mut descriptor,
        )
    };
    if code != 0 {
        return Some(format!("the system does not give its access list ({code})"));
    }
    // SAFETY: each identifier here is valid while `descriptor`, the token
    // buffer of the caller and `installer` live.
    let trusted = |sid: PSID| unsafe {
        EqualSid(sid, user) != 0
            || EqualSid(sid, installer) != 0
            || IsWellKnownSid(sid, WinLocalSystemSid) != 0
            || IsWellKnownSid(sid, WinBuiltinAdministratorsSid) != 0
            || IsWellKnownSid(sid, WinCreatorOwnerSid) != 0
            || IsWellKnownSid(sid, WinCreatorOwnerRightsSid) != 0
    };
    let mut reason = None;
    if owner.is_null() || !trusted(owner) {
        reason = Some("another account owns it".to_owned());
    } else if dacl.is_null() {
        reason = Some("it has no access list".to_owned());
    } else {
        // SAFETY: `dacl` is a valid list in `descriptor`.
        let count = u32::from(unsafe { (*dacl).AceCount });
        for index in 0..count {
            let mut ace: *mut c_void = std::ptr::null_mut();
            // SAFETY: `index` is below the count of the list.
            if unsafe { GetAce(dacl, index, &raw mut ace) } == 0 {
                reason = Some("the system does not give an access entry".to_owned());
                break;
            }
            // SAFETY: each entry starts with an `ACE_HEADER`.
            let header = unsafe { &*ace.cast::<ACE_HEADER>() };
            if DENIED.contains(&header.AceType) {
                continue;
            }
            if header.AceType != ALLOWED {
                reason = Some(format!("it has an access entry of type {}", header.AceType));
                break;
            }
            if u32::from(header.AceFlags) & INHERIT_ONLY_ACE != 0 && !inherited_too {
                continue;
            }
            // SAFETY: an allowed entry is an `ACCESS_ALLOWED_ACE`, and its
            // identifier starts at `SidStart`.
            let (mask, sid) = unsafe {
                let allowed = ace.cast::<ACCESS_ALLOWED_ACE>();
                (
                    (*allowed).Mask,
                    (&raw mut (*allowed).SidStart).cast::<c_void>(),
                )
            };
            if mask & rights != 0 && !trusted(sid) {
                reason = Some(format!("another account has the rights {mask:#x}"));
                break;
            }
        }
    }
    // SAFETY: the system made `descriptor` with `LocalAlloc`.
    unsafe {
        LocalFree(descriptor);
    }
    reason
}

/// The updater (`docs/design-updater.md`, sections 6.3 and 6.4): Windows
/// has no AppImage. The same function as in `unix.rs`.
///
/// # Errors
///
/// Always an error of the kind `Unsupported`.
pub fn start_app_image(path: &Path) -> std::io::Result<()> {
    let _ = path;
    Err(std::io::Error::new(
        std::io::ErrorKind::Unsupported,
        "an AppImage does not run on Windows",
    ))
}

#[cfg(test)]
mod tests {
    use std::process::Stdio;
    use std::time::{Duration, Instant};

    use super::super::{check, descendants};
    use super::*;

    /// A program that each Windows has and that waits: `ping` of the loopback
    /// address, one echo each second.
    fn waiting_command(seconds: u32) -> tokio::process::Command {
        let mut command = tokio::process::Command::new(system_program("ping.exe"));
        command
            .args(["-n", &seconds.to_string(), "127.0.0.1"])
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .kill_on_drop(true);
        command
    }

    fn system_program(name: &str) -> PathBuf {
        PathBuf::from(std::env::var_os("SystemRoot").expect("SystemRoot is set"))
            .join("System32")
            .join(name)
    }

    fn wait_until(what: &str, mut done: impl FnMut() -> bool) {
        let deadline = Instant::now() + Duration::from_secs(10);
        while !done() {
            assert!(Instant::now() < deadline, "timeout: {what}");
            std::thread::sleep(Duration::from_millis(10));
        }
    }

    #[test]
    fn facts_of_the_own_process_are_found() {
        let me = facts(std::process::id()).unwrap();
        assert_eq!(me.pid, std::process::id());
        assert!(me.started_at_us > 0);
        assert_eq!(me.pgid, 0, "the core leads no job of its own");
        assert_eq!(check(&me.identity()), IdentityCheck::Same);
        assert_eq!(check_known(&me.identity()), Some(IdentityCheck::Same));
    }

    #[test]
    fn a_wrong_start_time_is_a_reused_pid_and_gets_no_end() {
        let me = facts(std::process::id()).unwrap();
        let other = ProcessIdentity {
            pid: me.pid,
            started_at_us: me.started_at_us + 1,
        };
        assert_eq!(check(&other), IdentityCheck::Reused);
        assert!(!signal(&other, Signal::Kill));
        assert!(!signal(&me.identity(), Signal::Kill), "never the core");
        assert!(facts(0).is_none());
    }

    #[tokio::test]
    async fn a_group_leader_is_in_a_job_and_the_job_end_stops_its_tree() {
        // `cmd /c ping` : the leader starts a child of its own.
        let mut command = tokio::process::Command::new(system_program("cmd.exe"));
        command
            .args([
                "/d",
                "/c",
                &format!("{} -n 30 127.0.0.1", system_program("ping.exe").display()),
            ])
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .kill_on_drop(true);
        let mut child = spawn_group_leader(&mut command).unwrap();
        let pid = child.id().unwrap();
        let leader = facts(pid).unwrap();
        assert_eq!(leader.pgid, pid, "the child leads its job");
        assert_eq!(leader.ppid, std::process::id());
        wait_until("the leader has a child", || {
            !descendants(&leader.identity()).is_empty()
        });
        let tree = descendants(&leader.identity());
        let members = group_members(&leader.identity(), pid);
        assert!(members.contains(&leader.identity()));
        for process in &tree {
            assert!(members.contains(process), "a descendant is in the job");
        }
        assert!(
            !signal(&leader.identity(), Signal::Term),
            "no graceful signal"
        );
        assert_eq!(check(&leader.identity()), IdentityCheck::Same);
        assert!(signal_group(&leader.identity(), pid, Signal::Kill));
        wait_until("the tree is gone", || {
            check(&leader.identity()) == IdentityCheck::Gone
                && tree.iter().all(|p| check(p) == IdentityCheck::Gone)
        });
        // Not reaped: the pid is still the pid of the child, and it is gone.
        assert!(facts(pid).is_none(), "an exited child counts as gone");
        assert_eq!(check_known(&leader.identity()), Some(IdentityCheck::Gone));
        wait_until("the job is empty", || {
            !signal_unreaped_group(&child, Signal::Kill)
        });
        let status = child.wait().await.unwrap();
        assert_eq!(status.code(), Some(137));
        assert_eq!(exit_signal(&status), None);
    }

    #[tokio::test]
    async fn the_handle_of_an_exited_leader_stops_the_rest_of_its_job() {
        // The leader starts a child that lives on, and exits itself.
        let mut command = tokio::process::Command::new(system_program("cmd.exe"));
        command
            .args([
                "/d",
                "/c",
                &format!(
                    "start /b {} -n 30 127.0.0.1 >nul",
                    system_program("ping.exe").display()
                ),
            ])
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .kill_on_drop(true);
        let mut child = spawn_group_leader(&mut command).unwrap();
        let pid = child.id().unwrap();
        wait_until("the leader exited", || facts(pid).is_none());
        // `facts` takes the lock of the jobs: release it first.
        let in_job = {
            let jobs = jobs();
            pids_in_job(jobs.get(&pid).unwrap().handle.as_raw_handle())
        };
        let rest: Vec<u32> = in_job
            .into_iter()
            .filter(|member| facts(*member).is_some())
            .collect();
        assert!(!rest.is_empty(), "a member of the job outlives the leader");
        wait_until("the job is empty", || {
            !signal_unreaped_group(&child, Signal::Kill)
        });
        for member in rest {
            wait_until("the member is gone", || facts(member).is_none());
        }
        child.wait().await.unwrap();
    }

    /// Replaces the handle of the job of `pid` in the list by one with only
    /// the right `access`. It is then the only handle of the job.
    #[allow(unsafe_code)]
    fn reduce_job_access(pid: u32, access: u32) {
        use windows_sys::Win32::Foundation::DuplicateHandle;
        let mut jobs = jobs();
        let job = jobs.get_mut(&pid).unwrap();
        let mut raw: HANDLE = std::ptr::null_mut();
        // SAFETY: each handle is open, and `raw` is a valid place for the
        // new handle.
        let made = unsafe {
            DuplicateHandle(
                GetCurrentProcess(),
                job.handle.as_raw_handle(),
                GetCurrentProcess(),
                &raw mut raw,
                access,
                0,
                0,
            )
        };
        assert_ne!(made, 0);
        // SAFETY: `raw` is a new handle that nothing else owns.
        job.handle = unsafe { OwnedHandle::from_raw_handle(raw) };
    }

    /// Issue #480: the system does not give the count of a job (here the
    /// handle in the list has no right to query). The next start then keeps
    /// the job, so the live child of the job still runs.
    #[tokio::test]
    async fn a_job_whose_count_is_unknown_stays_and_its_child_lives() {
        /// `JOB_OBJECT_TERMINATE`, with no `JOB_OBJECT_QUERY`.
        const TERMINATE_ONLY: u32 = 0x0008;
        let mut first = spawn_group_leader(&mut waiting_command(60)).unwrap();
        let pid = first.id().unwrap();
        let leader = facts(pid).unwrap().identity();
        reduce_job_access(pid, TERMINATE_ONLY);
        assert!(active_in_job(jobs().get(&pid).unwrap().handle.as_raw_handle()).is_err());
        let mut second = spawn_group_leader(&mut waiting_command(60)).unwrap();
        // A child of a dropped job ends some ms after the drop.
        tokio::time::sleep(Duration::from_millis(500)).await;
        assert_eq!(check(&leader), IdentityCheck::Same, "the first child runs");
        assert!(child_runs(&first));
        assert!(jobs().contains_key(&pid), "its job stays in the list");
        // The stop still ends the job, and it says "not empty" with no count.
        assert!(signal_unreaped_group(&first, Signal::Kill));
        assert_eq!(first.wait().await.unwrap().code(), Some(137));
        assert!(!child_runs(&first));
        jobs().remove(&pid);
        wait_until("the second job is empty", || {
            !signal_unreaped_group(&second, Signal::Kill)
        });
        second.wait().await.unwrap();
    }

    /// Runs `work` with no privilege on this thread. An administrator (the CI
    /// runner) can have the debug privilege, which opens each process, also
    /// against its access list.
    #[allow(unsafe_code)]
    fn with_no_privilege<T>(work: impl FnOnce() -> T) -> T {
        use windows_sys::Win32::Security::{
            AdjustTokenPrivileges, ImpersonateSelf, RevertToSelf, SecurityImpersonation,
            TOKEN_ADJUST_PRIVILEGES,
        };
        use windows_sys::Win32::System::Threading::{GetCurrentThread, OpenThreadToken};
        let mut raw: HANDLE = std::ptr::null_mut();
        // SAFETY: each pointer is valid for its call. The thread gets a copy
        // of the token of the process, and only that copy changes.
        let token = unsafe {
            assert_ne!(ImpersonateSelf(SecurityImpersonation), 0);
            assert_ne!(
                OpenThreadToken(
                    GetCurrentThread(),
                    TOKEN_ADJUST_PRIVILEGES | TOKEN_QUERY,
                    1,
                    &raw mut raw,
                ),
                0
            );
            OwnedHandle::from_raw_handle(raw)
        };
        // SAFETY: the token is open, and no new state is given.
        let disabled = unsafe {
            AdjustTokenPrivileges(
                token.as_raw_handle(),
                1,
                std::ptr::null(),
                0,
                std::ptr::null_mut(),
                std::ptr::null_mut(),
            )
        };
        let result = work();
        // SAFETY: the thread goes back to the token of the process.
        assert_ne!(unsafe { RevertToSelf() }, 0);
        assert_ne!(disabled, 0);
        result
    }

    /// Issue #480: Windows does not open the process of a live child again
    /// (here its access list is empty). `facts` then gives nothing, but the
    /// child runs, and its handle says so.
    #[tokio::test]
    #[allow(unsafe_code)]
    async fn a_child_that_cannot_be_opened_again_still_runs() {
        use windows_sys::Win32::Security::Authorization::SE_KERNEL_OBJECT;
        let mut child = spawn_group_leader(&mut waiting_command(60)).unwrap();
        let pid = child.id().unwrap();
        // An access list with no entry: only a privilege opens the process.
        let text = wide(std::ffi::OsStr::new("D:P"));
        let mut descriptor: PSECURITY_DESCRIPTOR = std::ptr::null_mut();
        let mut dacl: *mut ACL = std::ptr::null_mut();
        let (mut present, mut defaulted) = (0, 0);
        // SAFETY: each pointer is valid for its call, the handle of the
        // child is open, and the list lives until the end of the block.
        unsafe {
            assert_ne!(
                ConvertStringSecurityDescriptorToSecurityDescriptorW(
                    text.as_ptr(),
                    1,
                    &raw mut descriptor,
                    std::ptr::null_mut(),
                ),
                0
            );
            let list = AccessList { descriptor };
            assert_ne!(
                GetSecurityDescriptorDacl(
                    list.descriptor,
                    &raw mut present,
                    &raw mut dacl,
                    &raw mut defaulted,
                ),
                0
            );
            assert!(present != 0 && !dacl.is_null());
            let code = SetSecurityInfo(
                child.raw_handle().unwrap(),
                SE_KERNEL_OBJECT,
                DACL_SECURITY_INFORMATION,
                std::ptr::null_mut(),
                std::ptr::null_mut(),
                dacl,
                std::ptr::null(),
            );
            assert_eq!(code, 0);
        }
        let seen = with_no_privilege(|| (facts(pid), child_runs(&child)));
        assert_eq!(seen, (None, true), "the open fails, and the child runs");
        wait_until("the job is empty", || {
            !signal_unreaped_group(&child, Signal::Kill)
        });
        child.wait().await.unwrap();
        assert!(!child_runs(&child));
    }

    /// The end of a job fails each time (here the handle in the list has no
    /// right to end it). At the limit the core closes the job, and "kill on
    /// close" ends the member: the core does not give up a live process.
    #[tokio::test]
    async fn a_job_that_does_not_end_at_the_limit_is_closed_and_its_member_ends() {
        /// `JOB_OBJECT_QUERY`, with no `JOB_OBJECT_TERMINATE`.
        const QUERY_ONLY: u32 = 0x0004;
        let mut child = spawn_group_leader(&mut waiting_command(60)).unwrap();
        let pid = child.id().unwrap();
        reduce_job_access(pid, QUERY_ONLY);
        assert!(signal_unreaped_group(&child, Signal::Kill));
        assert!(child_runs(&child), "the end of the job fails");
        crate::process::group::kill_group_after_leader(
            &child,
            Some(Duration::ZERO),
            Duration::from_millis(1),
        )
        .await;
        tokio::time::timeout(Duration::from_secs(5), child.wait())
            .await
            .expect("the member of the closed job runs")
            .unwrap();
        assert!(!jobs().contains_key(&pid));
    }

    #[tokio::test]
    async fn signal_ends_one_process_after_the_identity_check() {
        let mut child = waiting_command(30).spawn().unwrap();
        let identity = facts(child.id().unwrap()).unwrap().identity();
        assert_eq!(facts(identity.pid).unwrap().pgid, 0, "no job, no group");
        assert!(!signal_group(&identity, identity.pid, Signal::Kill));
        assert!(signal(&identity, Signal::Kill));
        assert_eq!(child.wait().await.unwrap().code(), Some(137));
        assert!(
            !signal(&identity, Signal::Kill),
            "a gone process gets no end"
        );
    }

    #[test]
    fn private_files_and_directories_have_the_private_list() {
        let temp = tempfile::tempdir().unwrap();
        let dir = temp.path().join("private");
        create_private_dir(&dir).unwrap();
        assert!(is_own_private_dir(&dir));
        assert_eq!(mode_of(&dir).unwrap(), 0o700);
        assert!(create_private_dir(&dir).is_err(), "the directory exists");

        let file = dir.join("token.json");
        write_private_file(&file, b"secret").unwrap();
        assert_eq!(mode_of(&file).unwrap(), 0o600);
        assert_eq!(read_regular_file(&file, 16).unwrap(), b"secret");
        assert!(read_regular_file(&file, 3).is_err(), "too large");
        assert!(
            write_private_file(&file, b"again").is_err(),
            "the file exists"
        );
        // A new file in the private directory gets its list.
        let plain = dir.join("plain.txt");
        std::fs::write(&plain, b"x").unwrap();
        assert_eq!(mode_of(&plain).unwrap(), 0o600);

        let nested = temp.path().join("a").join("b");
        create_private_dir_all(&nested).unwrap();
        create_private_dir_all(&nested).unwrap();
        assert!(is_own_private_dir(&nested));
        assert!(is_own_private_dir(&temp.path().join("a")));

        let database = temp.path().join("app.db");
        prepare_private_database(&database).unwrap();
        assert_eq!(mode_of(&database).unwrap(), 0o600);
        let lock = temp.path().join("lock");
        open_private_lock_file(&lock).unwrap();
        assert_eq!(mode_of(&lock).unwrap(), 0o600);
        let log = temp.path().join("log");
        {
            use std::io::Write;
            let mut log_file = open_private_append_file(&log).unwrap();
            log_file.write_all(b"a").unwrap();
            let mut again = open_private_append_file(&log).unwrap();
            again.write_all(b"b").unwrap();
        }
        assert_eq!(std::fs::read(&log).unwrap(), b"ab");
        assert_eq!(mode_of(&log).unwrap(), 0o600);
        assert!(!is_own_private_dir(&file), "a file is not a directory");
    }

    #[test]
    fn a_path_has_its_lower_case_and_its_verbatim_spellings() {
        assert_eq!(
            other_spellings(r"C:\Users\Me\Repo"),
            [
                r"c:\users\me\repo",
                r"\\?\C:\Users\Me\Repo",
                r"\\?\c:\users\me\repo"
            ]
        );
        // No spelling comes twice, and never the path itself.
        assert_eq!(other_spellings(r"c:\repo"), [r"\\?\c:\repo"]);
        assert_eq!(other_spellings(r"\\?\c:\repo"), [] as [&str; 0]);
        assert_eq!(other_spellings(r"\\?\C:\Repo"), [r"\\?\c:\repo"]);
        assert_eq!(
            other_spellings(r"\\Server\Share\x"),
            [
                r"\\server\share\x",
                r"\\?\UNC\Server\Share\x",
                r"\\?\unc\server\share\x"
            ]
        );
        // A path with no drive has no verbatim form.
        assert_eq!(other_spellings("/work/Repo"), ["/work/repo"]);
        assert_eq!(other_spellings("/work/repo"), [] as [&str; 0]);
        // Issue #450: a letter that is not ASCII gets the lower-case forms
        // of Unicode too, also in the verbatim form.
        assert_eq!(
            other_spellings(r"C:\Users\Jürgen\Ärger"),
            [
                r"c:\users\jürgen\Ärger",
                r"c:\users\jürgen\ärger",
                r"\\?\C:\Users\Jürgen\Ärger",
                r"\\?\c:\users\jürgen\Ärger",
                r"\\?\c:\users\jürgen\ärger"
            ]
        );
        assert_eq!(uncertain_spelling_letter(r"C:\Users\Jürgen\Ärger"), None);
        assert_eq!(uncertain_spelling_letter(r"C:\Users\Weiß"), None);
        assert_eq!(uncertain_spelling_letter("C:\\\u{1C90}"), Some('\u{1C90}'));
    }

    /// The byte of each console event, and the wait: only the events that
    /// end the process when the handler returns have the wait.
    #[test]
    fn each_console_event_gives_the_number_of_its_signal() {
        use windows_sys::Win32::System::Console::{CTRL_LOGOFF_EVENT, CTRL_SHUTDOWN_EVENT};
        assert_eq!(console_event_signal(CTRL_C_EVENT), (2, false));
        assert_eq!(console_event_signal(CTRL_BREAK_EVENT), (2, false));
        assert_eq!(console_event_signal(CTRL_CLOSE_EVENT), (1, true));
        assert_eq!(console_event_signal(CTRL_LOGOFF_EVENT), (1, true));
        assert_eq!(console_event_signal(CTRL_SHUTDOWN_EVENT), (1, true));
    }

    /// A new private file and a new private directory do not take the list
    /// of their folder, also in a folder that each user can read. And
    /// `set_mode` gives and takes the read access of each user.
    #[test]
    fn a_private_file_in_a_folder_for_all_users_is_private() {
        let temp = tempfile::tempdir().unwrap();
        let open = temp.path().join("open");
        std::fs::create_dir(&open).unwrap();
        set_mode(&open, 0o755).unwrap();
        assert_eq!(mode_of(&open).unwrap(), 0o755);
        // A plain file takes the list of the folder: each user can read it.
        let plain = open.join("plain");
        std::fs::write(&plain, b"x").unwrap();
        assert_eq!(mode_of(&plain).unwrap(), 0o644);
        let file = open.join("file");
        write_private_file(&file, b"x").unwrap();
        assert_eq!(mode_of(&file).unwrap(), 0o600);
        let dir = open.join("dir");
        create_private_dir(&dir).unwrap();
        assert_eq!(mode_of(&dir).unwrap(), 0o700);
        assert!(is_own_private_dir(&dir));
        let lock = open.join("lock");
        drop(open_private_lock_file(&lock).unwrap());
        assert_eq!(mode_of(&lock).unwrap(), 0o600);
        let log = open.join("log");
        drop(open_private_append_file(&log).unwrap());
        assert_eq!(mode_of(&log).unwrap(), 0o600);
        let database = open.join("db");
        prepare_private_database(&database).unwrap();
        for name in ["db", "db-wal", "db-shm"] {
            assert_eq!(mode_of(&open.join(name)).unwrap(), 0o600, "{name}");
        }
        // A file that exists and is not private becomes private.
        set_mode(&log, 0o644).unwrap();
        assert_eq!(mode_of(&log).unwrap(), 0o644);
        drop(open_private_append_file(&log).unwrap());
        assert_eq!(mode_of(&log).unwrap(), 0o600);
        set_mode(&plain, 0o600).unwrap();
        assert_eq!(mode_of(&plain).unwrap(), 0o600);
        // A long path works as with the standard library.
        let mut long = open.clone();
        for _ in 0..6 {
            long.push("a".repeat(50));
        }
        std::fs::create_dir_all(&long).unwrap();
        let deep = long.join("file");
        write_private_file(&deep, b"x").unwrap();
        assert_eq!(std::fs::read(&deep).unwrap(), b"x");
        create_private_dir(&long.join("dir")).unwrap();
    }

    /// A junction is a link: each user can make one.
    #[test]
    fn a_junction_is_a_link_that_the_private_file_calls_refuse() {
        let temp = tempfile::tempdir().unwrap();
        let target = temp.path().join("target");
        std::fs::create_dir(&target).unwrap();
        let link = temp.path().join("link");
        dir_link(&target, &link).unwrap();
        assert!(std::fs::symlink_metadata(&link).unwrap().is_symlink());
        assert!(!is_own_private_dir(&link));
        assert!(restrict_path(&link).is_err());
        assert!(create_private_dir(&link).is_err());
        assert!(create_private_file(&link).is_err());
        assert!(open_private_lock_file(&link).is_err());
        assert!(open_private_append_file(&link).is_err());
        assert_eq!(std::fs::read_dir(&target).unwrap().count(), 0);
    }

    #[test]
    fn a_device_name_is_reserved() {
        for name in [
            "con", "NUL", "aux", "prn", "com1", "LPT9", "nul.txt", "con ",
        ] {
            assert!(is_reserved_file_name(name), "{name}");
        }
        for name in ["impl", "console", "com", "com10", "null", "lpt", "a-con"] {
            assert!(!is_reserved_file_name(name), "{name}");
        }
        // The system agrees: it makes no folder with such a name.
        let temp = tempfile::tempdir().unwrap();
        assert!(std::fs::create_dir(temp.path().join("impl")).is_ok());
        assert!(
            std::fs::write(temp.path().join("nul"), b"x").is_err()
                || !temp.path().join("nul").is_file()
        );
    }

    #[test]
    fn a_command_script_of_npm_resolves_to_its_program() {
        let temp = tempfile::tempdir().unwrap();
        let bin = temp.path().join("node_modules").join("tool").join("bin");
        std::fs::create_dir_all(&bin).unwrap();
        let program = bin.join("tool.exe");
        std::fs::write(&program, b"MZ").unwrap();
        let shim = temp.path().join("tool.cmd");
        std::fs::write(
            &shim,
            "@ECHO off\r\nSETLOCAL\r\nCALL :find_dp0\r\n\"%dp0%\\node_modules\\tool\\bin\\tool.exe\"   %*\r\n",
        )
        .unwrap();
        assert!(is_executable_file(&shim));
        let search = std::env::var_os("PATH");
        let search = search.as_deref();
        assert_eq!(
            program_command(&shim, search),
            Some((program.clone(), Vec::new()))
        );
        assert_eq!(
            program_command(&program, search),
            Some((program, Vec::new()))
        );
        // A script that runs a script of Node.js starts with `node.exe`.
        let node_shim = temp.path().join("other.cmd");
        let cli = temp
            .path()
            .join("node_modules")
            .join("other")
            .join("cli.js");
        std::fs::create_dir_all(cli.parent().unwrap()).unwrap();
        std::fs::write(&cli, b"//").unwrap();
        std::fs::write(
            &node_shim,
            "IF EXIST \"%dp0%\\node.exe\" (SET \"_prog=%dp0%\\node.exe\")\r\n\"%_prog%\"  \"%dp0%\\node_modules\\other\\cli.js\" %*\r\n",
        )
        .unwrap();
        // With no `node.exe` next to the script, it comes from the `PATH`
        // of the environment of the child, and from no other place.
        assert_eq!(program_command(&node_shim, None), None);
        let elsewhere = temp.path().join("elsewhere");
        std::fs::create_dir(&elsewhere).unwrap();
        std::fs::write(elsewhere.join("node.exe"), b"MZ").unwrap();
        assert_eq!(
            program_command(&node_shim, Some(elsewhere.as_os_str())),
            Some((
                elsewhere.join("node.exe"),
                vec![cli.clone().into_os_string()]
            ))
        );
        // `node.exe` next to the script comes first.
        std::fs::write(temp.path().join("node.exe"), b"MZ").unwrap();
        assert_eq!(
            program_command(&node_shim, Some(elsewhere.as_os_str())),
            Some((temp.path().join("node.exe"), vec![cli.into_os_string()]))
        );
        // A command script of another form has no program: the core never
        // starts a file through the command interpreter.
        let plain = temp.path().join("plain.cmd");
        std::fs::write(&plain, "@echo off\r\necho hello\r\n").unwrap();
        assert_eq!(program_command(&plain, search), None);
        assert!(!is_executable_file(&plain));
        // A target above the folder of the script is not accepted.
        let above = temp.path().join("above.cmd");
        std::fs::write(&above, "\"%dp0%\\..\\tool.exe\" %*\r\n").unwrap();
        assert_eq!(program_command(&above, search), None);
        // A script with a `#!` line starts with its interpreter.
        let script = temp.path().join("fake-cli");
        std::fs::write(&script, "#!/bin/sh\necho hello\n").unwrap();
        if let Some(shell) = script_interpreter(&script, search) {
            assert!(is_executable_file(&script));
            assert_eq!(
                program_command(&script, search),
                Some((shell, vec![script.clone().into_os_string()]))
            );
        }
        // An interpreter that is not installed gives no program.
        let other = temp.path().join("other-cli");
        std::fs::write(&other, "#!/usr/bin/env no-such-interpreter\n").unwrap();
        assert_eq!(program_command(&other, search), None);
        let text = temp.path().join("notes");
        std::fs::write(&text, "plain text\n").unwrap();
        assert!(!is_executable_file(&text));
        assert_eq!(
            executable_names("tool"),
            ["tool.com", "tool.exe", "tool.bat", "tool.cmd", "tool"]
        );
        assert_eq!(executable_names("tool.EXE"), ["tool.EXE"]);
        assert!(!is_executable_file(&temp.path().join("missing.exe")));
    }

    #[test]
    fn a_handle_is_not_inheritable_after_the_check() {
        let (read, _write) = std::io::pipe().unwrap();
        ensure_close_on_exec(&read).unwrap();
        ensure_close_on_exec(&read).unwrap();
        assert_eq!(raise_open_file_limit().unwrap(), None);
        assert!(account_shell().is_none());
    }

    #[test]
    fn can_write_tells_a_refusal_from_a_permission() {
        let temp = tempfile::tempdir().unwrap();
        assert!(can_write(temp.path()).unwrap());
        let file = temp.path().join("file");
        std::fs::write(&file, b"x").unwrap();
        assert!(can_write(&file).unwrap());
        let before = std::fs::metadata(&file).unwrap().modified().unwrap();

        let missing = can_write(&temp.path().join("missing")).unwrap_err();
        assert_eq!(missing.kind(), std::io::ErrorKind::NotFound);

        let mut permissions = std::fs::metadata(&file).unwrap().permissions();
        permissions.set_readonly(true);
        std::fs::set_permissions(&file, permissions.clone()).unwrap();
        assert!(!can_write(&file).unwrap());

        // The check changed nothing.
        assert_eq!(std::fs::read(&file).unwrap(), b"x");
        assert_eq!(
            std::fs::metadata(&file).unwrap().modified().unwrap(),
            before
        );
        #[allow(clippy::permissions_set_readonly_false)]
        permissions.set_readonly(false);
        std::fs::set_permissions(&file, permissions).unwrap();
    }

    #[test]
    fn start_app_image_is_unsupported() {
        let error = start_app_image(Path::new("C:\\New.AppImage")).unwrap_err();
        assert_eq!(error.kind(), std::io::ErrorKind::Unsupported);
    }

    /// Gives the folder or file `path` the list `access`.
    fn set_access(path: &Path, access: Access, directory: bool) {
        let list = AccessList::new(access, directory).unwrap();
        let file = open_for_security(path, true).unwrap();
        list.set_on(file.as_raw_handle()).unwrap();
    }

    /// Review of PR #542, P1-2: each rule of `others_can_change`.
    #[test]
    fn others_can_change_follows_each_rule() {
        let temp = tempfile::tempdir().unwrap();
        // temp / top / folder / program
        let top = temp.path().join("top");
        let folder = top.join("folder");
        std::fs::create_dir_all(&folder).unwrap();
        set_access(&top, Access::Private, true);
        set_access(&folder, Access::Private, true);
        let program = folder.join("ai-chatrooms.exe");
        std::fs::write(&program, b"program").unwrap();
        set_access(&program, Access::Private, false);
        let reason = |path: &Path| others_can_change(path).unwrap();

        // A private place.
        assert_eq!(reason(&program), None);

        // Each account can read: no reason.
        set_access(&program, Access::ReadableByAll, false);
        assert_eq!(reason(&program), None);

        // Each account can change the program, or its folder.
        set_access(&program, Access::ChangeableByAll, false);
        assert!(reason(&program).unwrap().contains("another account has"));
        set_access(&program, Access::Private, false);
        set_access(&folder, Access::ChangeableByAll, true);
        assert!(reason(&program).unwrap().contains("another account has"));
        // Each account can add a folder to the folder of the program: a
        // reason. Two levels up, as in `C:\`: no reason.
        set_access(&folder, Access::AddFolderByAll, true);
        assert!(reason(&program).unwrap().contains("another account has"));
        set_access(&folder, Access::Private, true);
        set_access(&top, Access::AddFolderByAll, true);
        assert_eq!(reason(&program), None);
        // Two levels up, a right to remove the folder below is a reason.
        set_access(&top, Access::ChangeableByAll, true);
        assert!(reason(&program).unwrap().contains("another account has"));
        set_access(&top, Access::Private, true);

        // A relative path, a path with `..`, a missing entry.
        for bad in ["ai-chatrooms.exe", "C:\\Windows\\..\\Windows"] {
            let error = others_can_change(Path::new(bad)).unwrap_err();
            assert_eq!(error.kind(), std::io::ErrorKind::InvalidInput, "{bad}");
        }
        assert!(others_can_change(&folder.join("missing")).is_err());
    }

    /// Review round 2 of PR #542, P1-A: the constant of `TrustedInstaller`
    /// is the identifier that Windows gives for the name.
    #[test]
    #[allow(unsafe_code)]
    fn the_trusted_installer_identifier_is_the_one_of_windows() {
        use windows_sys::Win32::Security::{LookupAccountNameW, SID_NAME_USE};
        let name = wide(std::ffi::OsStr::new(r"NT SERVICE\TrustedInstaller"));
        let mut sid = vec![0u64; 16];
        let mut sid_size = u32::try_from(std::mem::size_of_val(sid.as_slice())).unwrap();
        let mut domain = vec![0u16; 256];
        let mut domain_size = u32::try_from(domain.len()).unwrap();
        let mut kind: SID_NAME_USE = 0;
        // SAFETY: each buffer is valid for its stated size.
        let found = unsafe {
            LookupAccountNameW(
                std::ptr::null(),
                name.as_ptr(),
                sid.as_mut_ptr().cast::<c_void>(),
                &raw mut sid_size,
                domain.as_mut_ptr(),
                &raw mut domain_size,
                &raw mut kind,
            )
        };
        assert_ne!(found, 0, "{}", std::io::Error::last_os_error());
        let constant = SidFromText::new(TRUSTED_INSTALLER).unwrap();
        // SAFETY: both identifiers are valid here.
        let equal = unsafe { EqualSid(sid.as_mut_ptr().cast::<c_void>(), constant.0) };
        assert_ne!(
            equal, 0,
            "TRUSTED_INSTALLER is not the identifier of the name"
        );
    }

    /// The masks of the rule are the rights of `windows-sys` (no number
    /// from memory).
    #[test]
    fn the_masks_of_the_rule_hold_each_right() {
        use windows_sys::Win32::Storage::FileSystem::{
            DELETE, FILE_ALL_ACCESS, FILE_APPEND_DATA, FILE_DELETE_CHILD, FILE_GENERIC_EXECUTE,
            FILE_GENERIC_READ, WRITE_OWNER,
        };
        for right in [DELETE, FILE_DELETE_CHILD, WRITE_DAC, WRITE_OWNER] {
            assert_ne!(RENAME_RIGHTS & right, 0, "{right:#x}");
        }
        for right in [FILE_WRITE_DATA, FILE_APPEND_DATA, GENERIC_WRITE] {
            assert_ne!(CHANGE_RIGHTS & right, 0, "{right:#x}");
            assert_eq!(RENAME_RIGHTS & right, 0, "{right:#x}");
        }
        // Full access is a change; read and execute are not.
        assert_ne!(CHANGE_RIGHTS & FILE_ALL_ACCESS, 0);
        assert_eq!(
            CHANGE_RIGHTS & (FILE_GENERIC_READ | FILE_GENERIC_EXECUTE),
            0
        );
    }
}
