//! Acceptance tests of the process cleanup (issue #68; `docs/design.md`,
//! section 4.5; PRD 5, "Process cleanup").
//!
//! The binary has its own `main` (`harness = false` in `Cargo.toml`):
//!
//! - `--role standin`: the stand-in agent. It starts three `sleep` children:
//!   one in its process group, one that leads a new process group, and one
//!   that leads a new session (as the two CLIs start a tool command). It does
//!   not exit when its stdin closes, unless `--exit-on-eof` is set.
//!   `--on-term clean` removes its children and exits on `SIGTERM`, `--on-term
//!   ignore` ignores `SIGTERM`. The line `spawn` on its stdin starts one more
//!   child in a new session (a descendant that starts during a turn). The
//!   line `spawn-orphan` starts a shell in a new session that starts a
//!   `sleep` in the background and exits after 100 ms (a tool command
//!   `cmd &` of a CLI): the `sleep` then leaves the tree and the group. The
//!   line `spawn-daemon` does the same with a double fork (a daemon).
//! - `--role parent`: a small core on a tokio runtime. It starts the process
//!   manager (with the watchdog, which is the real app binary) and two
//!   stand-in agents, prints `READY` with each identity, and then reads
//!   commands on its stdin: `stop`, `panic`, `panic-task`, `orphan` (sends
//!   `spawn-orphan` to the first agent and prints `ORPHAN` with the
//!   identity). At end of file it stops its children and returns.
//! - No role: run the tests one after the other. A name filter works as with
//!   libtest.
//!
//! Safety: a test signals only a process that it, or its parent, started in
//! this run, and only through `platform::signal`, which does the identity
//! check (pid and start time). No kill by name. Each test kills what it
//! started, also when it fails (`Tracked` and `Parent` do it on drop). No
//! test needs a real CLI or a network.

#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    reason = "Test code. With `harness = false`, `cfg(test)` is not set, so the test exceptions of clippy.toml do not apply."
)]

use std::collections::{BTreeMap, HashSet};
use std::future::Future;
use std::io::{BufRead, Write};
use std::path::{Path, PathBuf};
use std::process::{ExitCode, ExitStatus, Stdio};
use std::sync::Arc;
use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::mpsc;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use ai_chatrooms::cli_env::AgentEnv;
use ai_chatrooms::process::platform::{self, IdentityCheck, ProcessIdentity, Signal};
use ai_chatrooms::process::stop::stop_tree;
use ai_chatrooms::process::sweep;
use ai_chatrooms::process::watchdog::{WatchdogEntry, WatchdogLink};
use ai_chatrooms::process::{
    CHILD_MARKER_VAR, ChildSpec, Graceful, GracefulSignal, ProcessError, ProcessManager,
    ProcessSpawner, QUIT_GRACE, StopReport, StopTarget, SweepReport,
};
use ai_chatrooms::store::{DATABASE_FILE, Store};
use serde::{Deserialize, Serialize};
use serde_json::json;
use sqlx::sqlite::SqliteConnectOptions;
use sqlx::{Connection, Row as _, SqliteConnection};
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader, Lines};
use tokio::process::ChildStdout;

/// The app binary. It runs as the watchdog with `--watchdog`.
const APP: &str = env!("CARGO_BIN_EXE_ai-chatrooms");
const ROLE: &str = "--role";
/// The run time of each `sleep` child. A child that a failed test left ends
/// by itself after it.
const SLEEP_SECONDS: &str = "300";

/// The number of `SIGTERM` on macOS and Linux.
const SIGTERM: i32 = 15;

/// A tool of the system: `/bin/<name>` on Unix, and the tool of Git for
/// Windows on Windows.
fn tool(name: &str) -> PathBuf {
    platform::posix_tool(name).unwrap_or_else(|| panic!("the system has no {name}"))
}

/// The shell text that prints the pid of the last background `sleep`, as the
/// system knows it. The shell of Git for Windows has pids of its own. It
/// gives the pid of Windows in `/proc`, after the `sleep` program started.
fn print_last_pid() -> &'static str {
    if platform::UNIX_PROCESSES {
        "echo $!"
    } else {
        "p=$!; while :; do read -r e </proc/$p/exename; case $e in *sleep*) break;; esac; done; \
         read -r w </proc/$p/winpid; echo $w"
    }
}

/// Checks a count of processes. On Windows a program that starts with no
/// console window gets a console host process of its own (`conhost.exe`),
/// as its child and in its job. The count there is thus `expected` plus at
/// most one console host for each process.
fn assert_count(found: usize, expected: usize, what: &dyn std::fmt::Debug) {
    if platform::UNIX_PROCESSES {
        assert_eq!(found, expected, "{what:?}");
    } else {
        assert!(
            (expected..=2 * expected).contains(&found),
            "{found} is not {expected} to {}: {what:?}",
            2 * expected
        );
    }
}

/// Ends the test early on a system with no signals. Returns `true` there.
fn no_signals(what: &str) -> bool {
    if platform::UNIX_PROCESSES {
        return false;
    }
    println!("skipped: Windows has no {what}");
    true
}

fn main() -> ExitCode {
    let args: Vec<String> = std::env::args().skip(1).collect();
    match args.split_first() {
        Some((first, rest)) if first == ROLE => match rest.split_first() {
            Some((role, rest)) if role == "standin" => standin(rest),
            Some((role, rest)) if role == "parent" => parent(rest),
            _ => {
                eprintln!("unknown role: {rest:?}");
                ExitCode::FAILURE
            }
        },
        _ => run_tests(&args),
    }
}

// ---------------------------------------------------------------------------
// The test runner.

type Test = (&'static str, fn());

const TESTS: &[Test] = &[
    (
        "check_tells_same_gone_and_reused",
        check_tells_same_gone_and_reused,
    ),
    (
        "signal_and_signal_group_send_nothing_for_reused_and_gone",
        signal_and_signal_group_send_nothing_for_reused_and_gone,
    ),
    (
        "stop_tree_with_no_grace_kills_the_standin_and_its_three_children",
        stop_tree_with_no_grace_kills_the_standin_and_its_three_children,
    ),
    (
        "stop_tree_reports_a_graceful_exit_of_a_standin_that_handles_term",
        stop_tree_reports_a_graceful_exit_of_a_standin_that_handles_term,
    ),
    (
        "stop_tree_kills_a_standin_that_ignores_term_after_the_wait",
        stop_tree_kills_a_standin_that_ignores_term_after_the_wait,
    ),
    (
        "spawn_writes_the_marker_row_before_the_start_and_the_started_row_after_it",
        spawn_writes_the_marker_row_before_the_start_and_the_started_row_after_it,
    ),
    (
        "the_recorder_writes_each_descendant_also_one_that_starts_later",
        the_recorder_writes_each_descendant_also_one_that_starts_later,
    ),
    (
        "stop_writes_stopped_and_an_exit_writes_exited_with_no_stale_kill",
        stop_writes_stopped_and_an_exit_writes_exited_with_no_stale_kill,
    ),
    (
        "exit_path_normal_return_with_stop_all",
        exit_path_normal_return_with_stop_all,
    ),
    (
        "exit_path_panic_on_the_main_thread",
        exit_path_panic_on_the_main_thread,
    ),
    ("exit_path_sigterm", exit_path_sigterm),
    ("exit_path_sigint_and_sighup", exit_path_sigint_and_sighup),
    (
        "exit_path_sigkill_the_watchdog_acts_in_less_than_1_s",
        exit_path_sigkill_the_watchdog_acts_in_less_than_1_s,
    ),
    (
        "a_panic_in_a_tokio_task_does_not_stop_the_agents",
        a_panic_in_a_tokio_task_does_not_stop_the_agents,
    ),
    (
        "the_watchdog_sends_no_signal_for_an_ended_entry",
        the_watchdog_sends_no_signal_for_an_ended_entry,
    ),
    (
        "a_new_watchdog_starts_when_the_watchdog_dies_before_the_core",
        a_new_watchdog_starts_when_the_watchdog_dies_before_the_core,
    ),
    (
        "sweep_after_sigkill_with_no_watchdog_kills_each_survivor",
        sweep_after_sigkill_with_no_watchdog_kills_each_survivor,
    ),
    (
        "sweep_sends_no_signal_to_a_reused_pid",
        sweep_sends_no_signal_to_a_reused_pid,
    ),
    (
        "sweep_kills_the_recorded_descendants_of_an_agent_that_is_gone",
        sweep_kills_the_recorded_descendants_of_an_agent_that_is_gone,
    ),
    (
        "the_heartbeat_is_written_and_the_sweep_kills_only_identified_group_members",
        the_heartbeat_is_written_and_the_sweep_kills_only_identified_group_members,
    ),
    (
        "an_agent_that_exits_by_itself_leaves_no_recorded_descendant",
        an_agent_that_exits_by_itself_leaves_no_recorded_descendant,
    ),
    (
        "a_group_kill_from_outside_after_the_record_leaves_no_descendant",
        a_group_kill_from_outside_after_the_record_leaves_no_descendant,
    ),
    (
        "a_group_kill_from_outside_before_the_poll_leaves_no_tool_command",
        a_group_kill_from_outside_before_the_poll_leaves_no_tool_command,
    ),
    (
        "a_stop_before_the_poll_leaves_no_tool_command_that_left_the_tree",
        a_stop_before_the_poll_leaves_no_tool_command_that_left_the_tree,
    ),
    (
        "the_watchdog_stops_a_tool_command_that_left_the_tree_before_the_poll",
        the_watchdog_stops_a_tool_command_that_left_the_tree_before_the_poll,
    ),
    (
        "a_daemon_that_the_agent_starts_ends_with_the_agent",
        a_daemon_that_the_agent_starts_ends_with_the_agent,
    ),
    (
        "a_sweep_never_touches_the_children_of_a_live_core",
        a_sweep_never_touches_the_children_of_a_live_core,
    ),
    (
        "the_end_is_recorded_when_wait_is_cancelled_or_dropped_without_a_runtime",
        the_end_is_recorded_when_wait_is_cancelled_or_dropped_without_a_runtime,
    ),
    (
        "stop_tree_kills_a_group_member_that_left_the_tree",
        stop_tree_kills_a_group_member_that_left_the_tree,
    ),
    (
        "stop_tree_kills_a_group_member_that_starts_while_the_leader_ends",
        stop_tree_kills_a_group_member_that_starts_while_the_leader_ends,
    ),
    (
        "a_watchdog_that_does_not_read_does_not_block_the_core",
        a_watchdog_that_does_not_read_does_not_block_the_core,
    ),
    (
        "wait_stops_an_unrecorded_group_member_of_an_agent_that_exits_by_itself",
        wait_stops_an_unrecorded_group_member_of_an_agent_that_exits_by_itself,
    ),
    (
        "a_drop_stops_an_unrecorded_group_member_of_an_agent_that_exited",
        a_drop_stops_an_unrecorded_group_member_of_an_agent_that_exited,
    ),
    (
        "drops_while_the_agent_forks_leave_no_process_in_its_group",
        drops_while_the_agent_forks_leave_no_process_in_its_group,
    ),
    (
        "a_row_that_does_not_decode_does_not_stop_the_sweep",
        a_row_that_does_not_decode_does_not_stop_the_sweep,
    ),
    (
        "a_member_that_forks_while_the_agent_exits_leaves_nothing",
        a_member_that_forks_while_the_agent_exits_leaves_nothing,
    ),
    (
        "a_sweep_leaves_the_rows_of_a_zombie_core",
        a_sweep_leaves_the_rows_of_a_zombie_core,
    ),
    (
        "wait_returns_when_the_database_is_locked_and_the_row_ends_later",
        wait_returns_when_the_database_is_locked_and_the_row_ends_later,
    ),
    (
        "no_owned_file_returns_not_implemented",
        no_owned_file_returns_not_implemented,
    ),
];

/// libtest options that take a value in the next argument.
const OPTIONS_WITH_VALUE: &[&str] = &[
    "--test-threads",
    "--format",
    "--color",
    "--logfile",
    "--skip",
    "--shuffle-seed",
    "-Z",
];

fn run_tests(args: &[String]) -> ExitCode {
    if args.iter().any(|arg| arg == "--list") {
        for (name, _) in TESTS {
            println!("{name}: test");
        }
        return ExitCode::SUCCESS;
    }
    let exact = args.iter().any(|arg| arg == "--exact");
    let ignored = args.iter().any(|arg| arg == "--ignored");
    let mut filters = Vec::new();
    let mut skips = Vec::new();
    let mut index = 0;
    while let Some(arg) = args.get(index) {
        if OPTIONS_WITH_VALUE.contains(&arg.as_str()) {
            if arg == "--skip"
                && let Some(skip) = args.get(index + 1)
            {
                skips.push(skip.clone());
            }
            index += 2;
            continue;
        }
        if !arg.starts_with('-') {
            filters.push(arg.clone());
        }
        index += 1;
    }
    let matches = |name: &str, pattern: &str| {
        if exact {
            name == pattern
        } else {
            name.contains(pattern)
        }
    };
    let selected: Vec<&Test> = TESTS
        .iter()
        .filter(|_| !ignored)
        .filter(|(name, _)| filters.is_empty() || filters.iter().any(|f| matches(name, f)))
        .filter(|(name, _)| !skips.iter().any(|s| matches(name, s)))
        .collect();

    println!("\nrunning {} tests", selected.len());
    let started = Instant::now();
    let mut failed = Vec::new();
    for (name, test) in &selected {
        println!("test {name} ...");
        let begin = Instant::now();
        let result = std::panic::catch_unwind(*test);
        let elapsed = begin.elapsed();
        if result.is_ok() {
            println!("test {name} ... ok ({elapsed:.1?})");
        } else {
            println!("test {name} ... FAILED ({elapsed:.1?})");
            failed.push(*name);
        }
    }
    let passed = selected.len() - failed.len();
    if !failed.is_empty() {
        println!("\nfailures:");
        for name in &failed {
            println!("    {name}");
        }
    }
    println!(
        "\ntest result: {}. {passed} passed; {} failed; finished in {:.2?}\n",
        if failed.is_empty() { "ok" } else { "FAILED" },
        failed.len(),
        started.elapsed()
    );
    if failed.is_empty() {
        ExitCode::SUCCESS
    } else {
        ExitCode::FAILURE
    }
}

// ---------------------------------------------------------------------------
// Shared helpers.

/// What a stand-in prints first.
#[derive(Debug, Clone, Serialize, Deserialize)]
struct StandinReport {
    pid: ProcessIdentity,
    /// Same group, new group, new session.
    children: Vec<ProcessIdentity>,
    /// The value of the marker variable in its environment.
    marker: Option<String>,
    /// With `--check-db`: a row with the marker existed when it started.
    row_before_start: Option<bool>,
}

impl StandinReport {
    fn all(&self) -> Vec<ProcessIdentity> {
        let mut all = vec![self.pid];
        all.extend(&self.children);
        all
    }
}

/// What the parent prints after `READY `.
#[derive(Debug, Deserialize)]
struct Ready {
    parent: ProcessIdentity,
    watchdog: Option<ProcessIdentity>,
    agents: Vec<StandinReport>,
}

impl Ready {
    fn agent_processes(&self) -> Vec<ProcessIdentity> {
        self.agents.iter().flat_map(StandinReport::all).collect()
    }
}

/// Processes that a test started. Each one that is still the same process
/// gets `SIGKILL` on drop, also when the test fails.
#[derive(Default)]
struct Tracked(Vec<ProcessIdentity>);

impl Tracked {
    fn add(&mut self, ids: impl IntoIterator<Item = ProcessIdentity>) {
        self.0.extend(ids);
    }
}

impl Drop for Tracked {
    fn drop(&mut self) {
        for id in &self.0 {
            platform::signal(id, Signal::Kill);
        }
    }
}

fn runtime() -> tokio::runtime::Runtime {
    tokio::runtime::Builder::new_multi_thread()
        .worker_threads(2)
        .enable_all()
        .build()
        .unwrap()
}

fn block_on<F: Future>(future: F) -> F::Output {
    runtime().block_on(future)
}

fn identity_of(pid: u32) -> ProcessIdentity {
    platform::facts(pid)
        .unwrap_or_else(|| panic!("pid {pid} is not alive"))
        .identity()
}

/// Waits until no process of `ids` is the same process. Returns the ones that
/// are still alive at the time limit.
fn wait_gone(ids: &[ProcessIdentity], within: Duration) -> Vec<ProcessIdentity> {
    let deadline = Instant::now() + within;
    loop {
        let alive: Vec<ProcessIdentity> = ids
            .iter()
            .filter(|id| platform::check(id) == IdentityCheck::Same)
            .copied()
            .collect();
        if alive.is_empty() || Instant::now() >= deadline {
            return alive;
        }
        std::thread::sleep(Duration::from_millis(10));
    }
}

fn assert_gone(ids: &[ProcessIdentity], within: Duration) {
    let alive = wait_gone(ids, within);
    assert!(alive.is_empty(), "alive after {within:?}: {alive:?}");
}

fn assert_alive(ids: &[ProcessIdentity]) {
    for id in ids {
        assert_eq!(platform::check(id), IdentityCheck::Same, "{id:?} is gone");
    }
}

fn now_millis() -> i64 {
    i64::try_from(
        SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_millis(),
    )
    .unwrap()
}

/// A unique tag for each stand-in of this run.
fn unique_tag() -> String {
    static NEXT: AtomicU32 = AtomicU32::new(1);
    format!(
        "m1-68-{}-{}",
        std::process::id(),
        NEXT.fetch_add(1, Ordering::Relaxed)
    )
}

fn spec(owner: &str, program: PathBuf, args: Vec<String>) -> ChildSpec {
    let mut vars = BTreeMap::new();
    vars.insert("PATH".into(), "/usr/bin:/bin".into());
    ChildSpec {
        owner: owner.to_owned(),
        program,
        args: args.into_iter().map(Into::into).collect(),
        env: Arc::new(AgentEnv::from_vars(vars)),
        extra_env: Vec::new(),
        cwd: std::env::temp_dir(),
        graceful: GracefulSignal::Term,
    }
}

/// The spec of a stand-in agent with the extra arguments.
fn standin_spec(owner: &str, extra: &[String]) -> ChildSpec {
    let mut args = vec![
        ROLE.to_owned(),
        "standin".to_owned(),
        "--tag".to_owned(),
        unique_tag(),
    ];
    args.extend(extra.iter().cloned());
    spec(owner, std::env::current_exe().unwrap(), args)
}

/// Reads the first line of a stand-in.
async fn first_report(stdout: ChildStdout) -> (StandinReport, Lines<BufReader<ChildStdout>>) {
    let mut lines = BufReader::new(stdout).lines();
    let line = tokio::time::timeout(Duration::from_secs(20), lines.next_line())
        .await
        .expect("the stand-in reports in 20 s")
        .unwrap()
        .expect("the stand-in printed a line");
    (serde_json::from_str(&line).unwrap(), lines)
}

/// Starts a stand-in directly (not through the manager), as the leader of a
/// new process group.
async fn start_standin(
    extra: &[&str],
) -> (
    tokio::process::Child,
    StandinReport,
    Lines<BufReader<ChildStdout>>,
) {
    let mut command = tokio::process::Command::new(std::env::current_exe().unwrap());
    command
        .args([ROLE, "standin", "--tag", &unique_tag()])
        .args(extra)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .kill_on_drop(true);
    let mut child = platform::spawn_group_leader(&mut command).unwrap();
    let (report, lines) = first_report(child.stdout.take().unwrap()).await;
    (child, report, lines)
}

/// A `sleep` that leads a new process group, started by the test.
fn start_group_sleep() -> (tokio::process::Child, ProcessIdentity) {
    let mut command = tokio::process::Command::new(tool("sleep"));
    command
        .arg(SLEEP_SECONDS)
        .stdin(Stdio::null())
        .kill_on_drop(true);
    let child = platform::spawn_group_leader(&mut command).unwrap();
    let id = identity_of(child.id().unwrap());
    (child, id)
}

/// A row of `child_processes`, read with a connection of its own.
#[derive(Debug, Clone)]
struct Row {
    marker: String,
    pid: Option<i64>,
    pgid: Option<i64>,
    started_at_us: Option<i64>,
    descendants: Vec<ProcessIdentity>,
    ended_at: Option<i64>,
    end_reason: Option<String>,
}

async fn rows(db: &Path) -> Vec<Row> {
    let options = SqliteConnectOptions::new().filename(db).read_only(true);
    let mut connection = SqliteConnection::connect_with(&options).await.unwrap();
    let rows = sqlx::query(
        "SELECT marker, pid, pgid, started_at_us, descendants_json, ended_at, end_reason \
         FROM child_processes ORDER BY recorded_at, rowid",
    )
    .fetch_all(&mut connection)
    .await
    .unwrap();
    rows.iter()
        .map(|row| Row {
            marker: row.get("marker"),
            pid: row.get("pid"),
            pgid: row.get("pgid"),
            started_at_us: row.get("started_at_us"),
            descendants: serde_json::from_str(&row.get::<String, _>("descendants_json")).unwrap(),
            ended_at: row.get("ended_at"),
            end_reason: row.get("end_reason"),
        })
        .collect()
}

async fn row_of(db: &Path, pid: u32) -> Row {
    rows(db)
        .await
        .into_iter()
        .find(|row| row.pid == Some(i64::from(pid)))
        .unwrap_or_else(|| panic!("no row for pid {pid}"))
}

/// The end reason of the row of `pid`, when the row has one within 10 s.
/// `wait` and `stop` wait at most 250 ms for the write; a task writes it
/// later on a slow disk.
async fn end_of(db: &Path, pid: u32) -> Option<String> {
    let deadline = Instant::now() + Duration::from_secs(10);
    loop {
        let row = row_of(db, pid).await;
        if row.end_reason.is_some() || Instant::now() >= deadline {
            return row.end_reason;
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
}

/// A parent process (`--role parent`) and its output.
struct Parent {
    process: std::process::Child,
    identity: ProcessIdentity,
    stdin: Option<std::process::ChildStdin>,
    lines: mpsc::Receiver<String>,
    tracked: Tracked,
}

impl Parent {
    /// Starts a parent and waits for `READY`. The tracked processes include
    /// the parent, the watchdog and each process of the two agents.
    fn start(db: &Path, extra: &[&str]) -> (Self, Ready) {
        let mut process = std::process::Command::new(std::env::current_exe().unwrap())
            .args([ROLE, "parent", "--db"])
            .arg(db)
            .args(extra)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::inherit())
            .spawn()
            .unwrap();
        let stdin = process.stdin.take();
        let stdout = process.stdout.take().unwrap();
        let identity = identity_of(process.id());
        let (sender, lines) = mpsc::channel();
        std::thread::spawn(move || {
            for line in std::io::BufReader::new(stdout).lines() {
                let Ok(line) = line else { return };
                if sender.send(line).is_err() {
                    return;
                }
            }
        });
        let mut parent = Self {
            process,
            identity,
            stdin,
            lines,
            tracked: Tracked::default(),
        };
        parent.tracked.add([identity]);
        let line = parent.expect_line("READY ", Duration::from_secs(60));
        let ready: Ready = serde_json::from_str(&line).unwrap();
        parent.tracked.add(ready.agent_processes());
        parent.tracked.add(ready.watchdog);
        assert_eq!(ready.parent, identity);
        assert_eq!(ready.agents.len(), 2);
        assert_alive(&ready.agent_processes());
        (parent, ready)
    }

    /// The rest of the first line that starts with `prefix`.
    fn expect_line(&self, prefix: &str, within: Duration) -> String {
        let deadline = Instant::now() + within;
        loop {
            let left = deadline.saturating_duration_since(Instant::now());
            let line = self
                .lines
                .recv_timeout(left)
                .unwrap_or_else(|error| panic!("no line {prefix:?} from the parent: {error}"));
            if let Some(rest) = line.strip_prefix(prefix) {
                return rest.to_owned();
            }
        }
    }

    fn send(&mut self, command: &str) {
        let stdin = self.stdin.as_mut().unwrap();
        writeln!(stdin, "{command}").unwrap();
        stdin.flush().unwrap();
    }

    fn signal(&self, signal: Signal) {
        assert!(
            platform::signal(&self.identity, signal),
            "the signal reached the parent"
        );
    }

    fn wait_exit(&mut self, within: Duration) -> ExitStatus {
        let deadline = Instant::now() + within;
        loop {
            if let Some(status) = self.process.try_wait().unwrap() {
                return status;
            }
            assert!(Instant::now() < deadline, "the parent did not exit");
            std::thread::sleep(Duration::from_millis(10));
        }
    }
}

impl Drop for Parent {
    fn drop(&mut self) {
        // End of file: the parent stops its children and returns.
        self.stdin.take();
        let deadline = Instant::now() + Duration::from_secs(5);
        while Instant::now() < deadline {
            if let Ok(Some(_)) = self.process.try_wait() {
                return;
            }
            std::thread::sleep(Duration::from_millis(20));
        }
        // The parent is a child of this process that is not reaped, so its
        // pid is still its own.
        let _ = self.process.kill();
        let _ = self.process.wait();
    }
}

// ---------------------------------------------------------------------------
// The roles.

#[derive(Clone, Copy)]
enum Isolation {
    SameGroup,
    OwnGroup,
    OwnSession,
}

fn start_sleep(isolation: Isolation) -> (tokio::process::Child, ProcessIdentity) {
    let mut command = tokio::process::Command::new(tool("sleep"));
    command
        .arg(SLEEP_SECONDS)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null());
    match isolation {
        Isolation::SameGroup => {}
        Isolation::OwnGroup => platform::new_process_group(&mut command),
        Isolation::OwnSession => platform::new_session(&mut command),
    }
    let child = command.spawn().unwrap();
    let id = identity_of(child.id().unwrap());
    (child, id)
}

/// A tool command `cmd &`: the shell starts a `sleep` and exits after
/// 100 ms.
const ORPHAN_TOOL: &str = "/bin/sleep 300 & echo $!; /bin/sleep 0.1";

/// A tool command that starts a daemon with a double fork: a subshell starts
/// the `sleep` and exits after 100 ms (it waits for its daemon to be ready),
/// then the shell exits after 100 ms more.
const DAEMON_TOOL: &str = "(/bin/sleep 300 & echo $!; /bin/sleep 0.1); /bin/sleep 0.1";

/// A tool command of a CLI that starts a process in the background and
/// ends (`script`, `ORPHAN_TOOL` or `DAEMON_TOOL`), in a shell in a new
/// session. The `sleep` then has no parent in the tree and is in the group
/// of the shell, not of the agent. Returns the shell and the `sleep`.
async fn start_orphan_tool(script: &str) -> (tokio::process::Child, ProcessIdentity) {
    let mut command = tokio::process::Command::new(tool("sh"));
    command
        .args(["-c", script])
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null());
    platform::new_session(&mut command);
    let mut shell = command.spawn().unwrap();
    let line = BufReader::new(shell.stdout.take().unwrap())
        .lines()
        .next_line()
        .await
        .unwrap()
        .unwrap();
    (shell, identity_of(line.trim().parse().unwrap()))
}

fn option<'a>(args: &'a [String], name: &str) -> Option<&'a str> {
    args.iter()
        .position(|arg| arg == name)
        .and_then(|index| args.get(index + 1))
        .map(String::as_str)
}

fn flag(args: &[String], name: &str) -> bool {
    args.iter().any(|arg| arg == name)
}

/// The lines of the stdin of this process, from a thread of its own, so that
/// a blocked read never keeps the process alive.
fn stdin_lines() -> tokio::sync::mpsc::UnboundedReceiver<String> {
    let (sender, receiver) = tokio::sync::mpsc::unbounded_channel();
    std::thread::spawn(move || {
        for line in std::io::stdin().lock().lines() {
            let Ok(line) = line else { return };
            if sender.send(line).is_err() {
                return;
            }
        }
    });
    receiver
}

async fn next_term(term: &mut Option<platform::TermSignals>) {
    if let Some(term) = term
        && term.recv().await.is_some()
    {
        return;
    }
    std::future::pending::<()>().await;
}

fn standin(args: &[String]) -> ExitCode {
    let on_term = option(args, "--on-term").unwrap_or("die").to_owned();
    let exit_on_eof = flag(args, "--exit-on-eof");
    let check_db = option(args, "--check-db").map(PathBuf::from);
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap();
    runtime.block_on(async move {
        // The handler exists before the report, so a test cannot send the
        // signal too early.
        let mut term = (on_term != "die").then(|| platform::TermSignals::new().unwrap());
        let marker = std::env::var(CHILD_MARKER_VAR).ok();
        let row_before_start = match (&check_db, &marker) {
            (Some(db), Some(marker)) => Some(row_with_marker_exists(db, marker).await),
            (Some(_), None) => Some(false),
            _ => None,
        };
        let mut children = Vec::new();
        let mut ids = Vec::new();
        for isolation in [
            Isolation::SameGroup,
            Isolation::OwnGroup,
            Isolation::OwnSession,
        ] {
            let (child, id) = start_sleep(isolation);
            children.push(child);
            ids.push(id);
        }
        let report = StandinReport {
            pid: identity_of(std::process::id()),
            children: ids,
            marker,
            row_before_start,
        };
        println!("{}", serde_json::to_string(&report).unwrap());

        let mut lines = stdin_lines();
        let mut stdin_open = true;
        // The shells of `spawn-orphan`. The stand-in does not reap them.
        let mut shells = Vec::new();
        loop {
            tokio::select! {
                line = lines.recv(), if stdin_open => match line {
                    Some(line) if line == "spawn" => {
                        let (child, id) = start_sleep(Isolation::OwnSession);
                        children.push(child);
                        println!("{}", json!({ "late": id }));
                    }
                    Some(line) if line == "spawn-orphan" => {
                        let (shell, id) = start_orphan_tool(ORPHAN_TOOL).await;
                        shells.push(shell);
                        println!("{}", json!({ "late": id }));
                    }
                    Some(line) if line == "spawn-daemon" => {
                        let (shell, id) = start_orphan_tool(DAEMON_TOOL).await;
                        shells.push(shell);
                        println!("{}", json!({ "late": id }));
                    }
                    // An agent that ends by itself (a CLI that crashes in
                    // a tool call). Its children stay alive.
                    Some(line) if line == "exit" => std::process::exit(7),
                    Some(_) => {}
                    None if exit_on_eof => std::process::exit(0),
                    None => stdin_open = false,
                },
                () = next_term(&mut term) => {
                    if on_term == "clean" {
                        // A CLI removes its children on SIGTERM. These are
                        // children of this process that are not reaped.
                        for child in &mut children {
                            let _ = child.start_kill();
                        }
                        for child in &mut children {
                            let _ = child.wait().await;
                        }
                        std::process::exit(0);
                    }
                }
            }
        }
    })
}

async fn row_with_marker_exists(db: &Path, marker: &str) -> bool {
    let options = SqliteConnectOptions::new().filename(db).read_only(true);
    let mut connection = SqliteConnection::connect_with(&options).await.unwrap();
    let count: i64 = sqlx::query_scalar("SELECT count(*) FROM child_processes WHERE marker = ?")
        .bind(marker)
        .fetch_one(&mut connection)
        .await
        .unwrap();
    count == 1
}

/// The options of `--role parent`.
struct ParentOptions {
    db: PathBuf,
    /// Start the watchdog (`--no-watchdog`: none).
    watchdog: bool,
    /// Wait until the recorder wrote the children of each agent.
    wait_recorded: bool,
    /// Never drop the child controls (`--leak-controls`). A drop runs the
    /// stop procedure. Without the drop, only the exit hooks can stop the
    /// agents, so a test can show that they do.
    leak_controls: bool,
    standin_args: Vec<String>,
}

fn parent(args: &[String]) -> ExitCode {
    let mut standin_args = Vec::new();
    if flag(args, "--exit-on-eof") {
        standin_args.push("--exit-on-eof".to_owned());
    }
    let options = ParentOptions {
        db: PathBuf::from(option(args, "--db").unwrap()),
        watchdog: !flag(args, "--no-watchdog"),
        wait_recorded: flag(args, "--wait-recorded"),
        leak_controls: flag(args, "--leak-controls"),
        standin_args,
    };
    let runtime = tokio::runtime::Builder::new_multi_thread()
        .worker_threads(2)
        .enable_all()
        .build()
        .unwrap();
    // `block_on` polls the future on the main thread: a panic in it is a
    // panic on the main thread.
    runtime.block_on(parent_main(options));
    ExitCode::SUCCESS
}

async fn parent_main(options: ParentOptions) {
    let store = Store::open(&options.db).await.unwrap();
    let manager = if options.watchdog {
        ProcessManager::start(store.process_log(), Path::new(APP))
            .await
            .unwrap()
    } else {
        ProcessManager::without_watchdog(store.process_log())
    };
    manager.install_exit_hooks();

    let mut keep = Vec::new();
    let mut reports = Vec::new();
    for owner in ["member-a", "member-b"] {
        let child = manager
            .spawn(standin_spec(owner, &options.standin_args))
            .await
            .unwrap();
        let (report, lines) = first_report(child.stdout).await;
        reports.push(report);
        keep.push((child.stdin, child.stderr, lines, child.control));
    }
    if options.wait_recorded {
        let log = store.process_log();
        let deadline = Instant::now() + Duration::from_secs(20);
        loop {
            let open = log.open_children().await.unwrap();
            if open.len() == 2 && open.iter().all(|row| row.descendants.len() >= 3) {
                break;
            }
            assert!(Instant::now() < deadline, "no descendants recorded");
            tokio::time::sleep(Duration::from_millis(100)).await;
        }
    }
    let mut keep = if options.leak_controls {
        std::mem::forget(keep);
        Vec::new()
    } else {
        keep
    };
    let watchdog = manager
        .watchdog_pid()
        .and_then(platform::facts)
        .map(|facts| facts.identity());
    println!(
        "READY {}",
        json!({
            "parent": identity_of(std::process::id()),
            "watchdog": watchdog,
            "agents": reports,
        })
    );

    let mut commands = stdin_lines();
    while let Some(command) = commands.recv().await {
        match command.as_str() {
            "stop" => break,
            "panic" => panic!("an expected test panic on the main thread"),
            "panic-task" => {
                let joined =
                    tokio::spawn(async { panic!("an expected test panic in a tokio task") }).await;
                println!("SURVIVED {}", joined.is_err());
            }
            "orphan" => {
                if let Some((stdin, _, lines, _)) = keep.first_mut() {
                    let late = late_child(stdin, lines, "spawn-orphan").await;
                    println!("ORPHAN {}", json!(late));
                }
            }
            _ => {}
        }
    }
    // A normal return. At end of file too: the test ended.
    manager.stop_all(QUIT_GRACE).await;
    println!("DONE");
    drop(keep);
}

// ---------------------------------------------------------------------------
// platform.rs

fn check_tells_same_gone_and_reused() {
    let mut tracked = Tracked::default();
    block_on(async {
        let (mut child, id) = start_group_sleep();
        tracked.add([id]);
        assert_eq!(platform::check(&id), IdentityCheck::Same);
        let one_microsecond_later = ProcessIdentity {
            started_at_us: id.started_at_us + 1,
            ..id
        };
        assert_eq!(
            platform::check(&one_microsecond_later),
            IdentityCheck::Reused
        );
        child.kill().await.unwrap();
        assert_eq!(platform::check(&id), IdentityCheck::Gone);
    });
}

fn signal_and_signal_group_send_nothing_for_reused_and_gone() {
    let mut tracked = Tracked::default();
    block_on(async {
        // An unrelated process: a `sleep` that leads its group.
        let (mut unrelated, id) = start_group_sleep();
        tracked.add([id]);
        let reused = ProcessIdentity {
            started_at_us: id.started_at_us - 1,
            ..id
        };
        for signal in [Signal::Term, Signal::Int, Signal::Kill] {
            assert!(!platform::signal(&reused, signal));
            assert!(!platform::signal_group(&reused, id.pid, signal));
        }
        // A leader that does not lead the given group.
        assert!(!platform::signal_group(&id, id.pid + 1, Signal::Kill));
        std::thread::sleep(Duration::from_millis(100));
        assert!(unrelated.try_wait().unwrap().is_none());
        assert_eq!(platform::check(&id), IdentityCheck::Same);

        // A process that is gone.
        let (mut gone, gone_id) = start_group_sleep();
        gone.kill().await.unwrap();
        assert!(!platform::signal(&gone_id, Signal::Kill));
        assert!(!platform::signal_group(&gone_id, gone_id.pid, Signal::Kill));
        assert!(unrelated.try_wait().unwrap().is_none());
        unrelated.kill().await.unwrap();
    });
}

// ---------------------------------------------------------------------------
// stop.rs

fn stop_tree_with_no_grace_kills_the_standin_and_its_three_children() {
    let mut tracked = Tracked::default();
    block_on(async {
        let (_child, report, _lines) = start_standin(&[]).await;
        tracked.add(report.all());
        assert_alive(&report.all());
        let target = StopTarget {
            leader: report.pid,
            pgid: report.pid.pid,
            recorded_descendants: Vec::new(),
        };
        let stopped = tokio::task::spawn_blocking(move || stop_tree(&target, Graceful::No))
            .await
            .unwrap();
        assert!(!stopped.graceful_exit, "{stopped:?}");
        assert_count(stopped.killed as usize, 4, &stopped);
        assert_gone(&report.all(), Duration::from_secs(2));
    });
}

fn stop_tree_reports_a_graceful_exit_of_a_standin_that_handles_term() {
    if no_signals("SIGTERM") {
        return;
    }
    let mut tracked = Tracked::default();
    block_on(async {
        let (_child, report, _lines) = start_standin(&["--on-term", "clean"]).await;
        tracked.add(report.all());
        let target = StopTarget {
            leader: report.pid,
            pgid: report.pid.pid,
            recorded_descendants: Vec::new(),
        };
        let graceful = Graceful::Yes {
            signal: GracefulSignal::Term,
            wait: Duration::from_secs(5),
        };
        let started = Instant::now();
        let stopped = tokio::task::spawn_blocking(move || stop_tree(&target, graceful))
            .await
            .unwrap();
        assert!(stopped.graceful_exit, "{stopped:?}");
        assert!(started.elapsed() < Duration::from_secs(5));
        assert_gone(&report.all(), Duration::from_secs(2));
    });
}

fn stop_tree_kills_a_standin_that_ignores_term_after_the_wait() {
    if no_signals("SIGTERM") {
        return;
    }
    let mut tracked = Tracked::default();
    block_on(async {
        let (_child, report, _lines) = start_standin(&["--on-term", "ignore"]).await;
        tracked.add(report.all());
        let target = StopTarget {
            leader: report.pid,
            pgid: report.pid.pid,
            recorded_descendants: Vec::new(),
        };
        let wait = Duration::from_millis(500);
        let graceful = Graceful::Yes {
            signal: GracefulSignal::Term,
            wait,
        };
        let started = Instant::now();
        let stopped = tokio::task::spawn_blocking(move || stop_tree(&target, graceful))
            .await
            .unwrap();
        let elapsed = started.elapsed();
        assert_eq!(
            stopped,
            StopReport {
                graceful_exit: false,
                killed: 4
            }
        );
        assert!(elapsed >= wait, "{elapsed:?}");
        assert!(elapsed < wait + Duration::from_secs(2), "{elapsed:?}");
        assert_gone(&report.all(), Duration::from_secs(2));
    });
}

// ---------------------------------------------------------------------------
// manager.rs

fn spawn_writes_the_marker_row_before_the_start_and_the_started_row_after_it() {
    let mut tracked = Tracked::default();
    block_on(async {
        let dir = tempfile::tempdir().unwrap();
        let db = dir.path().join(DATABASE_FILE);
        let store = Store::open(&db).await.unwrap();
        let manager = ProcessManager::without_watchdog(store.process_log());

        // A start that fails leaves its marker row, closed: the row comes
        // before the start.
        let missing = spec("member-x", dir.path().join("missing"), Vec::new());
        assert!(matches!(
            manager.spawn(missing).await,
            Err(ProcessError::Spawn { .. })
        ));
        let failed = rows(&db).await;
        assert_eq!(failed.len(), 1);
        assert_eq!(failed[0].pid, None);
        assert!(failed[0].ended_at.is_some());
        assert_eq!(failed[0].end_reason.as_deref(), Some("exited"));

        let check_db = vec!["--check-db".to_owned(), db.display().to_string()];
        let child = manager
            .spawn(standin_spec("member-a", &check_db))
            .await
            .unwrap();
        let (report, _lines) = first_report(child.stdout).await;
        tracked.add(report.all());
        let mut control = child.control;
        // The child saw its row when it started.
        assert_eq!(report.row_before_start, Some(true));
        let row = row_of(&db, report.pid.pid).await;
        assert_eq!(Some(row.marker.clone()), report.marker);
        assert_eq!(row.started_at_us, Some(report.pid.started_at_us));
        assert_eq!(row.pgid, Some(i64::from(report.pid.pid)));
        assert_eq!(row.ended_at, None);
        // The child leads its process group.
        let facts = platform::facts(report.pid.pid).unwrap();
        assert_eq!(facts.pgid, facts.pid);

        control.stop(Duration::from_secs(1)).await;
        assert_gone(&report.all(), Duration::from_secs(2));
    });
}

fn the_recorder_writes_each_descendant_also_one_that_starts_later() {
    let mut tracked = Tracked::default();
    block_on(async {
        let dir = tempfile::tempdir().unwrap();
        let db = dir.path().join(DATABASE_FILE);
        let store = Store::open(&db).await.unwrap();
        let manager = ProcessManager::without_watchdog(store.process_log());
        let child = manager.spawn(standin_spec("member-a", &[])).await.unwrap();
        let (report, mut lines) = first_report(child.stdout).await;
        tracked.add(report.all());
        let (mut stdin, mut control) = (child.stdin, child.control);

        let recorded = |expected: Vec<ProcessIdentity>| {
            let db = db.clone();
            let leader = report.pid.pid;
            async move {
                let deadline = Instant::now() + Duration::from_secs(10);
                loop {
                    let row = row_of(&db, leader).await;
                    if expected.iter().all(|id| row.descendants.contains(id)) {
                        return row.descendants;
                    }
                    assert!(
                        Instant::now() < deadline,
                        "not recorded: {expected:?}, row: {:?}",
                        row.descendants
                    );
                    tokio::time::sleep(Duration::from_millis(100)).await;
                }
            }
        };
        let first = recorded(report.children.clone()).await;
        assert_count(first.len(), 3, &first);

        // A descendant that starts later, in a new session.
        stdin.write_all(b"spawn\n").await.unwrap();
        let line = tokio::time::timeout(Duration::from_secs(10), lines.next_line())
            .await
            .unwrap()
            .unwrap()
            .unwrap();
        let late: ProcessIdentity = serde_json::from_value(
            serde_json::from_str::<serde_json::Value>(&line).unwrap()["late"].clone(),
        )
        .unwrap();
        tracked.add([late]);
        let second = recorded(vec![late]).await;
        assert_count(second.len(), 4, &second);

        control.stop(Duration::from_secs(1)).await;
        let mut all = report.all();
        all.push(late);
        assert_gone(&all, Duration::from_secs(2));
    });
}

fn stop_writes_stopped_and_an_exit_writes_exited_with_no_stale_kill() {
    let mut tracked = Tracked::default();
    block_on(async {
        let dir = tempfile::tempdir().unwrap();
        let db = dir.path().join(DATABASE_FILE);
        let store = Store::open(&db).await.unwrap();
        let manager = ProcessManager::without_watchdog(store.process_log());

        let child = manager.spawn(standin_spec("member-a", &[])).await.unwrap();
        let (report, _lines) = first_report(child.stdout).await;
        tracked.add(report.all());
        let mut control = child.control;
        let info = control.stop(Duration::from_secs(2)).await;
        if platform::UNIX_PROCESSES {
            // The stand-in ends on SIGTERM, the graceful signal.
            assert_eq!(info.signal, Some(SIGTERM));
        } else {
            // Windows has no graceful signal: the stop kills the stand-in.
            assert_eq!((info.code, info.signal), platform::KILLED_EXIT);
        }
        assert_gone(&report.all(), Duration::from_secs(2));
        assert_eq!(
            end_of(&db, report.pid.pid).await.as_deref(),
            Some("stopped")
        );

        let exits = spec("member-b", tool("sh"), vec!["-c".into(), "exit 3".into()]);
        let child = manager.spawn(exits).await.unwrap();
        let mut control = child.control;
        let pid = control.pid();
        let info = control.wait().await;
        assert_eq!(info.code, Some(3));
        assert_eq!(end_of(&db, pid).await.as_deref(), Some("exited"));
        // The child is reaped: a stop now sends no signal and returns the
        // same value at once.
        let started = Instant::now();
        assert_eq!(control.stop(Duration::from_secs(5)).await, info);
        assert!(started.elapsed() < Duration::from_millis(500));
        assert!(manager.live_children().is_empty());
    });
}

// ---------------------------------------------------------------------------
// The four exit paths, with a parent on a tokio runtime and two agents.

enum Exit {
    Command(&'static str),
    Signal(Signal),
    /// `SIGHUP`. `Signal` has no `Hup`: the core never sends it. The test
    /// sends it with `/bin/kill` to the parent that it started and did not
    /// reap, so the pid is still the pid of the parent.
    Hangup,
}

/// The parent options of an exit path that only the exit hooks of the core
/// can clean up: no watchdog, and no drop of a child control.
const HOOKS_ONLY: &[&str] = &["--no-watchdog", "--leak-controls"];

/// Runs one exit path and checks that each process of the two agent trees,
/// and the watchdog if there is one, is gone within `limit` of the action.
fn exit_path(exit: &Exit, extra: &[&str], limit: Duration) -> ExitStatus {
    let dir = tempfile::tempdir().unwrap();
    let db = dir.path().join(DATABASE_FILE);
    let (mut parent, ready) = Parent::start(&db, extra);
    let agents = ready.agent_processes();
    assert_eq!(agents.len(), 8);
    assert_eq!(
        ready.watchdog.is_some(),
        !extra.contains(&"--no-watchdog"),
        "{ready:?}"
    );
    assert_alive(&Vec::from_iter(ready.watchdog));

    let acted = Instant::now();
    match exit {
        Exit::Command(command) => parent.send(command),
        Exit::Signal(signal) => parent.signal(*signal),
        Exit::Hangup => {
            assert_eq!(platform::check(&parent.identity), IdentityCheck::Same);
            let sent = std::process::Command::new(tool("kill"))
                .args(["-HUP", &parent.identity.pid.to_string()])
                .status()
                .unwrap();
            assert!(sent.success());
        }
    }
    let alive = wait_gone(&agents, limit);
    assert!(
        alive.is_empty(),
        "alive {:?} after the action: {alive:?}",
        acted.elapsed()
    );
    let status = parent.wait_exit(Duration::from_secs(10));
    assert_gone(&Vec::from_iter(ready.watchdog), Duration::from_secs(2));
    status
}

fn exit_path_normal_return_with_stop_all() {
    // With no watchdog, only `stop_all` can stop the agents. With the
    // watchdog, the watchdog also ends after the normal quit.
    for extra in [&["--no-watchdog"][..], &[]] {
        let dir = tempfile::tempdir().unwrap();
        let db = dir.path().join(DATABASE_FILE);
        let (mut parent, ready) = Parent::start(&db, extra);
        let agents = ready.agent_processes();
        parent.send("stop");
        parent.expect_line("DONE", Duration::from_secs(10));
        // `stop_all` returned.
        assert_gone(&agents, Duration::from_secs(2));
        assert!(parent.wait_exit(Duration::from_secs(10)).success());
        assert_gone(&Vec::from_iter(ready.watchdog), Duration::from_secs(2));
        let rows = block_on(rows(&db));
        assert_eq!(rows.len(), 2);
        for row in rows {
            assert_eq!(row.end_reason.as_deref(), Some("stopped"), "{row:?}");
        }
    }
}

fn exit_path_panic_on_the_main_thread() {
    // Only the panic hook can stop the agents.
    let status = exit_path(&Exit::Command("panic"), HOOKS_ONLY, Duration::from_secs(2));
    assert_eq!(status.code(), Some(101), "{status:?}");
    // The same with the watchdog and the drop of each child control.
    let status = exit_path(&Exit::Command("panic"), &[], Duration::from_secs(2));
    assert_eq!(status.code(), Some(101), "{status:?}");
}

fn exit_path_sigterm() {
    if no_signals("SIGTERM") {
        return;
    }
    let status = exit_path(
        &Exit::Signal(Signal::Term),
        HOOKS_ONLY,
        Duration::from_secs(2),
    );
    // The handler ran: the exit code is 128 + 15, not the signal itself.
    assert_eq!(status.code(), Some(143), "{status:?}");
}

fn exit_path_sigint_and_sighup() {
    if no_signals("SIGINT and no SIGHUP") {
        return;
    }
    let status = exit_path(
        &Exit::Signal(Signal::Int),
        HOOKS_ONLY,
        Duration::from_secs(2),
    );
    assert_eq!(status.code(), Some(130), "{status:?}");
    let status = exit_path(&Exit::Hangup, HOOKS_ONLY, Duration::from_secs(2));
    assert_eq!(status.code(), Some(129), "{status:?}");
}

fn exit_path_sigkill_the_watchdog_acts_in_less_than_1_s() {
    // No agent holds the write end of the watchdog pipe: else the watchdog
    // gets no end of file while the agents live, and they stay alive.
    let status = exit_path(&Exit::Signal(Signal::Kill), &[], Duration::from_secs(1));
    assert_eq!(
        (status.code(), platform::exit_signal(&status)),
        platform::KILLED_EXIT
    );
}

fn a_panic_in_a_tokio_task_does_not_stop_the_agents() {
    let dir = tempfile::tempdir().unwrap();
    let db = dir.path().join(DATABASE_FILE);
    let (mut parent, ready) = Parent::start(&db, &[]);
    let agents = ready.agent_processes();
    parent.send("panic-task");
    assert_eq!(
        parent.expect_line("SURVIVED ", Duration::from_secs(10)),
        "true"
    );
    // The stop of a quit takes some milliseconds. Look for 1 s.
    let until = Instant::now() + Duration::from_secs(1);
    while Instant::now() < until {
        assert_alive(&agents);
        assert_alive(&[parent.identity]);
        std::thread::sleep(Duration::from_millis(50));
    }
    parent.send("stop");
    parent.expect_line("DONE", Duration::from_secs(10));
    assert_gone(&agents, Duration::from_secs(2));
    assert!(parent.wait_exit(Duration::from_secs(10)).success());
}

// ---------------------------------------------------------------------------
// watchdog.rs

fn the_watchdog_sends_no_signal_for_an_ended_entry() {
    let mut tracked = Tracked::default();
    block_on(async {
        let (mut ended, ended_id) = start_group_sleep();
        let (_open, open_id) = start_group_sleep();
        tracked.add([ended_id, open_id]);
        let link = WatchdogLink::start(Path::new(APP)).unwrap();
        let watchdog = identity_of(link.pid().unwrap());
        tracked.add([watchdog]);
        for (id, process) in [("ended", ended_id), ("open", open_id)] {
            link.send(&WatchdogEntry::Started {
                id: id.to_owned(),
                target: StopTarget {
                    leader: process,
                    pgid: process.pid,
                    recorded_descendants: Vec::new(),
                },
            });
        }
        link.send(&WatchdogEntry::Ended {
            id: "ended".to_owned(),
        });
        // The same end of file as at the death of the core.
        drop(link);
        assert_gone(&[open_id], Duration::from_secs(2));
        assert_gone(&[watchdog], Duration::from_secs(2));
        assert_alive(&[ended_id]);
        ended.kill().await.unwrap();
    });
}

fn a_new_watchdog_starts_when_the_watchdog_dies_before_the_core() {
    let dir = tempfile::tempdir().unwrap();
    let db = dir.path().join(DATABASE_FILE);
    let (mut parent, ready) = Parent::start(&db, &[]);
    let agents = ready.agent_processes();
    let first = ready.watchdog.unwrap();
    assert_eq!(
        platform::facts(first.pid).unwrap().ppid,
        parent.identity.pid
    );
    assert!(platform::signal(&first, Signal::Kill));

    // The new watchdog is the child of the parent that is not an agent.
    let agent_pids: HashSet<u32> = ready.agents.iter().map(|agent| agent.pid.pid).collect();
    let deadline = Instant::now() + Duration::from_secs(10);
    let second = loop {
        let found = platform::all_processes().into_iter().find(|process| {
            process.ppid == parent.identity.pid
                && !agent_pids.contains(&process.pid)
                && process.identity() != first
        });
        if let Some(found) = found {
            break found.identity();
        }
        assert!(Instant::now() < deadline, "no new watchdog");
        std::thread::sleep(Duration::from_millis(20));
    };
    parent.tracked.add([second]);
    // Let the writer send the open entries to the new watchdog. The parent
    // process shows no sign of this write, so the test waits a fixed time
    // (accepted, review P3-9). The writer writes within milliseconds of the
    // start of the new watchdog; 34 of 34 review runs passed at a load of 25
    // to 35.
    std::thread::sleep(Duration::from_millis(500));

    parent.signal(Signal::Kill);
    assert_gone(&agents, Duration::from_secs(2));
    assert_gone(&[second], Duration::from_secs(2));
}

// ---------------------------------------------------------------------------
// sweep.rs

fn sweep_after_sigkill_with_no_watchdog_kills_each_survivor() {
    let dir = tempfile::tempdir().unwrap();
    let db = dir.path().join(DATABASE_FILE);
    let (mut parent, ready) = Parent::start(&db, &["--no-watchdog"]);
    assert!(ready.watchdog.is_none());
    let agents = ready.agent_processes();
    parent.signal(Signal::Kill);
    parent.wait_exit(Duration::from_secs(10));
    let (killed, gone) = if platform::UNIX_PROCESSES {
        // Nothing else stops them.
        std::thread::sleep(Duration::from_millis(500));
        assert_alive(&agents);
        (8, 0)
    } else {
        // Windows ends each job of the core with the core: the sweep finds
        // no process.
        assert_gone(&agents, Duration::from_secs(2));
        (0, 2)
    };

    block_on(async {
        let store = Store::open(&db).await.unwrap();
        let manager = ProcessManager::without_watchdog(store.process_log());
        let report = manager.sweep().await;
        assert_eq!(
            report,
            SweepReport {
                killed,
                gone,
                reused_pid: 0,
                alive_core: 0,
            }
        );
        assert_gone(&agents, Duration::from_secs(2));
        for row in rows(&db).await {
            assert_eq!(row.end_reason.as_deref(), Some("swept"), "{row:?}");
        }
    });
}

fn sweep_sends_no_signal_to_a_reused_pid() {
    let mut tracked = Tracked::default();
    block_on(async {
        let dir = tempfile::tempdir().unwrap();
        let db = dir.path().join(DATABASE_FILE);
        let store = Store::open(&db).await.unwrap();
        let log = store.process_log();
        // An unrelated live process that leads its group, recorded with
        // another start time.
        let (mut unrelated, id) = start_group_sleep();
        tracked.add([id]);
        let row = log
            .record_spawning("member-x", &dead_core_marker().await)
            .await
            .unwrap();
        log.record_started(&row, id.pid, id.pid, id.started_at_us + 1, "/bin/sleep")
            .await
            .unwrap();

        let manager = ProcessManager::without_watchdog(store.process_log());
        let report = manager.sweep().await;
        assert_eq!(
            report,
            SweepReport {
                killed: 0,
                gone: 0,
                reused_pid: 1,
                alive_core: 0,
            }
        );
        std::thread::sleep(Duration::from_millis(100));
        assert!(unrelated.try_wait().unwrap().is_none());
        assert_alive(&[id]);
        assert_eq!(rows(&db).await[0].end_reason.as_deref(), Some("swept"));
        unrelated.kill().await.unwrap();
    });
}

fn sweep_kills_the_recorded_descendants_of_an_agent_that_is_gone() {
    let dir = tempfile::tempdir().unwrap();
    let db = dir.path().join(DATABASE_FILE);
    // The stand-ins exit when the parent dies. Their children stay.
    let (mut parent, ready) =
        Parent::start(&db, &["--no-watchdog", "--exit-on-eof", "--wait-recorded"]);
    let leaders: Vec<ProcessIdentity> = ready.agents.iter().map(|agent| agent.pid).collect();
    let children: Vec<ProcessIdentity> = ready
        .agents
        .iter()
        .flat_map(|agent| agent.children.clone())
        .collect();
    parent.signal(Signal::Kill);
    parent.wait_exit(Duration::from_secs(10));
    assert_gone(&leaders, Duration::from_secs(5));
    let killed = if platform::UNIX_PROCESSES {
        std::thread::sleep(Duration::from_millis(200));
        assert_alive(&children);
        6
    } else {
        // Windows ends each job of the core with the core. The children of
        // the stand-ins are members of those jobs: the sweep finds none.
        assert_gone(&children, Duration::from_secs(2));
        0
    };

    block_on(async {
        let store = Store::open(&db).await.unwrap();
        let manager = ProcessManager::without_watchdog(store.process_log());
        let report = manager.sweep().await;
        assert_eq!(
            report,
            SweepReport {
                killed,
                gone: 2,
                reused_pid: 0,
                alive_core: 0,
            }
        );
    });
    assert_gone(&children, Duration::from_secs(2));
}

/// The marker of a core that is dead: a `sleep` that the test started and
/// reaped stands in for the core.
async fn dead_core_marker() -> String {
    let (mut core, id) = start_group_sleep();
    core.kill().await.unwrap();
    assert_eq!(platform::check(&id), IdentityCheck::Gone);
    sweep::marker_for(&id, "00ff")
}

/// A shell that leads a group, starts two `sleep` processes in it, prints
/// their pids and exits when it reads a line. The test reaps it or not.
async fn start_orphan_group(
    tracked: &mut Tracked,
) -> (tokio::process::Child, ProcessIdentity, [ProcessIdentity; 2]) {
    let mut command = tokio::process::Command::new(tool("sh"));
    command
        .args([
            "-c",
            &format!(
                "/bin/sleep 300 & {pid}; /bin/sleep 300 & {pid}; read line",
                pid = print_last_pid()
            ),
        ])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .kill_on_drop(true);
    let mut shell = platform::spawn_group_leader(&mut command).unwrap();
    let shell_id = identity_of(shell.id().unwrap());
    tracked.add([shell_id]);
    let mut lines = BufReader::new(shell.stdout.take().unwrap()).lines();
    let mut members = Vec::new();
    for _ in 0..2 {
        let pid: u32 = lines.next_line().await.unwrap().unwrap().parse().unwrap();
        let member = platform::facts(pid).unwrap();
        assert!(group_members(&shell_id).contains(&member.identity()));
        tracked.add([member.identity()]);
        members.push(member.identity());
    }
    shell.stdin.take().unwrap().write_all(b"\n").await.unwrap();
    (shell, shell_id, [members[0], members[1]])
}

/// I2 for the sweep: a member of the group of an agent that is gone gets a
/// signal only when it is a recorded descendant (its own identity). A group
/// ID alone is not an identity, whatever the heartbeat says.
fn the_heartbeat_is_written_and_the_sweep_kills_only_identified_group_members() {
    let mut tracked = Tracked::default();
    block_on(async {
        let dir = tempfile::tempdir().unwrap();

        // The manager writes the heartbeat.
        let db = dir.path().join(DATABASE_FILE);
        let store = Store::open(&db).await.unwrap();
        let before = now_millis();
        let manager = ProcessManager::without_watchdog(store.process_log());
        let deadline = Instant::now() + Duration::from_secs(5);
        loop {
            let last = store.process_log().last_heartbeat().await.unwrap();
            if last.is_some_and(|last| last >= before) {
                break;
            }
            assert!(Instant::now() < deadline, "no heartbeat: {last:?}");
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
        drop(manager);

        let other = dir.path().join("other.db");
        let store = Store::open(&other).await.unwrap();
        let log = store.process_log();
        let marker = dead_core_marker().await;
        let add_row = |leader: ProcessIdentity, recorded: Vec<ProcessIdentity>| {
            let log = log.clone();
            let marker = marker.clone();
            async move {
                let row = log.record_spawning("member-x", &marker).await.unwrap();
                log.record_started(
                    &row,
                    leader.pid,
                    leader.pid,
                    leader.started_at_us,
                    "/bin/sh",
                )
                .await
                .unwrap();
                log.record_descendants(&row, &recorded).await.unwrap();
            }
        };
        // A heartbeat after the start of each member: it makes no change.
        log.heartbeat(now_millis() + 60_000).await.unwrap();

        // The leader is gone (reaped). One member is recorded, one is not.
        let (mut shell, shell_id, [recorded, unknown]) = start_orphan_group(&mut tracked).await;
        shell.wait().await.unwrap();
        assert_eq!(platform::check(&shell_id), IdentityCheck::Gone);
        add_row(shell_id, vec![recorded]).await;
        let manager = ProcessManager::without_watchdog(store.process_log());
        assert_eq!(
            manager.sweep().await,
            SweepReport {
                killed: 1,
                gone: 1,
                reused_pid: 0,
                alive_core: 0,
            }
        );
        assert_gone(&[recorded], Duration::from_secs(2));
        std::thread::sleep(Duration::from_millis(200));
        assert_alive(&[unknown]);
        assert!(platform::signal(&unknown, Signal::Kill));
    });
}

// ---------------------------------------------------------------------------
// The source check.

/// The one stub line of issue U1 in `manager.rs`.
const UPDATER_STUB_U5: &str = "Err(ProcessError::NotImplemented(\"end_watchdog\"))";

fn no_owned_file_returns_not_implemented() {
    let dir = Path::new(env!("CARGO_MANIFEST_DIR")).join("src/process");
    for file in [
        "platform.rs",
        "stop.rs",
        "manager.rs",
        "watchdog.rs",
        "sweep.rs",
    ] {
        let source = std::fs::read_to_string(dir.join(file)).unwrap();
        // The updater, issue U1 (`docs/design-updater.md`, section 4): the
        // stub of `ProcessManager::end_watchdog` until issue U5 builds it.
        // U5 removes this exception (`STUBS_UPD_U5` in `m1_scenario.rs`).
        let source = source.replace(UPDATER_STUB_U5, "");
        assert!(
            !source.contains("NotImplemented"),
            "{file} names NotImplemented"
        );
    }
}

// ---------------------------------------------------------------------------
// The invariants of the record (review round 1 of #105).

/// Waits until the recorder wrote each identity of `expected` for the row of
/// `leader`.
async fn wait_recorded(db: &Path, leader: u32, expected: &[ProcessIdentity]) {
    let deadline = Instant::now() + Duration::from_secs(10);
    loop {
        let row = row_of(db, leader).await;
        if expected.iter().all(|id| row.descendants.contains(id)) {
            return;
        }
        assert!(
            Instant::now() < deadline,
            "not recorded: {expected:?}, row: {:?}",
            row.descendants
        );
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
}

/// I1: a recorded descendant is stopped before its record goes, also when
/// the agent ends by itself.
fn an_agent_that_exits_by_itself_leaves_no_recorded_descendant() {
    let mut tracked = Tracked::default();
    block_on(async {
        let dir = tempfile::tempdir().unwrap();
        let db = dir.path().join(DATABASE_FILE);
        let store = Store::open(&db).await.unwrap();
        let manager = ProcessManager::without_watchdog(store.process_log());
        let child = manager.spawn(standin_spec("member-a", &[])).await.unwrap();
        let (report, _lines) = first_report(child.stdout).await;
        tracked.add(report.all());
        wait_recorded(&db, report.pid.pid, &report.children).await;
        let (mut stdin, mut control) = (child.stdin, child.control);
        stdin.write_all(b"exit\n").await.unwrap();
        let info = control.wait().await;
        assert_eq!(info.code, Some(7));
        // The tool processes of the agent are gone when `wait` returns.
        assert_gone(&report.children, Duration::from_millis(500));
        assert_eq!(end_of(&db, report.pid.pid).await.as_deref(), Some("exited"));
        assert!(manager.live_children().is_empty());
    });
}

/// I1 for a kill from outside, as a crash of the CLI in a tool call: a
/// `SIGKILL` of the group of the agent by another process. The children in a
/// new group and in a new session survive the group kill. After the kill,
/// only their record links them to the agent, and `wait` and `stop` of the
/// owner kill them. The live kill tests of the two drivers wait for the
/// record before the kill (`Rig::wait_for_recorded_tool`): a child that the
/// recorder did not see stays alive (`docs/design.md`, section 4.5,
/// "Limits").
fn a_group_kill_from_outside_after_the_record_leaves_no_descendant() {
    let mut tracked = Tracked::default();
    block_on(async {
        let dir = tempfile::tempdir().unwrap();
        let db = dir.path().join(DATABASE_FILE);
        let store = Store::open(&db).await.unwrap();
        let manager = ProcessManager::without_watchdog(store.process_log());
        let child = manager.spawn(standin_spec("member-a", &[])).await.unwrap();
        let (report, _lines) = first_report(child.stdout).await;
        tracked.add(report.all());
        wait_recorded(&db, report.pid.pid, &report.children).await;
        let live = manager.live_children();
        assert_eq!(live.len(), 1, "{live:?}");
        assert!(platform::signal_group(
            &live[0].leader,
            live[0].pgid,
            Signal::Kill
        ));
        let mut control = child.control;
        let info = control.wait().await;
        assert_eq!((info.code, info.signal), platform::KILLED_EXIT);
        // The shutdown of a driver stops the control after its wait.
        assert_eq!(control.stop(Duration::from_secs(1)).await, info);
        assert_gone(&report.all(), Duration::from_millis(500));
        assert!(manager.live_children().is_empty());
    });
}

/// Sends `command` (`spawn` or `spawn-orphan`) to a stand-in and returns the
/// identity of the new process.
async fn late_child(
    stdin: &mut tokio::process::ChildStdin,
    lines: &mut Lines<BufReader<ChildStdout>>,
    command: &str,
) -> ProcessIdentity {
    stdin
        .write_all(format!("{command}\n").as_bytes())
        .await
        .unwrap();
    let line = tokio::time::timeout(Duration::from_secs(10), lines.next_line())
        .await
        .unwrap()
        .unwrap()
        .unwrap();
    serde_json::from_value(
        serde_json::from_str::<serde_json::Value>(&line).unwrap()["late"].clone(),
    )
    .unwrap()
}

/// The time after the start of a manager in which its poll did not run a
/// second time: the poll runs at the start and then each 2 s. A test that
/// acts in this time shows a stop that does not depend on the poll.
const BEFORE_THE_POLL: Duration = Duration::from_millis(1500);

/// Waits until `process` is not in the tree or the group of `leader` any
/// more (its parent ended).
fn wait_left_the_tree(leader: &ProcessIdentity, process: &ProcessIdentity) {
    let deadline = Instant::now() + Duration::from_secs(5);
    loop {
        let facts = platform::facts(process.pid).unwrap();
        if !platform::descendants(leader).contains(process) && facts.pgid != leader.pid {
            return;
        }
        assert!(
            Instant::now() < deadline,
            "{process:?} did not leave the tree"
        );
        std::thread::sleep(Duration::from_millis(5));
    }
}

/// Ends a test of the fork recorder early on a system with no fork watch
/// (Linux): there only the poll records, and the gap of the poll stays
/// (`docs/design.md`, section 4.5, "Limits"). Returns `true` there.
fn no_fork_watch() -> bool {
    if platform::ForkWatch::new().is_some() {
        return false;
    }
    println!("skipped: this system has no fork watch, only the poll records");
    true
}

/// Issue #454: a tool command in a new session starts, and 100 ms later the
/// agent is killed from outside (the case of the live test `codex_4`). The
/// command is not in the group, and the kill takes it out of the tree. The
/// poll did not run, so only the fork recorder links it to the agent.
///
/// On a system with no fork watch (Linux) the test shows the stated limit of
/// the poll instead: the processes outside the group stay alive.
fn a_group_kill_from_outside_before_the_poll_leaves_no_tool_command() {
    if no_signals("sessions") {
        return;
    }
    let fork_watch = platform::ForkWatch::new().is_some();
    let mut tracked = Tracked::default();
    block_on(async {
        let dir = tempfile::tempdir().unwrap();
        let db = dir.path().join(DATABASE_FILE);
        let store = Store::open(&db).await.unwrap();
        let manager = ProcessManager::without_watchdog(store.process_log());
        let started = Instant::now();
        let child = manager.spawn(standin_spec("member-a", &[])).await.unwrap();
        let (report, mut lines) = first_report(child.stdout).await;
        tracked.add(report.all());
        let (mut stdin, mut control) = (child.stdin, child.control);
        let tool = late_child(&mut stdin, &mut lines, "spawn").await;
        tracked.add([tool]);
        tokio::time::sleep(Duration::from_millis(100)).await;
        let live = manager.live_children();
        assert_eq!(live.len(), 1, "{live:?}");
        assert!(
            started.elapsed() < BEFORE_THE_POLL,
            "the test is too slow: the poll can have run"
        );
        assert!(platform::signal_group(
            &live[0].leader,
            live[0].pgid,
            Signal::Kill
        ));
        let info = control.wait().await;
        assert_eq!((info.code, info.signal), platform::KILLED_EXIT);
        let mut all = report.all();
        all.push(tool);
        if fork_watch {
            assert_gone(&all, Duration::from_millis(500));
        } else {
            // The limit of `docs/design.md`, section 4.5: only the group
            // and the record reach a process, and the poll did not run.
            println!("no fork watch: the test checks the limit of the poll");
            assert_gone(
                &[report.pid, report.children[0]],
                Duration::from_millis(500),
            );
            std::thread::sleep(Duration::from_millis(200));
            assert_alive(&[report.children[1], report.children[2], tool]);
        }
        assert!(manager.live_children().is_empty());
    });
}

/// Issue #454: a tool command `cmd &` in a new session leaves the tree and
/// the group of its agent when its shell ends. Then the agent stops, before
/// the poll ran: the stop procedure does not find it in the tree.
fn a_stop_before_the_poll_leaves_no_tool_command_that_left_the_tree() {
    if no_signals("sessions") || no_fork_watch() {
        return;
    }
    let mut tracked = Tracked::default();
    block_on(async {
        let dir = tempfile::tempdir().unwrap();
        let db = dir.path().join(DATABASE_FILE);
        let store = Store::open(&db).await.unwrap();
        let manager = ProcessManager::without_watchdog(store.process_log());
        let started = Instant::now();
        let child = manager.spawn(standin_spec("member-a", &[])).await.unwrap();
        let (report, mut lines) = first_report(child.stdout).await;
        tracked.add(report.all());
        let (mut stdin, mut control) = (child.stdin, child.control);
        let orphan = late_child(&mut stdin, &mut lines, "spawn-orphan").await;
        tracked.add([orphan]);
        wait_left_the_tree(&report.pid, &orphan);
        assert!(
            started.elapsed() < BEFORE_THE_POLL,
            "the test is too slow: the poll can have run"
        );
        control.stop(Duration::from_secs(1)).await;
        let mut all = report.all();
        all.push(orphan);
        assert_gone(&all, Duration::from_millis(500));
    });
}

/// Issue #454, the rule for a daemon (owner decision of 24 December 2026): a
/// daemon that an agent starts is a process of the agent, and it ends with
/// the agent. Here a CLI starts a daemon with a double fork (each parent
/// lives 100 ms after its fork) and then ends by itself, as a CLI run of a
/// refresh does. A process that ran before the agent is never touched.
fn a_daemon_that_the_agent_starts_ends_with_the_agent() {
    if no_signals("sessions") || no_fork_watch() {
        return;
    }
    let mut tracked = Tracked::default();
    block_on(async {
        let (mut before, before_id) = start_sleep(Isolation::OwnSession);
        tracked.add([before_id]);
        let dir = tempfile::tempdir().unwrap();
        let db = dir.path().join(DATABASE_FILE);
        let store = Store::open(&db).await.unwrap();
        let manager = ProcessManager::without_watchdog(store.process_log());
        let child = manager.spawn(standin_spec("member-a", &[])).await.unwrap();
        let (report, mut lines) = first_report(child.stdout).await;
        tracked.add(report.all());
        let (mut stdin, mut control) = (child.stdin, child.control);
        let daemon = late_child(&mut stdin, &mut lines, "spawn-daemon").await;
        tracked.add([daemon]);
        wait_left_the_tree(&report.pid, &daemon);
        stdin.write_all(b"exit\n").await.unwrap();
        let info = control.wait().await;
        assert_eq!(info.code, Some(7));
        let mut all = report.all();
        all.push(daemon);
        assert_gone(&all, Duration::from_millis(500));
        assert_alive(&[before_id]);
        before.kill().await.unwrap();
    });
}

/// Issue #454: the same tool command, and then the core dies (`SIGKILL`).
/// The watchdog has only the record: the fork recorder sent it.
fn the_watchdog_stops_a_tool_command_that_left_the_tree_before_the_poll() {
    if no_signals("sessions") || no_fork_watch() {
        return;
    }
    let dir = tempfile::tempdir().unwrap();
    let db = dir.path().join(DATABASE_FILE);
    let started = Instant::now();
    let (mut parent, ready) = Parent::start(&db, &[]);
    parent.send("orphan");
    let orphan: ProcessIdentity =
        serde_json::from_str(&parent.expect_line("ORPHAN ", Duration::from_secs(10))).unwrap();
    parent.tracked.add([orphan]);
    wait_left_the_tree(&ready.agents[0].pid, &orphan);
    assert!(
        started.elapsed() < BEFORE_THE_POLL,
        "the test is too slow: the poll can have run"
    );
    parent.signal(Signal::Kill);
    parent.wait_exit(Duration::from_secs(10));
    let mut all = ready.agent_processes();
    all.push(orphan);
    assert_gone(&all, Duration::from_secs(2));
}

/// I3: a sweep acts only on rows of a core that is dead.
fn a_sweep_never_touches_the_children_of_a_live_core() {
    let mut tracked = Tracked::default();
    let dir = tempfile::tempdir().unwrap();
    let db = dir.path().join(DATABASE_FILE);
    // Another core (a second instance on the same data directory) is alive.
    let (_parent, ready) = Parent::start(&db, &["--no-watchdog"]);
    let agents = ready.agent_processes();
    block_on(async {
        let store = Store::open(&db).await.unwrap();
        // Also a child of this core.
        let first = ProcessManager::without_watchdog(store.process_log());
        let own = first.spawn(standin_spec("member-c", &[])).await.unwrap();
        let (own_report, _lines) = first_report(own.stdout).await;
        tracked.add(own_report.all());

        let second = ProcessManager::without_watchdog(store.process_log());
        // A row of a core that the sweep cannot identify (an old marker).
        let unknown = store
            .process_log()
            .record_spawning("member-u", "marker-with-no-core")
            .await
            .unwrap();
        let report = second.sweep().await;
        assert_eq!(
            report,
            SweepReport {
                killed: 0,
                gone: 0,
                reused_pid: 0,
                alive_core: 4,
            }
        );
        assert!(
            rows(&db).await.iter().all(|row| row.ended_at.is_none()),
            "the sweep closed a row of a live core"
        );
        let _ = unknown;
        std::thread::sleep(Duration::from_millis(300));
        assert_alive(&agents);
        assert_alive(&own_report.all());
        assert_eq!(first.live_children().len(), 1);
        let mut control = own.control;
        control.stop(Duration::from_secs(1)).await;
    });
}

/// I2: the end record does not depend on the future of the caller.
fn the_end_is_recorded_when_wait_is_cancelled_or_dropped_without_a_runtime() {
    block_on(async {
        let dir = tempfile::tempdir().unwrap();
        let db = dir.path().join(DATABASE_FILE);
        let store = Store::open(&db).await.unwrap();
        let manager = ProcessManager::without_watchdog(store.process_log());
        let exits = || spec("member-x", tool("sh"), vec!["-c".into(), "exit 0".into()]);
        for _ in 0..40 {
            let child = manager.spawn(exits()).await.unwrap();
            let mut control = child.control;
            tokio::time::sleep(Duration::from_millis(20)).await;
            // Other writes on the store at the same time.
            let log = store.process_log();
            let writer = tokio::spawn(async move { log.heartbeat(now_millis()).await });
            tokio::select! {
                _ = control.wait() => {}
                () = std::future::ready(()) => {}
            }
            writer.await.unwrap().unwrap();
            drop(control);
        }
        // A drop on a thread with no runtime.
        let child = manager.spawn(exits()).await.unwrap();
        let control = child.control;
        std::thread::spawn(move || drop(control)).join().unwrap();

        let deadline = Instant::now() + Duration::from_secs(15);
        loop {
            let open = rows(&db)
                .await
                .into_iter()
                .filter(|row| row.ended_at.is_none())
                .count();
            if open == 0 {
                break;
            }
            assert!(Instant::now() < deadline, "{open} rows stay open");
            tokio::time::sleep(Duration::from_millis(100)).await;
        }
        assert!(manager.live_children().is_empty());
    });
}

// ---------------------------------------------------------------------------
// Review round 1 of #105: the group signal and the watchdog pipe.

/// Starts `/bin/sh -c <script> <arg>` as the leader of a new group, and reads
/// the first line of its stdout.
async fn start_shell_group(
    script: &str,
    arg: &str,
) -> (tokio::process::Child, ProcessIdentity, String) {
    let mut command = tokio::process::Command::new(tool("sh"));
    command
        .args(["-c", script, arg])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .kill_on_drop(true);
    let mut shell = platform::spawn_group_leader(&mut command).unwrap();
    let id = identity_of(shell.id().unwrap());
    let mut lines = BufReader::new(shell.stdout.take().unwrap()).lines();
    let line = tokio::time::timeout(Duration::from_secs(10), lines.next_line())
        .await
        .unwrap()
        .unwrap()
        .unwrap();
    (shell, id, line)
}

/// Each live process of the group that `leader` leads: its process group on
/// Unix, its job on Windows. `leader` can be gone.
fn group_members(leader: &ProcessIdentity) -> Vec<ProcessIdentity> {
    platform::group_members(leader, leader.pid)
}

/// P2-5: only the group signal of step 3 reaches a member that left the
/// tree (its parent exited). Step 4 does not have it.
fn stop_tree_kills_a_group_member_that_left_the_tree() {
    let mut tracked = Tracked::default();
    block_on(async {
        // The subshell starts the `sleep` and exits: the parent of the
        // `sleep` is then pid 1 (or a subreaper), and its group is the group
        // of the shell.
        let (mut shell, leader, line) = start_shell_group(
            &format!("(/bin/sleep 300 & {}); read line", print_last_pid()),
            "",
        )
        .await;
        tracked.add([leader]);
        let member = identity_of(line.parse().unwrap());
        tracked.add([member]);
        let facts = platform::facts(member.pid).unwrap();
        assert!(group_members(&leader).contains(&member));
        assert_ne!(facts.ppid, leader.pid);
        // The subshell prints the pid before it exits: wait until the
        // `sleep` left the tree.
        let deadline = Instant::now() + Duration::from_secs(5);
        while platform::descendants(&leader).contains(&member) {
            assert!(Instant::now() < deadline, "the member stays in the tree");
            tokio::time::sleep(Duration::from_millis(5)).await;
        }

        let target = StopTarget {
            leader,
            pgid: leader.pid,
            recorded_descendants: Vec::new(),
        };
        let stopped = tokio::task::spawn_blocking(move || stop_tree(&target, Graceful::No))
            .await
            .unwrap();
        assert_count(stopped.killed as usize, 2, &stopped);
        assert_gone(&[leader, member], Duration::from_secs(2));
        shell.wait().await.unwrap();
    });
}

/// P2-4: the leader ends in the graceful step and starts a member of its
/// group that is not in the tree. `ChildControl::stop` did not reap the
/// leader yet, so the group still has its ID: the handle stops the member.
fn stop_tree_kills_a_group_member_that_starts_while_the_leader_ends() {
    if no_signals("SIGTERM") {
        return;
    }
    let mut tracked = Tracked::default();
    block_on(async {
        let dir = tempfile::tempdir().unwrap();
        let db = dir.path().join(DATABASE_FILE);
        let store = Store::open(&db).await.unwrap();
        let manager = ProcessManager::without_watchdog(store.process_log());
        let file = dir.path().join("member");
        let script = "trap '(/bin/sleep 300 & echo $! > \"$0\"); exit 0' TERM; \
                      echo ready; while :; do /bin/sleep 0.1; done";
        let child = manager
            .spawn(spec(
                "member-a",
                tool("sh"),
                vec!["-c".into(), script.into(), file.display().to_string()],
            ))
            .await
            .unwrap();
        let mut control = child.control;
        let leader = identity_of(control.pid());
        tracked.add([leader]);
        let mut lines = BufReader::new(child.stdout).lines();
        assert_eq!(lines.next_line().await.unwrap().as_deref(), Some("ready"));
        let info = control.stop(Duration::from_secs(5)).await;
        // If the member is alive, the cleanup of the test kills it.
        if let Some(pid) = std::fs::read_to_string(&file)
            .ok()
            .and_then(|text| text.trim().parse::<u32>().ok())
            && let Some(facts) = platform::facts(pid)
        {
            tracked.add([facts.identity()]);
        }
        // The shell ended by itself in the graceful step.
        assert_eq!(info.code, Some(0), "{info:?}");
        assert!(std::fs::read_to_string(&file).is_ok(), "the trap ran");
        let deadline = Instant::now() + Duration::from_secs(2);
        while !group_members(&leader).is_empty() {
            assert!(
                Instant::now() < deadline,
                "alive in the group: {:?}",
                group_members(&leader)
            );
            std::thread::sleep(Duration::from_millis(10));
        }
    });
}

/// P2-6: a watchdog that does not read blocks only the writer thread of the
/// link. `send` returns at once, and the watchdog gets each entry when it
/// reads again.
fn a_watchdog_that_does_not_read_does_not_block_the_core() {
    let mut tracked = Tracked::default();
    block_on(async {
        // The identity of a process that is gone: no entry can signal it.
        let (mut gone, gone_id) = start_group_sleep();
        gone.kill().await.unwrap();
        let link = WatchdogLink::start(Path::new(APP)).unwrap();
        let watchdog = identity_of(link.pid().unwrap());
        tracked.add([watchdog]);
        // `SIGSTOP` and `SIGCONT` on Unix. Windows suspends each thread.
        let pause = |paused: bool| {
            assert!(
                platform::set_paused(&watchdog, paused),
                "the watchdog did not get the pause or the continue"
            );
        };
        pause(true);
        // About 4 MB of entries: much more than the pipe holds (64 KiB).
        let descendants: Vec<ProcessIdentity> = (1..=2_000)
            .map(|step| ProcessIdentity {
                pid: gone_id.pid,
                started_at_us: gone_id.started_at_us + step,
            })
            .collect();
        let started = Instant::now();
        for index in 0..50 {
            link.send(&WatchdogEntry::Started {
                id: format!("entry-{index}"),
                target: StopTarget {
                    leader: gone_id,
                    pgid: gone_id.pid,
                    recorded_descendants: descendants.clone(),
                },
            });
        }
        for index in 0..50 {
            link.send(&WatchdogEntry::Ended {
                id: format!("entry-{index}"),
            });
        }
        let elapsed = started.elapsed();
        assert!(
            elapsed < Duration::from_secs(1),
            "send blocked: {elapsed:?}"
        );
        pause(false);
        drop(link);
        // The writer writes the rest and closes the pipe: the watchdog ends.
        assert_gone(&[watchdog], Duration::from_secs(20));
    });
}

// ---------------------------------------------------------------------------
// Issue #131 (review round 2 of #105): the group signals of `wait` and of a
// drop, and a row that does not decode.

/// Waits until no process of the group `pgid` is alive. On a time-out, the
/// cleanup of the test gets each member, and the test fails.
fn assert_group_empty(
    leader: &ProcessIdentity,
    within: Duration,
    tracked: &mut Tracked,
    what: &str,
) {
    let deadline = Instant::now() + within;
    loop {
        let members = group_members(leader);
        if members.is_empty() {
            return;
        }
        if Instant::now() >= deadline {
            tracked.add(members.iter().copied());
            panic!(
                "{what}: alive in group {} after {within:?}: {members:?}",
                leader.pid
            );
        }
        std::thread::sleep(Duration::from_millis(5));
    }
}

/// After a drop: waits until the cleanup removed the live entry of the
/// child that leads `pgid`, then checks that the group is empty, and again
/// some milliseconds later (a fork that the leader did during the kill must
/// not appear late).
fn assert_drop_cleaned(
    manager: &ProcessManager,
    leader: &ProcessIdentity,
    tracked: &mut Tracked,
    what: &str,
) {
    let deadline = Instant::now() + Duration::from_secs(10);
    while manager
        .live_children()
        .iter()
        .any(|child| child.leader.pid == leader.pid)
    {
        assert!(Instant::now() < deadline, "{what}: the cleanup did not end");
        std::thread::sleep(Duration::from_millis(2));
    }
    assert_group_stays_empty(leader, tracked, what);
}

/// The group is empty within 500 ms (a process that got `SIGKILL` goes in
/// milliseconds), and still empty 20 ms later. The window is shorter than the
/// 2 s of the `sleep` of [`FORK_LOOP`], so a survivor cannot end by itself in
/// it.
fn assert_group_stays_empty(leader: &ProcessIdentity, tracked: &mut Tracked, what: &str) {
    assert_group_empty(leader, Duration::from_millis(500), tracked, what);
    std::thread::sleep(Duration::from_millis(20));
    assert_group_empty(leader, Duration::ZERO, tracked, what);
}

/// An agent (a shell) whose subshell starts a `sleep` in the group of the
/// agent and exits, so that the `sleep` is not in the tree of the agent. The
/// agent prints the pid of the `sleep`, then exits when it reads a line.
async fn start_agent_with_a_detached_member(
    manager: &ProcessManager,
    tracked: &mut Tracked,
) -> (
    ai_chatrooms::process::ManagedChild,
    ProcessIdentity,
    ProcessIdentity,
) {
    let mut child = manager
        .spawn(spec(
            "member-a",
            tool("sh"),
            vec![
                "-c".into(),
                format!("(/bin/sleep 300 & {}); read line; exit 0", print_last_pid()),
            ],
        ))
        .await
        .unwrap();
    let leader = identity_of(child.control.pid());
    tracked.add([leader]);
    let mut stdout = BufReader::new(&mut child.stdout);
    let mut line = String::new();
    tokio::time::timeout(Duration::from_secs(10), stdout.read_line(&mut line))
        .await
        .unwrap()
        .unwrap();
    let member = identity_of(line.trim().parse().unwrap());
    tracked.add([member]);
    let facts = platform::facts(member.pid).unwrap();
    assert!(group_members(&leader).contains(&member));
    assert_ne!(facts.ppid, leader.pid);
    (child, leader, member)
}

/// Runs `test` with a store in a new database and a manager that has no
/// descendant recorder, on a new runtime.
///
/// The manager is built outside of the runtime, so its recorder task does not
/// start (`ProcessManager::without_watchdog`). The tests of an unrecorded
/// group member need this. With a recorder, a member is unrecorded only by
/// timing: the first run of the recorder comes when its task first runs on a
/// worker. When that run comes some milliseconds late (a loaded host), it can
/// fall between the live entry of the agent and the exit of the subshell. It
/// then sees the member as a descendant and records it (issue #358). The
/// member then gets the signal of the recorded descendants, and the test does
/// not show the group signal. With no recorder, no row has a descendant, so
/// each member is unrecorded by construction.
fn with_no_recorder<F, Fut>(test: F)
where
    F: FnOnce(PathBuf, Arc<ProcessManager>) -> Fut,
    Fut: Future<Output = ()>,
{
    let dir = tempfile::tempdir().unwrap();
    let db = dir.path().join(DATABASE_FILE);
    let runtime = runtime();
    let store = runtime.block_on(Store::open(&db)).unwrap();
    assert!(tokio::runtime::Handle::try_current().is_err());
    let manager = ProcessManager::without_watchdog(store.process_log());
    runtime.block_on(async move {
        test(db, manager).await;
        drop(store);
    });
}

/// The member is not recorded: only the group signal of `wait` (through the
/// handle that is not reaped) can stop it.
fn wait_stops_an_unrecorded_group_member_of_an_agent_that_exits_by_itself() {
    let mut tracked = Tracked::default();
    with_no_recorder(|db, manager| async move {
        let (mut child, leader, member) =
            start_agent_with_a_detached_member(&manager, &mut tracked).await;
        child.stdin.write_all(b"\n").await.unwrap();
        let info = child.control.wait().await;
        assert_eq!(info.code, Some(0));
        assert!(
            !row_of(&db, leader.pid).await.descendants.contains(&member),
            "the member was recorded: the test does not show the group signal"
        );
        assert_group_empty(&leader, Duration::from_millis(500), &mut tracked, "wait");
        assert_gone(&[member], Duration::from_millis(500));
    });
}

/// The same for a drop of the control after the agent exited by itself.
fn a_drop_stops_an_unrecorded_group_member_of_an_agent_that_exited() {
    let mut tracked = Tracked::default();
    with_no_recorder(|db, manager| async move {
        let (mut child, leader, member) =
            start_agent_with_a_detached_member(&manager, &mut tracked).await;
        child.stdin.write_all(b"\n").await.unwrap();
        let deadline = Instant::now() + Duration::from_secs(5);
        while platform::check(&leader) == IdentityCheck::Same {
            assert!(Instant::now() < deadline, "the agent did not exit");
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
        drop(child.control);
        assert_drop_cleaned(&manager, &leader, &mut tracked, "drop");
        assert_gone(&[member], Duration::from_millis(500));
        assert!(
            !row_of(&db, leader.pid).await.descendants.contains(&member),
            "the member was recorded: the test does not show the group signal"
        );
    });
}

/// An agent that ignores `SIGTERM` and forks 100 short `sleep` processes in
/// its group, one after the other. A survivor of a failed run ends by itself
/// after 2 s.
const FORK_LOOP: &str =
    "trap '' TERM; echo ready; i=0; while [ $i -lt 100 ]; do /bin/sleep 2 & i=$((i+1)); done; wait";

/// A drop while the agent forks: the test drops the control while the agent
/// forks in a loop. A child that the agent forks during the kill must not
/// survive. The count of rounds is `AICHATROOMS_DROP_ROUNDS` (default 50).
fn drops_while_the_agent_forks_leave_no_process_in_its_group() {
    let rounds: u32 = std::env::var("AICHATROOMS_DROP_ROUNDS")
        .ok()
        .and_then(|text| text.parse().ok())
        .unwrap_or(50);
    let mut tracked = Tracked::default();
    block_on(async {
        let dir = tempfile::tempdir().unwrap();
        let db = dir.path().join(DATABASE_FILE);
        let store = Store::open(&db).await.unwrap();
        let manager = ProcessManager::without_watchdog(store.process_log());
        for round in 0..rounds {
            let mut child = manager
                .spawn(spec(
                    "member-f",
                    tool("sh"),
                    vec!["-c".into(), FORK_LOOP.into()],
                ))
                .await
                .unwrap();
            let leader = identity_of(child.control.pid());
            tracked.add([leader]);
            let mut stdout = BufReader::new(&mut child.stdout);
            let mut line = String::new();
            stdout.read_line(&mut line).await.unwrap();
            assert_eq!(line.trim(), "ready");
            drop(child);
            assert_drop_cleaned(&manager, &leader, &mut tracked, &format!("round {round}"));
        }
        assert!(manager.live_children().is_empty());
    });
}

/// One row that does not decode (a store change of #131): the sweep skips it
/// and still stops the process of a good row of a dead core.
fn a_row_that_does_not_decode_does_not_stop_the_sweep() {
    let mut tracked = Tracked::default();
    block_on(async {
        let dir = tempfile::tempdir().unwrap();
        let db = dir.path().join(DATABASE_FILE);
        let store = Store::open(&db).await.unwrap();
        let log = store.process_log();
        let marker = dead_core_marker().await;
        let bad = log.record_spawning("member-x", &marker).await.unwrap();
        let options = SqliteConnectOptions::new().filename(&db);
        let mut connection = SqliteConnection::connect_with(&options).await.unwrap();
        sqlx::query("UPDATE child_processes SET descendants_json = 'not json' WHERE id = ?")
            .bind(&bad)
            .execute(&mut connection)
            .await
            .unwrap();
        let (_survivor, id) = start_group_sleep();
        tracked.add([id]);
        let good = log.record_spawning("member-y", &marker).await.unwrap();
        log.record_started(&good, id.pid, id.pid, id.started_at_us, "/bin/sleep")
            .await
            .unwrap();

        let manager = ProcessManager::without_watchdog(store.process_log());
        let report = manager.sweep().await;
        assert_count(report.killed as usize, 1, &report);
        assert_gone(&[id], Duration::from_secs(2));
    });
}

// ---------------------------------------------------------------------------
// Review round 1 of #138.

/// P2-1: the agent exits by itself while a member of its group forks in a
/// loop. One group signal can miss a child that the member forks at that
/// moment; `wait` and the drop repeat the signal until the group is empty.
fn a_member_that_forks_while_the_agent_exits_leaves_nothing() {
    let mut tracked = Tracked::default();
    block_on(async {
        let dir = tempfile::tempdir().unwrap();
        let db = dir.path().join(DATABASE_FILE);
        let store = Store::open(&db).await.unwrap();
        let manager = ProcessManager::without_watchdog(store.process_log());
        // The member forks three `sleep 1` in the background, then pauses
        // 10 ms, 300 times: it forks during the whole round. Each round
        // kills it within some 10 ms of the exit of the agent, so only some
        // of its processes live at a time.
        let script = "(echo go; i=0; while [ $i -lt 300 ]; do /bin/sleep 1 & /bin/sleep 1 & /bin/sleep 1 & /bin/sleep 0.01; i=$((i+1)); done; wait) & \\
                      read line; exit 0";
        for round in 0..120 {
            // 60 rounds for `wait`, 60 for a drop.
            let by_drop = round % 2 == 1;
            let mut child = manager
                .spawn(spec(
                    "member-m",
                    tool("sh"),
                    vec!["-c".into(), script.into()],
                ))
                .await
                .unwrap();
            let leader = identity_of(child.control.pid());
            tracked.add([leader]);
            let mut stdout = BufReader::new(&mut child.stdout);
            let mut line = String::new();
            stdout.read_line(&mut line).await.unwrap();
            assert_eq!(line.trim(), "go");
            child.stdin.write_all(b"\n").await.unwrap();
            let what = format!("round {round}, drop {by_drop}");
            if by_drop {
                let deadline = Instant::now() + Duration::from_secs(5);
                while platform::check(&leader) == IdentityCheck::Same {
                    assert!(Instant::now() < deadline, "the agent did not exit");
                    tokio::time::sleep(Duration::from_millis(1)).await;
                }
                drop(child);
                assert_drop_cleaned(&manager, &leader, &mut tracked, &what);
            } else {
                child.control.wait().await;
                assert_group_stays_empty(&leader, &mut tracked, &what);
            }
        }
    });
}

/// P3-6 of #105: the core of a row is a zombie. `facts` cannot read it, so
/// the core counts as alive and the sweep leaves the row. After the reap no
/// process has the pid, and the sweep acts.
fn a_sweep_leaves_the_rows_of_a_zombie_core() {
    if no_signals("zombie process: a process that exited counts as gone") {
        return;
    }
    let mut tracked = Tracked::default();
    block_on(async {
        let dir = tempfile::tempdir().unwrap();
        let db = dir.path().join(DATABASE_FILE);
        let store = Store::open(&db).await.unwrap();
        let log = store.process_log();
        // The core: a shell that exits when it reads a line. The test does
        // not reap it at first.
        let mut core = tokio::process::Command::new(tool("sh"))
            .args(["-c", "read line"])
            .stdin(Stdio::piped())
            .kill_on_drop(true)
            .spawn()
            .unwrap();
        let core_id = identity_of(core.id().unwrap());
        tracked.add([core_id]);
        // The agent of the row: a `sleep` of the test.
        let (_agent, agent_id) = start_group_sleep();
        tracked.add([agent_id]);
        let row = log
            .record_spawning("member-z", &sweep::marker_for(&core_id, "00ff"))
            .await
            .unwrap();
        log.record_started(
            &row,
            agent_id.pid,
            agent_id.pid,
            agent_id.started_at_us,
            "/bin/sleep",
        )
        .await
        .unwrap();
        core.stdin.take().unwrap().write_all(b"\n").await.unwrap();
        let deadline = Instant::now() + Duration::from_secs(5);
        while platform::facts(core_id.pid).is_some() {
            assert!(Instant::now() < deadline, "the core did not exit");
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
        assert_eq!(platform::check(&core_id), IdentityCheck::Gone);

        let manager = ProcessManager::without_watchdog(store.process_log());
        let report = manager.sweep().await;
        assert_eq!(report.alive_core, 1, "{report:?}");
        assert_eq!(report.killed, 0, "{report:?}");
        std::thread::sleep(Duration::from_millis(100));
        assert_alive(&[agent_id]);

        core.wait().await.unwrap();
        let report = manager.sweep().await;
        assert_eq!(report.alive_core, 0, "{report:?}");
        assert_eq!(report.killed, 1, "{report:?}");
        assert_gone(&[agent_id], Duration::from_secs(2));
    });
}

/// P3-4 of #105: a busy database does not hold `wait`. The row ends when the
/// lock goes.
fn wait_returns_when_the_database_is_locked_and_the_row_ends_later() {
    block_on(async {
        let dir = tempfile::tempdir().unwrap();
        let db = dir.path().join(DATABASE_FILE);
        let store = Store::open(&db).await.unwrap();
        let manager = ProcessManager::without_watchdog(store.process_log());
        let mut child = manager
            .spawn(spec(
                "member-l",
                tool("sh"),
                vec!["-c".into(), "read line; exit 0".into()],
            ))
            .await
            .unwrap();
        let pid = child.control.pid();
        let options = SqliteConnectOptions::new().filename(&db);
        let mut lock = SqliteConnection::connect_with(&options).await.unwrap();
        sqlx::query("BEGIN EXCLUSIVE")
            .execute(&mut lock)
            .await
            .unwrap();
        child.stdin.write_all(b"\n").await.unwrap();
        let started = Instant::now();
        let info = child.control.wait().await;
        let elapsed = started.elapsed();
        assert_eq!(info.code, Some(0));
        assert!(elapsed < Duration::from_secs(1), "wait took {elapsed:?}");
        sqlx::query("COMMIT").execute(&mut lock).await.unwrap();
        drop(lock);
        assert_eq!(end_of(&db, pid).await.as_deref(), Some("exited"));
    });
}
