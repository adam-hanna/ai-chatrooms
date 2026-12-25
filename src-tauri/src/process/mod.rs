//! Start and stop of child processes (`docs/design.md`, section 4.5; PRD 5,
//! "Process cleanup").
//!
//! Each agent process starts through [`ProcessSpawner`]. A driver does not call
//! `tokio::process::Command` itself. Child processes die with the core: the
//! stop procedure (`stop.rs`), the watchdog (`watchdog.rs`) and the startup
//! sweep (`sweep.rs`) together cover each exit path of the core.
//!
//! The CLI runs of a refresh (`version_args`, `help_args`) are recorded
//! children of [`ProcessSpawner`] too (issue #141). The login-shell probe of
//! `cli_env` is the one exception: it starts through the watched launcher of
//! `launcher.rs` and has no record (owner decision, #141). The end of a
//! recorded child stops its descendants and its group (I1), and the probe
//! must keep each daemon of an rc file. The watcher of the launcher stops the
//! probe shell when the core dies.
//!
//! All platform-specific process code is in `platform.rs`. It is the only file
//! of the crate with `unsafe` code or a `cfg` on the target OS.
//!
//! A test that needs a [`ProcessSpawner`] uses [`ProcessManager::without_watchdog`]:
//! [`ChildControl`] has no public constructor, so a test cannot make a child of
//! its own spawner.
//!
//! The `Debug` output of some types of the crate (for example `TurnInput`,
//! `HubCommand`, `DriverEvent`) holds message bodies and tool inputs. Log such
//! a value only at debug level.
//!
//! [`ProcessManager`] records each child in `child_processes`, tells the
//! watchdog, stops a child with the stop procedure, and runs the startup
//! sweep (issue #68). The exit hooks stop the children on a panic that ends
//! the process and on `SIGTERM`, `SIGINT` and `SIGHUP`; with an exit request
//! ([`set_exit_request`], the app gives `AppHandle::exit`) a signal first asks
//! for a graceful end, so that `Core::shutdown` runs (issue #74).

use std::ffi::OsString;
use std::path::PathBuf;
use std::sync::Arc;
use std::time::Duration;

use async_trait::async_trait;
use serde::{Deserialize, Serialize};
use tokio::process::{ChildStderr, ChildStdin, ChildStdout};

use crate::cli_env::AgentEnv;

mod forks;
mod group;
pub mod launcher;
mod manager;
pub mod platform;
pub mod stop;
pub mod sweep;
pub mod watchdog;

pub use manager::{ChildControl, GRACEFUL_EXIT_LIMIT, LiveChild, ProcessManager, set_exit_request};
pub use platform::{IdentityCheck, ProcessFacts, ProcessIdentity, Signal};
pub use stop::{Graceful, StopReport, StopTarget};
pub use sweep::SweepReport;

/// The name of the variable that holds the marker of a child process. The
/// startup sweep finds a child by it.
pub const CHILD_MARKER_VAR: &str = "AICHATROOMS_CHILD_MARKER";

/// Starts child processes. The drivers see only this trait.
#[async_trait]
pub trait ProcessSpawner: Send + Sync {
    /// Starts the child in a new process group, with piped stdin, stdout and
    /// stderr.
    async fn spawn(&self, spec: ChildSpec) -> Result<ManagedChild, ProcessError>;
}

/// What to start. `Debug` prints no value of the environment.
#[derive(Clone)]
pub struct ChildSpec {
    /// A member ID, or `provider:<provider id>` for a process that more than
    /// one member uses or for a CLI run of a refresh.
    pub owner: String,
    /// The full path of the executable.
    pub program: PathBuf,
    pub args: Vec<OsString>,
    /// The environment of the child. The child gets no other variable from the
    /// core, except `extra_env` and the marker.
    pub env: Arc<AgentEnv>,
    /// Variables that the driver adds. `Debug` of [`ChildSpec`] prints their
    /// names only.
    pub extra_env: Vec<(String, String)>,
    /// An absolute path.
    pub cwd: PathBuf,
    /// The signal of the graceful step of the stop procedure. The driver
    /// decides it.
    pub graceful: GracefulSignal,
}

impl std::fmt::Debug for ChildSpec {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let extra_env: Vec<&str> = self
            .extra_env
            .iter()
            .map(|(name, _)| name.as_str())
            .collect();
        f.debug_struct("ChildSpec")
            .field("owner", &self.owner)
            .field("program", &self.program)
            .field("args", &self.args.len())
            .field("env", &self.env)
            .field("extra_env", &extra_env)
            .field("cwd", &self.cwd)
            .field("graceful", &self.graceful)
            .finish()
    }
}

/// The signal of the graceful step of the stop procedure.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum GracefulSignal {
    Term,
    Int,
}

impl From<GracefulSignal> for Signal {
    fn from(signal: GracefulSignal) -> Self {
        match signal {
            GracefulSignal::Term => Signal::Term,
            GracefulSignal::Int => Signal::Int,
        }
    }
}

/// A started child.
#[derive(Debug)]
pub struct ManagedChild {
    pub stdin: ChildStdin,
    pub stdout: ChildStdout,
    pub stderr: ChildStderr,
    pub control: ChildControl,
}

/// How a child ended.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ExitInfo {
    /// The exit code, when the child exited.
    pub code: Option<i32>,
    /// The signal, when a signal ended the child.
    pub signal: Option<i32>,
}

/// An error of the process module.
#[derive(Debug, thiserror::Error)]
pub enum ProcessError {
    /// The child did not start. The text shows the home directory as `~`
    /// ([`crate::logging::shown_path`]).
    #[error(
        "cannot start {}: {source}",
        crate::logging::shown_path(std::path::Path::new(program))
    )]
    Spawn {
        program: String,
        #[source]
        source: std::io::Error,
    },
    /// An I/O operation on a child or a pipe failed.
    #[error("process I/O error: {0}")]
    Io(#[from] std::io::Error),
    /// The record of the child in the database failed.
    #[error("process record: {0}")]
    Store(#[from] crate::store::StoreError),
    /// A part of the process module that is not written. The wave 0 (#56)
    /// body of the watchdog returns it. The variant is permanent, so that
    /// issue #68 finishes in the files that it owns.
    #[error("not implemented: {0}")]
    NotImplemented(&'static str),
    /// The working directory of a member cannot be used (issue #471). The
    /// supervisor checks it before each start and resume
    /// ([`check_working_directory`]). `folder` shows the home directory as
    /// `~` ([`crate::logging::shown_path`]).
    #[error("{}", problem.text(folder))]
    WorkingDirectory {
        folder: String,
        problem: DirectoryProblem,
    },
}

/// Why a working directory cannot be used ([`ProcessError::WorkingDirectory`]).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DirectoryProblem {
    /// No file or folder has the path.
    Missing,
    /// The path is a file, not a folder.
    NotADirectory,
    /// The app has no permission to open the folder, or a folder above it.
    NoPermission,
}

impl DirectoryProblem {
    fn text(self, folder: &str) -> String {
        match self {
            Self::Missing => format!("the working directory {folder} does not exist"),
            Self::NotADirectory => format!("the working directory {folder} is not a folder"),
            Self::NoPermission => {
                format!("cannot open the working directory {folder}: no permission")
            }
        }
    }
}

/// Checks that `cwd` is a folder that the app can open (issue #471).
///
/// When the working directory is missing, the OS gives "No such file or
/// directory" for the start of the CLI, as for a missing program, and the
/// text then names the CLI. This check comes first, so that the error names
/// the folder. Another error of the check goes on to the start, which
/// reports it. A folder that goes away after the check gives the error of
/// the start.
///
/// # Errors
///
/// Returns [`ProcessError::WorkingDirectory`].
pub async fn check_working_directory(cwd: &std::path::Path) -> Result<(), ProcessError> {
    use std::io::ErrorKind;
    let problem = match tokio::fs::metadata(cwd).await {
        Ok(metadata) if !metadata.is_dir() => Some(DirectoryProblem::NotADirectory),
        // The CLI reads its working directory, so the folder must open.
        Ok(_) => match tokio::fs::read_dir(cwd).await {
            Err(error) if error.kind() == ErrorKind::PermissionDenied => {
                Some(DirectoryProblem::NoPermission)
            }
            _ => None,
        },
        Err(error) => match error.kind() {
            ErrorKind::NotFound | ErrorKind::NotADirectory => Some(DirectoryProblem::Missing),
            ErrorKind::PermissionDenied => Some(DirectoryProblem::NoPermission),
            _ => None,
        },
    };
    match problem {
        Some(problem) => Err(ProcessError::WorkingDirectory {
            folder: crate::logging::shown_path(cwd),
            problem,
        }),
        None => Ok(()),
    }
}

/// The time that `stop` waits after the graceful signal, for a normal quit and
/// for the signal handlers (`docs/design.md`, section 4.5).
pub const QUIT_GRACE: Duration = Duration::from_secs(3);

#[cfg(test)]
mod tests {
    use super::*;

    async fn problem_of(cwd: &std::path::Path) -> Option<DirectoryProblem> {
        match check_working_directory(cwd).await {
            Ok(()) => None,
            Err(ProcessError::WorkingDirectory { folder, problem }) => {
                assert_eq!(folder, crate::logging::shown_path(cwd));
                Some(problem)
            }
            Err(error) => panic!("another error: {error:?}"),
        }
    }

    /// Issue #471: each problem of a working directory gives its own error,
    /// and the text names the folder.
    #[tokio::test]
    async fn the_check_of_the_working_directory_names_the_folder() {
        let dir = tempfile::tempdir().unwrap();
        assert_eq!(problem_of(dir.path()).await, None);
        let gone = dir.path().join("gone-folder");
        assert_eq!(problem_of(&gone).await, Some(DirectoryProblem::Missing));
        let file = dir.path().join("a-file");
        std::fs::write(&file, b"").unwrap();
        assert_eq!(
            problem_of(&file).await,
            Some(DirectoryProblem::NotADirectory)
        );
        assert_eq!(
            problem_of(&file.join("below")).await,
            Some(DirectoryProblem::Missing)
        );
        let folder = |path: &std::path::Path| crate::logging::shown_path(path);
        let text = |cwd: &std::path::Path, problem| {
            ProcessError::WorkingDirectory {
                folder: folder(cwd),
                problem,
            }
            .to_string()
        };
        assert_eq!(
            text(&gone, DirectoryProblem::Missing),
            format!("the working directory {} does not exist", folder(&gone))
        );
        assert_eq!(
            text(&file, DirectoryProblem::NotADirectory),
            format!("the working directory {} is not a folder", folder(&file))
        );
        assert_eq!(
            text(&gone, DirectoryProblem::NoPermission),
            format!(
                "cannot open the working directory {}: no permission",
                folder(&gone)
            )
        );
    }

    /// Issue #471: a folder that the app cannot open gives `NoPermission`,
    /// not the error of the start of the CLI.
    #[tokio::test]
    async fn a_folder_with_no_permission_gives_no_permission() {
        let dir = tempfile::tempdir().unwrap();
        let locked = dir.path().join("locked");
        std::fs::create_dir(&locked).unwrap();
        if platform::set_mode(&locked, 0o000).is_err() || std::fs::read_dir(&locked).is_ok() {
            // No such mode on this system, or the user of the test can open
            // each folder (root).
            let _ = platform::set_mode(&locked, 0o700);
            eprintln!("skipped: the folder still opens");
            return;
        }
        let below = locked.join("below");
        let got = (problem_of(&locked).await, problem_of(&below).await);
        platform::set_mode(&locked, 0o700).unwrap();
        assert_eq!(
            got,
            (
                Some(DirectoryProblem::NoPermission),
                Some(DirectoryProblem::NoPermission)
            )
        );
    }

    #[test]
    fn the_spawn_error_shows_the_home_as_a_tilde() {
        let Some(home) = std::env::var_os("HOME").filter(|home| !home.is_empty()) else {
            return;
        };
        let program = std::path::Path::new(&home).join("bin").join("cli");
        let error = ProcessError::Spawn {
            program: program.display().to_string(),
            source: std::io::Error::from(std::io::ErrorKind::NotFound),
        };
        let text = error.to_string();
        assert!(text.starts_with("cannot start ~/"), "{text}");
        assert!(!text.contains(&*home.to_string_lossy()), "{text}");
    }
}
