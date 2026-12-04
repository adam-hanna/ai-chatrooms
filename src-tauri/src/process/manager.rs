//! `ProcessManager`: it starts each agent process and stops it with the stop
//! procedure (`docs/design.md`, section 4.5).
//!
//! Wave 0 (#56) body, as the design names it: a new process group,
//! `kill_on_drop`, the stop procedure in [`ChildControl::stop`] and
//! [`ProcessManager::stop_all`], no watchdog, no record in `child_processes`,
//! no exit hooks and an empty sweep. Issue #68 ("Process cleanup") replaces
//! the body and keeps the signatures.

use std::collections::HashMap;
use std::path::Path;
use std::process::Stdio;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex, PoisonError};
use std::time::Duration;

use async_trait::async_trait;

use super::platform::{self, ProcessIdentity};
use super::stop::{Graceful, StopTarget, stop_tree};
use super::sweep::SweepReport;
use super::{
    CHILD_MARKER_VAR, ChildSpec, ExitInfo, GracefulSignal, ManagedChild, ProcessError,
    ProcessSpawner,
};
use crate::store::ProcessLog;

/// The live children, by a key of the manager.
type LiveChildren = Arc<Mutex<HashMap<u64, LiveChild>>>;

/// One live child of the manager.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LiveChild {
    /// The owner of [`super::ChildSpec`].
    pub owner: String,
    /// The child. It leads its process group.
    pub leader: ProcessIdentity,
    pub pgid: u32,
}

/// Starts and stops the child processes of the core. One for each core.
#[derive(Debug)]
pub struct ProcessManager {
    #[allow(dead_code, reason = "Issue #68 writes the record of each child.")]
    log: ProcessLog,
    live: LiveChildren,
    next_key: AtomicU64,
}

impl ProcessManager {
    /// Starts the watchdog, the heartbeat task and the descendant recorder.
    ///
    /// Wave 0 body: it starts none of them.
    ///
    /// # Errors
    ///
    /// Returns a [`ProcessError`] when the watchdog does not start.
    pub async fn start(log: ProcessLog, _app_executable: &Path) -> Result<Arc<Self>, ProcessError> {
        Ok(Self::without_watchdog(log))
    }

    /// A manager with no watchdog process, for tests. A test binary is not the
    /// app binary, so it cannot run as the watchdog. Each other part (the
    /// record, the heartbeat, the stop procedure) works as with [`Self::start`].
    pub fn without_watchdog(log: ProcessLog) -> Arc<Self> {
        Arc::new(Self {
            log,
            live: Arc::default(),
            next_key: AtomicU64::new(1),
        })
    }

    /// Each child that the manager started and that did not end under its
    /// control. Tests and the live tests use it to find or check a process.
    pub fn live_children(&self) -> Vec<LiveChild> {
        self.live
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .values()
            .cloned()
            .collect()
    }

    /// Startup, before the first agent starts: stops each child that an
    /// earlier core left.
    ///
    /// Wave 0 body: an empty sweep.
    pub async fn sweep(&self) -> SweepReport {
        SweepReport::default()
    }

    /// Normal quit. The stop procedure for each live child, at the same time.
    pub async fn stop_all(&self, grace: Duration) {
        let targets = self.live_targets();
        let tasks: Vec<_> = targets
            .into_iter()
            .map(|target| {
                tokio::task::spawn_blocking(move || {
                    stop_tree(&target, quit_graceful(grace));
                })
            })
            .collect();
        for task in tasks {
            if let Err(error) = task.await {
                tracing::warn!(%error, "a stop task failed");
            }
        }
    }

    /// Installs the panic hook and the handlers for SIGTERM, SIGINT and SIGHUP.
    /// Each one runs `stop_all_blocking` and then lets the process exit.
    ///
    /// Wave 0 body: it installs nothing.
    pub fn install_exit_hooks(self: &Arc<Self>) {
        tracing::debug!("the exit hooks are not installed (issue #68)");
    }

    /// For the panic hook: no async code, no database write.
    pub fn stop_all_blocking(&self, grace: Duration) {
        for target in self.live_targets() {
            stop_tree(&target, quit_graceful(grace));
        }
    }

    fn live_targets(&self) -> Vec<StopTarget> {
        self.live
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .values()
            .map(|child| StopTarget {
                leader: child.leader,
                pgid: child.pgid,
                recorded_descendants: Vec::new(),
            })
            .collect()
    }
}

/// The graceful step of a quit. The two CLIs end on `SIGTERM`.
fn quit_graceful(grace: Duration) -> Graceful {
    Graceful::Yes {
        signal: GracefulSignal::Term,
        wait: grace,
    }
}

/// A random marker for the variable [`CHILD_MARKER_VAR`]: 16 bytes as hex.
fn new_marker() -> Result<String, ProcessError> {
    let mut bytes = [0u8; 16];
    getrandom::fill(&mut bytes)
        .map_err(|error| ProcessError::Io(std::io::Error::other(error.to_string())))?;
    Ok(bytes.iter().map(|byte| format!("{byte:02x}")).collect())
}

#[async_trait]
impl ProcessSpawner for ProcessManager {
    async fn spawn(&self, spec: ChildSpec) -> Result<ManagedChild, ProcessError> {
        let marker = new_marker()?;
        let mut command = tokio::process::Command::new(&spec.program);
        command
            .args(&spec.args)
            .env_clear()
            .envs(spec.env.iter())
            .envs(spec.extra_env.iter().map(|(name, value)| (name, value)))
            .env(CHILD_MARKER_VAR, &marker)
            .current_dir(&spec.cwd)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .kill_on_drop(true);
        platform::new_process_group(&mut command);

        let mut child = command.spawn().map_err(|source| ProcessError::Spawn {
            program: spec.program.display().to_string(),
            source,
        })?;
        let (Some(stdin), Some(stdout), Some(stderr)) =
            (child.stdin.take(), child.stdout.take(), child.stderr.take())
        else {
            return Err(ProcessError::Io(std::io::Error::other(
                "the child has no piped stdio",
            )));
        };
        let pid = child.id().unwrap_or(0);
        // The start time from the OS. A child that is already gone has none:
        // then no signal passes the identity check.
        let leader = platform::facts(pid).map_or(
            ProcessIdentity {
                pid,
                started_at_us: 0,
            },
            |facts| facts.identity(),
        );
        let target = StopTarget {
            leader,
            pgid: pid,
            recorded_descendants: Vec::new(),
        };
        let key = self.next_key.fetch_add(1, Ordering::Relaxed);
        self.live
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .insert(
                key,
                LiveChild {
                    owner: spec.owner.clone(),
                    leader,
                    pgid: pid,
                },
            );
        tracing::debug!(owner = %spec.owner, pid, "child started");

        Ok(ManagedChild {
            stdin,
            stdout,
            stderr,
            control: ChildControl {
                child,
                target,
                graceful: spec.graceful,
                key,
                live: Arc::clone(&self.live),
            },
        })
    }
}

/// The control of one started child.
#[derive(Debug)]
pub struct ChildControl {
    child: tokio::process::Child,
    target: StopTarget,
    graceful: GracefulSignal,
    key: u64,
    live: LiveChildren,
}

impl ChildControl {
    /// The pid of the child.
    pub fn pid(&self) -> u32 {
        self.target.leader.pid
    }

    /// Waits until the child exits.
    pub async fn wait(&mut self) -> ExitInfo {
        let info = match self.child.wait().await {
            Ok(status) => ExitInfo {
                code: status.code(),
                signal: platform::exit_signal(&status),
            },
            Err(error) => {
                tracing::warn!(%error, "cannot wait for a child");
                ExitInfo {
                    code: None,
                    signal: None,
                }
            }
        };
        self.forget();
        info
    }

    /// The stop procedure with the graceful step. `grace` is the wait of step
    /// 2. Safe to call more than one time.
    pub async fn stop(&mut self, grace: Duration) -> ExitInfo {
        let target = self.target.clone();
        let graceful = Graceful::Yes {
            signal: self.graceful,
            wait: grace,
        };
        if let Err(error) = tokio::task::spawn_blocking(move || stop_tree(&target, graceful)).await
        {
            tracing::warn!(%error, "the stop task failed");
            // `kill_on_drop` and this kill are the last resort.
            if let Err(error) = self.child.start_kill() {
                tracing::debug!(%error, "cannot kill the child");
            }
        }
        self.wait().await
    }

    fn forget(&self) {
        self.live
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .remove(&self.key);
    }
}

impl Drop for ChildControl {
    fn drop(&mut self) {
        self.forget();
    }
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeMap;
    use std::ffi::OsString;

    use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};

    use super::*;
    use crate::cli_env::AgentEnv;
    use crate::store::{DATABASE_FILE, Store};

    async fn manager(dir: &Path) -> Arc<ProcessManager> {
        let store = Store::open(&dir.join(DATABASE_FILE)).await.unwrap();
        ProcessManager::start(store.process_log(), Path::new("/nonexistent"))
            .await
            .unwrap()
    }

    fn spec(dir: &Path, script: &str) -> ChildSpec {
        let mut vars = BTreeMap::new();
        vars.insert(OsString::from("PATH"), OsString::from("/usr/bin:/bin"));
        vars.insert(OsString::from("FROM_AGENT_ENV"), OsString::from("a"));
        ChildSpec {
            owner: "m1".into(),
            program: "/bin/sh".into(),
            args: vec!["-c".into(), script.into()],
            env: Arc::new(AgentEnv::from_vars(vars)),
            extra_env: vec![("FROM_EXTRA".into(), "b".into())],
            cwd: dir.to_path_buf(),
            graceful: GracefulSignal::Term,
        }
    }

    #[tokio::test]
    async fn spawn_gives_the_child_only_the_agent_environment_and_the_marker() {
        let dir = tempfile::tempdir().unwrap();
        let manager = manager(dir.path()).await;
        let mut child = manager
            .spawn(spec(
                dir.path(),
                "read line; /usr/bin/env; echo \"line=$line\"",
            ))
            .await
            .unwrap();
        child.stdin.write_all(b"hello\n").await.unwrap();
        let mut lines = BufReader::new(child.stdout).lines();
        let mut names = Vec::new();
        while let Some(line) = lines.next_line().await.unwrap() {
            names.push(line);
        }
        let info = child.control.wait().await;
        assert_eq!(info.code, Some(0));
        assert!(names.contains(&"FROM_AGENT_ENV=a".to_owned()), "{names:?}");
        assert!(names.contains(&"FROM_EXTRA=b".to_owned()), "{names:?}");
        assert!(names.contains(&"line=hello".to_owned()), "{names:?}");
        assert!(
            names
                .iter()
                .any(|l| l.starts_with(&format!("{CHILD_MARKER_VAR}="))),
            "{names:?}"
        );
        // The variables of the test process do not leak into the child.
        assert!(!names.iter().any(|l| l.starts_with("CARGO_")), "{names:?}");
    }

    #[tokio::test]
    async fn stop_ends_the_child_and_its_group() {
        let dir = tempfile::tempdir().unwrap();
        let manager = manager(dir.path()).await;
        // The shell ignores SIGTERM, so the stop needs the kill of step 3.
        let mut child = manager
            .spawn(spec(
                dir.path(),
                "trap '' TERM; /bin/sleep 30 & echo ready; wait",
            ))
            .await
            .unwrap();
        // Wait until the trap is set, else SIGTERM can end the shell first.
        let mut lines = BufReader::new(child.stdout).lines();
        assert_eq!(lines.next_line().await.unwrap().as_deref(), Some("ready"));
        let leader = platform::facts(child.control.pid()).unwrap().identity();
        let info = child.control.stop(Duration::from_millis(200)).await;
        assert_eq!(info.signal, Some(libc::SIGKILL));
        assert_eq!(platform::check(&leader), platform::IdentityCheck::Gone);
        // A second stop is safe.
        child.control.stop(Duration::from_millis(10)).await;
        assert!(manager.live_children().is_empty());
    }

    #[tokio::test]
    async fn stop_all_stops_each_live_child() {
        let dir = tempfile::tempdir().unwrap();
        let manager = manager(dir.path()).await;
        let a = manager
            .spawn(spec(dir.path(), "/bin/sleep 30"))
            .await
            .unwrap();
        let b = manager
            .spawn(spec(dir.path(), "/bin/sleep 30"))
            .await
            .unwrap();
        let ids = [
            platform::facts(a.control.pid()).unwrap().identity(),
            platform::facts(b.control.pid()).unwrap().identity(),
        ];
        let live = manager.live_children();
        assert_eq!(live.len(), 2);
        assert!(live.iter().all(|child| child.owner == "m1"));
        manager.stop_all(Duration::from_secs(2)).await;
        let (mut a, mut b) = (a.control, b.control);
        a.wait().await;
        b.wait().await;
        for id in ids {
            assert_eq!(platform::check(&id), platform::IdentityCheck::Gone);
        }
        assert_eq!(manager.sweep().await, SweepReport::default());
    }
}
