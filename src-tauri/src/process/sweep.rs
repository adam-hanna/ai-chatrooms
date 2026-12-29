//! The startup sweep (`docs/design.md`, section 4.5): it stops each child that
//! an earlier core left, from the rows of `child_processes` with no
//! `ended_at`. It is the last line of the cleanup: it runs when the watchdog
//! also died.
//!
//! First the core check (invariant I3): the marker of each row holds the
//! identity of the core that wrote it ([`marker_for`]). The sweep acts on a
//! row only when that core is gone (or its pid has another start time). A
//! row of a core that is alive (also the sweeping core itself, or a second
//! instance on the same data directory), or of a core that the sweep cannot
//! identify, stays as it is.
//!
//! Then, for each row of a dead core:
//!
//! 1. `check` the recorded pid and start time.
//! 2. `Reused`: send no signal to the pid and none to the group.
//! 3. `Same`: the stop procedure with `Graceful::No`.
//! 4. `Gone`: no group signal. A group ID alone is not an identity
//!    (invariant I2): a member of the group that is not a recorded descendant
//!    stays alive, and the sweep logs it. A survivor is better than a signal
//!    to a process of another program.
//! 5. In each case, kill each recorded descendant that passes its own check.
//! 6. Write `ended_at` with the reason `swept`.
//!
//! Steps 1 to 5 are one call of `stop_tree` with `Graceful::No`: each of its
//! signals follows an identity check. The sweep reads only the rows of the
//! app database.
//!
//! Before the steps, the sweep deletes each row that ended more than
//! [`ENDED_ROW_RETENTION`] ago (issue #169). Each start of an agent and each
//! CLI run of a refresh adds a row, so with no prune the table grows with no
//! limit. An open row always stays.

use std::fmt::Write as _;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use super::platform::{self, IdentityCheck, ProcessIdentity};
use super::stop::{Graceful, StopTarget, stop_tree};
use crate::model::EndReason;
use crate::store::{ChildRow, ProcessLog};

/// What the sweep did.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct SweepReport {
    /// Processes that got `SIGKILL`.
    pub killed: u32,
    /// Recorded processes that were already gone. A row with no pid (the
    /// core died between the marker and the start) counts here.
    pub gone: u32,
    /// Recorded pids that another process has now. They got no signal.
    pub reused_pid: u32,
    /// Rows of a core that is alive, or that the sweep cannot identify. The
    /// sweep did not touch them (invariant I3).
    pub alive_core: u32,
}

impl SweepReport {
    fn add(&mut self, other: Self) {
        self.killed += other.killed;
        self.gone += other.gone;
        self.reused_pid += other.reused_pid;
        self.alive_core += other.alive_core;
    }
}

/// The marker of a child row: `<core pid>.<core start time µs>.<random>`.
/// The marker is also in the environment of the child. The store has no
/// column for the core, so the marker carries it.
pub fn marker_for(core: &ProcessIdentity, random: &str) -> String {
    let mut marker = String::new();
    let _ = write!(marker, "{}.{}.{random}", core.pid, core.started_at_us);
    marker
}

/// The core of a marker of [`marker_for`]. `None` for any other text.
pub fn core_of_marker(marker: &str) -> Option<ProcessIdentity> {
    let mut parts = marker.splitn(3, '.');
    let pid = parts.next()?.parse().ok()?;
    let started_at_us = parts.next()?.parse().ok()?;
    parts.next().filter(|random| !random.is_empty())?;
    Some(ProcessIdentity { pid, started_at_us })
}

/// Tells if the core that wrote the row is dead. A core that cannot be
/// identified counts as alive: a marker with no core, or a core pid whose
/// facts the system does not give (`platform::check_known`).
fn core_is_dead(row: &ChildRow) -> bool {
    core_of_marker(&row.marker).is_some_and(|core| {
        matches!(
            platform::check_known(&core),
            Some(IdentityCheck::Gone | IdentityCheck::Reused)
        )
    })
}

/// How long a row that ended stays in `child_processes`. The rows are a
/// record for the log only after their end; a week keeps them for a bug
/// report.
pub const ENDED_ROW_RETENTION: Duration = Duration::from_secs(7 * 24 * 60 * 60);

/// Deletes the rows that ended more than [`ENDED_ROW_RETENTION`] ago. A
/// failure only goes to the log.
async fn prune(log: &ProcessLog) {
    let now = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .saturating_sub(ENDED_ROW_RETENTION);
    let before = i64::try_from(now.as_millis()).unwrap_or(i64::MAX);
    match log.prune_ended(before).await {
        Ok(0) => {}
        Ok(pruned) => tracing::info!(pruned, "the startup sweep deleted old ended rows"),
        Err(error) => tracing::warn!(%error, "the startup sweep cannot delete old ended rows"),
    }
}

/// Deletes the old ended rows, then runs the sweep on each open row of a
/// core that is dead.
pub(super) async fn sweep(log: &ProcessLog) -> SweepReport {
    prune(log).await;
    let rows = match log.open_children().await {
        Ok(rows) => rows,
        Err(error) => {
            tracing::warn!(%error, "the startup sweep cannot read the open rows");
            return SweepReport::default();
        }
    };
    let mut report = SweepReport::default();
    for row in rows {
        let id = row.id.clone();
        let result = tokio::task::spawn_blocking(move || {
            if core_is_dead(&row) {
                Some(sweep_row(&row))
            } else {
                None
            }
        })
        .await;
        match result {
            Ok(Some(row_report)) => {
                tracing::info!(row = %id, ?row_report, "startup sweep");
                report.add(row_report);
                // A row that cannot be closed gets the same identity-checked
                // steps at the next sweep. That is safe.
                if let Err(error) = log.record_ended(&id, EndReason::Swept).await {
                    tracing::warn!(%error, row = %id, "cannot close a swept row");
                }
            }
            Ok(None) => {
                tracing::info!(row = %id, "startup sweep: the core of the row is alive or unknown");
                report.alive_core += 1;
            }
            Err(error) => tracing::warn!(%error, row = %id, "a sweep task failed"),
        }
    }
    report
}

/// Steps 1 to 5 for one row of a dead core. Blocking.
pub(super) fn sweep_row(row: &ChildRow) -> SweepReport {
    let mut report = SweepReport::default();
    let (Some(pid), Some(started_at_us)) = (row.pid, row.started_at_us) else {
        // The core died between the marker and the start. Without a pid
        // nothing links a process to the row.
        report.gone = 1;
        return report;
    };
    let leader = ProcessIdentity { pid, started_at_us };
    let pgid = row.pgid.unwrap_or(pid);
    let state = platform::check(&leader);
    match state {
        IdentityCheck::Same => {}
        IdentityCheck::Gone => report.gone = 1,
        IdentityCheck::Reused => report.reused_pid = 1,
    }
    // Windows: no process has the `pgid` of a leader that is gone (the
    // group is a job of the core that started it, and the kernel ended that
    // job with its core), so this count is always 0 there and the warning
    // never comes.
    if state == IdentityCheck::Gone && pgid == pid {
        let unidentified = platform::all_processes()
            .into_iter()
            .filter(|process| {
                process.pgid == pgid && !row.descendants.contains(&process.identity())
            })
            .count();
        if unidentified > 0 {
            tracing::warn!(
                row = %row.id,
                pgid,
                unidentified,
                "processes of the group of a dead agent stay alive: they are not identified"
            );
        }
    }
    let stopped = stop_tree(
        &StopTarget {
            leader,
            pgid,
            recorded_descendants: row.descendants.clone(),
        },
        Graceful::No,
    );
    report.killed = stopped.killed;
    report
}

#[cfg(test)]
mod tests {
    use super::*;

    fn row(pid: Option<u32>, started_at_us: Option<i64>) -> ChildRow {
        ChildRow {
            id: "c".into(),
            owner: "m".into(),
            marker: "k".into(),
            pid,
            pgid: pid,
            started_at_us,
            executable: None,
            descendants: vec![],
            recorded_at: 0,
            ended_at: None,
            end_reason: None,
        }
    }

    #[test]
    fn a_marker_carries_the_core() {
        let core = ProcessIdentity {
            pid: 42,
            started_at_us: 1_700_000_000_123_456,
        };
        let marker = marker_for(&core, "00ff");
        assert_eq!(core_of_marker(&marker), Some(core));
        for other in ["", "k", "42", "42.7", "42.7.", "x.7.ab", "42.y.ab"] {
            assert_eq!(core_of_marker(other), None, "{other}");
        }
    }

    #[test]
    fn a_row_of_this_core_or_of_an_unknown_core_is_not_for_the_sweep() {
        let me = platform::facts(std::process::id()).unwrap().identity();
        let mut own = row(None, None);
        own.marker = marker_for(&me, "ab");
        assert!(!core_is_dead(&own));
        assert!(!core_is_dead(&row(None, None)));
        let mut dead = row(None, None);
        dead.marker = marker_for(
            &ProcessIdentity {
                started_at_us: me.started_at_us + 1,
                ..me
            },
            "ab",
        );
        assert!(core_is_dead(&dead));
    }

    #[test]
    fn a_row_with_no_pid_counts_as_gone() {
        let report = sweep_row(&row(None, None));
        assert_eq!(
            report,
            SweepReport {
                gone: 1,
                ..SweepReport::default()
            }
        );
    }

    #[test]
    fn the_own_process_with_another_start_time_is_reused_and_gets_no_signal() {
        let me = platform::facts(std::process::id()).unwrap();
        let mut row = row(Some(me.pid), Some(me.started_at_us + 1));
        // The group of the test process, as a recorded group.
        row.pgid = Some(me.pgid);
        let report = sweep_row(&row);
        assert_eq!(
            report,
            SweepReport {
                reused_pid: 1,
                ..SweepReport::default()
            }
        );
    }

    /// Issue #169: the sweep deletes the rows that ended before the
    /// retention. A row that ended later and an open row stay.
    #[tokio::test]
    async fn the_sweep_deletes_only_the_old_ended_rows() {
        let dir = tempfile::tempdir().unwrap();
        let store = crate::store::Store::open(&dir.path().join(crate::store::DATABASE_FILE))
            .await
            .unwrap();
        let log = store.process_log();
        let old = log.record_spawning("provider:p", "old").await.unwrap();
        log.record_ended(&old, EndReason::Exited).await.unwrap();
        let recent = log.record_spawning("provider:p", "recent").await.unwrap();
        log.record_ended(&recent, EndReason::Exited).await.unwrap();
        // An open row of this core: the sweep does not touch it.
        let me = platform::facts(std::process::id()).unwrap().identity();
        let open = log
            .record_spawning("member-1", &marker_for(&me, "ab"))
            .await
            .unwrap();
        let retention = i64::try_from(ENDED_ROW_RETENTION.as_millis()).unwrap();
        let now = SystemTime::now().duration_since(UNIX_EPOCH).unwrap();
        let ended_at = i64::try_from(now.as_millis()).unwrap() - retention - 60_000;
        log.set_ended_at(&old, ended_at).await.unwrap();
        let report = sweep(&log).await;
        assert_eq!(
            report,
            SweepReport {
                alive_core: 1,
                ..SweepReport::default()
            }
        );
        assert_eq!(log.all_ids().await.unwrap(), vec![recent, open]);
        store.close().await;
    }
}
