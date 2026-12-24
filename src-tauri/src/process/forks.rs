//! The fork part of the descendant recorder (issue #454; `docs/design.md`,
//! section 4.5, "The record").
//!
//! The poll of the recorder reads the process tree of each agent each 2 s. A
//! process in a new session that leaves the tree before a poll (its parent
//! ended, for example a CLI that was killed during a tool command) has no
//! other link to its agent. On a system with a fork watch
//! (`platform::ForkWatch`, macOS), a thread of its own watches each process
//! of each tree. When a watched process forks, the thread reads the children
//! of that process at once, adds each new one to the record of its agent and
//! watches it too. The record thus has a new child while its parent lives:
//! measured 0.2 to 0.3 ms after its start (median), 1.6 to 2.4 ms at the 99th
//! percentile, and up to 94 ms in a fork storm (`docs/design.md`, section
//! 4.5, "The fork recorder").
//!
//! The thread waits with no time limit. The manager wakes it
//! (`ForkWatch::wake`) when a child starts, when a child ends and when the
//! manager is dropped. At each wake the thread reads the live children of
//! the manager: a new leader gets its watch, and the thread reads the tree
//! that the leader made before (each process whose parent still lives). With
//! no child, the thread does not wake. The poll of the recorder stays: it
//! removes the processes that ended, writes the row, and is the only record
//! on a system with no fork watch.
//!
//! The thread only reads and records. It sends no signal.

use std::collections::HashMap;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Weak};

use super::platform::{self, ForkEvents, ForkWatch, IdentityCheck, ProcessIdentity};

/// What the thread needs from the manager.
pub(super) trait Record: Send + Sync + 'static {
    /// The leader of each live child, by the key of the child.
    fn leaders(&self) -> Vec<(u64, ProcessIdentity)>;
    /// Adds new descendants to the record of the child `key`.
    fn add_descendants(&self, key: u64, found: &[ProcessIdentity]);
}

/// Set after the first warning that the fork watch does not open.
static WARNED: AtomicBool = AtomicBool::new(false);

/// Opens the fork watch. `None` on a system with no fork watch, and when it
/// does not open: then only the poll records, with its gap of 2 s, and the
/// first failure of the process gives a warning.
pub(super) fn open() -> Option<Arc<ForkWatch>> {
    let watch = ForkWatch::new();
    if watch.is_none() && platform::HAS_FORK_WATCH && !WARNED.swap(true, Ordering::Relaxed) {
        tracing::warn!(
            error = %std::io::Error::last_os_error(),
            "the fork watch does not open: only the poll records the descendants (each 2 s)"
        );
    }
    watch.map(Arc::new)
}

/// Starts the thread on `watch`. It ends when the record is dropped: the
/// record wakes the watch at its drop. Returns `true` when the thread runs.
pub(super) fn start<R: Record>(record: Weak<R>, watch: Arc<ForkWatch>) -> bool {
    let spawned = std::thread::Builder::new()
        .name("fork-recorder".into())
        .spawn(move || run(&record, &watch));
    match spawned {
        Ok(_) => true,
        Err(error) => {
            tracing::warn!(%error, "no thread for the fork recorder: only the poll records");
            false
        }
    }
}

fn run<R: Record>(record: &Weak<R>, watch: &ForkWatch) {
    let mut state = State::default();
    loop {
        {
            let Some(record) = record.upgrade() else {
                return;
            };
            state.sync(&*record, watch);
        }
        let events = watch.wait(None);
        let Some(record) = record.upgrade() else {
            return;
        };
        state.apply(&*record, watch, &events);
    }
}

/// The watched processes of the thread.
#[derive(Debug, Default)]
struct State {
    /// The leader of each live child, by its key.
    leaders: HashMap<u64, ProcessIdentity>,
    /// Each watched process (also each leader), by its pid: the key of its
    /// child and its identity.
    watched: HashMap<u32, (u64, ProcessIdentity)>,
}

impl State {
    /// Watches each new leader and its tree, and ends the watch of the
    /// processes of each child that is not live any more.
    fn sync<R: Record>(&mut self, record: &R, watch: &ForkWatch) {
        let live: HashMap<u64, ProcessIdentity> = record.leaders().into_iter().collect();
        let ended: Vec<u64> = self
            .leaders
            .keys()
            .filter(|key| !live.contains_key(key))
            .copied()
            .collect();
        for key in ended {
            self.leaders.remove(&key);
            self.watched.retain(|pid, (owner, _)| {
                if *owner == key {
                    watch.remove(*pid);
                    false
                } else {
                    true
                }
            });
        }
        for (key, leader) in live {
            if self.leaders.contains_key(&key) {
                continue;
            }
            self.leaders.insert(key, leader);
            let mut found = Vec::new();
            if !self.watch_tree(watch, key, leader, &mut found) {
                tracing::debug!(
                    pid = leader.pid,
                    "no fork watch for a leader (it ended, or its start time is not known)"
                );
            }
            if !found.is_empty() {
                record.add_descendants(key, &found);
            }
        }
    }

    /// Reads the children of each process that forked, and ends the watch of
    /// each process that exited.
    fn apply<R: Record>(&mut self, record: &R, watch: &ForkWatch, events: &ForkEvents) {
        // A fork first: a process that forked and exited in the same wait
        // can still have its child. The read of its children then finds it
        // only when the process still lives.
        let mut found: HashMap<u64, Vec<ProcessIdentity>> = HashMap::new();
        for pid in &events.forked {
            let Some((key, parent)) = self.watched.get(pid).copied() else {
                continue;
            };
            let list = found.entry(key).or_default();
            for child in platform::children_of(&parent) {
                if self.is_new(&child) {
                    list.push(child);
                    self.watch_tree(watch, key, child, list);
                }
            }
        }
        // A watch goes only when its process does not run any more. A new
        // process of the tree can have the pid of a process that exited in
        // the same wait, and its watch then stays.
        for pid in &events.exited {
            if self
                .watched
                .get(pid)
                .is_some_and(|(_, known)| platform::check(known) != IdentityCheck::Same)
            {
                self.watched.remove(pid);
            }
        }
        for (key, list) in found {
            if !list.is_empty() {
                record.add_descendants(key, &list);
            }
        }
    }

    fn is_new(&self, process: &ProcessIdentity) -> bool {
        self.watched.get(&process.pid).map(|(_, known)| known) != Some(process)
    }

    /// Watches `root` and each process below it that is not watched yet.
    /// Adds each process below `root` to `found`. Returns `false` when
    /// `root` has no watch.
    fn watch_tree(
        &mut self,
        watch: &ForkWatch,
        key: u64,
        root: ProcessIdentity,
        found: &mut Vec<ProcessIdentity>,
    ) -> bool {
        let mut root_watched = false;
        let mut next = vec![root];
        while let Some(process) = next.pop() {
            // Watch first, then read the children: a fork after the read
            // then gives an event.
            if !watch.add(&process) {
                continue;
            }
            root_watched |= process == root;
            self.watched.insert(process.pid, (key, process));
            for child in platform::children_of(&process) {
                if self.is_new(&child) {
                    found.push(child);
                    next.push(child);
                }
            }
        }
        root_watched
    }
}

#[cfg(test)]
mod tests {
    use std::sync::Mutex;
    use std::time::{Duration, Instant};

    use super::*;

    #[derive(Default)]
    struct FakeRecord {
        leaders: Mutex<Vec<(u64, ProcessIdentity)>>,
        found: Mutex<Vec<(u64, ProcessIdentity)>>,
    }

    impl Record for FakeRecord {
        fn leaders(&self) -> Vec<(u64, ProcessIdentity)> {
            self.leaders.lock().unwrap().clone()
        }

        fn add_descendants(&self, key: u64, found: &[ProcessIdentity]) {
            self.found
                .lock()
                .unwrap()
                .extend(found.iter().map(|process| (key, *process)));
        }
    }

    /// Kills the processes of the test also when the test fails.
    #[derive(Default)]
    struct Kill(Vec<ProcessIdentity>);

    impl Drop for Kill {
        fn drop(&mut self) {
            for process in &self.0 {
                platform::signal(process, platform::Signal::Kill);
            }
        }
    }

    /// A shell that waits for a line, then a `sleep` in it. Returns the
    /// shell and the identities of the shell and of the `sleep`.
    fn shell_with_a_child() -> (std::process::Child, ProcessIdentity, ProcessIdentity) {
        let shell = platform::posix_shell().unwrap();
        let mut leader = std::process::Command::new(shell)
            .args(["-c", "sleep 30 & echo $! >&2; read line"])
            .stdin(std::process::Stdio::piped())
            .stderr(std::process::Stdio::piped())
            .spawn()
            .unwrap();
        let leader_id = platform::facts(leader.id()).unwrap().identity();
        let mut line = String::new();
        std::io::BufRead::read_line(
            &mut std::io::BufReader::new(leader.stderr.take().unwrap()),
            &mut line,
        )
        .unwrap();
        let child = platform::facts(line.trim().parse().unwrap())
            .unwrap()
            .identity();
        (leader, leader_id, child)
    }

    /// A shell that starts a `sleep` in a subshell that ends 100 ms later,
    /// so the `sleep` leaves the tree. The fork watch must record it before
    /// that.
    #[test]
    fn a_child_whose_parent_exits_is_recorded_while_the_parent_lived() {
        let Some(watch) = open() else {
            println!("skipped: this system has no fork watch");
            return;
        };
        let Some(shell) = platform::posix_shell() else {
            return;
        };
        let mut kill = Kill::default();
        let mut leader = std::process::Command::new(shell)
            .args([
                "-c",
                "read line; (sleep 30 & echo $! >&2; sleep 0.1); read line",
            ])
            .stdin(std::process::Stdio::piped())
            .stderr(std::process::Stdio::piped())
            .spawn()
            .unwrap();
        let leader_id = platform::facts(leader.id()).unwrap().identity();
        kill.0.push(leader_id);
        let record = Arc::new(FakeRecord::default());
        record.leaders.lock().unwrap().push((7, leader_id));
        assert!(start(Arc::downgrade(&record), Arc::clone(&watch)));
        // The manager wakes the thread at the start of a child.
        watch.wake();
        std::thread::sleep(Duration::from_millis(50));
        let mut stdin = leader.stdin.take().unwrap();
        std::io::Write::write_all(&mut stdin, b"go\n").unwrap();
        let mut line = String::new();
        std::io::BufRead::read_line(
            &mut std::io::BufReader::new(leader.stderr.take().unwrap()),
            &mut line,
        )
        .unwrap();
        let sleep = platform::facts(line.trim().parse().unwrap())
            .unwrap()
            .identity();
        kill.0.push(sleep);
        let deadline = Instant::now() + Duration::from_secs(5);
        while !record.found.lock().unwrap().contains(&(7, sleep)) {
            assert!(Instant::now() < deadline, "the sleep was not recorded");
            std::thread::sleep(Duration::from_millis(5));
        }
        drop(stdin);
        drop(kill);
        leader.wait().unwrap();
        // The drop of the record ends the thread at the next wake.
        drop(record);
        watch.wake();
    }

    /// P3-5 of the review of #454: an exit event of a pid whose watched
    /// process still runs (a new process got the pid) keeps the watch. A
    /// fork of a watched entry with a stale identity records nothing.
    #[test]
    fn a_stale_entry_records_nothing_and_a_live_entry_keeps_its_watch() {
        let Some(watch) = open() else {
            println!("skipped: this system has no fork watch");
            return;
        };
        let (mut leader, leader_id, child) = shell_with_a_child();
        let mut kill = Kill(vec![leader_id, child]);
        let record = FakeRecord::default();
        let mut state = State::default();
        let stale = ProcessIdentity {
            started_at_us: leader_id.started_at_us + 1,
            ..leader_id
        };
        state.watched.insert(leader_id.pid, (3, stale));
        state.apply(
            &record,
            &watch,
            &ForkEvents {
                forked: vec![leader_id.pid],
                exited: vec![],
            },
        );
        assert!(record.found.lock().unwrap().is_empty());
        // The same pid with its true identity: an exit event for the pid
        // keeps the watch, because the process runs.
        state.watched.insert(leader_id.pid, (3, leader_id));
        state.apply(
            &record,
            &watch,
            &ForkEvents {
                forked: vec![],
                exited: vec![leader_id.pid],
            },
        );
        assert!(state.watched.contains_key(&leader_id.pid));
        // A fork event of the live entry records the child.
        state.apply(
            &record,
            &watch,
            &ForkEvents {
                forked: vec![leader_id.pid],
                exited: vec![],
            },
        );
        assert_eq!(*record.found.lock().unwrap(), vec![(3, child)]);
        drop(leader.stdin.take());
        kill.0.retain(|process| *process != leader_id);
        drop(kill);
        leader.wait().unwrap();
    }
}
