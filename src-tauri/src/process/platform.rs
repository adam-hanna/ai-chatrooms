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

/// The value of `core.hooksPath` for one git run of the app, at which git
/// finds no hook (issue #451). Make it with `no_hooks_dir` directly before
/// the run, and drop it after the end of the run.
///
/// - Unix: `/dev/null`, a device that cannot hold a file.
/// - Windows: a new, empty, private folder in the temporary folder of the
///   system, with a random name. The drop removes it. Windows has no path
///   that can hold no file and that git reads as a folder of hooks: a path
///   such as `/dev/null` is a folder below the install folder of Git for
///   Windows, which a program of the user can change in an install for one
///   user.
#[derive(Debug)]
pub struct NoHooksDir {
    path: std::path::PathBuf,
    /// The app made the folder, and the drop removes it.
    owned: bool,
}

impl NoHooksDir {
    /// The path for `core.hooksPath`.
    pub fn path(&self) -> &std::path::Path {
        &self.path
    }
}

impl Drop for NoHooksDir {
    fn drop(&mut self) {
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
/// paths as text and ignores the letter case (issue #450): the ASCII
/// lower-case form (`str::to_ascii_lowercase`), the lower-case form of
/// Unicode (`str::to_lowercase`, with the final form of the Greek sigma),
/// and the lower-case form of each character alone (`char::to_lowercase`,
/// the form of the simple case tables, also of the case folding of
/// Unicode). Each form comes once, in this order.
///
/// For a text in which [`uncertain_case_letter`] finds no letter, a fold of
/// the letter case to lower case gives one of these forms.
pub fn lower_case_forms(text: &str) -> Vec<String> {
    let forms = [
        text.to_ascii_lowercase(),
        text.to_lowercase(),
        text.chars().flat_map(char::to_lowercase).collect(),
    ];
    let mut unique: Vec<String> = Vec::new();
    for form in forms {
        if !unique.contains(&form) {
            unique.push(form);
        }
    }
    unique
}

/// The first character of `text` whose lower-case form depends on the
/// method of the fold, so that [`lower_case_forms`] can miss the form that
/// another program makes (issue #450). `None` when each character is
/// certain:
///
/// - an ASCII character;
/// - a character with no letter case (a digit, a sign, a CJK character);
/// - a lower-case letter of a simple pair: its upper-case form is one
///   character that is not ASCII, and the lower-case form of that is the
///   letter again. Cherokee is not certain: the case folding of Unicode
///   gives its upper-case form;
/// - an upper-case letter of a simple pair in the Latin, Greek, Cyrillic or
///   Armenian blocks (U+00C0 to U+058F, U+1E00 to U+1FFF). Their lower-case
///   forms are in each version of Unicode that a current program uses. An
///   upper-case letter of a newer block can have no lower-case form in the
///   tables of an older program.
///
/// Examples of letters that are not certain: `ß` (`SS`), `İ` (two
/// characters), the dotless `ı`, the long `ſ`, the final `ς`, `µ`, the
/// Kelvin sign (its lower-case form is ASCII), the title-case `ǅ`.
pub fn uncertain_case_letter(text: &str) -> Option<char> {
    text.chars().find(|letter| !has_certain_case(*letter))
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
    let (Some(lower), Some(upper)) = (single(letter.to_lowercase()), single(letter.to_uppercase()))
    else {
        return false;
    };
    if lower == letter && upper == letter {
        return true;
    }
    let pair = !lower.is_ascii()
        && !upper.is_ascii()
        && single(lower.to_uppercase()) == Some(upper)
        && single(upper.to_lowercase()) == Some(lower);
    let cherokee = matches!(u32::from(letter), 0x13A0..=0x13FF | 0xAB70..=0xABBF);
    let old_block = matches!(u32::from(letter), 0x00C0..=0x058F | 0x1E00..=0x1FFF);
    pair && !cherokee && (letter == lower || (letter == upper && old_block))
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
    use super::{NULL_DEVICE, lower_case_forms, no_hooks_dir, uncertain_case_letter};

    /// Issue #451: the hooks path of a git run can hold no hook. On Unix it
    /// is the null device. On Windows it is a new, empty, private folder for
    /// each run in the temporary folder, and the drop removes it, also with
    /// a file in it.
    #[test]
    fn the_hooks_path_of_a_git_run_holds_no_hook_and_goes_away() {
        let first = no_hooks_dir().unwrap();
        if !first.owned {
            assert_eq!(first.path(), std::path::Path::new(NULL_DEVICE));
            assert!(!first.path().is_dir());
            return;
        }
        let path = first.path().to_path_buf();
        assert!(path.is_dir(), "{}", path.display());
        assert!(super::is_own_private_dir(&path), "{}", path.display());
        assert_eq!(std::fs::read_dir(&path).unwrap().count(), 0);
        assert_eq!(path.parent(), Some(std::env::temp_dir().as_path()));
        let second = no_hooks_dir().unwrap();
        assert_ne!(second.path(), path.as_path());
        drop(first);
        assert!(!path.exists(), "{}", path.display());
        let other = second.path().to_path_buf();
        std::fs::write(other.join("post-checkout"), "#!/bin/sh\n").unwrap();
        drop(second);
        assert!(!other.exists(), "{}", other.display());
    }

    /// The forms of a fold of the letter case (issue #450): an ASCII path
    /// has one form, a path with other letters has the ASCII form and the
    /// forms of Unicode.
    #[test]
    fn each_lower_case_form_of_a_path_comes_once() {
        assert_eq!(lower_case_forms(r"C:\Users\Me\Repo"), [r"c:\users\me\repo"]);
        assert_eq!(lower_case_forms("c:/repo"), ["c:/repo"]);
        assert_eq!(
            lower_case_forms(r"C:\Users\Ärger\Ölmühle"),
            [r"c:\users\Ärger\Ölmühle", r"c:\users\ärger\ölmühle"]
        );
        // The final sigma: the lower-case form of Unicode differs from the
        // form of each character alone.
        assert_eq!(
            lower_case_forms(r"C:\ΟΔΟΣ"),
            [r"c:\ΟΔΟΣ", r"c:\οδος", r"c:\οδοσ"]
        );
    }

    /// The letters whose fold is certain, and examples of letters whose fold
    /// depends on the method.
    #[test]
    fn a_letter_whose_fold_depends_on_the_method_is_found() {
        for certain in [
            r"C:\Users\Me\Repo",
            r"C:\Users\Jürgen\Ärger\Ölmühle",
            r"C:\Пользователи\Иван",
            r"C:\ΟΔΟΣ\οδοσ",
            r"C:\Users\张三\项目",
            r"C:\Հայ\Ա",
            "C:\\x\u{10D0}",
        ] {
            assert_eq!(uncertain_case_letter(certain), None, "{certain}");
        }
        for (text, letter) in [
            (r"C:\Users\Weiß", 'ß'),
            (r"C:\İstanbul", 'İ'),
            (r"C:\ıx", 'ı'),
            ("C:\\\u{17F}", '\u{17F}'),
            (r"C:\οδος", 'ς'),
            ("C:\\\u{B5}", '\u{B5}'),
            ("C:\\\u{212A}", '\u{212A}'),
            ("C:\\\u{1C5}", '\u{1C5}'),
            ("C:\\\u{AB70}", '\u{AB70}'),
            // An upper-case letter of a newer block (Georgian Mtavruli,
            // Unicode 11).
            ("C:\\\u{1C90}", '\u{1C90}'),
        ] {
            assert_eq!(uncertain_case_letter(text), Some(letter), "{text}");
        }
    }
}
