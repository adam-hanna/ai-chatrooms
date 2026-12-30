//! The watchdog: the app binary with the hidden argument `--watchdog`
//! (`docs/design.md`, section 4.5).
//!
//! The core starts it one time, before the first agent, in a session of its
//! own, with a pipe as its stdin. The write end of the pipe has close-on-exec,
//! so no agent holds a copy. The core sends each entry of the record on the
//! pipe. The watchdog keeps the open entries in memory and does not open the
//! database. When the read returns end of file, the core is dead (also after
//! a crash or `SIGKILL`): the watchdog runs the stop procedure with
//! [`Graceful::No`] for each open entry and exits.
//!
//! When the watchdog dies before the core, the link starts a new one and
//! sends it each open entry again. The link keeps the open entries for this.
//! A writer thread writes the entries, so the core never blocks on the pipe.

use std::collections::BTreeMap;
use std::ffi::OsStr;
use std::io::{BufRead, Write};
use std::path::{Path, PathBuf};
use std::process::{ChildStdin, Stdio};
use std::sync::{Arc, Condvar, Mutex, MutexGuard, PoisonError};
use std::time::{Duration, Instant};

use serde::{Deserialize, Serialize};

use super::ProcessError;
use super::platform::{self, ProcessIdentity};
use super::stop::{Graceful, StopTarget, stop_tree};

/// The hidden argument that makes the app binary run as the watchdog.
pub const WATCHDOG_ARG: &str = "--watchdog";

/// The first wait before a new start of a watchdog that died. It doubles
/// after each start that fails or dies soon, up to [`RESTART_DELAY_MAX`].
const RESTART_DELAY: Duration = Duration::from_millis(100);
const RESTART_DELAY_MAX: Duration = Duration::from_secs(10);
/// A watchdog that lived this long resets the wait to [`RESTART_DELAY`].
const STABLE_RUN: Duration = Duration::from_secs(60);

/// Each spawn of a child of the core that must not get a copy of the write
/// end of the watchdog pipe holds this lock. macOS has no `pipe2`, so the
/// standard library makes a pipe and sets close-on-exec in a second call. A
/// spawn on another thread between the two calls gets a copy. The process
/// manager, the watchdog link and the watched launcher hold the lock for each
/// spawn.
static SPAWN_LOCK: Mutex<()> = Mutex::new(());

/// Takes [`SPAWN_LOCK`].
pub(super) fn spawn_lock() -> MutexGuard<'static, ()> {
    SPAWN_LOCK.lock().unwrap_or_else(PoisonError::into_inner)
}

/// `main` calls this first. If the hidden argument `--watchdog` is present, it
/// runs the watchdog loop and returns `true`, and `main` then exits.
///
/// The argument must be the first one, so that an argument of the app with
/// the same text does not start the watchdog.
pub fn run_if_requested() -> bool {
    if std::env::args_os().nth(1).as_deref() != Some(OsStr::new(WATCHDOG_ARG)) {
        return false;
    }
    let open = read_entries(std::io::stdin().lock());
    stop_open(&open);
    true
}

/// Reads entries until end of file or a read error, and returns the entries
/// that are open at that time. A line that is not an entry is ignored.
pub fn read_entries(mut reader: impl BufRead) -> BTreeMap<String, StopTarget> {
    let mut open = BTreeMap::new();
    let mut line = Vec::new();
    loop {
        line.clear();
        match reader.read_until(b'\n', &mut line) {
            Ok(0) | Err(_) => return open,
            Ok(_) => {
                if let Ok(entry) = serde_json::from_slice::<WatchdogEntry>(&line) {
                    apply(&mut open, entry);
                }
            }
        }
    }
}

/// Runs the stop procedure with no graceful step for each open entry, at the
/// same time.
fn stop_open(open: &BTreeMap<String, StopTarget>) {
    std::thread::scope(|scope| {
        for target in open.values() {
            scope.spawn(move || stop_tree(target, Graceful::No));
        }
    });
}

/// Changes the open entries for one entry.
fn apply(open: &mut BTreeMap<String, StopTarget>, entry: WatchdogEntry) {
    match entry {
        WatchdogEntry::Started { id, target } => {
            open.insert(id, target);
        }
        WatchdogEntry::Descendants { id, descendants } => {
            if let Some(target) = open.get_mut(&id) {
                target.recorded_descendants = descendants;
            }
        }
        WatchdogEntry::Ended { id } => {
            open.remove(&id);
        }
    }
}

/// One entry on the stdin of the watchdog: one JSON line each.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "entry", rename_all = "snake_case")]
pub enum WatchdogEntry {
    Started {
        id: String,
        target: StopTarget,
    },
    /// The full list of the recorded descendants. It replaces the last list.
    Descendants {
        id: String,
        descendants: Vec<ProcessIdentity>,
    },
    Ended {
        id: String,
    },
}

/// The link from the core to the watchdog. When the link is dropped, the
/// pipe closes after the last entries, and the watchdog stops each entry that
/// is still open.
///
/// [`WatchdogLink::send`] never blocks on the pipe. It changes the wanted
/// state (the open entries) and wakes the writer thread. The writer writes the
/// difference between the entries that the watchdog has and the wanted state.
/// Thus a watchdog that does not read (stopped by a debugger, `SIGSTOP`)
/// blocks only the writer thread, the memory stays one entry for each open
/// child, and a new watchdog after a restart gets the full state.
pub struct WatchdogLink {
    shared: Arc<Shared>,
}

struct Shared {
    app_executable: PathBuf,
    state: Mutex<State>,
    /// The writer waits on it for a change of the state.
    wake: Condvar,
}

#[derive(Default)]
struct State {
    /// The wanted state: each open entry.
    open: BTreeMap<String, StopTarget>,
    /// The write end of the pipe of the watchdog that runs now. `None` while
    /// no watchdog runs, and after a failed write.
    pipe: Option<Arc<ChildStdin>>,
    /// One more for each new watchdog. The writer then writes the full state
    /// again.
    generation: u64,
    pid: Option<u32>,
    /// The link was dropped. The writer writes the last changes, closes the
    /// pipe and ends. The monitor does not start a new watchdog.
    closing: bool,
    /// The monitor ended: no watchdog of this link runs, and none starts
    /// again ([`WatchdogLink::close_and_wait`]).
    monitor_done: bool,
}

impl Shared {
    fn state(&self) -> MutexGuard<'_, State> {
        self.state.lock().unwrap_or_else(PoisonError::into_inner)
    }
}

impl std::fmt::Debug for WatchdogLink {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let state = self.shared.state();
        f.debug_struct("WatchdogLink")
            .field("pid", &state.pid)
            .field("open", &state.open.len())
            .finish()
    }
}

impl WatchdogLink {
    /// Starts the watchdog process: `app_executable --watchdog`, in a session
    /// of its own, with a pipe as its stdin. A monitor thread waits for the
    /// watchdog and starts a new one if it dies while the link lives. A writer
    /// thread writes the entries.
    ///
    /// # Errors
    ///
    /// Returns [`ProcessError::Spawn`] when the watchdog does not start, and
    /// [`ProcessError::Io`] when a thread cannot start.
    pub fn start(app_executable: &Path) -> Result<Self, ProcessError> {
        let (child, stdin) = spawn_watchdog(app_executable)?;
        let shared = Arc::new(Shared {
            app_executable: app_executable.to_path_buf(),
            state: Mutex::new(State {
                pipe: Some(Arc::new(stdin)),
                generation: 1,
                pid: Some(child.id()),
                ..State::default()
            }),
            wake: Condvar::new(),
        });
        let link = Self {
            shared: Arc::clone(&shared),
        };
        let writer_shared = Arc::clone(&shared);
        std::thread::Builder::new()
            .name("watchdog-writer".into())
            .spawn(move || write_entries(&writer_shared))
            .map_err(ProcessError::Io)?;
        let monitor_shared = Arc::clone(&shared);
        // On an error here, `link` is dropped: the writer closes the pipe and
        // the new watchdog, which has no entry, exits.
        std::thread::Builder::new()
            .name("watchdog-monitor".into())
            .spawn(move || monitor(&monitor_shared, child))
            .map_err(ProcessError::Io)?;
        Ok(link)
    }

    /// Changes the wanted state for one entry and wakes the writer. It never
    /// blocks on the pipe.
    pub fn send(&self, entry: &WatchdogEntry) {
        apply(&mut self.shared.state().open, entry.clone());
        self.shared.wake.notify_all();
    }

    /// The pid of the watchdog process that runs now, if one runs.
    pub fn pid(&self) -> Option<u32> {
        self.shared.state().pid
    }

    /// The entries that are open now: the children that the watchdog stops
    /// at the end of its input.
    pub fn open_targets(&self) -> Vec<StopTarget> {
        self.shared.state().open.values().cloned().collect()
    }

    /// The updater (`docs/design-updater.md`, section 7.2, step 4): closes
    /// the pipe after the last entries and waits until the watchdog exited
    /// and no new one can start, at most `limit`. At the end of its input
    /// the watchdog stops each open entry. It blocks the thread. `true` when
    /// the watchdog ended in time.
    ///
    /// A watchdog that does not read its pipe (stopped by a debugger) never
    /// sees the end of its input: then the result is `false`.
    pub fn close_and_wait(&self, limit: Duration) -> bool {
        let deadline = Instant::now() + limit;
        let mut state = self.shared.state();
        state.closing = true;
        self.shared.wake.notify_all();
        while !state.monitor_done {
            let left = deadline.saturating_duration_since(Instant::now());
            if left.is_zero() {
                return false;
            }
            state = self
                .shared
                .wake
                .wait_timeout(state, left)
                .unwrap_or_else(PoisonError::into_inner)
                .0;
        }
        true
    }
}

impl Drop for WatchdogLink {
    fn drop(&mut self) {
        self.shared.state().closing = true;
        self.shared.wake.notify_all();
    }
}

/// The entries that change what the watchdog has (`written`) into the wanted
/// state (`open`).
fn difference(
    written: &BTreeMap<String, StopTarget>,
    open: &BTreeMap<String, StopTarget>,
) -> Vec<WatchdogEntry> {
    let mut entries: Vec<WatchdogEntry> = written
        .keys()
        .filter(|id| !open.contains_key(*id))
        .map(|id| WatchdogEntry::Ended { id: id.clone() })
        .collect();
    for (id, target) in open {
        match written.get(id) {
            Some(old) if old == target => {}
            Some(old) if old.leader == target.leader && old.pgid == target.pgid => {
                entries.push(WatchdogEntry::Descendants {
                    id: id.clone(),
                    descendants: target.recorded_descendants.clone(),
                });
            }
            _ => entries.push(WatchdogEntry::Started {
                id: id.clone(),
                target: target.clone(),
            }),
        }
    }
    entries
}

/// Writes one entry as one JSON line.
fn write_entry(mut pipe: &ChildStdin, entry: &WatchdogEntry) -> std::io::Result<()> {
    let mut line = serde_json::to_vec(entry).map_err(std::io::Error::other)?;
    line.push(b'\n');
    pipe.write_all(&line)
}

/// The writer thread. It writes outside the lock, so `send` never waits for
/// the pipe.
fn write_entries(shared: &Shared) {
    let mut written: BTreeMap<String, StopTarget> = BTreeMap::new();
    let mut written_generation = 0;
    loop {
        let (pipe, entries, last) = {
            let mut state = shared.state();
            loop {
                if state.generation != written_generation {
                    written.clear();
                    written_generation = state.generation;
                }
                let entries = difference(&written, &state.open);
                if state.closing {
                    // The last changes, then the end of file.
                    break (state.pipe.take(), entries, true);
                }
                if let Some(pipe) = &state.pipe
                    && !entries.is_empty()
                {
                    break (Some(Arc::clone(pipe)), entries, false);
                }
                state = shared
                    .wake
                    .wait(state)
                    .unwrap_or_else(PoisonError::into_inner);
            }
        };
        if let Some(pipe) = &pipe {
            for entry in entries {
                if let Err(error) = write_entry(pipe, &entry) {
                    tracing::warn!(%error, "cannot write to the watchdog");
                    // The monitor sees the exit and starts a new watchdog.
                    let mut state = shared.state();
                    if state.generation == written_generation {
                        state.pipe = None;
                    }
                    break;
                }
                apply(&mut written, entry);
            }
        }
        if last {
            // Dropping `pipe` closes the write end: end of file.
            return;
        }
    }
}

/// Starts one watchdog process and returns it with the write end of its pipe.
fn spawn_watchdog(
    app_executable: &Path,
) -> Result<(std::process::Child, ChildStdin), ProcessError> {
    let mut command = tokio::process::Command::new(app_executable);
    command
        .arg(WATCHDOG_ARG)
        .stdin(Stdio::piped())
        .stdout(Stdio::null())
        .stderr(Stdio::null());
    // A session of its own: no signal to the group or the terminal of the
    // core reaches it.
    platform::new_session(&mut command);
    let spawned = {
        let _guard = spawn_lock();
        command.as_std_mut().spawn()
    };
    let mut child = spawned.map_err(|source| ProcessError::Spawn {
        program: app_executable.display().to_string(),
        source,
    })?;
    let stdin = child.stdin.take();
    let checked = stdin
        .ok_or_else(|| std::io::Error::other("the watchdog has no stdin pipe"))
        .and_then(|stdin| platform::ensure_close_on_exec(&stdin).map(|()| stdin));
    match checked {
        Ok(stdin) => Ok((child, stdin)),
        Err(error) => {
            // The child is not reaped, so its pid is still its own.
            if let Err(kill_error) = child.kill() {
                tracing::debug!(%kill_error, "cannot kill the new watchdog");
            }
            let _ = child.wait();
            Err(ProcessError::Io(error))
        }
    }
}

/// The monitor thread: it waits for the watchdog and starts a new one when it
/// dies while the link lives. The writer then sends the full state to it.
/// At its end it sets `monitor_done` and wakes each waiter.
fn monitor(shared: &Shared, child: std::process::Child) {
    watch(shared, child);
    shared.state().monitor_done = true;
    shared.wake.notify_all();
}

/// The loop of [`monitor`]. It returns when the link closes.
fn watch(shared: &Shared, mut child: std::process::Child) {
    let mut delay = RESTART_DELAY;
    let mut started = Instant::now();
    loop {
        let status = child.wait();
        {
            let mut state = shared.state();
            state.pipe = None;
            state.pid = None;
            if state.closing {
                return;
            }
        }
        tracing::warn!(
            ?status,
            "the watchdog exited while the core runs: start it again"
        );
        if started.elapsed() >= STABLE_RUN {
            delay = RESTART_DELAY;
        }
        child = loop {
            std::thread::sleep(delay);
            delay = (delay * 2).min(RESTART_DELAY_MAX);
            if shared.state().closing {
                return;
            }
            match spawn_watchdog(&shared.app_executable) {
                Ok((new_child, stdin)) => {
                    let mut state = shared.state();
                    if !state.closing {
                        state.pipe = Some(Arc::new(stdin));
                        state.pid = Some(new_child.id());
                        state.generation += 1;
                        shared.wake.notify_all();
                    }
                    // When the link closed meanwhile, `stdin` is dropped
                    // here, the new watchdog gets end of file with no entry,
                    // and the next wait returns.
                    break new_child;
                }
                Err(error) => {
                    tracing::warn!(%error, "the watchdog does not start again");
                }
            }
        };
        started = Instant::now();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn target(pid: u32) -> StopTarget {
        StopTarget {
            leader: ProcessIdentity {
                pid,
                started_at_us: 1,
            },
            pgid: pid,
            recorded_descendants: vec![],
        }
    }

    #[test]
    fn the_watchdog_runs_only_with_the_hidden_first_argument() {
        // The test binary has other arguments, or none.
        assert!(!run_if_requested());
    }

    #[test]
    fn an_entry_is_one_json_line() {
        let entries = [
            WatchdogEntry::Ended { id: "c1".into() },
            WatchdogEntry::Started {
                id: "c2".into(),
                target: target(7),
            },
            WatchdogEntry::Descendants {
                id: "c2".into(),
                descendants: vec![ProcessIdentity {
                    pid: 8,
                    started_at_us: 2,
                }],
            },
        ];
        for entry in entries {
            let line = serde_json::to_string(&entry).unwrap();
            assert!(!line.contains('\n'));
            assert_eq!(serde_json::from_str::<WatchdogEntry>(&line).unwrap(), entry);
        }
    }

    #[test]
    fn read_entries_keeps_the_open_entries_at_end_of_file() {
        let descendants = vec![ProcessIdentity {
            pid: 9,
            started_at_us: 3,
        }];
        let lines = [
            serde_json::to_string(&WatchdogEntry::Started {
                id: "a".into(),
                target: target(7),
            })
            .unwrap(),
            serde_json::to_string(&WatchdogEntry::Started {
                id: "b".into(),
                target: target(8),
            })
            .unwrap(),
            "not an entry".to_owned(),
            serde_json::to_string(&WatchdogEntry::Descendants {
                id: "b".into(),
                descendants: descendants.clone(),
            })
            .unwrap(),
            serde_json::to_string(&WatchdogEntry::Descendants {
                id: "unknown".into(),
                descendants: descendants.clone(),
            })
            .unwrap(),
            serde_json::to_string(&WatchdogEntry::Ended { id: "a".into() }).unwrap(),
        ];
        // The last line has no line end: a write that the death of the core
        // cut.
        let text = format!("{}\n{{\"entry\":\"sta", lines.join("\n"));
        let open = read_entries(text.as_bytes());
        assert_eq!(open.len(), 1);
        let b = &open["b"];
        assert_eq!(b.leader.pid, 8);
        assert_eq!(b.recorded_descendants, descendants);
    }

    #[test]
    fn the_writer_writes_only_the_difference() {
        let mut written = BTreeMap::new();
        let mut open = BTreeMap::new();
        open.insert("a".to_owned(), target(7));
        open.insert("b".to_owned(), target(8));
        let first = difference(&written, &open);
        assert_eq!(first.len(), 2);
        for entry in first {
            apply(&mut written, entry);
        }
        assert_eq!(written, open);
        assert!(difference(&written, &open).is_empty());

        // New descendants of `b`, `a` ended, `c` started.
        let descendants = vec![ProcessIdentity {
            pid: 9,
            started_at_us: 3,
        }];
        if let Some(b) = open.get_mut("b") {
            b.recorded_descendants.clone_from(&descendants);
        }
        open.remove("a");
        open.insert("c".to_owned(), target(10));
        let second = difference(&written, &open);
        assert_eq!(
            second,
            vec![
                WatchdogEntry::Ended { id: "a".into() },
                WatchdogEntry::Descendants {
                    id: "b".into(),
                    descendants,
                },
                WatchdogEntry::Started {
                    id: "c".into(),
                    target: target(10),
                },
            ]
        );
        for entry in second {
            apply(&mut written, entry);
        }
        assert_eq!(written, open);
    }

    #[test]
    fn a_link_to_a_missing_program_does_not_start() {
        assert!(matches!(
            WatchdogLink::start(Path::new("/nonexistent/aichatrooms")),
            Err(ProcessError::Spawn { .. })
        ));
    }
}
