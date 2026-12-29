//! The stop of the group of a child through its handle that is not reaped
//! (`docs/design.md`, section 4.5, I1 and I2; issues #138 and #141).
//!
//! While the core does not reap a child, its pid stays its own, also as a
//! zombie, so no other process can lead a group with that ID. The handle is
//! thus the identity of the group (I2). A member of the group can fork while
//! a signal goes out, so the signal repeats until the group is empty. It
//! starts only when the leader no longer runs: before that, the leader can
//! still fork.
//!
//! `ChildControl::wait`, the drop cleanup of a `ChildControl` and
//! `Watched::stop` of the launcher use these functions.

use std::time::{Duration, Instant};

use super::platform::{self, Signal};

/// The longest time for the repeat of the group signal through the handle,
/// until `killpg` finds no member (`ESRCH`).
pub(crate) const GROUP_KILL_LIMIT: Duration = Duration::from_millis(200);

/// The interval of that repeat.
pub(crate) const GROUP_KILL_POLL: Duration = Duration::from_millis(1);

/// Waits until the leader no longer runs (at most `exit_wait`, or with no
/// limit for `None`, each `poll`), then sends `SIGKILL` to its group through
/// the handle until the group is empty (at most [`GROUP_KILL_LIMIT`]). At the
/// limit it releases the group ([`platform::release_unreaped_group`]). Call
/// it before the reap.
pub(crate) async fn kill_group_after_leader(
    child: &tokio::process::Child,
    exit_wait: Option<Duration>,
    poll: Duration,
) {
    let deadline = exit_wait.map(|wait| Instant::now() + wait);
    while platform::child_runs(child) && deadline.is_none_or(|deadline| Instant::now() < deadline) {
        tokio::time::sleep(poll).await;
    }
    let deadline = Instant::now() + GROUP_KILL_LIMIT;
    while platform::signal_unreaped_group(child, Signal::Kill) {
        if Instant::now() >= deadline {
            platform::release_unreaped_group(child);
            return;
        }
        tokio::time::sleep(GROUP_KILL_POLL).await;
    }
}

/// [`kill_group_after_leader`] for a thread with no runtime (the drop
/// cleanup). Blocking.
pub(crate) fn kill_group_after_leader_blocking(
    child: &tokio::process::Child,
    exit_wait: Duration,
    poll: Duration,
) {
    let deadline = Instant::now() + exit_wait;
    while platform::child_runs(child) && Instant::now() < deadline {
        std::thread::sleep(poll);
    }
    let deadline = Instant::now() + GROUP_KILL_LIMIT;
    while platform::signal_unreaped_group(child, Signal::Kill) {
        if Instant::now() >= deadline {
            platform::release_unreaped_group(child);
            return;
        }
        std::thread::sleep(GROUP_KILL_POLL);
    }
}
