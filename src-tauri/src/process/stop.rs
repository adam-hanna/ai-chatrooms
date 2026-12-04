//! The one stop procedure (`docs/design.md`, section 4.5). Blocking code with
//! no runtime, so that the panic hook, the signal handler and the watchdog can
//! call it.
//!
//! The four steps:
//!
//! 1. Read the process tree of the agent and add the recorded descendants.
//!    Do this before the first signal.
//! 2. With [`Graceful::Yes`]: send the graceful signal and wait. The CLI then
//!    removes its own children.
//! 3. `SIGKILL` the process group, after the identity check of the leader.
//! 4. `SIGKILL` each process of step 1 that is still alive, each after its own
//!    identity check.
//!
//! No signal goes to a bare pid: each one follows the identity check of
//! `platform.rs`. A process that is gone, or whose pid another process has
//! now, gets no signal.
//!
//! The group signal needs the identity of the leader (`platform::signal_group`).
//! When the leader is not alive, only the identities of step 1 (the tree and
//! the recorded descendants) get a signal: a group ID alone is never an
//! identity. A caller that holds the child and did not reap it
//! (`ChildControl`) also signals the group through the handle
//! (`platform::signal_unreaped_group`), for example when the leader ended in
//! the graceful step.
//!
//! Limits: a process that the tree starts in the few milliseconds between the
//! read of the tree and the kill of its parent is not in the list. Its parent
//! is then pid 1 (or a subreaper on Linux), so nothing links it to the agent.
//! A process that left both the tree and the group (a new session) before the
//! recorder saw it is also not in the list.

use std::collections::HashSet;
use std::time::{Duration, Instant};

use serde::{Deserialize, Serialize};

use super::GracefulSignal;
use super::platform::{self, IdentityCheck, ProcessIdentity, Signal};

/// What the stop procedure stops.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct StopTarget {
    /// The agent process. It leads its process group.
    pub leader: ProcessIdentity,
    pub pgid: u32,
    /// The descendants that the core recorded while the child lived.
    pub recorded_descendants: Vec<ProcessIdentity>,
}

/// The graceful step of the stop procedure.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Graceful {
    No,
    Yes {
        signal: GracefulSignal,
        wait: Duration,
    },
}

/// What the stop procedure did.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct StopReport {
    /// The leader ended in the graceful step.
    pub graceful_exit: bool,
    /// The count of live processes that got `SIGKILL` in step 3 or step 4.
    /// Each process counts one time.
    pub killed: u32,
}

/// The interval of the poll in the graceful wait.
const POLL: Duration = Duration::from_millis(20);

/// Runs the stop procedure. It blocks the thread for at most the wait of the
/// graceful step plus the time of the signals (some milliseconds).
pub fn stop_tree(target: &StopTarget, graceful: Graceful) -> StopReport {
    // Step 1. `descendants` is empty when the leader is not the recorded
    // process.
    let mut tree = platform::descendants(&target.leader);
    add_new(&mut tree, &target.recorded_descendants);

    // Step 2.
    let mut report = StopReport::default();
    if let Graceful::Yes { signal, wait } = graceful
        && platform::signal(&target.leader, signal.into())
    {
        let deadline = Instant::now() + wait;
        loop {
            if platform::check(&target.leader) != IdentityCheck::Same {
                report.graceful_exit = true;
                break;
            }
            if Instant::now() >= deadline {
                break;
            }
            std::thread::sleep(POLL);
        }
        // A process that started during the wait. The leader must still be
        // the recorded process, else the list is empty.
        let late = platform::descendants(&target.leader);
        add_new(&mut tree, &late);
    }

    // Step 3. The members of the group get `SIGKILL` from `killpg`. Count
    // the live members first: the group signal needs the identity of the
    // leader, so these are the members of the group of the agent.
    let mut killed: HashSet<ProcessIdentity> = HashSet::new();
    if platform::check(&target.leader) == IdentityCheck::Same {
        let members: Vec<ProcessIdentity> = platform::all_processes()
            .into_iter()
            .filter(|process| process.pgid == target.pgid)
            .map(|process| process.identity())
            .collect();
        if platform::signal_group(&target.leader, target.pgid, Signal::Kill) {
            killed.extend(members);
        }
    }
    // The leader left its group, or the group signal failed.
    if platform::signal(&target.leader, Signal::Kill) {
        killed.insert(target.leader);
    }

    // Step 4. A process that got the group signal can still be alive for a
    // moment. A second `SIGKILL` to it is harmless, and it counts one time.
    for process in &tree {
        if platform::signal(process, Signal::Kill) {
            killed.insert(*process);
        }
    }
    report.killed = u32::try_from(killed.len()).unwrap_or(u32::MAX);
    report
}

/// Adds each identity of `more` that `list` does not have.
fn add_new(list: &mut Vec<ProcessIdentity>, more: &[ProcessIdentity]) {
    for identity in more {
        if !list.contains(identity) {
            list.push(*identity);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_target_that_is_gone_gets_no_signal() {
        // A pid that no live process has with this start time.
        let target = StopTarget {
            leader: ProcessIdentity {
                pid: std::process::id(),
                started_at_us: 1,
            },
            pgid: std::process::id(),
            recorded_descendants: vec![ProcessIdentity {
                pid: 1,
                started_at_us: 1,
            }],
        };
        let report = stop_tree(
            &target,
            Graceful::Yes {
                signal: GracefulSignal::Term,
                wait: Duration::from_millis(10),
            },
        );
        assert_eq!(report, StopReport::default());
    }

    #[test]
    fn add_new_keeps_one_copy_of_each_identity() {
        let a = ProcessIdentity {
            pid: 10,
            started_at_us: 1,
        };
        let b = ProcessIdentity {
            pid: 11,
            started_at_us: 2,
        };
        let mut list = vec![a];
        add_new(&mut list, &[a, b, b]);
        assert_eq!(list, vec![a, b]);
    }
}
