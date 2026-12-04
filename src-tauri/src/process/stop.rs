//! The one stop procedure (`docs/design.md`, section 4.5). Blocking code with
//! no runtime, so that the panic hook and the watchdog can call it.
//!
//! The four steps:
//!
//! 1. Read the process tree of the agent and add the recorded descendants.
//!    Do this before the first signal.
//! 2. With [`Graceful::Yes`]: send the graceful signal and wait.
//! 3. `SIGKILL` the process group, after the identity check of the leader.
//! 4. `SIGKILL` each process of step 1 that is still alive, each after its own
//!    identity check.
//!
//! Wave 0 (#56) gives a plain body: steps 1 to 4 with the functions of
//! `platform.rs`, and a poll loop for the wait. Issue #68 owns this file, its
//! tests and the final body.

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
    /// The count of processes that got `SIGKILL` in step 4.
    pub killed: u32,
}

/// The interval of the poll in the graceful wait.
const POLL: Duration = Duration::from_millis(20);

/// Runs the stop procedure. It blocks the thread for at most the wait of the
/// graceful step plus the time of the signals.
pub fn stop_tree(target: &StopTarget, graceful: Graceful) -> StopReport {
    // Step 1.
    let mut tree = platform::descendants(&target.leader);
    for recorded in &target.recorded_descendants {
        if !tree.contains(recorded) {
            tree.push(*recorded);
        }
    }

    // Step 2.
    let mut report = StopReport::default();
    if let Graceful::Yes { signal, wait } = graceful
        && platform::signal(&target.leader, signal.into())
    {
        let deadline = Instant::now() + wait;
        while Instant::now() < deadline {
            if platform::check(&target.leader) != IdentityCheck::Same {
                report.graceful_exit = true;
                break;
            }
            std::thread::sleep(POLL);
        }
    }

    // Step 3.
    platform::signal_group(&target.leader, target.pgid, Signal::Kill);
    platform::signal(&target.leader, Signal::Kill);

    // Step 4.
    for process in &tree {
        if platform::signal(process, Signal::Kill) {
            report.killed += 1;
        }
    }
    report
}
