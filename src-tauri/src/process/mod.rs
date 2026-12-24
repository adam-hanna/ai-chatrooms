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
    /// The child did not start.
    #[error("cannot start {program}: {source}")]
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
    /// The working folder of the child does not exist, or it is not a
    /// folder (issue #471). The child did not start. For a missing folder the
    /// OS gives the same error as for a missing program, so the spawn checks
    /// the folder first. `folder` shows the home directory as `~`
    /// ([`crate::logging::shown_path`]).
    #[error("the working folder {folder} does not exist")]
    NoWorkingFolder { folder: String },
}

/// The time that `stop` waits after the graceful signal, for a normal quit and
/// for the signal handlers (`docs/design.md`, section 4.5).
pub const QUIT_GRACE: Duration = Duration::from_secs(3);
