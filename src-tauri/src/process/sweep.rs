//! The startup sweep (`docs/design.md`, section 4.5): it stops each child that
//! an earlier core left, from the rows of `child_processes` with no
//! `ended_at`. It is the last line of the cleanup: it runs when the watchdog
//! also died.
//!
//! For each open row:
//!
//! 1. `check` the recorded pid and start time.
//! 2. `Reused`: send no signal to the pid and none to the group.
//! 3. `Same`: `stop_tree` with `Graceful::No`.
//! 4. `Gone`: kill each live process whose group is the recorded group and
//!    whose start time is not after the last heartbeat of the earlier core.
//! 5. In each case, kill each recorded descendant that passes its own check.
//! 6. Write `ended_at` with the reason `swept`.
//!
//! The sweep reads only the rows of the app database, and each signal
//! follows an identity check. Step 4 runs only when the recorded process led
//! the recorded group, when a heartbeat exists, and never for the group of
//! the core. A group ID stays with its group while one member lives, so a
//! live process of that group that started before the heartbeat is a member
//! of the group of the agent.

use std::collections::HashSet;

use super::platform::{self, IdentityCheck, ProcessIdentity, Signal};
use super::stop::{Graceful, StopTarget, stop_tree};
use crate::model::{EndReason, UnixMillis};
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
}

impl SweepReport {
    fn add(&mut self, other: Self) {
        self.killed += other.killed;
        self.gone += other.gone;
        self.reused_pid += other.reused_pid;
    }
}

/// Runs the sweep on each open row that is not in `skip` (the rows of the
/// running core). `heartbeat` is the last heartbeat of the earlier core.
pub(super) async fn sweep(
    log: &ProcessLog,
    heartbeat: Option<UnixMillis>,
    skip: &HashSet<String>,
) -> SweepReport {
    let rows = match log.open_children().await {
        Ok(rows) => rows,
        Err(error) => {
            tracing::warn!(%error, "the startup sweep cannot read the open rows");
            return SweepReport::default();
        }
    };
    let heartbeat_us = heartbeat.and_then(|millis| millis.checked_mul(1_000));
    let mut report = SweepReport::default();
    for row in rows.into_iter().filter(|row| !skip.contains(&row.id)) {
        let id = row.id.clone();
        let result = tokio::task::spawn_blocking(move || sweep_row(&row, heartbeat_us)).await;
        match result {
            Ok(row_report) => {
                tracing::info!(row = %id, ?row_report, "startup sweep");
                report.add(row_report);
            }
            Err(error) => tracing::warn!(%error, row = %id, "a sweep task failed"),
        }
        if let Err(error) = log.record_ended(&id, EndReason::Swept).await {
            tracing::warn!(%error, row = %id, "cannot close a swept row");
        }
    }
    report
}

/// Steps 1 to 5 for one row. Blocking. `heartbeat_us` is the last heartbeat
/// in microseconds since the Unix epoch.
pub(super) fn sweep_row(row: &ChildRow, heartbeat_us: Option<i64>) -> SweepReport {
    let mut report = SweepReport::default();
    let mut killed: HashSet<ProcessIdentity> = HashSet::new();
    let (Some(pid), Some(started_at_us)) = (row.pid, row.started_at_us) else {
        // The core died between the marker and the start. Without a pid
        // nothing links a process to the row.
        report.gone = 1;
        return report;
    };
    let leader = ProcessIdentity { pid, started_at_us };
    let pgid = row.pgid.unwrap_or(pid);
    match platform::check(&leader) {
        // Step 2.
        IdentityCheck::Reused => report.reused_pid = 1,
        // Step 3. `stop_tree` also does step 5 for this case.
        IdentityCheck::Same => {
            let stopped = stop_tree(
                &StopTarget {
                    leader,
                    pgid,
                    recorded_descendants: row.descendants.clone(),
                },
                Graceful::No,
            );
            report.killed = stopped.killed;
            return report;
        }
        // Step 4.
        IdentityCheck::Gone => {
            report.gone = 1;
            if let Some(bound) = heartbeat_us
                && pgid == pid
                && pgid > 1
                && !platform::is_own_process_group(pgid)
            {
                for process in platform::all_processes() {
                    let before = platform::started_at_unix_us(process.started_at_us)
                        .is_some_and(|start| start <= bound);
                    if process.pgid == pgid
                        && before
                        && platform::signal(&process.identity(), Signal::Kill)
                    {
                        killed.insert(process.identity());
                    }
                }
            }
        }
    }
    // Step 5.
    for descendant in &row.descendants {
        if !killed.contains(descendant) && platform::signal(descendant, Signal::Kill) {
            killed.insert(*descendant);
        }
    }
    report.killed = u32::try_from(killed.len()).unwrap_or(u32::MAX);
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
    fn a_row_with_no_pid_counts_as_gone() {
        let report = sweep_row(&row(None, None), Some(i64::MAX));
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
        let report = sweep_row(&row, Some(i64::MAX));
        assert_eq!(
            report,
            SweepReport {
                reused_pid: 1,
                ..SweepReport::default()
            }
        );
    }
}
