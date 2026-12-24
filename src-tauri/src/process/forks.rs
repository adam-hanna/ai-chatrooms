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
//! watches it too. The record thus has a new child some microseconds after
//! the fork, while its parent lives.
//!
//! The thread reads the live children of the manager each
//! [`SYNC_INTERVAL`]. A new leader gets its watch then, and the thread reads
//! the tree that the leader made before (each process whose parent still
//! lives). The poll of the recorder stays: it removes the processes that
//! ended, writes the row, and is the only record on a system with no fork
//! watch.
//!
//! The thread only reads and records. It sends no signal.

use std::collections::HashMap;
use std::sync::Weak;
use std::time::Duration;

use super::platform::{self, ForkEvents, ForkWatch, ProcessIdentity};

/// The longest time between the start of a child and the watch of its
/// leader. The thread also wakes at each event.
pub(super) const SYNC_INTERVAL: Duration = Duration::from_millis(20);

/// What the thread needs from the manager.
pub(super) trait Record: Send + Sync + 'static {
    /// The leader of each live child, by the key of the child.
    fn leaders(&self) -> Vec<(u64, ProcessIdentity)>;
    /// Adds new descendants to the record of the child `key`.
    fn add_descendants(&self, key: u64, found: &[ProcessIdentity]);
}

/// Starts the thread when the system has a fork watch. It ends when the
/// record is dropped. Returns `true` when the thread runs.
pub(super) fn start<R: Record>(record: Weak<R>) -> bool {
    let Some(watch) = ForkWatch::new() else {
        return false;
    };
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
        let events = watch.wait(SYNC_INTERVAL);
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
            self.watch_tree(watch, key, leader, &mut found);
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
        for pid in &events.exited {
            self.watched.remove(pid);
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
    /// Adds each process below `root` to `found`.
    fn watch_tree(
        &mut self,
        watch: &ForkWatch,
        key: u64,
        root: ProcessIdentity,
        found: &mut Vec<ProcessIdentity>,
    ) {
        let mut next = vec![root];
        while let Some(process) = next.pop() {
            // Watch first, then read the children: a fork after the read
            // then gives an event.
            if !watch.add(&process) {
                continue;
            }
            self.watched.insert(process.pid, (key, process));
            for child in platform::children_of(&process) {
                if self.is_new(&child) {
                    found.push(child);
                    next.push(child);
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use std::sync::{Arc, Mutex};
    use std::time::Instant;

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

    /// A shell that starts a `sleep` in a subshell that ends 100 ms later,
    /// so the `sleep` leaves the tree. The fork watch must record it before
    /// that.
    #[test]
    fn a_child_whose_parent_exits_is_recorded_while_the_parent_lived() {
        if ForkWatch::new().is_none() {
            println!("skipped: this system has no fork watch");
            return;
        }
        let Some(shell) = platform::posix_shell() else {
            return;
        };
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
        let record = Arc::new(FakeRecord::default());
        record.leaders.lock().unwrap().push((7, leader_id));
        assert!(start(Arc::downgrade(&record)));
        // Wait for the watch of the leader.
        std::thread::sleep(SYNC_INTERVAL * 5);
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
        let deadline = Instant::now() + Duration::from_secs(5);
        while !record.found.lock().unwrap().contains(&(7, sleep)) {
            assert!(Instant::now() < deadline, "the sleep was not recorded");
            std::thread::sleep(Duration::from_millis(5));
        }
        assert!(platform::signal(&sleep, platform::Signal::Kill));
        drop(stdin);
        leader.wait().unwrap();
    }
}
