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
//!   child in a new session (a descendant that starts during a turn).
//! - `--role parent`: a small core on a tokio runtime. It starts the process
//!   manager (with the watchdog, which is the real app binary) and two
//!   stand-in agents, prints `READY` with each identity, and then reads
//!   commands on its stdin: `stop`, `panic`, `panic-task`. At end of file it
//!   stops its children and returns.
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
        "the_heartbeat_is_written_and_the_sweep_uses_the_last_one",
        the_heartbeat_is_written_and_the_sweep_uses_the_last_one,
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

fn block_on<F: Future>(future: F) -> F::Output {
    tokio::runtime::Builder::new_multi_thread()
        .worker_threads(2)
        .enable_all()
        .build()
        .unwrap()
        .block_on(future)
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
    platform::new_process_group(&mut command);
    let mut child = command.spawn().unwrap();
    let (report, lines) = first_report(child.stdout.take().unwrap()).await;
    (child, report, lines)
}

/// A `sleep` that leads a new process group, started by the test.
fn start_group_sleep() -> (tokio::process::Child, ProcessIdentity) {
    let mut command = tokio::process::Command::new("/bin/sleep");
    command
        .arg(SLEEP_SECONDS)
        .stdin(Stdio::null())
        .kill_on_drop(true);
    platform::new_process_group(&mut command);
    let child = command.spawn().unwrap();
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
    let mut command = tokio::process::Command::new("/bin/sleep");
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

async fn next_term(term: &mut Option<tokio::signal::unix::Signal>) {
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
        let mut term = (on_term != "die").then(|| {
            tokio::signal::unix::signal(tokio::signal::unix::SignalKind::terminate()).unwrap()
        });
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
        loop {
            tokio::select! {
                line = lines.recv(), if stdin_open => match line {
                    Some(line) if line == "spawn" => {
                        let (child, id) = start_sleep(Isolation::OwnSession);
                        children.push(child);
                        println!("{}", json!({ "late": id }));
                    }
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
    let keep = if options.leak_controls {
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
        assert_eq!(
            stopped,
            StopReport {
                graceful_exit: false,
                killed: 4
            }
        );
        assert_gone(&report.all(), Duration::from_secs(2));
    });
}

fn stop_tree_reports_a_graceful_exit_of_a_standin_that_handles_term() {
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
        assert_eq!(first.len(), 3, "{first:?}");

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
        assert_eq!(second.len(), 4, "{second:?}");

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
        // The stand-in ends on SIGTERM, the graceful signal.
        assert_eq!(info.signal, Some(libc::SIGTERM));
        assert_gone(&report.all(), Duration::from_secs(2));
        let row = row_of(&db, report.pid.pid).await;
        assert_eq!(row.end_reason.as_deref(), Some("stopped"));

        let exits = spec(
            "member-b",
            PathBuf::from("/bin/sh"),
            vec!["-c".into(), "exit 3".into()],
        );
        let child = manager.spawn(exits).await.unwrap();
        let mut control = child.control;
        let pid = control.pid();
        let info = control.wait().await;
        assert_eq!(info.code, Some(3));
        let row = row_of(&db, pid).await;
        assert_eq!(row.end_reason.as_deref(), Some("exited"));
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
            let sent = std::process::Command::new("/bin/kill")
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
    let dir = tempfile::tempdir().unwrap();
    let db = dir.path().join(DATABASE_FILE);
    let (mut parent, ready) = Parent::start(&db, &["--no-watchdog"]);
    let agents = ready.agent_processes();
    parent.send("stop");
    parent.expect_line("DONE", Duration::from_secs(10));
    // `stop_all` returned: the agents are gone, and the parent did not exit
    // yet or has no other cleanup.
    assert_gone(&agents, Duration::from_secs(2));
    assert!(parent.wait_exit(Duration::from_secs(10)).success());
    let rows = block_on(rows(&db));
    assert_eq!(rows.len(), 2);
    for row in rows {
        assert_eq!(row.end_reason.as_deref(), Some("stopped"), "{row:?}");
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
    let status = exit_path(
        &Exit::Signal(Signal::Term),
        HOOKS_ONLY,
        Duration::from_secs(2),
    );
    // The handler ran: the exit code is 128 + 15, not the signal itself.
    assert_eq!(status.code(), Some(143), "{status:?}");
}

fn exit_path_sigint_and_sighup() {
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
    assert_eq!(platform::exit_signal(&status), Some(libc::SIGKILL));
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
    // Let the link send the open entries to the new watchdog.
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
    // Nothing else stops them.
    std::thread::sleep(Duration::from_millis(500));
    assert_alive(&agents);

    block_on(async {
        let store = Store::open(&db).await.unwrap();
        let manager = ProcessManager::without_watchdog(store.process_log());
        let report = manager.sweep().await;
        assert_eq!(
            report,
            SweepReport {
                killed: 8,
                gone: 0,
                reused_pid: 0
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
        let row = log.record_spawning("member-x", "marker-x").await.unwrap();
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
                reused_pid: 1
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
    std::thread::sleep(Duration::from_millis(200));
    assert_alive(&children);

    block_on(async {
        let store = Store::open(&db).await.unwrap();
        let manager = ProcessManager::without_watchdog(store.process_log());
        let report = manager.sweep().await;
        assert_eq!(
            report,
            SweepReport {
                killed: 6,
                gone: 2,
                reused_pid: 0
            }
        );
    });
    assert_gone(&children, Duration::from_secs(2));
}

fn the_heartbeat_is_written_and_the_sweep_uses_the_last_one() {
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

        // An agent that is gone and left a member in its group: a shell that
        // leads a group, starts a `sleep` in it, and exits.
        let mut command = tokio::process::Command::new("/bin/sh");
        command
            .args(["-c", "/bin/sleep 300 & echo $!; read line"])
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .kill_on_drop(true);
        platform::new_process_group(&mut command);
        let mut shell = command.spawn().unwrap();
        let shell_id = identity_of(shell.id().unwrap());
        tracked.add([shell_id]);
        let mut lines = BufReader::new(shell.stdout.take().unwrap()).lines();
        let pid: u32 = lines.next_line().await.unwrap().unwrap().parse().unwrap();
        let member = platform::facts(pid).unwrap();
        tracked.add([member.identity()]);
        assert_eq!(member.pgid, shell_id.pid);
        shell.stdin.take().unwrap().write_all(b"\n").await.unwrap();
        shell.wait().await.unwrap();
        assert_eq!(platform::check(&shell_id), IdentityCheck::Gone);
        let member_start_ms = platform::started_at_unix_us(member.started_at_us).unwrap() / 1_000;

        let other = dir.path().join("other.db");
        let store = Store::open(&other).await.unwrap();
        let log = store.process_log();
        let add_row = || async {
            let row = log.record_spawning("member-x", "marker-x").await.unwrap();
            log.record_started(
                &row,
                shell_id.pid,
                shell_id.pid,
                shell_id.started_at_us,
                "/bin/sh",
            )
            .await
            .unwrap();
        };

        // The last heartbeat is before the start of the member: the member
        // can be a process that got the group ID later. No signal.
        log.heartbeat(member_start_ms - 60_000).await.unwrap();
        add_row().await;
        let manager = ProcessManager::without_watchdog(store.process_log());
        assert_eq!(
            manager.sweep().await,
            SweepReport {
                killed: 0,
                gone: 1,
                reused_pid: 0
            }
        );
        drop(manager);
        assert_alive(&[member.identity()]);

        // The last heartbeat is after the start of the member: the core was
        // alive then, so the member is of the group of the agent.
        tokio::time::sleep(Duration::from_millis(200)).await;
        log.heartbeat(member_start_ms + 5_000).await.unwrap();
        add_row().await;
        let manager = ProcessManager::without_watchdog(store.process_log());
        assert_eq!(
            manager.sweep().await,
            SweepReport {
                killed: 1,
                gone: 1,
                reused_pid: 0
            }
        );
        assert_gone(&[member.identity()], Duration::from_secs(2));
    });
}

// ---------------------------------------------------------------------------
// The source check.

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
        assert!(
            !source.contains("NotImplemented"),
            "{file} names NotImplemented"
        );
    }
}
