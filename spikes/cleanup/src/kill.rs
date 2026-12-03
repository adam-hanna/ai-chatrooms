//! The identity check, the verified kill, and the sweep.
//!
//! Rule: no signal goes to a pid or to a process group before the identity
//! check passes. The check compares the pid and the start time of the process
//! with the recorded values.

use std::{
    path::Path,
    time::{Duration, Instant},
};

use anyhow::Result;
use serde_json::json;

use crate::{
    TOKEN_VAR, procs,
    record::{self, Entry},
};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Identity {
    /// The pid is alive and has the recorded start time.
    Same,
    /// No live process has the pid.
    Gone,
    /// The pid is alive, but its start time is different. Another process
    /// has the pid now.
    Reused,
}

/// The exact check: pid, start second and start microsecond.
pub fn identity(pid: i32, start_sec: u64, start_usec: u64) -> Identity {
    match procs::info(pid) {
        None => Identity::Gone,
        Some(p) if p.start_sec == start_sec && p.start_usec == start_usec => Identity::Same,
        Some(_) => Identity::Reused,
    }
}

/// Parse the text of `ps -o lstart=` (`Thu Dec  3 10:15:02 2026`) to a count
/// of seconds. The count is only good for a comparison of two values from one
/// machine.
pub fn lstart_seconds(text: &str) -> Option<i64> {
    let parts: Vec<&str> = text.split_whitespace().collect();
    let [_, month, day, time, year] = parts.as_slice() else {
        return None;
    };
    const MONTHS: [&str; 12] = [
        "Jan", "Feb", "Mar", "Apr", "May", "Jun", "Jul", "Aug", "Sep", "Oct", "Nov", "Dec",
    ];
    let month = MONTHS.iter().position(|m| m == month)? as i64 + 1;
    let day: i64 = day.parse().ok()?;
    let year: i64 = year.parse().ok()?;
    let hms: Vec<i64> = time.split(':').filter_map(|x| x.parse().ok()).collect();
    let [h, m, s] = hms.as_slice() else {
        return None;
    };
    // Days from the civil date (the algorithm of Howard Hinnant).
    let y = if month <= 2 { year - 1 } else { year };
    let era = y.div_euclid(400);
    let yoe = y.rem_euclid(400);
    let doy = (153 * (if month > 2 { month - 3 } else { month + 9 }) + 2) / 5 + day - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    let days = era * 146_097 + doe - 719_468;
    Some(days * 86_400 + h * 3600 + m * 60 + s)
}

/// The vibe-code check, ported: compare `ps -o lstart=` of the live pid with
/// the recorded text, with a tolerance in seconds. vibe-code uses 5.
pub fn identity_by_lstart(pid: i32, recorded: &str, tolerance_s: i64) -> Identity {
    let Some(now) = procs::lstart(pid) else {
        return Identity::Gone;
    };
    match (lstart_seconds(&now), lstart_seconds(recorded)) {
        (Some(a), Some(b)) if (a - b).abs() <= tolerance_s => Identity::Same,
        _ => Identity::Reused,
    }
}

fn own_pid() -> i32 {
    std::process::id() as i32
}

/// Send `signal` to one pid, only if the identity check passes. Returns true
/// when the signal was sent.
pub fn signal_pid(pid: i32, start_sec: u64, start_usec: u64, signal: i32) -> bool {
    if pid <= 1 || pid == own_pid() || identity(pid, start_sec, start_usec) != Identity::Same {
        return false;
    }
    // SAFETY: `kill` with a pid that passed the identity check.
    unsafe { libc::kill(pid, signal) == 0 }
}

/// Send `signal` to the process group that `leader` leads, only if the
/// leader passes the identity check and is the leader of its group. While
/// the leader is alive, no other group can have its ID. Returns true when
/// the signal was sent.
///
/// The group of the caller is refused, with one exception: the caller is the
/// leader (the wrapper kills its own group as its last step).
pub fn signal_group(leader: i32, start_sec: u64, start_usec: u64, signal: i32) -> bool {
    if leader <= 1 {
        return false;
    }
    let me = own_pid();
    // SAFETY: `getpgrp` reads only.
    let my_group = unsafe { libc::getpgrp() };
    if leader == my_group && leader != me {
        return false;
    }
    let ok = if leader == me {
        my_group == me
    } else {
        identity(leader, start_sec, start_usec) == Identity::Same
            && procs::info(leader).is_some_and(|p| p.pgid == leader)
    };
    if !ok {
        return false;
    }
    // SAFETY: `killpg` with a group whose leader passed the identity check.
    unsafe { libc::killpg(leader, signal) == 0 }
}

/// Which processes a kill looks for.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Scope {
    /// Only the process group of the agent.
    Group,
    /// The group, and each process below the agent in the process tree.
    Tree,
    /// The group, the tree, and each process with the environment marker.
    Token,
}

impl Scope {
    pub fn parse(text: &str) -> Option<Self> {
        match text {
            "group" => Some(Self::Group),
            "tree" => Some(Self::Tree),
            "token" => Some(Self::Token),
            _ => None,
        }
    }

    pub fn name(self) -> &'static str {
        match self {
            Self::Group => "group",
            Self::Tree => "tree",
            Self::Token => "token",
        }
    }
}

/// What one `terminate` call did. It holds pids and short names, never a
/// command line or an environment.
#[derive(Debug, Default, Clone)]
pub struct Report {
    pub token_prefix: String,
    pub leader: Option<i32>,
    pub leader_identity: Option<Identity>,
    pub group_signalled: bool,
    pub pids_signalled: Vec<i32>,
    /// Members of the group of a dead agent that passed the time check.
    pub orphans_of_group: Vec<i32>,
    pub refused: Vec<String>,
}

fn wait_gone(pid: i32, start_sec: u64, start_usec: u64, limit: Duration) -> bool {
    let end = Instant::now() + limit;
    loop {
        if identity(pid, start_sec, start_usec) != Identity::Same {
            return true;
        }
        if Instant::now() >= end {
            return false;
        }
        std::thread::sleep(Duration::from_millis(50));
    }
}

/// Stop all processes of one recorded agent.
///
/// 1. Do the identity check on the recorded pid. If the pid has another
///    start time, do not signal it and do not signal its group.
/// 2. Collect the other targets before the first signal: the process tree
///    (possible only while the agent is alive) and the marker holders.
/// 3. With `graceful`, send that signal to the agent and wait. An agent CLI
///    stops its own tool processes on a graceful signal.
/// 4. SIGKILL the group. SIGKILL each other target that is still alive, each
///    one after its own identity check.
/// 5. For `Scope::Token`, look for marker holders two more times, because a
///    process can start a child while the kill runs.
///
/// Two more sources of targets do not need a live agent:
///
/// - The recorded descendants of the entry. Each one has its own pid and
///   start time, so each one gets its own identity check.
/// - With `orphan_bound`, when the agent is gone: the members of the process
///   group of the agent that started at or before that time. `orphan_bound`
///   is a time (seconds) at which the core knew that the agent was alive. At
///   that time the group was the group of the agent, and a group ID cannot
///   go to a new group while a member lives. A process that started later
///   is not signalled.
pub fn terminate(
    entry: &Entry,
    scope: Scope,
    graceful: Option<(i32, Duration)>,
    orphan_bound: Option<u64>,
) -> Report {
    let me = own_pid();
    let mut report = Report {
        token_prefix: entry.token.chars().take(8).collect(),
        leader: entry.pid,
        ..Report::default()
    };
    let leader = match (entry.pid, entry.start_sec, entry.start_usec) {
        (Some(pid), Some(sec), Some(usec)) => {
            let id = if pid == me {
                Identity::Same
            } else {
                identity(pid, sec, usec)
            };
            report.leader_identity = Some(id);
            if id == Identity::Reused {
                report.refused.push(format!(
                    "pid {pid} is alive with another start time. It is not the recorded process. No signal to it or to group {pid}."
                ));
            }
            (id == Identity::Same).then_some((pid, sec, usec))
        }
        _ => None,
    };

    let mut targets: Vec<procs::Info> = Vec::new();
    if let Some((pid, ..)) = leader
        && scope != Scope::Group
    {
        targets.extend(procs::tree(pid));
    }
    if scope == Scope::Token {
        targets.extend(procs::with_env(TOKEN_VAR, &entry.token));
    }
    if scope != Scope::Group {
        for (pid, sec, usec) in &entry.descendants {
            if let Some(p) = procs::info(*pid)
                && p.start_sec == *sec
                && p.start_usec == *usec
            {
                targets.push(p);
            }
        }
    }
    if let (Some(pid), Some(sec), Some(bound), Some(Identity::Gone)) = (
        entry.pid,
        entry.start_sec,
        orphan_bound,
        report.leader_identity,
    ) {
        let orphans: Vec<procs::Info> = procs::all()
            .into_iter()
            .filter(|p| p.pgid == pid && p.start_sec >= sec && p.start_sec <= bound)
            .collect();
        report.orphans_of_group = orphans.iter().map(|p| p.pid).collect();
        targets.extend(orphans);
    }

    if let Some((pid, sec, usec)) = leader {
        if let Some((signal, limit)) = graceful
            && pid != me
            && signal_pid(pid, sec, usec, signal)
        {
            wait_gone(pid, sec, usec, limit);
        }
        if pid != me {
            report.group_signalled = signal_group(pid, sec, usec, libc::SIGKILL);
        }
    }
    let rounds = if scope == Scope::Token { 3 } else { 1 };
    for round in 0..rounds {
        if round > 0 {
            std::thread::sleep(Duration::from_millis(100));
            targets = procs::with_env(TOKEN_VAR, &entry.token);
        }
        for t in &targets {
            if t.pid != me
                && signal_pid(t.pid, t.start_sec, t.start_usec, libc::SIGKILL)
                && !report.pids_signalled.contains(&t.pid)
            {
                report.pids_signalled.push(t.pid);
            }
        }
    }
    // The wrapper is the leader of its own group. It kills the group last,
    // because this signal also kills the wrapper.
    if let Some((pid, sec, usec)) = leader
        && pid == me
    {
        report.group_signalled = true;
        signal_group(pid, sec, usec, libc::SIGKILL);
    }
    report
}

/// The sweep: stop the processes of each open entry of the record file, and
/// mark each entry as swept. The core runs it at each start, before it starts
/// an agent. The watchdog runs the same code when the core dies.
pub fn sweep(
    record_file: &Path,
    scope: Scope,
    graceful: Option<(i32, Duration)>,
) -> Result<Vec<Report>> {
    // The last write to the record file is a time at which the core was
    // alive. The product must use a heartbeat time from its database.
    let bound = std::fs::metadata(record_file)
        .and_then(|m| m.modified())
        .ok()
        .and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok())
        .map(|d| d.as_secs());
    let mut reports = Vec::new();
    for entry in record::open_entries(record_file)? {
        let report = terminate(&entry, scope, graceful, bound);
        record::append(
            record_file,
            &json!({
                "event": "swept",
                "token": entry.token,
                "leader": report.leader,
                "leader_identity": report.leader_identity.map(|i| format!("{i:?}")),
                "group_signalled": report.group_signalled,
                "pids_signalled": report.pids_signalled,
                "orphans_of_group": report.orphans_of_group,
                "refused": report.refused,
            }),
        )?;
        reports.push(report);
    }
    Ok(reports)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn lstart_text_parses() {
        let a = lstart_seconds("Thu Dec  3 10:15:02 2026").unwrap();
        let b = lstart_seconds("Thu Dec  3 10:15:09 2026").unwrap();
        assert_eq!(b - a, 7);
        let c = lstart_seconds("Fri Jan  1 00:00:00 2027").unwrap();
        let d = lstart_seconds("Thu Dec 31 23:59:59 2026").unwrap();
        assert_eq!(c - d, 1);
        assert_eq!(lstart_seconds("Thu Jan  1 00:00:00 1970"), Some(0));
        assert_eq!(lstart_seconds("nonsense"), None);
    }

    #[test]
    fn pid_1_and_own_pid_are_never_signalled() {
        assert!(!signal_pid(1, 0, 0, 0));
        assert!(!signal_group(1, 0, 0, 0));
        let me = procs::info(own_pid()).unwrap();
        assert!(!signal_pid(me.pid, me.start_sec, me.start_usec, 0));
    }

    #[test]
    fn the_group_of_the_caller_is_refused() {
        // The test process is not the leader of its group (cargo is), or it
        // is the leader. In the first case the group must be refused.
        let me = procs::info(own_pid()).unwrap();
        if me.pgid != me.pid {
            let leader = procs::info(me.pgid);
            if let Some(l) = leader {
                assert!(!signal_group(l.pid, l.start_sec, l.start_usec, 0));
            }
        }
    }
}
