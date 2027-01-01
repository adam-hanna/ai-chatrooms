//! `ProcessManager`: it starts each agent process, records it, and stops it
//! with the stop procedure (`docs/design.md`, section 4.5; PRD 5, "Process
//! cleanup").
//!
//! The record of a child has three copies: the live entry of the manager, the
//! entry of the watchdog, and the `child_processes` row. The code keeps these
//! invariants on each path (design 4.5, "The invariants of the record"):
//!
//! - I1. A recorded descendant is stopped before its record goes, also when
//!   the agent ended by itself. Before the core reaps the leader, its group
//!   gets the signal too (through the handle that is not reaped).
//! - I2. No signal goes to a process unless its identity (pid and start time,
//!   or a child that is not reaped) was checked directly before. A group ID
//!   alone is never an identity. The end of a row does not depend on the
//!   future of the caller: it goes to a queue that a task writes, and the
//!   heartbeat waits while the queue has an end that is not written.
//! - I3. A sweep never acts on the rows of a core that is alive. The marker of
//!   each row holds the identity of its core (`sweep::marker_for`).
//!
//! The record of a child:
//!
//! 1. Before the start: a `child_processes` row with the marker. The marker
//!    is also in `AICHATROOMS_CHILD_MARKER` of the child.
//! 2. Directly after the start: the `Started` entry to the watchdog, then the
//!    pid, the process group and the start time in the row.
//! 3. Each 2 s while the child lives: its descendants, to the row and to the
//!    watchdog. A descendant stays in the list while it lives, also when it
//!    leaves the tree (its parent died). On a system with a fork watch
//!    (macOS), the fork recorder (`forks.rs`) also adds each new descendant
//!    while its parent lives (a median of 0.2 to 0.3 ms after its start), to
//!    the live entry and to the watchdog; the next poll writes the row
//!    (issue #454).
//! 4. When the child ends: the stop of its recorded descendants (I1), then the
//!    `Ended` entry to the watchdog and the end in the queue of the rows.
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
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, OnceLock, PoisonError, TryLockError, Weak};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use async_trait::async_trait;

use super::forks;
use super::group;
use super::platform::{self, IdentityCheck, ProcessIdentity, Signal};
use super::stop::{Graceful, StopTarget, stop_tree};
use super::sweep::{self, SweepReport};
use super::watchdog::{self, WatchdogEntry, WatchdogLink};
use super::{
    CHILD_MARKER_VAR, ChildSpec, ExitInfo, GracefulSignal, ManagedChild, ProcessError,
    ProcessSpawner, QUIT_GRACE,
};
use crate::model::{EndReason, UnixMillis};
use crate::store::{ProcessLog, StoreError};

/// The interval of the descendant recorder.
const DESCENDANT_INTERVAL: Duration = Duration::from_secs(2);
/// The interval of the heartbeat.
const HEARTBEAT_INTERVAL: Duration = Duration::from_secs(5);
/// The interval at which `wait` looks for the exit of the leader before it
/// reaps it.
const EXIT_POLL: Duration = Duration::from_millis(50);
/// The longest wait of `wait` and `stop` for the write of the end of a row.
/// A task writes it when the database is busy.
const FLUSH_WAIT: Duration = Duration::from_millis(250);
/// The longest wait of an exit hook for the lock of the live children.
const EXIT_LOCK_WAIT: Duration = Duration::from_secs(1);

/// The time that the exit signal thread gives a graceful end of the app
/// ([`set_exit_request`]) before it stops the children and exits itself. The
/// core shutdown has 5 s; the rest is a margin for the end of the app.
pub const GRACEFUL_EXIT_LIMIT: Duration = Duration::from_secs(7);

/// The request of a graceful end, with the exit code `128 + signal`.
type ExitRequest = Arc<dyn Fn(i32) + Send + Sync>;

/// The request that [`set_exit_request`] gave.
static EXIT_REQUEST: Mutex<Option<ExitRequest>> = Mutex::new(None);

/// Sets the request of a graceful end that the exit signal thread calls at
/// the first `SIGTERM`, `SIGINT` or `SIGHUP`, with the exit code
/// `128 + signal`. The app gives `AppHandle::exit`, so that the exit events of
/// Tauri run `Core::shutdown` (`docs/design.md`, section 4.5, "The signal
/// handlers"). If the process still runs after [`GRACEFUL_EXIT_LIMIT`], or at
/// a second signal, the thread stops the children and exits, as with no
/// request. The request must not wait.
pub fn set_exit_request(request: impl Fn(i32) + Send + Sync + 'static) {
    *EXIT_REQUEST.lock().unwrap_or_else(PoisonError::into_inner) = Some(Arc::new(request));
}

fn exit_request() -> Option<ExitRequest> {
    EXIT_REQUEST
        .lock()
        .unwrap_or_else(PoisonError::into_inner)
        .clone()
}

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
    /// The identity of this core, for the marker of each row (I3).
    core: Option<ProcessIdentity>,
    /// The runtime of the manager, for the writes of a drop on a thread with
    /// no runtime.
    runtime: Option<tokio::runtime::Handle>,
    /// The ends that are not written to the rows yet, in order (I2).
    ends: Mutex<Vec<(String, EndReason)>>,
    /// The keys of the live children whose descendants the fork recorder
    /// changed after the last write of their row.
    unwritten: Mutex<HashSet<u64>>,
    /// The watch of the fork recorder, when it runs (macOS).
    fork_watch: Option<Arc<platform::ForkWatch>>,
    /// One writer of `ends` at a time.
    flush_lock: tokio::sync::Mutex<()>,
    /// The targets of each stop of `stop_all` and `stop_all_blocking`, for
    /// [`ProcessManager::recorded_alive`] (the updater).
    quit_targets: Mutex<Vec<StopTarget>>,
}

impl Inner {
    fn live(&self) -> MutexGuard<'_, HashMap<u64, Entry>> {
        self.live.lock().unwrap_or_else(PoisonError::into_inner)
    }

    fn ends(&self) -> MutexGuard<'_, Vec<(String, EndReason)>> {
        self.ends.lock().unwrap_or_else(PoisonError::into_inner)
    }

    fn quit_targets(&self) -> MutexGuard<'_, Vec<StopTarget>> {
        self.quit_targets
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
    }

    /// Wakes the fork recorder: a child started or ended, or the manager
    /// goes. Its thread waits with no time limit otherwise.
    fn wake_fork_recorder(&self) {
        if let Some(watch) = &self.fork_watch {
            watch.wake();
        }
    }

    fn unwritten(&self) -> MutexGuard<'_, HashSet<u64>> {
        self.unwritten
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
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

    /// The end of a child, with no await: it removes the live entry (when
    /// `key` is given), sends `Ended`, and puts the end in the queue of the
    /// rows. The caller stopped the recorded descendants first (I1).
    fn end(self: &Arc<Self>, key: Option<u64>, row: &str, reason: EndReason) {
        if let Some(key) = key {
            self.live().remove(&key);
            self.unwritten().remove(&key);
            self.wake_fork_recorder();
        }
        self.send(&WatchdogEntry::Ended { id: row.to_owned() });
        self.ends().push((row.to_owned(), reason));
        if let Some(runtime) = &self.runtime {
            let inner = Arc::clone(self);
            // A runtime that shut down drops the task. The heartbeat task
            // of a later manager does not see this queue: the row then
            // stays open, and the sweep of the next start closes it with
            // identity-checked steps only.
            runtime.spawn(async move {
                inner.flush_ends().await;
            });
        }
    }

    /// Writes the queued ends, in order. Returns `true` when the queue is
    /// empty. Safe to cancel: an end leaves the queue only after its write.
    async fn flush_ends(&self) -> bool {
        let _flush = self.flush_lock.lock().await;
        loop {
            let Some(next) = self.ends().first().cloned() else {
                return true;
            };
            match self.log.record_ended(&next.0, next.1).await {
                Ok(()) => {}
                Err(StoreError::NotFound(_)) => {
                    tracing::warn!(row = %next.0, "the row of an end does not exist");
                }
                Err(error) => {
                    tracing::warn!(%error, row = %next.0, "cannot record the end of a child");
                    return false;
                }
            }
            let mut ends = self.ends();
            if ends.first() == Some(&next) {
                ends.remove(0);
            }
        }
    }

    /// The stop procedure for each live child, at the same time, on threads.
    /// No async code and no database write (the ends go to the queue).
    fn stop_all_blocking(self: &Arc<Self>, grace: Duration) {
        let Some(mut live) = self.live_for_exit() else {
            return;
        };
        let entries: Vec<Entry> = live.drain().map(|(_, entry)| entry).collect();
        drop(live);
        if let Ok(mut targets) = self.quit_targets.try_lock() {
            targets.extend(entries.iter().map(Entry::target));
        }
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
            self.end(None, &entry.row, EndReason::Stopped);
        }
    }

    /// One run of the descendant recorder. It reads the process list one
    /// time for each run. It writes the row of a child when its list changed,
    /// also by the fork recorder.
    async fn record_descendants(&self) {
        let snapshot: Vec<(u64, ProcessIdentity, Vec<ProcessIdentity>)> = self
            .live()
            .iter()
            .map(|(key, entry)| (*key, entry.child.leader, entry.descendants.clone()))
            .collect();
        if snapshot.is_empty() {
            return;
        }
        let unwritten = self.unwritten().clone();
        let changed = tokio::task::spawn_blocking(move || {
            let all = platform::all_processes();
            snapshot
                .into_iter()
                .filter_map(|(key, leader, old)| {
                    let mut list = platform::descendants_in(&all, &leader);
                    let still_alive: Vec<ProcessIdentity> = old
                        .iter()
                        .filter(|recorded| {
                            !list.contains(recorded)
                                && all.iter().any(|process| process.identity() == **recorded)
                        })
                        .copied()
                        .collect();
                    list.extend(still_alive);
                    list.sort_by_key(|identity| (identity.pid, identity.started_at_us));
                    (list != old || unwritten.contains(&key)).then_some((key, old, list))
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
        for (key, old, mut list) in changed {
            let row = {
                let mut live = self.live();
                let Some(entry) = live.get_mut(&key) else {
                    continue;
                };
                // The fork recorder can add a descendant after the snapshot:
                // keep it.
                let added: Vec<ProcessIdentity> = entry
                    .descendants
                    .iter()
                    .filter(|identity| !old.contains(identity) && !list.contains(identity))
                    .copied()
                    .collect();
                list.extend(added);
                list.sort_by_key(|identity| (identity.pid, identity.started_at_us));
                entry.descendants.clone_from(&list);
                self.unwritten().remove(&key);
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

impl Drop for Inner {
    /// The thread of the fork recorder ends at its next wake.
    fn drop(&mut self) {
        self.wake_fork_recorder();
    }
}

impl forks::Record for Inner {
    fn leaders(&self) -> Vec<(u64, ProcessIdentity)> {
        self.live()
            .iter()
            .map(|(key, entry)| (*key, entry.child.leader))
            .collect()
    }

    /// Adds the descendants to the live entry and sends the list to the
    /// watchdog at once. The next poll writes the row.
    fn add_descendants(&self, key: u64, found: &[ProcessIdentity]) {
        let (row, list) = {
            let mut live = self.live();
            let Some(entry) = live.get_mut(&key) else {
                return;
            };
            let before = entry.descendants.len();
            for identity in found {
                if !entry.descendants.contains(identity) {
                    entry.descendants.push(*identity);
                }
            }
            if entry.descendants.len() == before {
                return;
            }
            entry
                .descendants
                .sort_by_key(|identity| (identity.pid, identity.started_at_us));
            (entry.row.clone(), entry.descendants.clone())
        };
        self.unwritten().insert(key);
        self.send(&WatchdogEntry::Descendants {
            id: row,
            descendants: list,
        });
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
    /// Starts the watchdog, the heartbeat task and the descendant recorder
    /// (the poll, and on macOS the fork recorder). `app_executable` is the
    /// app binary: it runs as the watchdog with the hidden argument
    /// `--watchdog`.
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
        let runtime = tokio::runtime::Handle::try_current().ok();
        // The fork part of the recorder runs only with the poll, on a
        // system with a fork watch.
        let fork_watch = runtime.as_ref().and_then(|_| forks::open());
        let inner = Arc::new(Inner {
            log,
            live: Mutex::default(),
            next_key: AtomicU64::new(1),
            watchdog,
            core: platform::facts(std::process::id()).map(|facts| facts.identity()),
            runtime: runtime.clone(),
            ends: Mutex::default(),
            unwritten: Mutex::default(),
            fork_watch: fork_watch.clone(),
            flush_lock: tokio::sync::Mutex::new(()),
            quit_targets: Mutex::default(),
        });
        if let Some(runtime) = runtime {
            runtime.spawn(heartbeat_task(Arc::downgrade(&inner)));
            runtime.spawn(recorder_task(Arc::downgrade(&inner)));
            if let Some(watch) = fork_watch {
                forks::start(Arc::downgrade(&inner), watch);
            }
        } else {
            tracing::warn!("no runtime: no heartbeat and no descendant recorder");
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
    /// earlier core left (the steps of `sweep.rs`). It never touches a row of
    /// a core that is alive, this core too (I3).
    pub async fn sweep(&self) -> SweepReport {
        sweep::sweep(&self.inner.log).await
    }

    /// The updater (`docs/design-updater.md`, section 7.2, step 4): closes
    /// the pipe of the watchdog and waits for its exit, at most `limit`. At
    /// the end of its input the watchdog stops each recorded child that still
    /// lives. The install then replaces the program files: on Windows the
    /// watchdog is the same `.exe`. `Ok` also with no watchdog.
    ///
    /// # Errors
    ///
    /// Returns [`ProcessError::Io`] with the kind `TimedOut` when the
    /// watchdog did not end in time.
    pub async fn end_watchdog(&self, limit: Duration) -> Result<(), ProcessError> {
        if self.inner.watchdog.is_none() {
            return Ok(());
        }
        let inner = Arc::clone(&self.inner);
        let ended = tokio::task::spawn_blocking(move || {
            inner
                .watchdog
                .as_ref()
                .is_none_or(|watchdog| watchdog.close_and_wait(limit))
        })
        .await
        .map_err(|error| ProcessError::Io(std::io::Error::other(error)))?;
        if ended {
            tracing::info!("the watchdog ended");
            Ok(())
        } else {
            Err(ProcessError::Io(std::io::Error::new(
                std::io::ErrorKind::TimedOut,
                "the watchdog did not end in time",
            )))
        }
    }

    /// The updater (`docs/design-updater.md`, section 7.2, step 4): the
    /// count of the recorded processes that still live. It counts each
    /// leader and each recorded descendant of the live children, of the
    /// children that `stop_all` stopped and of the open entries of the
    /// watchdog, one time each, by the identity check (a zombie and a reused
    /// pid count as gone). It reads the system: call it on a blocking
    /// thread.
    pub fn recorded_alive(&self) -> usize {
        let mut targets: Vec<StopTarget> = self.inner.quit_targets().clone();
        targets.extend(self.inner.live().values().map(Entry::target));
        if let Some(watchdog) = &self.inner.watchdog {
            targets.extend(watchdog.open_targets());
        }
        let identities: HashSet<ProcessIdentity> = targets
            .iter()
            .flat_map(|target| {
                std::iter::once(target.leader).chain(target.recorded_descendants.iter().copied())
            })
            .collect();
        identities
            .iter()
            .filter(|identity| platform::check(identity) == IdentityCheck::Same)
            .count()
    }

    /// Tests: records the process `pid` as a target of a stop, as
    /// `stop_all` does, so that a test can check [`Self::recorded_alive`]
    /// with a stopped target that still lives. `false` when the process
    /// does not exist.
    #[cfg(any(test, feature = "test-support"))]
    pub fn record_stop_for_tests(&self, pid: u32) -> bool {
        let Some(facts) = platform::facts(pid) else {
            return false;
        };
        let leader = facts.identity();
        self.inner.quit_targets().push(StopTarget {
            leader,
            pgid: leader.pid,
            recorded_descendants: Vec::new(),
        });
        true
    }

    /// Normal quit. The stop procedure for each live child, at the same time.
    /// Each child gets the graceful signal of its driver and `grace` to end.
    /// It writes `ended_at` with the reason `stopped` and sends `Ended`.
    pub async fn stop_all(&self, grace: Duration) {
        let entries: Vec<Entry> = self.inner.live().drain().map(|(_, entry)| entry).collect();
        self.inner
            .quit_targets()
            .extend(entries.iter().map(Entry::target));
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
                    inner.end(None, &entry.row, EndReason::Stopped);
                })
            })
            .collect();
        for task in tasks {
            if let Err(error) = task.await {
                tracing::warn!(%error, "a stop task failed");
            }
        }
        self.inner.flush_ends().await;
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
    /// `Ended` for each child and puts the ends in the queue of the rows.
    pub fn stop_all_blocking(&self, grace: Duration) {
        self.inner.stop_all_blocking(grace);
    }
}

/// The managers of [`ProcessManager::install_exit_hooks`].
static EXIT_MANAGERS: Mutex<Vec<Weak<Inner>>> = Mutex::new(Vec::new());
/// Set when the hooks are installed.
static EXIT_HOOKS: OnceLock<()> = OnceLock::new();

fn exit_managers() -> MutexGuard<'static, Vec<Weak<Inner>>> {
    EXIT_MANAGERS.lock().unwrap_or_else(PoisonError::into_inner)
}

/// Stops the children of each registered manager. A second call (for
/// example a signal during the stop of a panic) stops only the children that
/// started after the first call: `stop_all_blocking` removes each child that
/// it stops.
fn stop_registered(grace: Duration) {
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
        .spawn(move || {
            // The pipe gets close-on-exec in a second call: no spawn between.
            let pipe = {
                let _guard = watchdog::spawn_lock();
                platform::exit_signal_pipe()
            };
            match pipe {
                Ok(mut pipe) => {
                    let _ = ready_tx.send(Ok(()));
                    read_exit_signals(&mut pipe);
                }
                Err(error) => {
                    let _ = ready_tx.send(Err(error.to_string()));
                }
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

/// Waits for an exit signal, stops the children and exits. With an exit
/// request ([`set_exit_request`]), the first signal asks for a graceful end
/// first, and the hard end follows only after [`GRACEFUL_EXIT_LIMIT`] or at a
/// second signal.
fn read_exit_signals(pipe: &mut std::fs::File) {
    let mut byte = [0u8; 1];
    let mut graceful = false;
    loop {
        match pipe.read(&mut byte) {
            Ok(1) => {
                let signal = i32::from(byte[0]);
                if !graceful
                    && let Some(request) = exit_request()
                    && start_exit_limit(signal)
                {
                    graceful = true;
                    tracing::info!(signal, "exit signal: the app ends gracefully");
                    request(128 + signal);
                    continue;
                }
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

/// Starts the thread that ends the process when a graceful end takes too
/// long. `false` when the thread does not start: then the hard end comes at
/// once.
fn start_exit_limit(signal: i32) -> bool {
    let spawned = std::thread::Builder::new()
        .name("exit-limit".into())
        .spawn(move || {
            std::thread::sleep(GRACEFUL_EXIT_LIMIT);
            tracing::warn!(
                signal,
                "the graceful end did not end in time: stop the children"
            );
            stop_registered(QUIT_GRACE);
            std::process::exit(128 + signal);
        });
    match spawned {
        Ok(_) => true,
        Err(error) => {
            tracing::warn!(%error, "no limit thread for the graceful end");
            false
        }
    }
}

/// Each 5 s: the queued ends first, then the heartbeat. While an end is not
/// written, no later heartbeat is written (I2).
async fn heartbeat_task(inner: Weak<Inner>) {
    let mut interval = tokio::time::interval(HEARTBEAT_INTERVAL);
    interval.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
    loop {
        interval.tick().await;
        let Some(inner) = inner.upgrade() else {
            return;
        };
        if !inner.flush_ends().await {
            tracing::warn!("an end of a child is not written: no heartbeat");
            continue;
        }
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

/// The marker of a new row: the identity of this core and 16 random bytes as
/// hex. With no identity of the core, the marker has only the random part:
/// a sweep then treats the core as alive and never touches the row.
fn new_marker(core: Option<&ProcessIdentity>) -> Result<String, ProcessError> {
    let mut bytes = [0u8; 16];
    getrandom::fill(&mut bytes)
        .map_err(|error| ProcessError::Io(std::io::Error::other(error.to_string())))?;
    let random: String = bytes.iter().map(|byte| format!("{byte:02x}")).collect();
    Ok(core.map_or_else(|| random.clone(), |core| sweep::marker_for(core, &random)))
}

#[async_trait]
impl ProcessSpawner for ProcessManager {
    async fn spawn(&self, spec: ChildSpec) -> Result<ManagedChild, ProcessError> {
        let inner = &self.inner;
        let marker = new_marker(inner.core.as_ref())?;
        let row = inner.log.record_spawning(&spec.owner, &marker).await?;

        // On Windows a command script of npm or a script with a `#!` line
        // starts through its real program (`platform::program_command`), and
        // a file with no such program does not start. An interpreter comes
        // from the `PATH` of the environment of the child.
        let search = spec.env.get("PATH");
        let spawned = match platform::program_command(&spec.program, search) {
            Some((program, first_args)) => {
                let mut command = tokio::process::Command::new(&program);
                command
                    .args(&first_args)
                    .args(&spec.args)
                    .env_clear()
                    .envs(spec.env.iter())
                    .envs(platform::program_environment(&spec.program, search))
                    .envs(spec.extra_env.iter().map(|(name, value)| (name, value)))
                    .env(CHILD_MARKER_VAR, &marker)
                    .current_dir(&spec.cwd)
                    .stdin(Stdio::piped())
                    .stdout(Stdio::piped())
                    .stderr(Stdio::piped())
                    .kill_on_drop(true);
                // The child leads a new group: a process group on Unix, a
                // job object on Windows.
                let _guard = watchdog::spawn_lock();
                platform::spawn_group_leader(&mut command)
            }
            None => Err(std::io::Error::new(
                std::io::ErrorKind::Unsupported,
                "the app cannot start this file: it is not a program, and it names no program that the app can find",
            )),
        };
        let mut child = match spawned {
            Ok(child) => child,
            Err(source) => {
                inner.end(None, &row, EndReason::Exited);
                inner.flush_ends().await;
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
        // The watchdog first. `send` only changes the wanted state: the
        // writer thread writes the entry some microseconds later. A crash of
        // the core in that gap, before the `started` row, leaves the child
        // with no record (design 4.5, "Limits").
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
        // The fork recorder watches the new leader at once (#454).
        inner.wake_fork_recorder();
        let stdio = (child.stdin.take(), child.stdout.take(), child.stderr.take());
        let mut control = ChildControl {
            child: Some(child),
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

/// The control of one started child.
///
/// A drop of the control before the end of the child is complete hands the
/// stop to a thread of its own (`DropCleanup`), so that the drop does not
/// block the async runtime and the stop also runs while the runtime shuts
/// down. The thread does what `wait` does (I1): the stop procedure with no
/// graceful step, then a wait until the leader does not run, then the group
/// signal through the handle (a child that the leader forked during the kill
/// is in the group then), the reap, the recorded descendants, and the end of
/// the record. Prefer `stop` to a drop: `stop` gives the graceful step.
pub struct ChildControl {
    /// `None` only after the drop moved it to the cleanup thread.
    child: Option<tokio::process::Child>,
    key: u64,
    row: String,
    /// The target at the start. The live entry adds the recorded
    /// descendants.
    target: StopTarget,
    graceful: GracefulSignal,
    inner: Arc<Inner>,
    /// Set when the end is complete: the child was reaped, its recorded
    /// descendants got the stop, and the end is in the queue. After that, no
    /// signal goes to its pid.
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

/// The exit status as [`ExitInfo`].
fn exit_info(status: std::io::Result<std::process::ExitStatus>) -> ExitInfo {
    match status {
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
    }
}

impl ChildControl {
    /// The pid of the child.
    pub fn pid(&self) -> u32 {
        self.target.leader.pid
    }

    /// New (#431): the identity of the leader that `process/` recorded at
    /// the start: the pid and the start time from the OS. A child that was
    /// already gone at the start has the start time 0, so it never passes
    /// `platform::check` (fail closed).
    pub fn identity(&self) -> ProcessIdentity {
        self.target.leader
    }

    /// Waits until the child exits. When the child does not run any more
    /// (before the reap), it stops the group of the child through the handle
    /// (I1). Then it reaps the child, stops each recorded descendant that is
    /// still alive, sends `Ended` and queues `ended_at` (reason `stopped`
    /// after `stop`, else `exited`). It waits at most [`FLUSH_WAIT`] for the
    /// row write: a task writes it when the database is busy, so the row can
    /// lag the return. Safe to cancel at each await, and safe to call again:
    /// it then returns the same value.
    pub async fn wait(&mut self) -> ExitInfo {
        if let Some(exit) = self.exit {
            self.flush_briefly().await;
            return exit;
        }
        let status = {
            let Some(child) = self.child.as_mut() else {
                return ExitInfo {
                    code: None,
                    signal: None,
                };
            };
            // The exit of the leader, before the reap, then the group signal
            // through the handle until the group is empty. The poll uses the
            // handle, so it also works for a child whose start time was not
            // read at the start.
            group::kill_group_after_leader(child, None, EXIT_POLL).await;
            child.wait().await
        };
        let info = exit_info(status);
        self.finish(info);
        self.flush_briefly().await;
        info
    }

    /// The stop of a child that its owner already asked to end, for example
    /// by the close of its stdin. On a system with a graceful signal this is
    /// [`ChildControl::stop`]: the signal is the request that each program
    /// knows. On a system with none (Windows) the stop procedure ends the
    /// child at once, so the child first gets `grace` to end itself; a child
    /// that still runs then gets the stop procedure. Without this wait, each
    /// stop on Windows would end a CLI in the middle of its work, for example
    /// a write to its session file.
    pub async fn stop_after_end_request(&mut self, grace: Duration) -> ExitInfo {
        if !platform::GRACEFUL_SIGNAL
            && let Ok(info) = tokio::time::timeout(grace, self.wait()).await
        {
            return info;
        }
        self.stop(grace).await
    }

    /// The stop procedure with the graceful step. `grace` is the wait of step
    /// 2. Then `wait`, which signals the group through the handle when the
    /// leader does not run any more (also a member that started in the
    /// graceful step). Safe to call more than one time, and safe to cancel. A
    /// child that already exited gets no signal: only its recorded
    /// descendants and, before the reap, its group (I1).
    ///
    /// A child that still runs after the stop procedure gets the end through
    /// its handle. The procedure finds the child by its pid and start time,
    /// and that can fail while the child runs: no start time was read at the
    /// start, or Windows does not open the process again. `wait` has no
    /// limit, so a child with no end here would block it (issue #480).
    pub async fn stop(&mut self, grace: Duration) -> ExitInfo {
        if self.exit.is_none() {
            if platform::check(&self.target.leader) == IdentityCheck::Same {
                self.stopping = true;
                let target = self.current_target();
                let graceful = Graceful::Yes {
                    signal: self.graceful,
                    wait: grace,
                };
                if let Err(error) =
                    tokio::task::spawn_blocking(move || stop_tree(&target, graceful)).await
                {
                    tracing::warn!(%error, "the stop task failed");
                }
            }
            // The handle is not reaped, so it identifies the child: the
            // signal cannot reach another process.
            if let Some(child) = self.child.as_mut()
                && platform::child_runs(child)
            {
                self.stopping = true;
                if let Err(error) = child.start_kill() {
                    tracing::debug!(%error, "cannot kill the child");
                }
            }
        }
        self.wait().await
    }

    /// The target with the recorded descendants.
    fn current_target(&self) -> StopTarget {
        current_target(&self.inner, self.key, &self.target)
    }

    /// Writes the queued ends, for at most [`FLUSH_WAIT`]. The task of
    /// `Inner::end` writes the rest.
    async fn flush_briefly(&self) {
        if tokio::time::timeout(FLUSH_WAIT, self.inner.flush_ends())
            .await
            .is_err()
        {
            tracing::debug!("the end of a child is not written yet: a task writes it");
        }
    }

    /// The end after the reap, with no await: the recorded descendants get
    /// `SIGKILL` (each after its own check; the leader is reaped, so no group
    /// signal), then the record goes (I1).
    fn finish(&mut self, info: ExitInfo) {
        for descendant in &self.current_target().recorded_descendants {
            platform::signal(descendant, Signal::Kill);
        }
        let reason = if self.stopping {
            EndReason::Stopped
        } else {
            EndReason::Exited
        };
        self.inner.end(Some(self.key), &self.row, reason);
        self.exit = Some(info);
    }
}

/// The target of a child with the recorded descendants of its live entry.
fn current_target(inner: &Inner, key: u64, start: &StopTarget) -> StopTarget {
    inner
        .live()
        .get(&key)
        .map_or_else(|| start.clone(), Entry::target)
}

/// The longest wait of the drop cleanup for the end of the leader after
/// `SIGKILL`, and then for the reap.
const DROP_EXIT_WAIT: Duration = Duration::from_secs(5);
/// The poll interval of the drop cleanup.
const DROP_POLL: Duration = Duration::from_millis(2);

/// The stop of a dropped [`ChildControl`], on a thread of its own.
struct DropCleanup {
    child: tokio::process::Child,
    key: u64,
    row: String,
    target: StopTarget,
    inner: Arc<Inner>,
    stopping: bool,
}

impl DropCleanup {
    /// The same order as `wait` after `stop` (I1). Blocking.
    fn run(mut self) {
        let ended_before = !platform::child_runs(&self.child);
        // Steps 1 to 4: the tree is read before the first signal.
        stop_tree(&self.target, Graceful::No);
        // The handle identifies the child also when no start time was read.
        if let Err(error) = self.child.start_kill() {
            tracing::debug!(%error, "cannot kill a dropped child");
        }
        // The leader got `SIGKILL`. When it does not run any more, each
        // child that it forked during the kill is a member of its group:
        // signal the group until it is empty.
        group::kill_group_after_leader_blocking(&self.child, DROP_EXIT_WAIT, DROP_POLL);
        let deadline = Instant::now() + DROP_EXIT_WAIT;
        loop {
            match self.child.try_wait() {
                Ok(None) if Instant::now() < deadline => std::thread::sleep(DROP_POLL),
                // Reaped, or not now: then tokio reaps it after the drop.
                Ok(_) | Err(_) => break,
            }
        }
        // The recorder can add a descendant while this thread works: read
        // the live entry again.
        let target = current_target(&self.inner, self.key, &self.target);
        for descendant in &target.recorded_descendants {
            platform::signal(descendant, Signal::Kill);
        }
        let reason = if ended_before && !self.stopping {
            EndReason::Exited
        } else {
            EndReason::Stopped
        };
        self.inner.end(Some(self.key), &self.row, reason);
    }
}

impl Drop for ChildControl {
    fn drop(&mut self) {
        if self.exit.is_some() {
            return;
        }
        let Some(child) = self.child.take() else {
            return;
        };
        let cleanup = DropCleanup {
            child,
            key: self.key,
            row: self.row.clone(),
            target: self.current_target(),
            inner: Arc::clone(&self.inner),
            stopping: self.stopping,
        };
        // When the thread does not start, the cleanup runs here.
        let slot = Arc::new(Mutex::new(Some(cleanup)));
        let thread_slot = Arc::clone(&slot);
        let spawned = std::thread::Builder::new()
            .name("child-drop".into())
            .spawn(move || {
                let cleanup = thread_slot
                    .lock()
                    .unwrap_or_else(PoisonError::into_inner)
                    .take();
                if let Some(cleanup) = cleanup {
                    cleanup.run();
                }
            });
        if let Err(error) = spawned {
            tracing::warn!(%error, "no thread for the stop of a dropped child: it runs here");
            let cleanup = slot.lock().unwrap_or_else(PoisonError::into_inner).take();
            if let Some(cleanup) = cleanup {
                cleanup.run();
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeMap;
    use std::ffi::OsString;

    use tokio::io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader, Lines};
    use tokio::process::{ChildStderr, ChildStdout};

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
            // `/bin/sh` on Unix. On Windows, the shell of Git for Windows.
            program: platform::posix_shell().expect("a POSIX shell"),
            args: vec!["-c".into(), script.into()],
            env: Arc::new(AgentEnv::from_vars(vars)),
            extra_env: vec![("FROM_EXTRA".into(), "b".into())],
            cwd: dir.to_path_buf(),
            graceful: GracefulSignal::Term,
        }
    }

    /// Waits for the line `ready` of the child. When another line or the end
    /// of the output comes, the failure text has the exit code and the error
    /// output of the child: they tell a kill by the core (137, or the end of
    /// the job) from a start of the shell that failed (issue #480).
    async fn expect_ready(
        lines: &mut Lines<BufReader<ChildStdout>>,
        stderr: &mut ChildStderr,
        control: &mut ChildControl,
    ) {
        let line = lines.next_line().await.unwrap();
        if line.as_deref() == Some("ready") {
            return;
        }
        let runs = platform::child_runs(control.child.as_ref().unwrap());
        let exit = tokio::time::timeout(Duration::from_secs(5), control.wait()).await;
        let mut errors = Vec::new();
        let _ = tokio::time::timeout(Duration::from_secs(1), stderr.read_to_end(&mut errors)).await;
        panic!(
            "the first line is {line:?}, not \"ready\"; the child ran at that moment: {runs}; its exit: {exit:?}; its error output: {:?}",
            String::from_utf8_lossy(&errors)
        );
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
        expect_ready(&mut lines, &mut child.stderr, &mut child.control).await;
        let leader = platform::facts(child.control.pid()).unwrap().identity();
        // #431: the recorded identity is the pid and the start time of the OS.
        assert_eq!(child.control.identity(), leader);
        let info = child.control.stop(Duration::from_millis(200)).await;
        assert_eq!((info.code, info.signal), platform::KILLED_EXIT);
        assert_eq!(platform::check(&leader), platform::IdentityCheck::Gone);
        assert_eq!(child.control.identity(), leader);
        // A second stop is safe and returns the same value.
        assert_eq!(child.control.stop(Duration::from_millis(10)).await, info);
        assert!(manager.live_children().is_empty());
    }

    /// A child that ends itself after the close of its stdin has the time
    /// for it on each system: its own exit code arrives, not the code of a
    /// kill. On Windows only the wait of `stop_after_end_request` gives that
    /// time.
    #[tokio::test]
    async fn a_child_that_was_asked_to_end_ends_itself_before_the_stop() {
        let dir = tempfile::tempdir().unwrap();
        let manager = manager(dir.path()).await;
        let mut child = manager
            .spawn(spec(
                dir.path(),
                "trap 'exit 7' TERM; echo ready; cat >/dev/null; exit 7",
            ))
            .await
            .unwrap();
        let mut lines = BufReader::new(child.stdout).lines();
        expect_ready(&mut lines, &mut child.stderr, &mut child.control).await;
        drop(child.stdin);
        let info = child
            .control
            .stop_after_end_request(Duration::from_secs(10))
            .await;
        assert_eq!((info.code, info.signal), (Some(7), None));
        assert!(manager.live_children().is_empty());
    }

    /// A child that does not end itself still gets the stop procedure after
    /// the wait.
    #[tokio::test]
    async fn a_child_that_does_not_end_itself_is_stopped_after_the_wait() {
        let dir = tempfile::tempdir().unwrap();
        let manager = manager(dir.path()).await;
        let mut child = manager
            .spawn(spec(
                dir.path(),
                "trap '' TERM; /bin/sleep 30 & echo ready; wait",
            ))
            .await
            .unwrap();
        let mut lines = BufReader::new(child.stdout).lines();
        expect_ready(&mut lines, &mut child.stderr, &mut child.control).await;
        let info = child
            .control
            .stop_after_end_request(Duration::from_millis(200))
            .await;
        assert_eq!((info.code, info.signal), platform::KILLED_EXIT);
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
        // The updater: each leader counts (and each recorded descendant).
        assert!(manager.recorded_alive() >= 2);
        manager.stop_all(Duration::from_secs(2)).await;
        assert!(manager.live_children().is_empty());
        let (mut a, mut b) = (a.control, b.control);
        a.wait().await;
        b.wait().await;
        for id in ids {
            assert_eq!(platform::check(&id), platform::IdentityCheck::Gone);
        }
        // The stopped children are still known, and none lives.
        assert_eq!(manager.recorded_alive(), 0);
        // With no watchdog, its end is at once.
        manager.end_watchdog(Duration::ZERO).await.unwrap();
        // The sweep never touches the rows of its own manager.
        assert_eq!(manager.sweep().await, SweepReport::default());
    }

    /// The updater (review of PR #579, P2-7): a stopped target whose process
    /// still lives counts, and a process that ended does not.
    #[tokio::test]
    async fn a_stopped_target_that_still_lives_counts() {
        let Some(sleep) = platform::posix_tool("sleep") else {
            return;
        };
        let dir = tempfile::tempdir().unwrap();
        let manager = manager(dir.path()).await;
        let mut sleeper = std::process::Command::new(sleep).arg("30").spawn().unwrap();
        assert_eq!(manager.recorded_alive(), 0);
        assert!(manager.record_stop_for_tests(sleeper.id()));
        assert_eq!(manager.recorded_alive(), 1);
        // The test started this process and holds its handle.
        sleeper.kill().unwrap();
        sleeper.wait().unwrap();
        assert_eq!(manager.recorded_alive(), 0);
    }

    /// Review of PR #487: the check of the identity fails while the child
    /// runs (here the recorded start time is wrong; on Windows an open of
    /// the process can fail). The stop then ends the child through its
    /// handle. It does not wait until the child ends itself.
    #[tokio::test]
    async fn a_stop_ends_a_child_whose_identity_check_fails() {
        let dir = tempfile::tempdir().unwrap();
        let manager = manager(dir.path()).await;
        let mut child = manager
            .spawn(spec(dir.path(), "echo ready; exec /bin/sleep 60"))
            .await
            .unwrap();
        let mut lines = BufReader::new(child.stdout).lines();
        expect_ready(&mut lines, &mut child.stderr, &mut child.control).await;
        let leader = child.control.target.leader;
        child.control.target.leader.started_at_us += 1;
        assert_ne!(
            platform::check(&child.control.target.leader),
            IdentityCheck::Same
        );
        tokio::time::timeout(
            Duration::from_secs(5),
            child.control.stop(Duration::from_millis(200)),
        )
        .await
        .expect("the stop waits for the child");
        assert_ne!(platform::check(&leader), IdentityCheck::Same);
        assert!(manager.live_children().is_empty());
    }

    #[tokio::test]
    async fn a_dropped_control_stops_its_child() {
        let dir = tempfile::tempdir().unwrap();
        let manager = manager(dir.path()).await;
        let mut child = manager
            .spawn(spec(
                dir.path(),
                "trap '' TERM; echo ready; \
                 i=0; while [ $i -lt 100 ]; do /bin/sleep 2 & i=$((i+1)); done; wait",
            ))
            .await
            .unwrap();
        let leader = platform::facts(child.control.pid()).unwrap().identity();
        let mut lines = BufReader::new(child.stdout).lines();
        expect_ready(&mut lines, &mut child.stderr, &mut child.control).await;
        drop(child.control);
        // The cleanup thread stops the leader and each member of its group
        // (also a `sleep` that the shell forked during the kill), then
        // removes the live entry.
        let deadline = Instant::now() + Duration::from_secs(5);
        while !manager.live_children().is_empty() {
            assert!(Instant::now() < deadline, "the cleanup did not end");
            tokio::time::sleep(Duration::from_millis(2)).await;
        }
        // Shorter than the 2 s of a `sleep`: a survivor cannot end by itself.
        let deadline = Instant::now() + Duration::from_millis(500);
        loop {
            let members: Vec<ProcessIdentity> = platform::all_processes()
                .into_iter()
                .filter(|process| process.pgid == leader.pid)
                .map(|process| process.identity())
                .collect();
            if members.is_empty() && manager.live_children().is_empty() {
                break;
            }
            if Instant::now() >= deadline {
                // Leave nothing behind, then fail.
                for member in &members {
                    platform::signal(member, platform::Signal::Kill);
                }
                panic!("alive in the group: {members:?}");
            }
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
        assert_eq!(platform::check(&leader), IdentityCheck::Gone);
    }

    #[test]
    fn a_panic_on_a_thread_that_is_not_main_does_not_end_the_process() {
        let ends = std::thread::spawn(panic_ends_process).join().unwrap();
        assert_eq!(ends, cfg!(panic = "abort"));
    }
}
