//! `ProcessManager`: it starts each agent process, records it, and stops it
//! with the stop procedure (`docs/design.md`, section 4.5; PRD 5, "Process
//! cleanup").
//!
//! The record of a child:
//!
//! 1. Before the start: a `child_processes` row with a random marker. The
//!    marker is also in `AICHATROOMS_CHILD_MARKER` of the child.
//! 2. Directly after the start: the `Started` entry to the watchdog, then the
//!    pid, the process group and the start time in the row.
//! 3. Each 2 s while the child lives: its descendants, to the row and to the
//!    watchdog. A descendant stays in the list while it lives, also when it
//!    leaves the tree (its parent died).
//! 4. When the child ends under the control of the core: `ended_at` with the
//!    reason, and the `Ended` entry to the watchdog.
//!
//! A task writes the heartbeat time each 5 s. The sweep uses the heartbeat of
//! the earlier core: the manager reads it one time, before its first write.
//!
//! The exit hooks (`install_exit_hooks`) are global to the process. The panic
//! hook stops the children only for a panic that ends the process: a panic
//! on the main thread, or any panic when the build aborts on a panic. A
//! panic in a tokio task or on another thread does not end the process, so
//! the hook does not stop the agents for it (`docs/design.md`, section 4.5).

use std::collections::{HashMap, HashSet};
use std::io::Read;
use std::path::Path;
use std::process::Stdio;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, OnceLock, PoisonError, TryLockError, Weak};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use async_trait::async_trait;

use super::platform::{self, IdentityCheck, ProcessIdentity};
use super::stop::{Graceful, StopTarget, stop_tree};
use super::sweep::{self, SweepReport};
use super::watchdog::{self, WatchdogEntry, WatchdogLink};
use super::{
    CHILD_MARKER_VAR, ChildSpec, ExitInfo, GracefulSignal, ManagedChild, ProcessError,
    ProcessSpawner, QUIT_GRACE,
};
use crate::model::{EndReason, UnixMillis};
use crate::store::ProcessLog;

/// The interval of the descendant recorder.
const DESCENDANT_INTERVAL: Duration = Duration::from_secs(2);
/// The interval of the heartbeat.
const HEARTBEAT_INTERVAL: Duration = Duration::from_secs(5);
/// The longest wait of an exit hook for the lock of the live children.
const EXIT_LOCK_WAIT: Duration = Duration::from_secs(1);

/// One live child of the manager.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LiveChild {
    /// The owner of [`super::ChildSpec`].
    pub owner: String,
    /// The child. It leads its process group.
    pub leader: ProcessIdentity,
    pub pgid: u32,
}

/// What the manager keeps for each live child.
#[derive(Debug, Clone)]
struct Entry {
    child: LiveChild,
    /// The ID of the `child_processes` row, also the ID of the watchdog
    /// entry.
    row: String,
    graceful: GracefulSignal,
    descendants: Vec<ProcessIdentity>,
}

impl Entry {
    fn target(&self) -> StopTarget {
        StopTarget {
            leader: self.child.leader,
            pgid: self.child.pgid,
            recorded_descendants: self.descendants.clone(),
        }
    }
}

/// The state that the manager, each [`ChildControl`], the tasks and the exit
/// hooks share.
struct Inner {
    log: ProcessLog,
    live: Mutex<HashMap<u64, Entry>>,
    next_key: AtomicU64,
    watchdog: Option<WatchdogLink>,
    /// The last heartbeat of the earlier core, read before the first write.
    previous_heartbeat: tokio::sync::OnceCell<Option<UnixMillis>>,
    /// The rows of this manager. The sweep never touches them.
    own_rows: Mutex<HashSet<String>>,
    /// A spawn holds it from the marker row until the row is in `own_rows`.
    /// The sweep holds it for its full run.
    record_lock: tokio::sync::Mutex<()>,
}

impl Inner {
    fn live(&self) -> MutexGuard<'_, HashMap<u64, Entry>> {
        self.live.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// The lock for an exit hook: it never waits for ever, also when the
    /// thread of the hook holds the lock.
    fn live_for_exit(&self) -> Option<MutexGuard<'_, HashMap<u64, Entry>>> {
        let deadline = Instant::now() + EXIT_LOCK_WAIT;
        loop {
            match self.live.try_lock() {
                Ok(guard) => return Some(guard),
                Err(TryLockError::Poisoned(poisoned)) => return Some(poisoned.into_inner()),
                Err(TryLockError::WouldBlock) if Instant::now() < deadline => {
                    std::thread::sleep(Duration::from_millis(5));
                }
                Err(TryLockError::WouldBlock) => return None,
            }
        }
    }

    fn send(&self, entry: &WatchdogEntry) {
        if let Some(watchdog) = &self.watchdog {
            watchdog.send(entry);
        }
    }

    /// Removes the child from the live children and sends `Ended`.
    fn forget(&self, key: u64, row: &str) {
        self.live().remove(&key);
        self.send(&WatchdogEntry::Ended { id: row.to_owned() });
    }

    async fn previous_heartbeat(&self) -> Option<UnixMillis> {
        *self
            .previous_heartbeat
            .get_or_init(|| async {
                self.log.last_heartbeat().await.unwrap_or_else(|error| {
                    tracing::warn!(%error, "cannot read the last heartbeat");
                    None
                })
            })
            .await
    }

    /// The stop procedure for each live child, at the same time, on threads.
    /// No async code and no database write.
    fn stop_all_blocking(&self, grace: Duration) {
        let Some(mut live) = self.live_for_exit() else {
            return;
        };
        let entries: Vec<Entry> = live.drain().map(|(_, entry)| entry).collect();
        drop(live);
        std::thread::scope(|scope| {
            for entry in &entries {
                scope.spawn(move || {
                    let graceful = Graceful::Yes {
                        signal: entry.graceful,
                        wait: grace,
                    };
                    stop_tree(&entry.target(), graceful)
                });
            }
        });
        for entry in &entries {
            self.send(&WatchdogEntry::Ended {
                id: entry.row.clone(),
            });
        }
    }

    /// One run of the descendant recorder.
    async fn record_descendants(&self) {
        let snapshot: Vec<(u64, ProcessIdentity, Vec<ProcessIdentity>)> = self
            .live()
            .iter()
            .map(|(key, entry)| (*key, entry.child.leader, entry.descendants.clone()))
            .collect();
        if snapshot.is_empty() {
            return;
        }
        let changed = tokio::task::spawn_blocking(move || {
            snapshot
                .into_iter()
                .filter_map(|(key, leader, old)| {
                    let mut list = platform::descendants(&leader);
                    let still_alive: Vec<ProcessIdentity> = old
                        .iter()
                        .filter(|recorded| {
                            !list.contains(recorded)
                                && platform::check(recorded) == IdentityCheck::Same
                        })
                        .copied()
                        .collect();
                    list.extend(still_alive);
                    list.sort_by_key(|identity| (identity.pid, identity.started_at_us));
                    (list != old).then_some((key, list))
                })
                .collect::<Vec<_>>()
        })
        .await;
        let changed = match changed {
            Ok(changed) => changed,
            Err(error) => {
                tracing::warn!(%error, "the descendant recorder failed");
                return;
            }
        };
        for (key, list) in changed {
            let row = {
                let mut live = self.live();
                let Some(entry) = live.get_mut(&key) else {
                    continue;
                };
                entry.descendants.clone_from(&list);
                entry.row.clone()
            };
            self.send(&WatchdogEntry::Descendants {
                id: row.clone(),
                descendants: list.clone(),
            });
            if let Err(error) = self.log.record_descendants(&row, &list).await {
                tracing::warn!(%error, row = %row, "cannot record the descendants");
            }
        }
    }
}

/// Starts and stops the child processes of the core. One for each core.
pub struct ProcessManager {
    inner: Arc<Inner>,
}

impl std::fmt::Debug for ProcessManager {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("ProcessManager")
            .field("live", &self.inner.live().len())
            .field("watchdog", &self.inner.watchdog)
            .finish_non_exhaustive()
    }
}

impl ProcessManager {
    /// Starts the watchdog, the heartbeat task and the descendant recorder.
    /// `app_executable` is the app binary: it runs as the watchdog with the
    /// hidden argument `--watchdog`.
    ///
    /// # Errors
    ///
    /// Returns a [`ProcessError`] when the watchdog does not start.
    pub async fn start(log: ProcessLog, app_executable: &Path) -> Result<Arc<Self>, ProcessError> {
        let watchdog = WatchdogLink::start(app_executable)?;
        Ok(Self::build(log, Some(watchdog)))
    }

    /// A manager with no watchdog process, for tests. A test binary is not the
    /// app binary, so it cannot run as the watchdog. Each other part (the
    /// record, the heartbeat, the stop procedure) works as with [`Self::start`].
    /// The tasks start only when a tokio runtime runs.
    pub fn without_watchdog(log: ProcessLog) -> Arc<Self> {
        Self::build(log, None)
    }

    fn build(log: ProcessLog, watchdog: Option<WatchdogLink>) -> Arc<Self> {
        let inner = Arc::new(Inner {
            log,
            live: Mutex::default(),
            next_key: AtomicU64::new(1),
            watchdog,
            previous_heartbeat: tokio::sync::OnceCell::new(),
            own_rows: Mutex::default(),
            record_lock: tokio::sync::Mutex::new(()),
        });
        match tokio::runtime::Handle::try_current() {
            Ok(runtime) => {
                runtime.spawn(heartbeat_task(Arc::downgrade(&inner)));
                runtime.spawn(recorder_task(Arc::downgrade(&inner)));
            }
            Err(error) => {
                tracing::warn!(%error, "no runtime: no heartbeat and no descendant recorder");
            }
        }
        Arc::new(Self { inner })
    }

    /// Each child that the manager started and that did not end under its
    /// control. Tests and the live tests use it to find or check a process.
    pub fn live_children(&self) -> Vec<LiveChild> {
        self.inner
            .live()
            .values()
            .map(|entry| entry.child.clone())
            .collect()
    }

    /// The pid of the watchdog process that runs now. `None` with no
    /// watchdog, and for a moment while a new watchdog starts.
    pub fn watchdog_pid(&self) -> Option<u32> {
        self.inner.watchdog.as_ref().and_then(WatchdogLink::pid)
    }

    /// Startup, before the first agent starts: stops each child that an
    /// earlier core left (the six steps of `sweep.rs`). It never touches a
    /// child of this manager.
    pub async fn sweep(&self) -> SweepReport {
        let _record = self.inner.record_lock.lock().await;
        let heartbeat = self.inner.previous_heartbeat().await;
        let skip = self
            .inner
            .own_rows
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .clone();
        sweep::sweep(&self.inner.log, heartbeat, &skip).await
    }

    /// Normal quit. The stop procedure for each live child, at the same time.
    /// Each child gets the graceful signal of its driver and `grace` to end.
    /// It writes `ended_at` with the reason `stopped` and sends `Ended`.
    pub async fn stop_all(&self, grace: Duration) {
        let entries: Vec<Entry> = self.inner.live().drain().map(|(_, entry)| entry).collect();
        let tasks: Vec<_> = entries
            .into_iter()
            .map(|entry| {
                let inner = Arc::clone(&self.inner);
                tokio::spawn(async move {
                    let target = entry.target();
                    let graceful = Graceful::Yes {
                        signal: entry.graceful,
                        wait: grace,
                    };
                    let stopped =
                        tokio::task::spawn_blocking(move || stop_tree(&target, graceful)).await;
                    if let Err(error) = stopped {
                        tracing::warn!(%error, "a stop task failed");
                    }
                    inner.send(&WatchdogEntry::Ended {
                        id: entry.row.clone(),
                    });
                    if let Err(error) = inner.log.record_ended(&entry.row, EndReason::Stopped).await
                    {
                        tracing::warn!(%error, row = %entry.row, "cannot record the stop");
                    }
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
    /// - The panic hook calls the earlier hook first (it prints the message).
    ///   Then, only for a panic that ends the process, it stops the children
    ///   of each manager that called this function. A panic ends the process
    ///   when it is on the main thread, or when the build aborts on a panic.
    ///   A panic in a tokio task or on another thread does not stop the
    ///   agents.
    /// - A signal handler writes to a pipe. A thread of its own reads the
    ///   pipe, stops the children with [`QUIT_GRACE`] and exits with the code
    ///   `128 + signal`. It needs no async runtime.
    ///
    /// The hooks are global to the process and are installed one time. A
    /// later call adds this manager. Call it after any other code that sets
    /// a panic hook.
    pub fn install_exit_hooks(self: &Arc<Self>) {
        {
            let mut managers = exit_managers();
            managers.retain(|manager| manager.strong_count() > 0);
            managers.push(Arc::downgrade(&self.inner));
        }
        EXIT_HOOKS.get_or_init(|| {
            install_panic_hook();
            install_signal_thread();
        });
    }

    /// For the panic hook: no async code, no database write. The stop
    /// procedure for each live child, at the same time, on threads. It sends
    /// `Ended` for each child.
    pub fn stop_all_blocking(&self, grace: Duration) {
        self.inner.stop_all_blocking(grace);
    }
}

/// The managers of [`ProcessManager::install_exit_hooks`].
static EXIT_MANAGERS: Mutex<Vec<Weak<Inner>>> = Mutex::new(Vec::new());
/// Set when the hooks are installed.
static EXIT_HOOKS: OnceLock<()> = OnceLock::new();
/// Set when an exit hook started to stop the children. The stop runs one
/// time.
static EXITING: AtomicBool = AtomicBool::new(false);

fn exit_managers() -> MutexGuard<'static, Vec<Weak<Inner>>> {
    EXIT_MANAGERS.lock().unwrap_or_else(PoisonError::into_inner)
}

/// Stops the children of each registered manager, one time for each process.
fn stop_registered(grace: Duration) {
    if EXITING.swap(true, Ordering::SeqCst) {
        return;
    }
    let managers: Vec<Arc<Inner>> = exit_managers().iter().filter_map(Weak::upgrade).collect();
    for manager in managers {
        manager.stop_all_blocking(grace);
    }
}

/// Tells if the current panic ends the process.
fn panic_ends_process() -> bool {
    cfg!(panic = "abort") || std::thread::current().name() == Some("main")
}

fn install_panic_hook() {
    let previous = std::panic::take_hook();
    std::panic::set_hook(Box::new(move |info| {
        previous(info);
        if panic_ends_process() {
            stop_registered(QUIT_GRACE);
        }
    }));
}

/// Starts the thread that reads the exit signal pipe. The thread installs
/// the signal handlers itself, so that no handler exists without a reader.
fn install_signal_thread() {
    let (ready_tx, ready_rx) = std::sync::mpsc::channel();
    let spawned = std::thread::Builder::new()
        .name("exit-signals".into())
        .spawn(move || match platform::exit_signal_pipe() {
            Ok(mut pipe) => {
                let _ = ready_tx.send(Ok(()));
                read_exit_signals(&mut pipe);
            }
            Err(error) => {
                let _ = ready_tx.send(Err(error.to_string()));
            }
        });
    if let Err(error) = spawned {
        tracing::warn!(%error, "no exit signal handlers: the thread does not start");
        return;
    }
    match ready_rx.recv_timeout(Duration::from_secs(5)) {
        Ok(Ok(())) => {}
        Ok(Err(error)) => tracing::warn!(%error, "no exit signal handlers"),
        Err(error) => tracing::warn!(%error, "the exit signal handlers did not start"),
    }
}

/// Waits for an exit signal, stops the children and exits.
fn read_exit_signals(pipe: &mut std::fs::File) {
    let mut byte = [0u8; 1];
    loop {
        match pipe.read(&mut byte) {
            Ok(1) => {
                let signal = i32::from(byte[0]);
                tracing::info!(signal, "exit signal: stop the children");
                stop_registered(QUIT_GRACE);
                std::process::exit(128 + signal);
            }
            Err(error) if error.kind() == std::io::ErrorKind::Interrupted => {}
            Ok(_) | Err(_) => {
                tracing::warn!("the exit signal pipe closed");
                return;
            }
        }
    }
}

async fn heartbeat_task(inner: Weak<Inner>) {
    let mut interval = tokio::time::interval(HEARTBEAT_INTERVAL);
    interval.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
    loop {
        interval.tick().await;
        let Some(inner) = inner.upgrade() else {
            return;
        };
        // Keep the heartbeat of the earlier core for the sweep.
        inner.previous_heartbeat().await;
        if let Err(error) = inner.log.heartbeat(now_millis()).await {
            tracing::warn!(%error, "cannot write the heartbeat");
        }
    }
}

async fn recorder_task(inner: Weak<Inner>) {
    let mut interval = tokio::time::interval(DESCENDANT_INTERVAL);
    interval.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
    loop {
        interval.tick().await;
        let Some(inner) = inner.upgrade() else {
            return;
        };
        inner.record_descendants().await;
    }
}

fn now_millis() -> UnixMillis {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |since| {
            UnixMillis::try_from(since.as_millis()).unwrap_or(UnixMillis::MAX)
        })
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
        let inner = &self.inner;
        let marker = new_marker()?;
        let row = {
            let _record = inner.record_lock.lock().await;
            let row = inner.log.record_spawning(&spec.owner, &marker).await?;
            inner
                .own_rows
                .lock()
                .unwrap_or_else(PoisonError::into_inner)
                .insert(row.clone());
            row
        };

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

        let spawned = {
            let _guard = watchdog::spawn_lock();
            command.spawn()
        };
        let mut child = match spawned {
            Ok(child) => child,
            Err(source) => {
                if let Err(error) = inner.log.record_ended(&row, EndReason::Exited).await {
                    tracing::warn!(%error, row = %row, "cannot close the row of a failed start");
                }
                return Err(ProcessError::Spawn {
                    program: spec.program.display().to_string(),
                    source,
                });
            }
        };
        let pid = child.id().unwrap_or(0);
        // The start time from the OS. A child that is already gone has none:
        // then no signal passes the identity check.
        let facts = platform::facts(pid);
        let leader = facts.map_or(
            ProcessIdentity {
                pid,
                started_at_us: 0,
            },
            |facts| facts.identity(),
        );
        let pgid = facts.map_or(pid, |facts| facts.pgid);
        let target = StopTarget {
            leader,
            pgid,
            recorded_descendants: Vec::new(),
        };
        // The watchdog first: from now on it covers a crash of the core.
        inner.send(&WatchdogEntry::Started {
            id: row.clone(),
            target: target.clone(),
        });
        let key = inner.next_key.fetch_add(1, Ordering::Relaxed);
        inner.live().insert(
            key,
            Entry {
                child: LiveChild {
                    owner: spec.owner.clone(),
                    leader,
                    pgid,
                },
                row: row.clone(),
                graceful: spec.graceful,
                descendants: Vec::new(),
            },
        );
        let stdio = (child.stdin.take(), child.stdout.take(), child.stderr.take());
        let mut control = ChildControl {
            child,
            key,
            row,
            target,
            graceful: spec.graceful,
            inner: Arc::clone(inner),
            exit: None,
            stopping: false,
        };
        let recorded = inner
            .log
            .record_started(
                &control.row,
                pid,
                pgid,
                leader.started_at_us,
                &spec.program.display().to_string(),
            )
            .await;
        let (stdin, stdout, stderr) = match (recorded, stdio) {
            (Ok(()), (Some(stdin), Some(stdout), Some(stderr))) => (stdin, stdout, stderr),
            (Err(error), _) => {
                // Do not run an agent that has no record.
                control.stop(Duration::ZERO).await;
                return Err(ProcessError::Store(error));
            }
            (Ok(()), _) => {
                control.stop(Duration::ZERO).await;
                return Err(ProcessError::Io(std::io::Error::other(
                    "the child has no piped stdio",
                )));
            }
        };
        tracing::debug!(owner = %spec.owner, pid, "child started");

        Ok(ManagedChild {
            stdin,
            stdout,
            stderr,
            control,
        })
    }
}

/// The control of one started child. A drop of the control while the child
/// lives runs the stop procedure with no graceful step.
pub struct ChildControl {
    child: tokio::process::Child,
    key: u64,
    row: String,
    /// The target at the start. The live entry adds the recorded
    /// descendants.
    target: StopTarget,
    graceful: GracefulSignal,
    inner: Arc<Inner>,
    /// Set when the child was reaped. After that, no signal goes to its pid.
    exit: Option<ExitInfo>,
    /// Set when `stop` sent the first signal.
    stopping: bool,
}

impl std::fmt::Debug for ChildControl {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("ChildControl")
            .field("row", &self.row)
            .field("target", &self.target)
            .field("graceful", &self.graceful)
            .field("exit", &self.exit)
            .finish_non_exhaustive()
    }
}

impl ChildControl {
    /// The pid of the child.
    pub fn pid(&self) -> u32 {
        self.target.leader.pid
    }

    /// Waits until the child exits. Writes `ended_at` (reason `stopped` after
    /// `stop`, else `exited`) and sends `Ended`. Safe to call again: it then
    /// returns the same value.
    pub async fn wait(&mut self) -> ExitInfo {
        if let Some(exit) = self.exit {
            return exit;
        }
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
        self.exit = Some(info);
        self.inner.forget(self.key, &self.row);
        let reason = if self.stopping {
            EndReason::Stopped
        } else {
            EndReason::Exited
        };
        if let Err(error) = self.inner.log.record_ended(&self.row, reason).await {
            tracing::warn!(%error, row = %self.row, "cannot record the end of a child");
        }
        info
    }

    /// The stop procedure with the graceful step. `grace` is the wait of step
    /// 2. Safe to call more than one time. A child that already exited gets
    /// no signal.
    pub async fn stop(&mut self, grace: Duration) -> ExitInfo {
        if self.exit.is_some() || matches!(self.child.try_wait(), Ok(Some(_))) {
            return self.wait().await;
        }
        self.stopping = true;
        let target = self.current_target();
        let graceful = Graceful::Yes {
            signal: self.graceful,
            wait: grace,
        };
        if let Err(error) = tokio::task::spawn_blocking(move || stop_tree(&target, graceful)).await
        {
            tracing::warn!(%error, "the stop task failed");
            // The child is not reaped, so its pid is still its own.
            if let Err(error) = self.child.start_kill() {
                tracing::debug!(%error, "cannot kill the child");
            }
        }
        self.wait().await
    }

    /// The target with the recorded descendants.
    fn current_target(&self) -> StopTarget {
        self.inner
            .live()
            .get(&self.key)
            .map_or_else(|| self.target.clone(), Entry::target)
    }
}

impl Drop for ChildControl {
    fn drop(&mut self) {
        if self.exit.is_some() {
            return;
        }
        // A failed `try_wait` is never taken for an exit.
        let reason = if matches!(self.child.try_wait(), Ok(Some(_))) {
            EndReason::Exited
        } else {
            stop_tree(&self.current_target(), Graceful::No);
            EndReason::Stopped
        };
        self.inner.forget(self.key, &self.row);
        if let Ok(runtime) = tokio::runtime::Handle::try_current() {
            let log = self.inner.log.clone();
            let row = self.row.clone();
            runtime.spawn(async move {
                if let Err(error) = log.record_ended(&row, reason).await {
                    tracing::warn!(%error, row = %row, "cannot record the end of a child");
                }
            });
        }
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
        ProcessManager::without_watchdog(store.process_log())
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
        // A second stop is safe and returns the same value.
        assert_eq!(child.control.stop(Duration::from_millis(10)).await, info);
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
        assert!(manager.live_children().is_empty());
        let (mut a, mut b) = (a.control, b.control);
        a.wait().await;
        b.wait().await;
        for id in ids {
            assert_eq!(platform::check(&id), platform::IdentityCheck::Gone);
        }
        // The sweep never touches the rows of its own manager.
        assert_eq!(manager.sweep().await, SweepReport::default());
    }

    #[tokio::test]
    async fn a_dropped_control_stops_its_child() {
        let dir = tempfile::tempdir().unwrap();
        let manager = manager(dir.path()).await;
        let child = manager
            .spawn(spec(dir.path(), "trap '' TERM; echo ready; /bin/sleep 30"))
            .await
            .unwrap();
        let leader = platform::facts(child.control.pid()).unwrap().identity();
        let mut lines = BufReader::new(child.stdout).lines();
        assert_eq!(lines.next_line().await.unwrap().as_deref(), Some("ready"));
        drop(child.control);
        assert!(manager.live_children().is_empty());
        let deadline = Instant::now() + Duration::from_secs(5);
        while platform::check(&leader) == IdentityCheck::Same {
            assert!(Instant::now() < deadline, "the child is alive");
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    }

    #[test]
    fn a_panic_on_a_thread_that_is_not_main_does_not_end_the_process() {
        let ends = std::thread::spawn(panic_ends_process).join().unwrap();
        assert_eq!(ends, cfg!(panic = "abort"));
    }
}
