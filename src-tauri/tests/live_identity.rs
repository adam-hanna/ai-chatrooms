//! Spike S1 of the bus identity (issue #560; design
//! `docs/design-agent-identity.md`, section 11.2): which process opens each
//! bus connection of each real CLI, before any product code of R1.
//!
//! The bus of the spike records the owner of the client end of each
//! connection and refuses nothing (record mode, `identity_spike::bus`). The
//! owner check uses `lsof` with no admin right (macOS). Only the relation of
//! the owner to the started CLI process goes to the results: "leader",
//! "child", "grandchild", "deeper" or "other".
//!
//! Two groups. Each one runs with one command, only with
//! `AICHATROOMS_LIVE_TESTS=1`, only on macOS. Without the variable each test
//! prints "skipped" and starts no process.
//!
//! - `s1_no_turn` (0 real turns, no login): the real `claude` and
//!   `codex app-server` with throwaway folders (`HOME`, `CLAUDE_CONFIG_DIR`,
//!   `CODEX_HOME`, `TMPDIR`, the XDG folders) and a short pass list of the
//!   other variables. The test never reads the Keychain or a file of the CLI
//!   folders of the user. It records if each CLI found a login (yes or no),
//!   and it stamps the size and time of the CLI folders of the user before
//!   and after: a change is information only, because another CLI session of
//!   the user can run at the same time.
//!
//!   ```sh
//!   AICHATROOMS_LIVE_TESTS=1 pnpm --dir <worktree> test:rust --test live_identity s1_no_turn -- --nocapture --test-threads=1
//!   ```
//!
//!   Case 6 runs only with `AICHATROOMS_LIVE_NPM_CLAUDE` and
//!   `AICHATROOMS_LIVE_NPM_CODEX` (the absolute path of the npm launcher of
//!   each CLI).
//!
//! - `s1t_turns` (3 real turns and 1 compaction step, a hard cap in the code;
//!   the real login): a Claude Code subagent that calls `members`, a
//!   compaction and a call after it, and a Codex call in a turn. The drivers
//!   of the product start each CLI: `--strict-mcp-config`, the MCP
//!   configuration in a file with mode 0600, never `--bare`. The model is
//!   `moderatorDefault` of `providers.json`, the effort `low`, the preset
//!   Ask, in an empty folder outside any repository. The test denies each
//!   permission request, but for the subagent tool in t1. Each `TurnStarted`
//!   counts: a turn with no planned prompt, or a subagent call in the
//!   background, stops the test and each process at once. As each live test
//!   with the login, it writes the state and session files of both CLIs to
//!   the CLI folders of the user.
//!
//!   ```sh
//!   AICHATROOMS_LIVE_TESTS=1 pnpm --dir <worktree> test:rust --test live_identity s1t_turns -- --nocapture --test-threads=1
//!   ```
//!
//! Each group writes scrubbed results to
//! `src-tauri/target/tmp/live/live_identity-<unix seconds>/` (or
//! `AICHATROOMS_LIVE_OUT`): `results.md` and `connections.md`. Each case
//! prints `CASE <id> PASS|FAIL|INFO|NOT DECIDED|SKIPPED`, and each group
//! prints its verdict for each CLI. At the end each group checks that no
//! process that it started is left and that the settings files of the CLIs
//! have the same size and time. No output holds a token, a bus URL or a pid.
//!
//! The other tests of this file run in CI with no CLI: pure tests of the
//! parts, and (macOS) tests with fake processes, which are this test binary
//! itself (`helper_process`): a process that connects to a loopback listener
//! itself, as a child, as a grandchild, and after its parent ended.

mod identity_spike;
mod live_common;

use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::{Duration, Instant};

use ai_chatrooms::bus_mcp::SERVER_NAME;
use ai_chatrooms::drivers::{
    AgentDriver, BusUrl, Decision, DriverEvent, DriverFactory, LaunchConfig, PermissionRequest,
};
use ai_chatrooms::model::{Effort, LaunchEnv, PermissionPreset, RepoTrust};
use ai_chatrooms::process::ProcessManager;
use ai_chatrooms::process::platform::{self, ProcessIdentity};
use ai_chatrooms::store::{DATABASE_FILE, Store};
use identity_spike::bus::{ConnRecord, RecordingBus, max_open};
use identity_spike::cli::{FolderStamps, Proc, Seen, StopGuard, Throwaway, proxy_env};
use identity_spike::scan::{ProxyListener, files_with_token};
use identity_spike::{Budget, Outcome, owner_label, verdict};
use live_common::record::{
    Scrubber, leaks_in_output, one_at_a_time, out_dir, result, result_heading,
};
use live_common::{SettingsFiles, live};
use serde_json::json;
use tokio::sync::mpsc;

/// The variable that makes this test binary a fake process of the tests.
const HELPER_VAR: &str = "AICHATROOMS_IDENTITY_HELPER";

/// The variables of case 6: the npm launcher of each CLI.
const NPM_CLAUDE_VAR: &str = "AICHATROOMS_LIVE_NPM_CLAUDE";
const NPM_CODEX_VAR: &str = "AICHATROOMS_LIVE_NPM_CODEX";

/// The token labels of the group S1.
const S1_LABELS: &[&str] = &[
    "claude",
    "codex-a",
    "codex-b",
    "claude-proxy",
    "claude-r3",
    "codex-proxy",
    "codex-r3",
    "claude-npm",
    "codex-npm-a",
    "codex-npm-b",
];

// ---------------------------------------------------------------------------
// The report
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Status {
    Pass,
    Fail,
    Info,
    NotDecided,
    Skipped,
}

impl Status {
    fn of(outcome: Outcome) -> Self {
        match outcome {
            Outcome::Pass => Self::Pass,
            Outcome::Fail => Self::Fail,
            Outcome::NotDecided => Self::NotDecided,
        }
    }

    fn label(self) -> &'static str {
        match self {
            Self::Pass => "PASS",
            Self::Fail => "FAIL",
            Self::Info => "INFO",
            Self::NotDecided => "NOT DECIDED",
            Self::Skipped => "SKIPPED",
        }
    }
}

#[derive(Default)]
struct Report {
    failed: Vec<String>,
    tokens: Vec<String>,
}

impl Report {
    /// Prints `CASE <id> <status>: <text>` and appends it to `results.md`.
    /// The text is scrubbed twice: each token of the bus, then the scrub of
    /// the live tests.
    fn case(&mut self, id: &str, status: Status, text: &str) {
        let mut text = text.to_owned();
        for token in &self.tokens {
            text = text.replace(token.as_str(), "<token>");
        }
        result(&format!("CASE {id} {}", status.label()), &text);
        if status == Status::Fail {
            self.failed.push(id.to_owned());
        }
    }

    fn finish(&self, group: &str) {
        assert!(
            self.failed.is_empty(),
            "{group}: failed cases {:?} (see results.md)",
            self.failed
        );
    }
}

/// One line for each connection, for `connections.md`.
fn connection_lines(bus: &RecordingBus, prefix: &str) -> Vec<String> {
    let requests = bus.requests(prefix);
    bus.connections(prefix)
        .iter()
        .map(|conn| {
            let leader = bus.leader_of(&conn.case);
            let own: Vec<String> = requests
                .iter()
                .filter(|request| request.conn == conn.id)
                .map(|request| {
                    let mut text = format!(
                        "{} {}",
                        request.label.as_deref().unwrap_or("unknown token"),
                        request.http_method
                    );
                    if !request.rpc.is_empty() {
                        text.push_str(&format!(" {}", request.rpc.join("+")));
                    }
                    if !request.tools.is_empty() {
                        text.push_str(&format!(" ({})", request.tools.join(",")));
                    }
                    text
                })
                .collect();
            let open_ms = conn.closed.map_or_else(
                || "open".to_owned(),
                |closed| format!("{}", closed.duration_since(conn.opened).as_millis()),
            );
            format!(
                "| {} | {} | {} | {} | {} | {} |",
                conn.case,
                conn.id,
                owner_label(conn, leader.as_ref()),
                conn.owner.took_ms,
                open_ms,
                own.join("; ")
            )
        })
        .collect()
}

/// Writes `connections.md` (scrubbed) to the output folder.
fn write_connections(bus: &RecordingBus, prefix: &str) {
    let mut text = String::from(
        "| case | connection | owner | lookup ms | open ms | requests (token label, method, JSON-RPC, tools) |\n| --- | --- | --- | --- | --- | --- |\n",
    );
    for line in connection_lines(bus, prefix) {
        text.push_str(&line);
        text.push('\n');
    }
    let mut clean = Scrubber::get().scrub(&text);
    for token in bus.tokens() {
        clean = clean.replace(token.as_str(), "<token>");
    }
    std::fs::write(out_dir().join("connections.md"), clean).unwrap();
}

// ---------------------------------------------------------------------------
// The group S1: no turn, no login
// ---------------------------------------------------------------------------

fn claude_factory() -> Arc<dyn DriverFactory> {
    ai_chatrooms::drivers::claude::factory::new_factory(
        ai_chatrooms::catalog::builtin_entry(ai_chatrooms::drivers::claude::factory::PROVIDER_ID)
            .unwrap(),
    )
}

fn codex_factory() -> Arc<dyn DriverFactory> {
    ai_chatrooms::drivers::codex::factory::new_factory(
        ai_chatrooms::catalog::builtin_entry(ai_chatrooms::drivers::codex::factory::PROVIDER_ID)
            .unwrap(),
    )
}

/// The launch settings of a CLI of the group S1: no model, the default
/// preset of a new agent, a repository that is not trusted.
fn config(cwd: &Path, bus_url: BusUrl) -> LaunchConfig {
    LaunchConfig {
        launch_env: LaunchEnv::Native,
        cwd: cwd.to_path_buf(),
        model: None,
        effort: None,
        instructions: "Spike S1 of issue #560. No turn runs.".to_owned(),
        bus_url,
        permission_preset: PermissionPreset::EditWorktree,
        repo_trust: RepoTrust::NotTrusted,
    }
}

/// The route variables (the API-key variables) of both providers, as the
/// product gives them to `build_agent_env`.
fn route_variables() -> Vec<&'static str> {
    [claude_factory(), codex_factory()]
        .iter()
        .flat_map(|factory| factory.descriptor().route_variables.iter().copied())
        .collect()
}

/// The version text of a CLI, with the throwaway environment. No login and
/// no turn.
fn version(program: &Path) -> String {
    let throwaway = Throwaway::new();
    let env = throwaway.env(&route_variables(), &[]);
    let mut command = live_common::cli_command(program);
    command.arg("--version").env_clear();
    for (name, value) in env.iter() {
        command.env(name, value);
    }
    command
        .stdin(std::process::Stdio::null())
        .output()
        .map(|output| String::from_utf8_lossy(&output.stdout).trim().to_owned())
        .unwrap_or_else(|error| format!("unknown ({error})"))
}

struct Ctx<'a> {
    manager: &'a Arc<ProcessManager>,
    bus: &'a Arc<RecordingBus>,
    seen: &'a Seen,
    routes: Vec<&'static str>,
}

/// The result of one run of Claude Code with no turn.
struct ClaudeRun {
    init: Result<(), String>,
    /// Claude Code found a login (`None`: no `initialize` reply).
    login: Option<bool>,
    state: Result<String, String>,
    reconnect: Option<ReconnectRun>,
    files_with_token: Vec<String>,
}

/// Case 3: the reconnect with no launch file.
struct ReconnectRun {
    removed: bool,
    reply: Result<(), String>,
    state: Result<String, String>,
    requests: usize,
    connections: usize,
}

async fn claude_run(
    ctx: &Ctx<'_>,
    case: &str,
    reconnect_case: Option<&str>,
    program: &Path,
    label: &str,
    extra: &[(&str, String)],
) -> ClaudeRun {
    let throwaway = Throwaway::new();
    let cfg = config(&throwaway.work, ctx.bus.url(label));
    ctx.bus.begin_case(case);
    let (mut proc, mcp_file) = Proc::start_claude(
        ctx.manager,
        &format!("s1-{case}"),
        program,
        &cfg,
        throwaway.env(&ctx.routes, extra),
        &throwaway.launch,
    )
    .await;
    ctx.bus.set_leader(proc.leader);
    ctx.seen.note(ctx.manager);
    let reply = proc.control(json!({ "subtype": "initialize" })).await;
    let login = reply.as_ref().ok().map(Proc::claude_login);
    let init = reply.map(|_| ());
    let state = proc.claude_wait_bus().await;
    ctx.seen.note(ctx.manager);
    let reconnect = match reconnect_case {
        Some(name) => {
            ctx.bus.begin_case(name);
            ctx.bus.set_leader(proc.leader);
            let removed = std::fs::remove_file(&mcp_file).is_ok();
            let reply = proc
                .control(json!({ "subtype": "mcp_reconnect", "serverName": SERVER_NAME }))
                .await
                .map(|_| ());
            let state = proc.claude_wait_bus().await;
            tokio::time::sleep(Duration::from_millis(500)).await;
            ctx.seen.note(ctx.manager);
            Some(ReconnectRun {
                removed,
                reply,
                state,
                requests: ctx.bus.requests(name).len(),
                connections: ctx.bus.connections(name).len(),
            })
        }
        None => None,
    };
    proc.stop().await;
    let files_with_token = files_with_token(&throwaway.root, &ctx.bus.tokens());
    ClaudeRun {
        init,
        login,
        state,
        reconnect,
        files_with_token,
    }
}

/// The result of one run of Codex with no turn.
struct CodexRun {
    /// Codex found a login (`Err`: `account/read` failed).
    login: Result<bool, String>,
    threads: Vec<Result<String, String>>,
    calls: Vec<Result<bool, String>>,
    files_with_token: Vec<String>,
}

async fn codex_run(
    ctx: &Ctx<'_>,
    case: &str,
    program: &Path,
    labels: &[&str],
    extra: &[(&str, String)],
) -> CodexRun {
    let throwaway = Throwaway::new();
    ctx.bus.begin_case(case);
    let mut proc = Proc::start_codex(
        ctx.manager,
        &format!("s1-{case}"),
        program,
        throwaway.env(&ctx.routes, extra),
        &throwaway.work,
    )
    .await;
    ctx.bus.set_leader(proc.leader);
    ctx.seen.note(ctx.manager);
    let login = proc.codex_login().await;
    let mut threads = Vec::new();
    for label in labels {
        let cfg = config(&throwaway.work, ctx.bus.url(label));
        threads.push(proc.codex_thread(&cfg).await);
        ctx.seen.note(ctx.manager);
    }
    let mut calls = Vec::new();
    for thread in &threads {
        calls.push(match thread {
            Ok(id) => proc.codex_members(id).await,
            Err(_) => Err("no thread".to_owned()),
        });
        ctx.seen.note(ctx.manager);
    }
    tokio::time::sleep(Duration::from_millis(500)).await;
    proc.stop().await;
    let files_with_token = files_with_token(&throwaway.root, &ctx.bus.tokens());
    CodexRun {
        login,
        threads,
        calls,
        files_with_token,
    }
}

fn show<T: std::fmt::Debug>(value: &Result<T, String>) -> String {
    match value {
        Ok(value) => format!("{value:?}"),
        Err(error) => format!("error: {error}"),
    }
}

/// `ok` or the error, with no value: a thread ID is not a result.
fn ok_or_error<T>(value: &Result<T, String>) -> String {
    match value {
        Ok(_) => "ok".to_owned(),
        Err(error) => format!("error: {error}"),
    }
}

fn labels_of(bus: &RecordingBus, prefix: &str) -> Vec<String> {
    let mut labels: Vec<String> = bus
        .requests(prefix)
        .iter()
        .filter_map(|request| request.label.clone())
        .collect();
    labels.sort();
    labels.dedup();
    labels
}

fn tools_of(bus: &RecordingBus, prefix: &str) -> Vec<String> {
    bus.requests(prefix)
        .iter()
        .flat_map(|request| request.tools.clone())
        .collect()
}

fn verdict_of(bus: &RecordingBus, conns: &[ConnRecord]) -> identity_spike::Verdict {
    verdict(conns, |case| bus.leader_of(case))
}

fn npm_program(var: &str) -> Option<PathBuf> {
    std::env::var_os(var)
        .filter(|value| !value.is_empty())
        .map(PathBuf::from)
}

/// The status of a case of the owner: the outcome of the pass criterion,
/// and "not decided" when the run did not get its steps done (`done`
/// false), unless the pass criterion already fails.
fn status_of(outcome: Outcome, done: bool) -> (Status, Outcome) {
    let outcome = if done {
        outcome
    } else {
        outcome.and(Outcome::NotDecided)
    };
    (Status::of(outcome), outcome)
}

fn yes_no(value: Option<bool>) -> &'static str {
    match value {
        Some(true) => "yes",
        Some(false) => "no",
        None => "unknown",
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn s1_no_turn() {
    if !live("s1_no_turn") {
        return;
    }
    if !cfg!(target_os = "macos") {
        println!("skipped: s1_no_turn runs on macOS only (Windows: issue #567)");
        return;
    }
    let _one = one_at_a_time("s1_no_turn");
    result_heading("s1_no_turn");
    let settings = SettingsFiles::snapshot();
    let folders = FolderStamps::snapshot();
    let data = tempfile::tempdir().unwrap();
    let store = Store::open(&data.path().join(DATABASE_FILE)).await.unwrap();
    let manager = ProcessManager::without_watchdog(store.process_log());
    let _guard = StopGuard(Arc::clone(&manager));
    let seen = Seen::default();
    let bus = RecordingBus::start(S1_LABELS).await;
    let mut report = Report {
        tokens: bus.tokens(),
        ..Report::default()
    };
    let claude = live_common::real_cli(&claude_factory());
    let codex = live_common::real_cli(&codex_factory());
    report.case(
        "versions",
        Status::Info,
        &format!(
            "claude {}; codex {}; system macOS",
            version(&claude),
            version(&codex)
        ),
    );
    let ctx = Ctx {
        manager: &manager,
        bus: &bus,
        seen: &seen,
        routes: route_variables(),
    };

    // Cases 1 and 3: Claude Code, the start and the reconnect.
    let c1 = claude_run(&ctx, "c1", Some("c3"), &claude, "claude", &[]).await;
    let mut claude_conns = bus.connections("c1");
    claude_conns.extend(bus.connections("c3"));
    let claude_verdict = verdict_of(&bus, &claude_conns);
    let (c1_status, c1_outcome) = status_of(
        claude_verdict.outcome,
        c1.init.is_ok() && matches!(&c1.state, Ok(state) if state == "connected"),
    );
    report.case(
        "c1 claude start",
        c1_status,
        &format!(
            "initialize {}; bus state {}; start and reconnect: {}",
            show(&c1.init),
            show(&c1.state),
            claude_verdict.text
        ),
    );
    match &c1.reconnect {
        Some(run) => {
            let decided = run.reply.is_ok();
            report.case(
                "c3 claude reconnect with no launch file",
                if decided {
                    Status::Info
                } else {
                    Status::NotDecided
                },
                &format!(
                    "file removed {}; mcp_reconnect {}; bus state after {}; requests after the \
                     removal {}; new connections {}; {}",
                    run.removed,
                    show(&run.reply),
                    show(&run.state),
                    run.requests,
                    run.connections,
                    if decided
                        && run.requests > 0
                        && matches!(&run.state, Ok(s) if s == "connected")
                    {
                        "the CLI connected again with no launch file"
                    } else if decided {
                        "the CLI did not connect again with no launch file"
                    } else {
                        "the CLI refused the reconnect request: no answer"
                    }
                ),
            );
        }
        None => report.case(
            "c3 claude reconnect with no launch file",
            Status::NotDecided,
            "not run",
        ),
    }

    // Case 2: Codex, two threads on one app-server, one tool call each.
    let c2 = codex_run(&ctx, "c2", &codex, &["codex-a", "codex-b"], &[]).await;
    let codex_conns = bus.connections("c2");
    let codex_verdict = verdict_of(&bus, &codex_conns);
    let c2_labels = labels_of(&bus, "c2");
    let (c2_status, c2_outcome) = status_of(
        codex_verdict.outcome,
        c2.threads.iter().all(Result::is_ok)
            && c2.calls.iter().all(|call| matches!(call, Ok(true)))
            && c2_labels.len() == 2,
    );
    report.case(
        "c2 codex two threads and mcpServer/tool/call",
        c2_status,
        &format!(
            "threads {:?}; tool calls {:?}; token labels seen {c2_labels:?}; tools {:?}; {}",
            c2.threads.iter().map(ok_or_error).collect::<Vec<_>>(),
            c2.calls.iter().map(show).collect::<Vec<_>>(),
            tools_of(&bus, "c2"),
            codex_verdict.text
        ),
    );

    // The login of each CLI with the throwaway folders (P2-3 of the review
    // of PR #576). Only yes or no; no value of an account.
    let codex_login = c2.login.as_ref().ok().copied();
    report.case(
        "login found with the throwaway folders",
        Status::Info,
        &format!(
            "claude {}; codex {}{}{}",
            yes_no(c1.login),
            yes_no(codex_login),
            match &c2.login {
                Err(error) => format!(" (account/read: {error})"),
                Ok(_) => String::new(),
            },
            if c1.login == Some(true) || codex_login == Some(true) {
                "; a CLI found a login: S1 still sent no turn, but the line \"no login\" is \
                 not true for this run"
            } else {
                ""
            }
        ),
    );

    // Case 4: the token in the throwaway folders.
    let found = |list: &[String]| {
        if list.is_empty() {
            "not found".to_owned()
        } else {
            format!("found in {list:?}")
        }
    };
    report.case(
        "c4 token in the folders of the CLI",
        Status::Info,
        &format!(
            "claude: {}; codex: {}",
            found(&c1.files_with_token),
            found(&c2.files_with_token)
        ),
    );

    // Case 5: the proxy variables, without and with the value of R3.
    for (cli, r3) in [
        ("claude", false),
        ("claude", true),
        ("codex", false),
        ("codex", true),
    ] {
        let proxy = ProxyListener::start(bus.port()).await;
        let extra = proxy_env(proxy.port, r3);
        let case = format!("c5-{cli}-{}", if r3 { "r3" } else { "proxy" });
        let label = format!("{cli}-{}", if r3 { "r3" } else { "proxy" });
        let (ok, text) = if cli == "claude" {
            let run = claude_run(&ctx, &case, None, &claude, &label, &extra).await;
            (
                matches!(&run.state, Ok(state) if state == "connected"),
                format!("bus state {}", show(&run.state)),
            )
        } else {
            let run = codex_run(&ctx, &case, &codex, &[label.as_str()], &extra).await;
            (
                run.threads.iter().all(Result::is_ok)
                    && run.calls.iter().all(|call| matches!(call, Ok(true))),
                format!(
                    "thread {}; tool call {}",
                    run.threads.first().map(ok_or_error).unwrap_or_default(),
                    run.calls.first().map(show).unwrap_or_default()
                ),
            )
        };
        let seen_by_proxy = proxy.seen();
        let bus_conns = bus.connections(&case).len();
        let text = format!(
            "{text}; the proxy saw {} connections, {} to the bus; the bus saw {bus_conns} \
             connections",
            seen_by_proxy.connections, seen_by_proxy.to_bus
        );
        let status = if !r3 {
            Status::Info
        } else if seen_by_proxy.to_bus > 0 {
            Status::Fail
        } else if ok && bus_conns > 0 {
            Status::Pass
        } else {
            Status::NotDecided
        };
        report.case(
            &format!("{case} (NO_PROXY {})", if r3 { "of R3" } else { "absent" }),
            status,
            &text,
        );
    }

    // Case 6: an npm install, when the owner gives one.
    let mut claude_npm = Outcome::Pass;
    match npm_program(NPM_CLAUDE_VAR) {
        Some(program) => {
            let run = claude_run(&ctx, "c6-claude", None, &program, "claude-npm", &[]).await;
            let v = verdict_of(&bus, &bus.connections("c6-claude"));
            let (status, outcome) = status_of(
                v.outcome,
                matches!(&run.state, Ok(state) if state == "connected"),
            );
            claude_npm = outcome;
            report.case(
                "c6 claude npm install",
                status,
                &format!(
                    "version {}; bus state {}; {}",
                    version(&program),
                    show(&run.state),
                    v.text
                ),
            );
        }
        None => report.case(
            "c6 claude npm install",
            Status::Skipped,
            &format!("{NPM_CLAUDE_VAR} is not set"),
        ),
    }
    let mut codex_npm = Outcome::Pass;
    match npm_program(NPM_CODEX_VAR) {
        Some(program) => {
            let run = codex_run(
                &ctx,
                "c6-codex",
                &program,
                &["codex-npm-a", "codex-npm-b"],
                &[],
            )
            .await;
            let v = verdict_of(&bus, &bus.connections("c6-codex"));
            let (status, outcome) = status_of(
                v.outcome,
                run.threads.iter().all(Result::is_ok)
                    && run.calls.iter().all(|call| matches!(call, Ok(true))),
            );
            codex_npm = outcome;
            report.case(
                "c6 codex npm install",
                status,
                &format!(
                    "version {}; tool calls {:?}; {}",
                    version(&program),
                    run.calls.iter().map(show).collect::<Vec<_>>(),
                    v.text
                ),
            );
        }
        None => report.case(
            "c6 codex npm install",
            Status::Skipped,
            &format!("{NPM_CODEX_VAR} is not set"),
        ),
    }

    // Case 7: the largest number of connections open at the same time.
    let claude_max = max_open(&bus.connections("c1"));
    let codex_max = max_open(&bus.connections("c2"));
    report.case(
        "c7 parallel connections at the start",
        Status::Info,
        &format!(
            "claude {claude_max}, codex {codex_max} (input for MAX_PEER_PENDING, design value \
             4{}; the recording bus closes no idle connection, so this can be higher than on \
             the real bus)",
            if claude_max.max(codex_max) >= 4 {
                "; issue #563 must set a higher value"
            } else {
                ""
            }
        ),
    );

    report.case(
        "S1 verdict",
        Status::Info,
        &format!(
            "R1 as designed can ship for Claude Code: {}; for Codex: {} (the pass criterion of \
             design section 11.2; \"not decided\" is a fault of the run, not a wrong owner; the \
             turn cases are S1-T)",
            c1_outcome.and(claude_npm).ship(),
            c2_outcome.and(codex_npm).ship()
        ),
    );

    // The end: no process is left, the settings files did not change, and
    // the output folder holds no token.
    seen.note(&manager);
    manager.stop_all(Duration::from_secs(3)).await;
    live_common::wait_gone(&seen.all()).await;
    assert!(manager.live_children().is_empty());
    bus.stop();
    let changed = folders.changed(&FolderStamps::snapshot());
    report.case(
        "folders of the CLIs of the user",
        Status::Info,
        &if changed.is_empty() {
            "no change of size or time".to_owned()
        } else {
            format!(
                "changed: {changed:?}. Another CLI session of the user can cause this; the \
                 CLIs of S1 had throwaway folders"
            )
        },
    );
    settings.assert_same();
    write_connections(&bus, "c");
    let leaks = leaks_in_output();
    assert!(leaks.is_empty(), "the output folder has leaks: {leaks:?}");
    println!(
        "LIVE s1_no_turn: 0 turns; {} processes seen, none left",
        seen.all().len()
    );
    report.finish("s1_no_turn");
}

// ---------------------------------------------------------------------------
// The group S1-T: the turn cases, in record mode
// ---------------------------------------------------------------------------

/// The model and the effort of S1-T: `moderatorDefault` of `providers.json`
/// (the cheap model of the provider), the effort `low`.
fn cheap_model(provider: &str) -> (Option<String>, Option<Effort>) {
    let model = ai_chatrooms::catalog::builtin_entry(provider)
        .ok()
        .and_then(|entry| entry.moderator_default)
        .map(|suggestion| suggestion.model);
    assert!(
        model.is_some(),
        "the catalog has no moderatorDefault for {provider}"
    );
    (model, Some(Effort::Low))
}

const S1T_INSTRUCTIONS: &str =
    "You are a test agent. Do exactly what each user message says. Keep each reply short.";

const PROMPT_SUBAGENT: &str = "Start exactly one subagent with your Agent tool (also named \
     Task), of the type general-purpose, in the foreground: set run_in_background to false, and \
     wait for its answer. Its prompt: \"Call the tool mcp__room__members one time. Then reply \
     with the number of members that it lists. Use no other tool.\" Do not call any tool \
     yourself except the Agent tool. When the subagent has answered, reply with the word done.";

const PROMPT_MEMBERS_CLAUDE: &str =
    "Call the tool mcp__room__members one time. Use no other tool. Then reply with the word done.";

const PROMPT_MEMBERS_CODEX: &str = "Call the tool members of the MCP server room one time. Use no \
     other tool and run no command. Then reply with the word done.";

/// The names of the subagent tool of Claude Code.
const SUBAGENT_TOOLS: &[&str] = &["Agent", "Task"];

/// The name of the bus tool `members` in Claude Code.
const CLAUDE_MEMBERS: &str = "mcp__room__members";

/// The launch settings of an agent of S1-T, with the bus URL of the spike:
/// the preset Ask (review of PR #576, P1-1). The test denies each permission
/// request, but for the subagent tool in t1. The bus tools need no request
/// on any preset (PRD 6.2).
fn turn_config(cwd: &Path, provider: &str, bus_url: BusUrl) -> LaunchConfig {
    let (model, effort) = cheap_model(provider);
    LaunchConfig {
        launch_env: LaunchEnv::Native,
        cwd: cwd.to_path_buf(),
        model,
        effort,
        instructions: S1T_INSTRUCTIONS.to_owned(),
        bus_url,
        permission_preset: PermissionPreset::Ask,
        repo_trust: RepoTrust::NotTrusted,
    }
}

/// A new empty folder outside any repository: the working directory of an
/// agent of S1-T.
fn plain_dir() -> tempfile::TempDir {
    tempfile::Builder::new()
        .prefix("aichatrooms-s1t-")
        .tempdir()
        .unwrap()
}

/// Why `dir` is not a safe working folder for an agent of S1-T, or `None`
/// (review round 2 of PR #576, P3-B): it must not be below the home folder,
/// and neither it nor a folder above it may be a git repository.
fn work_dir_problem(dir: &Path, home: Option<&Path>) -> Option<String> {
    let dir = platform::canonicalize(dir).unwrap_or_else(|_| dir.to_path_buf());
    if let Some(home) = home {
        let home = platform::canonicalize(home).unwrap_or_else(|_| home.to_path_buf());
        if dir.starts_with(&home) {
            return Some(
                "the temporary folder of the test is below the home folder; set TMPDIR to a \
                 folder outside it"
                    .to_owned(),
            );
        }
    }
    if dir.ancestors().any(|folder| folder.join(".git").exists()) {
        return Some(
            "the temporary folder of the test is inside a git repository; set TMPDIR to a \
             folder outside it"
                .to_owned(),
        );
    }
    None
}

/// The leader of the live child whose owner matches.
fn leader_where(manager: &ProcessManager, owner: impl Fn(&str) -> bool) -> Option<ProcessIdentity> {
    manager
        .live_children()
        .into_iter()
        .find(|child| owner(&child.owner))
        .map(|child| child.leader)
}

/// The meter and the permission answers of S1-T (review of PR #576, P1-1
/// and P2-1). Each planned step goes through it.
#[derive(Default)]
struct Meter {
    budget: Budget,
    /// Each denied permission request: the step and the tool.
    denied: Vec<String>,
    /// Each allowed permission request: the step and the tool.
    allowed: Vec<String>,
}

impl Meter {
    /// Answers one permission request: allow when its tool is in `allow`,
    /// else deny and stop the turn (`DenyAndStop`: the case is "not decided"
    /// from then on, so the rest of the turn gives no result; review round 2
    /// of PR #576, P3-A), and record it.
    async fn answer(
        &mut self,
        driver: &mut Box<dyn AgentDriver>,
        step: &str,
        request: &PermissionRequest,
        allow: &[&str],
    ) -> Result<(), String> {
        let decision = if allow.contains(&request.tool.as_str()) {
            self.allowed.push(format!("{step}: {}", request.tool));
            Decision::Allow
        } else {
            self.denied.push(format!("{step}: {}", request.tool));
            Decision::DenyAndStop
        };
        driver
            .answer_permission(request.id.clone(), decision)
            .await
            .map_err(|error| format!("{step}: the answer to a permission request failed: {error}"))
    }

    /// Reads each event that waits, before or after a step. A `TurnStarted`
    /// here is a turn that the CLI started by itself: an error. A permission
    /// request gets a deny.
    async fn quiet(
        &mut self,
        driver: &mut Box<dyn AgentDriver>,
        events: &mut mpsc::Receiver<DriverEvent>,
        step: &str,
    ) -> Result<(), String> {
        while let Ok(event) = events.try_recv() {
            match &event {
                DriverEvent::TurnStarted { .. } => {
                    return Err(format!(
                        "{step}: a turn started with no planned prompt; the test stops"
                    ));
                }
                DriverEvent::PermissionRequest(request) => {
                    self.answer(driver, step, request, &[]).await?;
                }
                _ => {}
            }
        }
        Ok(())
    }

    /// One planned turn. It counts the turn before the prompt (and calls
    /// `counted`, for the turn meter of the rig), allows the permission
    /// requests of the tools in `allow` only, and stops at a second
    /// `TurnStarted` and at a subagent call in the background.
    async fn turn(
        &mut self,
        driver: &mut Box<dyn AgentDriver>,
        events: &mut mpsc::Receiver<DriverEvent>,
        step: &str,
        text: &str,
        allow: &[&str],
        counted: &(dyn Fn() + Sync),
    ) -> Result<Vec<DriverEvent>, String> {
        self.quiet(driver, events, step).await?;
        self.budget.turn(step)?;
        counted();
        driver
            .prompt(live_common::input(step, text))
            .await
            .map_err(|error| format!("{step}: the prompt failed: {error}"))?;
        let deadline = Instant::now() + live_common::TURN_LIMIT;
        let mut started = 0;
        let mut out = Vec::new();
        loop {
            let left = deadline.saturating_duration_since(Instant::now());
            let event = match tokio::time::timeout(left, events.recv()).await {
                Ok(Some(event)) => event,
                Ok(None) => return Err(format!("{step}: the event channel closed")),
                Err(_) => return Err(format!("{step}: no turn end in time")),
            };
            match &event {
                DriverEvent::TurnStarted { .. } => {
                    started += 1;
                    if started > 1 {
                        return Err(format!(
                            "{step}: a second turn started in the planned turn; the test stops"
                        ));
                    }
                }
                DriverEvent::PermissionRequest(request) => {
                    self.answer(driver, step, request, allow).await?;
                }
                DriverEvent::ToolCall { name, input, .. }
                    if SUBAGENT_TOOLS.contains(&name.as_str())
                        && input.get("run_in_background") == Some(&json!(true)) =>
                {
                    return Err(format!(
                        "{step}: the subagent call has run_in_background true; the test stops"
                    ));
                }
                _ => {}
            }
            let end = matches!(event, DriverEvent::TurnCompleted { .. });
            out.push(event);
            if end {
                break;
            }
        }
        println!("LIVE turn {step}: {:?}", live_common::briefs(&out));
        Ok(out)
    }

    /// The compaction step. A compaction can show as one turn of the CLI;
    /// a second `TurnStarted` stops the test. No event is dropped unread.
    async fn compaction(
        &mut self,
        driver: &mut Box<dyn AgentDriver>,
        events: &mut mpsc::Receiver<DriverEvent>,
        step: &str,
    ) -> Result<Result<(), String>, String> {
        self.quiet(driver, events, step).await?;
        self.budget.compaction(step)?;
        let result = driver
            .compact(None)
            .await
            .map_err(|error| error.to_string());
        tokio::time::sleep(Duration::from_millis(500)).await;
        let mut started = 0;
        while let Ok(event) = events.try_recv() {
            match &event {
                DriverEvent::TurnStarted { .. } => {
                    started += 1;
                    if started > 1 {
                        return Err(format!(
                            "{step}: a second turn started in the compaction; the test stops"
                        ));
                    }
                }
                DriverEvent::PermissionRequest(request) => {
                    self.answer(driver, step, request, &[]).await?;
                }
                _ => {}
            }
        }
        Ok(result)
    }

    fn denied_in(&self, step: &str) -> Vec<&String> {
        self.denied
            .iter()
            .filter(|entry| entry.starts_with(&format!("{step}:")))
            .collect()
    }
}

/// Stops each process of the rig, writes the cause, and fails the test
/// (review of PR #576, P2-1).
async fn stop_now(rig: &live_common::Rig, report: &mut Report, cause: &str) -> ! {
    rig.manager.stop_all(Duration::from_secs(3)).await;
    report.case("S1-T stopped", Status::Fail, cause);
    panic!("s1t_turns stopped: {cause}");
}

/// The `members` calls of Claude Code in the raw output of the CLI
/// (review of PR #576, P3-4): `(by a subagent, by the main agent)`. A call
/// of a subagent has the ID of a subagent call in `parent_tool_use_id`.
fn members_calls(lines: &[serde_json::Value], subagent_calls: &[String]) -> (usize, usize) {
    let mut by_subagent = 0;
    let mut by_main = 0;
    for line in lines {
        if line["type"] != "assistant" {
            continue;
        }
        let calls = line["message"]["content"]
            .as_array()
            .map(|blocks| {
                blocks
                    .iter()
                    .filter(|block| block["type"] == "tool_use" && block["name"] == CLAUDE_MEMBERS)
                    .count()
            })
            .unwrap_or(0);
        match line["parent_tool_use_id"].as_str() {
            Some(parent) if subagent_calls.iter().any(|id| id == parent) => by_subagent += calls,
            Some(_) => {}
            None => by_main += calls,
        }
    }
    (by_subagent, by_main)
}

/// The IDs of the subagent calls in the events of a turn.
fn subagent_calls(events: &[DriverEvent]) -> Vec<String> {
    events
        .iter()
        .filter_map(|event| match event {
            DriverEvent::ToolCall { id, name, .. } if SUBAGENT_TOOLS.contains(&name.as_str()) => {
                Some(id.clone())
            }
            _ => None,
        })
        .collect()
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn s1t_turns() {
    if !live("s1t_turns") {
        return;
    }
    if !cfg!(target_os = "macos") {
        println!("skipped: s1t_turns runs on macOS only");
        return;
    }
    let _one = one_at_a_time("s1t_turns");
    result_heading("s1t_turns");
    let settings = SettingsFiles::snapshot();
    let bus = RecordingBus::start(&["claude", "codex"]).await;
    let mut report = Report {
        tokens: bus.tokens(),
        ..Report::default()
    };
    let mut meter = Meter::default();

    // The working folders, checked before any process starts (P3-B).
    let claude_work = plain_dir();
    let codex_work = plain_dir();
    let home = live_common::user_home();
    for work in [&claude_work, &codex_work] {
        if let Some(problem) = work_dir_problem(work.path(), home.as_deref()) {
            report.case("S1-T working folder", Status::NotDecided, &problem);
            println!("LIVE s1t_turns: no process started: {problem}");
            return;
        }
    }

    // Claude Code: a subagent, a compaction, a call after it. A wrapper
    // records the raw output of the CLI in the temporary folder of the rig,
    // so that t1 sees which agent made each call.
    let rig = live_common::Rig::new(claude_factory(), &["agent"], &[]).await;
    let member = rig.member("agent");
    let cfg = turn_config(claude_work.path(), "claude", bus.url("claude"));
    let (script, record) = live_common::recorder(rig.data.path(), &rig.executable);
    bus.begin_case("tc0-start");
    let (mut driver, mut events, _id) =
        live_common::started(&rig, &member, &cfg, Some(&script)).await;
    let claude_leader = leader_where(&rig.manager, |owner| owner == member.0)
        .expect("the Claude process is a live child");
    bus.set_leader(claude_leader);

    bus.begin_case("tc1-subagent");
    bus.set_leader(claude_leader);
    let out = match meter
        .turn(
            &mut driver,
            &mut events,
            "tc1",
            PROMPT_SUBAGENT,
            SUBAGENT_TOOLS,
            &|| rig.count_turn(),
        )
        .await
    {
        Ok(out) => out,
        Err(cause) => stop_now(&rig, &mut report, &cause).await,
    };
    rig.note_processes();
    let calls = subagent_calls(&out);
    let (by_subagent, by_main) = members_calls(&live_common::recorded_lines(&record), &calls);
    let tc1_members = tools_of(&bus, "tc1")
        .iter()
        .filter(|tool| *tool == "members")
        .count();

    bus.begin_case("tc2-compact");
    bus.set_leader(leader_where(&rig.manager, |owner| owner == member.0).unwrap_or(claude_leader));
    let compacted = match meter.compaction(&mut driver, &mut events, "tc2").await {
        Ok(result) => result,
        Err(cause) => stop_now(&rig, &mut report, &cause).await,
    };
    rig.note_processes();

    bus.begin_case("tc3-after-compact");
    let after_leader =
        leader_where(&rig.manager, |owner| owner == member.0).unwrap_or(claude_leader);
    bus.set_leader(after_leader);
    if let Err(cause) = meter
        .turn(
            &mut driver,
            &mut events,
            "tc3",
            PROMPT_MEMBERS_CLAUDE,
            &[],
            &|| rig.count_turn(),
        )
        .await
    {
        stop_now(&rig, &mut report, &cause).await;
    }
    rig.note_processes();
    let tc3_members = tools_of(&bus, "tc3")
        .iter()
        .filter(|tool| *tool == "members")
        .count();
    if let Err(cause) = meter.quiet(&mut driver, &mut events, "tc-end").await {
        stop_now(&rig, &mut report, &cause).await;
    }
    driver.shutdown().await.unwrap();
    rig.finish("s1t_turns claude").await;

    let claude_verdict = verdict_of(&bus, &bus.connections("tc"));
    let tc1_proved = !calls.is_empty()
        && by_subagent > 0
        && by_main == 0
        && tc1_members > 0
        && meter.denied_in("tc1").is_empty();
    report.case(
        "t1 claude subagent calls members",
        status_of(claude_verdict.outcome, tc1_proved).0,
        &format!(
            "subagent calls {}; members calls of the subagent in the CLI output {by_subagent}; \
             of the main agent {by_main}; members calls on the bus {tc1_members}; denied \
             requests {:?}; allowed requests {:?}; Claude process over all its cases: {}",
            calls.len(),
            meter.denied_in("tc1"),
            meter.allowed,
            claude_verdict.text
        ),
    );
    let (t3_status, t3_outcome) = status_of(
        claude_verdict.outcome,
        compacted.is_ok() && tc3_members > 0 && meter.denied_in("tc3").is_empty(),
    );
    report.case(
        "t3 claude members after a compaction",
        t3_status,
        &format!(
            "compaction {}; same process after it {}; members calls on the bus {tc3_members}; \
             denied requests {:?}",
            show(&compacted),
            after_leader == claude_leader,
            meter.denied_in("tc3")
        ),
    );

    // Codex: a call in a turn.
    let rig = live_common::Rig::new(codex_factory(), &["agent"], &[]).await;
    let member = rig.member("agent");
    let cfg = turn_config(codex_work.path(), "codex", bus.url("codex"));
    bus.begin_case("tx0-start");
    let (mut driver, mut events, _id) = live_common::started(&rig, &member, &cfg, None).await;
    let codex_leader = leader_where(&rig.manager, |owner| owner.starts_with("provider:"))
        .expect("the Codex process is a live child");
    bus.set_leader(codex_leader);
    bus.begin_case("tx1-members");
    bus.set_leader(codex_leader);
    if let Err(cause) = meter
        .turn(
            &mut driver,
            &mut events,
            "tx1",
            PROMPT_MEMBERS_CODEX,
            &[],
            &|| rig.count_turn(),
        )
        .await
    {
        stop_now(&rig, &mut report, &cause).await;
    }
    rig.note_processes();
    let tx1_members = tools_of(&bus, "tx1")
        .iter()
        .filter(|tool| *tool == "members")
        .count();
    if let Err(cause) = meter.quiet(&mut driver, &mut events, "tx-end").await {
        stop_now(&rig, &mut report, &cause).await;
    }
    driver.shutdown().await.unwrap();
    rig.finish("s1t_turns codex").await;

    let codex_verdict = verdict_of(&bus, &bus.connections("tx"));
    let (t2_status, t2_outcome) = status_of(
        codex_verdict.outcome,
        tx1_members > 0 && meter.denied_in("tx1").is_empty(),
    );
    report.case(
        "t2 codex members in a turn",
        t2_status,
        &format!(
            "members calls on the bus {tx1_members}; denied requests {:?}; Codex process over \
             all its cases: {}",
            meter.denied_in("tx1"),
            codex_verdict.text
        ),
    );

    let (turns, compactions) = meter.budget.spent();
    let t1_outcome = status_of(claude_verdict.outcome, tc1_proved).1;
    report.case(
        "S1-T verdict",
        Status::Info,
        &format!(
            "R1 as designed can ship for Claude Code: {}; for Codex: {} (the pass criterion of \
             design section 11.2 over the turn cases; \"not decided\" is a fault of the run or \
             a missing call, not a wrong owner); {turns} real turns, {compactions} compaction \
             step",
            t1_outcome.and(t3_outcome).ship(),
            t2_outcome.ship()
        ),
    );
    bus.stop();
    settings.assert_same();
    write_connections(&bus, "t");
    let leaks = leaks_in_output();
    assert!(leaks.is_empty(), "the output folder has leaks: {leaks:?}");
    report.finish("s1t_turns");
}

// ---------------------------------------------------------------------------
// The fake process of the tests
// ---------------------------------------------------------------------------

/// With [`HELPER_VAR`] this test is a fake process of the tests, and exits
/// at its end. Without it, it does nothing.
///
/// - `connect:<port>:<depth>:<orphan>`: with `depth` 0 it connects to
///   `127.0.0.1:<port>` and waits until the listener closes the connection
///   (at most 10 s). With `depth` > 0 it starts itself with `depth - 1` and
///   waits for it; with `orphan` 1 it exits at once instead, and the
///   process below waits 500 ms before it connects (its parent ended).
/// - `http:<port>:<token>:<count>`: opens `count` connections, sends one MCP
///   `initialize` on each, waits 1 s, and closes them.
/// - `sleep:<ms>`: sleeps.
#[test]
fn helper_process() {
    let Ok(mode) = std::env::var(HELPER_VAR) else {
        return;
    };
    let parts: Vec<&str> = mode.split(':').collect();
    match parts.as_slice() {
        ["connect", port, depth, orphan] => {
            let depth: u32 = depth.parse().unwrap();
            let orphan = *orphan == "1";
            if depth > 0 {
                #[expect(
                    clippy::zombie_processes,
                    reason = "With `orphan`, the parent exits at once on purpose: its child \
                              then runs with no parent."
                )]
                let mut child = helper_command(&format!(
                    "connect:{port}:{}:{}",
                    depth - 1,
                    u8::from(orphan)
                ))
                .spawn()
                .unwrap();
                if !orphan {
                    let _ = child.wait();
                }
            } else {
                if orphan {
                    std::thread::sleep(Duration::from_millis(500));
                }
                let mut stream =
                    std::net::TcpStream::connect(("127.0.0.1", port.parse::<u16>().unwrap()))
                        .unwrap();
                stream
                    .set_read_timeout(Some(Duration::from_secs(10)))
                    .unwrap();
                let mut buf = [0u8; 16];
                let _ = std::io::Read::read(&mut stream, &mut buf);
            }
        }
        ["http", port, token, count] => {
            let port: u16 = port.parse().unwrap();
            let body = r#"{"jsonrpc":"2.0","id":1,"method":"initialize","params":{"protocolVersion":"2025-06-18","capabilities":{},"clientInfo":{"name":"t","version":"0"}}}"#;
            let request = format!(
                "POST /mcp/{token} HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\nContent-Type: \
                 application/json\r\nAccept: application/json, text/event-stream\r\n\
                 Content-Length: {}\r\n\r\n{body}",
                body.len()
            );
            let mut streams: Vec<std::net::TcpStream> = (0..count.parse::<usize>().unwrap())
                .map(|_| std::net::TcpStream::connect(("127.0.0.1", port)).unwrap())
                .collect();
            for stream in &mut streams {
                std::io::Write::write_all(stream, request.as_bytes()).unwrap();
            }
            std::thread::sleep(Duration::from_secs(1));
            drop(streams);
        }
        ["sleep", ms] => std::thread::sleep(Duration::from_millis(ms.parse().unwrap())),
        _ => panic!("unknown helper mode {mode}"),
    }
    std::process::exit(0);
}

/// A command that starts this test binary as a fake process.
fn helper_command(mode: &str) -> std::process::Command {
    let mut command = std::process::Command::new(std::env::current_exe().unwrap());
    command
        .args([
            "--exact",
            "helper_process",
            "--nocapture",
            "--test-threads=1",
            "-q",
        ])
        .env(HELPER_VAR, mode)
        .env_remove("AICHATROOMS_LIVE_TESTS")
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null());
    command
}

// ---------------------------------------------------------------------------
// Pure tests (each system)
// ---------------------------------------------------------------------------

mod pure {
    use std::time::Instant;

    use super::identity_spike::bus::{ConnRecord, max_open, rpc_of, v4};
    use super::identity_spike::cli::{FolderStamps, Throwaway};
    use super::identity_spike::cli::{passes, proxy_env, room_state};
    use super::identity_spike::owner::{OwnerRecord, Relation, parse_lsof};
    use super::identity_spike::scan::{files_with_token, kind_of, targets_bus};
    use super::identity_spike::{
        Budget, Outcome, S1T_COMPACTION_CAP, S1T_TURN_CAP, chain, relation_of, verdict,
    };
    use ai_chatrooms::process::platform::ProcessIdentity;
    use serde_json::json;

    fn id(pid: u32) -> ProcessIdentity {
        ProcessIdentity {
            pid,
            started_at_us: 1,
        }
    }

    fn conn(case: &str, holders: Vec<super::identity_spike::owner::OwnerChain>) -> ConnRecord {
        ConnRecord {
            id: 0,
            case: case.to_owned(),
            opened: Instant::now(),
            closed: None,
            owner: OwnerRecord {
                holders,
                error: None,
                took_ms: 1,
            },
        }
    }

    #[test]
    fn lsof_output_gives_the_holder_of_the_client_end_only() {
        let text = "p100\nf5\nn127.0.0.1:50000->127.0.0.1:8080\np200\nf9\nn127.0.0.1:8080->127.0.0.1:50000\np300\nf3\nn127.0.0.1:50001->127.0.0.1:8080\np400\nf4\nn*:50000\n";
        assert_eq!(parse_lsof(text, v4(50000), v4(8080)), vec![100]);
        assert_eq!(parse_lsof(text, v4(50001), v4(8080)), vec![300]);
        assert!(parse_lsof(text, v4(50002), v4(8080)).is_empty());
        // An inherited socket: two holders.
        let shared =
            "p1\nf5\nn127.0.0.1:50000->127.0.0.1:8080\np2\nf5\nn127.0.0.1:50000->127.0.0.1:8080\n";
        assert_eq!(parse_lsof(shared, v4(50000), v4(8080)), vec![1, 2]);
        assert!(parse_lsof("", v4(1), v4(2)).is_empty());
    }

    #[test]
    fn the_relation_follows_the_chain_of_parents() {
        assert_eq!(relation_of(&chain(10, &[1]), 10), Relation::Leader);
        assert_eq!(relation_of(&chain(11, &[10, 1]), 10), Relation::Child);
        assert_eq!(
            relation_of(&chain(12, &[11, 10, 1]), 10),
            Relation::Grandchild
        );
        assert_eq!(relation_of(&chain(13, &[12, 11, 10]), 10), Relation::Deeper);
        assert_eq!(relation_of(&chain(20, &[1]), 10), Relation::Other);
        // The parent of the leader is not in its tree.
        assert_eq!(relation_of(&chain(9, &[1]), 10), Relation::Other);
        assert!(Relation::Leader.r1_can_bind() && Relation::Child.r1_can_bind());
        assert!(!Relation::Grandchild.r1_can_bind() && !Relation::Other.r1_can_bind());
    }

    #[test]
    fn the_verdict_needs_one_owner_that_r1_can_bind() {
        let leader = |_: &str| Some(id(10));
        let all_leader = [
            conn("a", vec![chain(10, &[1])]),
            conn("b", vec![chain(10, &[1])]),
        ];
        assert_eq!(verdict(&all_leader, leader).outcome, Outcome::Pass);
        let all_child = [
            conn("a", vec![chain(11, &[10])]),
            conn("a", vec![chain(11, &[10])]),
        ];
        assert_eq!(verdict(&all_child, leader).outcome, Outcome::Pass);
        // Two owners for one leader, also when each one is a direct child.
        let two = [
            conn("a", vec![chain(11, &[10])]),
            conn("a", vec![chain(12, &[10])]),
        ];
        let two_verdict = verdict(&two, leader);
        assert_eq!(two_verdict.outcome, Outcome::Fail);
        assert!(
            two_verdict.text.contains("distinct owner processes: 2"),
            "{}",
            two_verdict.text
        );
        let leader_and_child = [
            conn("a", vec![chain(10, &[1])]),
            conn("a", vec![chain(11, &[10])]),
        ];
        let fail = |conns: &[ConnRecord]| verdict(conns, leader).outcome == Outcome::Fail;
        let open = |conns: &[ConnRecord]| verdict(conns, leader).outcome == Outcome::NotDecided;
        // A found owner that R1 cannot bind, two owners, many holders: fail.
        assert!(fail(&leader_and_child));
        assert!(fail(&[conn("a", vec![chain(12, &[11, 10])])]));
        assert!(fail(&[conn("a", vec![chain(20, &[1])])]));
        assert!(fail(&[conn("a", vec![chain(10, &[]), chain(11, &[10])])]));
        // A fault of the run: not decided, never "R1 cannot ship".
        assert!(open(&[conn("a", vec![])]));
        assert!(open(&[]));
        assert_eq!(
            verdict(&[conn("a", vec![chain(10, &[1])])], |_: &str| None).outcome,
            Outcome::NotDecided
        );
        // A fail wins over a fault.
        assert!(fail(&[conn("a", vec![]), conn("a", vec![chain(20, &[1])])]));
        let mut failed = conn("a", vec![chain(10, &[1])]);
        failed.owner.error = Some("lsof failed".to_owned());
        assert_eq!(verdict(&[failed], leader).outcome, Outcome::NotDecided);
        // Two leaders (two processes of one CLI), each with its own owner.
        let by_case = |case: &str| Some(if case == "a" { id(10) } else { id(30) });
        let two_leaders = [
            conn("a", vec![chain(10, &[1])]),
            conn("b", vec![chain(30, &[1])]),
        ];
        assert_eq!(verdict(&two_leaders, by_case).outcome, Outcome::Pass);
    }

    #[test]
    fn the_budget_of_s1t_stops_before_a_step_over_the_cap() {
        let mut budget = Budget::default();
        for n in 0..S1T_TURN_CAP {
            budget.turn(&format!("turn {n}")).unwrap();
        }
        assert!(budget.turn("one more").is_err());
        for _ in 0..S1T_COMPACTION_CAP {
            budget.compaction("compact").unwrap();
        }
        assert!(budget.compaction("one more").is_err());
        assert_eq!(budget.spent(), (3, 1));
    }

    #[test]
    fn a_request_to_the_bus_through_a_proxy_is_found() {
        assert!(targets_bus(
            "POST http://127.0.0.1:4000/mcp/x HTTP/1.1\r\nHost: a\r\n\r\n",
            4000
        ));
        assert!(targets_bus(
            "POST http://localhost:4000/mcp/x HTTP/1.1\r\n",
            4000
        ));
        assert!(targets_bus("CONNECT 127.0.0.1:4000 HTTP/1.1\r\n", 4000));
        assert!(!targets_bus(
            "CONNECT api.example.com:443 HTTP/1.1\r\n",
            4000
        ));
        assert!(!targets_bus(
            "POST http://127.0.0.1:40000/mcp/x HTTP/1.1\r\n",
            4000
        ));
        assert!(!targets_bus("GET http://example.com/ HTTP/1.1\r\n", 4000));
        assert!(!targets_bus("", 4000));
    }

    #[test]
    fn the_token_search_names_only_the_kind_of_a_file() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        std::fs::create_dir_all(root.join("codex-home/sessions/2026")).unwrap();
        let token = "ab".repeat(32);
        std::fs::write(
            root.join("codex-home/sessions/2026/rollout-x.jsonl"),
            format!("{{\"url\":\"http://127.0.0.1:1/mcp/{token}\"}}"),
        )
        .unwrap();
        std::fs::write(root.join("plain.txt"), "nothing").unwrap();
        assert_eq!(
            files_with_token(root, std::slice::from_ref(&token)),
            vec!["codex-home/…/*.jsonl".to_owned()]
        );
        assert!(files_with_token(root, &["cd".repeat(32)]).is_empty());
        assert_eq!(kind_of(root, &root.join("plain.txt")), "*.txt");
    }

    #[test]
    fn the_recorder_reads_the_methods_and_the_tools_of_a_body() {
        let single =
            json!({"jsonrpc":"2.0","id":1,"method":"tools/call","params":{"name":"members"}});
        assert_eq!(
            rpc_of(single.to_string().as_bytes()),
            (vec!["tools/call".to_owned()], vec!["members".to_owned()])
        );
        let batch = json!([{"method":"initialize"},{"method":"notifications/initialized"}]);
        assert_eq!(rpc_of(batch.to_string().as_bytes()).0.len(), 2);
        assert_eq!(rpc_of(b"not json"), (vec![], vec![]));
    }

    #[test]
    fn max_open_counts_the_overlap() {
        let start = Instant::now();
        let at = |ms: u64| start + std::time::Duration::from_millis(ms);
        let mut a = conn("a", vec![]);
        a.opened = at(0);
        a.closed = Some(at(10));
        let mut b = conn("a", vec![]);
        b.opened = at(5);
        b.closed = Some(at(20));
        let mut c = conn("a", vec![]);
        c.opened = at(10);
        c.closed = None;
        assert_eq!(max_open(&[a.clone(), b.clone()]), 2);
        // `c` opens when `a` closes: a close comes first.
        assert_eq!(max_open(&[a, b, c]), 2);
        assert_eq!(max_open(&[]), 0);
    }

    #[test]
    fn the_cli_of_s1_gets_no_key_no_proxy_and_no_folder_of_the_user() {
        for name in [
            "ANTHROPIC_API_KEY",
            "OPENAI_API_KEY",
            "CODEX_HOME",
            "CLAUDE_CONFIG_DIR",
            "http_proxy",
            "NO_PROXY",
            "XDG_CONFIG_HOME",
            "HOME",
            "TMPDIR",
            "GITHUB_TOKEN",
            "AWS_SECRET_ACCESS_KEY",
            "SSH_AUTH_SOCK",
        ] {
            assert!(!passes(name), "{name}");
        }
        for name in ["PATH", "LANG", "LC_ALL", "TERM", "USER", "LOGNAME", "SHELL"] {
            assert!(passes(name), "{name}");
        }
        // The throwaway folders win, and the build of the product removes a
        // route variable (an API key) also when it comes in `extra`.
        let throwaway = Throwaway::new();
        let env = throwaway.env(
            &super::route_variables(),
            &[("ANTHROPIC_API_KEY", "fake-key-for-the-test".to_owned())],
        );
        assert_eq!(
            env.get("HOME").map(std::path::Path::new),
            Some(throwaway.root.join("home").as_path())
        );
        for name in [
            "CLAUDE_CONFIG_DIR",
            "CODEX_HOME",
            "TMPDIR",
            "XDG_CONFIG_HOME",
        ] {
            let value = env.get(name).map(std::path::Path::new);
            assert!(
                value.is_some_and(|path| path.starts_with(&throwaway.root)),
                "{name}"
            );
        }
        assert_eq!(env.get("ANTHROPIC_API_KEY"), None);
        let with = proxy_env(9, true);
        assert!(with.contains(&("NO_PROXY", "127.0.0.1,localhost".to_owned())));
        assert!(with.contains(&("no_proxy", "127.0.0.1,localhost".to_owned())));
        assert!(
            !proxy_env(9, false)
                .iter()
                .any(|(name, _)| name.eq_ignore_ascii_case("no_proxy"))
        );
    }

    #[test]
    fn lsof_rows_count_only_with_exit_code_0_or_1() {
        use super::identity_spike::owner::lsof_result;
        let row = "p100\nf5\nn127.0.0.1:50000->127.0.0.1:8080\n";
        let (client, server) = (v4(50000), v4(8080));
        // Run 1 of S1: exit code 1 (a listed pid ended) with the good row.
        assert_eq!(
            lsof_result(Some(1), row, client, server).unwrap(),
            vec![100]
        );
        assert_eq!(
            lsof_result(Some(0), row, client, server).unwrap(),
            vec![100]
        );
        // No row: 0 and 1 are "no holder".
        assert!(lsof_result(Some(1), "", client, server).unwrap().is_empty());
        assert!(
            lsof_result(Some(0), "p7\n", client, server)
                .unwrap()
                .is_empty()
        );
        // Each other end is an error, also with a row (P3-D).
        assert!(lsof_result(Some(2), row, client, server).is_err());
        assert!(lsof_result(Some(2), "", client, server).is_err());
        assert!(lsof_result(None, row, client, server).is_err());
        assert!(lsof_result(None, "", client, server).is_err());
    }

    #[test]
    fn the_working_folder_of_s1t_is_outside_the_home_folder_and_any_repository() {
        let root = tempfile::tempdir().unwrap();
        let plain = root.path().join("plain");
        std::fs::create_dir(&plain).unwrap();
        assert_eq!(super::work_dir_problem(&plain, None), None);
        assert_eq!(
            super::work_dir_problem(&plain, Some(std::path::Path::new("/nonexistent-home"))),
            None
        );
        let below_home = super::work_dir_problem(&plain, Some(root.path())).unwrap();
        assert!(below_home.contains("home folder"), "{below_home}");
        let repo = root.path().join("repo");
        let inner = repo.join("a").join("b");
        std::fs::create_dir_all(&inner).unwrap();
        std::fs::create_dir(repo.join(".git")).unwrap();
        let in_repo = super::work_dir_problem(&inner, None).unwrap();
        assert!(in_repo.contains("git repository"), "{in_repo}");
    }

    #[test]
    fn the_outcome_keeps_the_worst_result() {
        use Outcome::{Fail, NotDecided, Pass};
        assert_eq!(Pass.and(Pass), Pass);
        assert_eq!(Pass.and(NotDecided), NotDecided);
        assert_eq!(NotDecided.and(Fail), Fail);
        assert_eq!(Fail.and(Pass), Fail);
        assert_eq!(NotDecided.ship(), "not decided");
        // A run that did not get its steps done is "not decided", unless the
        // owner check already fails.
        assert_eq!(super::status_of(Pass, false).1, NotDecided);
        assert_eq!(super::status_of(Fail, false).1, Fail);
        assert_eq!(super::status_of(Pass, true).1, Pass);
    }

    #[test]
    fn t1_tells_a_call_of_the_subagent_from_a_call_of_the_main_agent() {
        let call = |parent: serde_json::Value, name: &str| {
            json!({"type": "assistant", "parent_tool_use_id": parent,
                "message": {"content": [{"type": "tool_use", "name": name, "id": "x"}]}})
        };
        let lines = vec![
            call(json!(null), "Agent"),
            call(json!("toolu_sub"), "mcp__room__members"),
            call(json!("toolu_other"), "mcp__room__members"),
            json!({"type": "user", "parent_tool_use_id": "toolu_sub"}),
        ];
        let subagents = vec!["toolu_sub".to_owned()];
        assert_eq!(super::members_calls(&lines, &subagents), (1, 0));
        let mut with_main = lines.clone();
        with_main.push(call(json!(null), "mcp__room__members"));
        assert_eq!(super::members_calls(&with_main, &subagents), (1, 1));
        assert_eq!(super::members_calls(&lines, &[]), (0, 0));
    }

    #[test]
    fn the_login_check_reads_only_the_presence_of_an_account() {
        use super::identity_spike::cli::Proc;
        assert!(Proc::claude_login(
            &json!({"account": {"email": "someone@example.invalid"}})
        ));
        assert!(Proc::claude_login(
            &json!({"account": {"subscriptionType": "<plan>"}})
        ));
        assert!(!Proc::claude_login(&json!({"account": {}})));
        assert!(!Proc::claude_login(
            &json!({"account": {"apiProvider": "firstParty"}})
        ));
        assert!(!Proc::claude_login(&json!({})));
    }

    #[test]
    fn the_folder_stamps_name_each_change_by_its_kind() {
        // Built by hand: a test in CI never looks at the home folder.
        let time = std::time::SystemTime::UNIX_EPOCH;
        let later = time + std::time::Duration::from_secs(1);
        let before = FolderStamps(vec![
            ("a", Some((1, time))),
            ("b", None),
            ("c", Some((2, time))),
        ]);
        let after = FolderStamps(vec![
            ("a", Some((1, time))),
            ("b", Some((0, time))),
            ("c", Some((2, later))),
        ]);
        assert!(before.changed(&before.clone()).is_empty());
        assert_eq!(before.changed(&after), vec!["b", "c"]);
    }

    #[test]
    fn the_state_of_the_bus_comes_from_mcp_status() {
        let reply = json!({"mcpServers":[{"name":"room","status":"connected"},{"name":"x","status":"failed"}]});
        assert_eq!(room_state(&reply), ("connected".to_owned(), 1));
        assert_eq!(
            room_state(&json!({"mcpServers":[]})),
            ("missing".to_owned(), 0)
        );
    }
}

// ---------------------------------------------------------------------------
// The stop rules of `Meter`, with the scripted fake driver (review round 2
// of PR #576, P3-C). No process starts.
// ---------------------------------------------------------------------------

mod meter_rules {
    use std::sync::Arc;
    use std::sync::atomic::{AtomicUsize, Ordering};

    use super::Meter;
    use ai_chatrooms::drivers::fake::{
        FakeCall, FakeControl, FakeProvider, FakeScript, FakeStep, FakeTurn,
    };
    use ai_chatrooms::drivers::{
        AgentDriver, BusUrl, Decision, DriverContext, DriverEvent, DriverFactory, LaunchConfig,
    };
    use ai_chatrooms::model::{
        LaunchEnv, MemberId, PermissionId, PermissionPreset, RepoTrust, Route, TurnId,
    };
    use ai_chatrooms::process::{ProcessManager, ProcessSpawner};
    use ai_chatrooms::store::{DATABASE_FILE, Store};
    use serde_json::json;
    use tokio::sync::mpsc;

    struct Bench {
        _data: tempfile::TempDir,
        control: FakeControl,
        member: MemberId,
        driver: Box<dyn AgentDriver>,
        events: mpsc::Receiver<DriverEvent>,
    }

    /// A started fake driver with `script`.
    async fn bench(script: FakeScript) -> Bench {
        let data = tempfile::tempdir().unwrap();
        let store = Store::open(&data.path().join(DATABASE_FILE)).await.unwrap();
        let manager = ProcessManager::without_watchdog(store.process_log());
        let (provider, control) = FakeProvider::new("fake");
        let member = MemberId::from("agent");
        control.script(&member, script);
        let (sender, mut events) = mpsc::channel(ai_chatrooms::drivers::EVENT_CHANNEL_CAPACITY);
        let scratch = data.path().join("scratch");
        std::fs::create_dir(&scratch).unwrap();
        let mut driver = provider
            .create(DriverContext {
                member: member.clone(),
                executable: "/usr/bin/true".into(),
                env: Arc::new(ai_chatrooms::cli_env::AgentEnv::default()),
                spawner: manager as Arc<dyn ProcessSpawner>,
                scratch_dir: scratch,
                events: sender,
                route: Route::Subscription,
            })
            .await
            .unwrap();
        let cfg = LaunchConfig {
            launch_env: LaunchEnv::Native,
            cwd: data.path().to_path_buf(),
            model: None,
            effort: None,
            instructions: "fake".to_owned(),
            bus_url: BusUrl::new(format!("http://127.0.0.1:1/mcp/{}", "0".repeat(64))),
            permission_preset: PermissionPreset::Ask,
            repo_trust: RepoTrust::NotTrusted,
        };
        driver.start(&cfg).await.unwrap();
        assert!(matches!(
            events.recv().await,
            Some(DriverEvent::SessionReady { .. })
        ));
        Bench {
            _data: data,
            control,
            member,
            driver,
            events,
        }
    }

    fn request(id: &str, tool: &str) -> FakeStep {
        FakeStep::PermissionRequest {
            id: PermissionId::from(id),
            tool: tool.to_owned(),
            input: json!({}),
            key: tool.to_owned(),
            note: None,
            shell: None,
        }
    }

    fn turn_started(id: &str) -> FakeStep {
        FakeStep::Event(DriverEvent::TurnStarted {
            turn_id: TurnId::from(id),
        })
    }

    #[tokio::test]
    async fn a_planned_turn_counts_and_passes() {
        let mut b = bench(FakeScript::default()).await;
        let mut meter = Meter::default();
        let counted = AtomicUsize::new(0);
        let out = meter
            .turn(&mut b.driver, &mut b.events, "t1", "hi", &[], &|| {
                counted.fetch_add(1, Ordering::SeqCst);
            })
            .await
            .unwrap();
        assert!(matches!(
            out.last(),
            Some(DriverEvent::TurnCompleted { .. })
        ));
        assert_eq!(counted.load(Ordering::SeqCst), 1);
        assert_eq!(meter.budget.spent(), (1, 0));
    }

    #[tokio::test]
    async fn a_second_turn_started_in_a_planned_turn_stops() {
        let script = FakeScript {
            first_turn: FakeTurn::new(vec![turn_started("extra")]),
            ..FakeScript::default()
        };
        let mut b = bench(script).await;
        let mut meter = Meter::default();
        let error = meter
            .turn(&mut b.driver, &mut b.events, "t1", "hi", &[], &|| {})
            .await
            .unwrap_err();
        assert!(error.contains("second turn started"), "{error}");
    }

    #[tokio::test]
    async fn a_turn_that_the_cli_starts_between_steps_stops_before_the_next_prompt() {
        let mut b = bench(FakeScript::default()).await;
        let mut meter = Meter::default();
        meter
            .turn(&mut b.driver, &mut b.events, "t1", "hi", &[], &|| {})
            .await
            .unwrap();
        assert!(b.control.cli_turn(&b.member, FakeTurn::default()).await);
        let counted = AtomicUsize::new(0);
        let error = meter
            .turn(&mut b.driver, &mut b.events, "t2", "hi", &[], &|| {
                counted.fetch_add(1, Ordering::SeqCst);
            })
            .await
            .unwrap_err();
        assert!(error.contains("no planned prompt"), "{error}");
        // Stopped before the budget, the meter of the rig and the prompt.
        assert_eq!(counted.load(Ordering::SeqCst), 0);
        assert_eq!(meter.budget.spent(), (1, 0));
        let prompts = b
            .control
            .calls(&b.member)
            .into_iter()
            .filter(|call| matches!(call, FakeCall::Prompt(_)))
            .count();
        assert_eq!(prompts, 1);
    }

    #[tokio::test]
    async fn a_subagent_in_the_background_stops() {
        let call = DriverEvent::ToolCall {
            id: "toolu_1".to_owned(),
            name: "Agent".to_owned(),
            input: json!({"run_in_background": true, "prompt": "x"}),
        };
        let script = FakeScript {
            first_turn: FakeTurn::new(vec![FakeStep::Event(call)]),
            ..FakeScript::default()
        };
        let mut b = bench(script).await;
        let mut meter = Meter::default();
        let error = meter
            .turn(
                &mut b.driver,
                &mut b.events,
                "t1",
                "hi",
                super::SUBAGENT_TOOLS,
                &|| {},
            )
            .await
            .unwrap_err();
        assert!(error.contains("run_in_background"), "{error}");
    }

    #[tokio::test]
    async fn a_request_of_another_tool_gets_deny_and_stop_and_is_recorded() {
        let script = FakeScript {
            first_turn: FakeTurn::new(vec![request("p1", "Bash"), FakeStep::Text("after".into())]),
            ..FakeScript::default()
        };
        let mut b = bench(script).await;
        let mut meter = Meter::default();
        let out = meter
            .turn(
                &mut b.driver,
                &mut b.events,
                "t1",
                "hi",
                super::SUBAGENT_TOOLS,
                &|| {},
            )
            .await
            .unwrap();
        assert_eq!(meter.denied_in("t1"), vec!["t1: Bash"]);
        assert!(
            b.control
                .calls(&b.member)
                .contains(&FakeCall::AnswerPermission(
                    PermissionId::from("p1"),
                    Decision::DenyAndStop
                ))
        );
        // The turn ends at the deny: the text after it never comes.
        assert!(
            !out.iter()
                .any(|event| matches!(event, DriverEvent::TextDelta { .. }))
        );
    }

    #[tokio::test]
    async fn only_the_subagent_tool_is_allowed_and_only_where_the_step_allows_it() {
        let script = FakeScript {
            first_turn: FakeTurn::new(vec![request("p1", "Agent")]),
            turns: vec![FakeTurn::new(vec![request("p2", "Agent")])],
            ..FakeScript::default()
        };
        let mut b = bench(script).await;
        let mut meter = Meter::default();
        meter
            .turn(
                &mut b.driver,
                &mut b.events,
                "t1",
                "hi",
                super::SUBAGENT_TOOLS,
                &|| {},
            )
            .await
            .unwrap();
        meter
            .turn(&mut b.driver, &mut b.events, "t2", "hi", &[], &|| {})
            .await
            .unwrap();
        assert_eq!(meter.allowed, vec!["t1: Agent".to_owned()]);
        assert_eq!(meter.denied_in("t2"), vec!["t2: Agent"]);
        let calls = b.control.calls(&b.member);
        assert!(calls.contains(&FakeCall::AnswerPermission(
            PermissionId::from("p1"),
            Decision::Allow
        )));
        assert!(calls.contains(&FakeCall::AnswerPermission(
            PermissionId::from("p2"),
            Decision::DenyAndStop
        )));
    }

    #[tokio::test]
    async fn a_fourth_turn_is_refused_before_its_prompt() {
        let mut b = bench(FakeScript::default()).await;
        let mut meter = Meter::default();
        for step in ["t1", "t2", "t3"] {
            meter
                .turn(&mut b.driver, &mut b.events, step, "hi", &[], &|| {})
                .await
                .unwrap();
        }
        let error = meter
            .turn(&mut b.driver, &mut b.events, "t4", "hi", &[], &|| {})
            .await
            .unwrap_err();
        assert!(error.contains("stops at 3 real turns"), "{error}");
        let prompts = b
            .control
            .calls(&b.member)
            .into_iter()
            .filter(|call| matches!(call, FakeCall::Prompt(_)))
            .count();
        assert_eq!(prompts, 3);
    }

    #[tokio::test]
    async fn the_compaction_takes_one_turn_start_and_stops_at_a_second() {
        let one = FakeScript {
            calls: vec![turn_started("c1"), FakeStep::CompactResult(Ok(()))],
            ..FakeScript::default()
        };
        let mut b = bench(one).await;
        let mut meter = Meter::default();
        assert_eq!(
            meter.compaction(&mut b.driver, &mut b.events, "c").await,
            Ok(Ok(()))
        );
        // A second compaction is over the cap: refused before the call.
        assert!(
            meter
                .compaction(&mut b.driver, &mut b.events, "c2")
                .await
                .is_err()
        );
        assert_eq!(
            b.control
                .calls(&b.member)
                .iter()
                .filter(|call| matches!(call, FakeCall::Compact(_)))
                .count(),
            1
        );

        let two = FakeScript {
            calls: vec![
                turn_started("c1"),
                turn_started("c2"),
                FakeStep::CompactResult(Ok(())),
            ],
            ..FakeScript::default()
        };
        let mut b = bench(two).await;
        let mut meter = Meter::default();
        let error = meter
            .compaction(&mut b.driver, &mut b.events, "c")
            .await
            .unwrap_err();
        assert!(
            error.contains("second turn started in the compaction"),
            "{error}"
        );
    }
}

// ---------------------------------------------------------------------------
// Tests with fake processes (macOS: the lookup uses `lsof`)
// ---------------------------------------------------------------------------

#[cfg(target_os = "macos")]
mod fake_processes {
    use std::net::{SocketAddr, TcpListener};
    use std::time::{Duration, Instant};

    use super::helper_command;
    use super::identity_spike::bus::{RecordingBus, max_open};
    use super::identity_spike::owner::{self, Relation, relation};
    use super::identity_spike::{Outcome, verdict};
    use ai_chatrooms::process::platform::{self, IdentityCheck, ProcessIdentity, Signal};

    /// A started fake process: its identity. Drop stops it, by its pid and
    /// start time, if it still runs.
    struct Fake {
        child: std::process::Child,
        identity: ProcessIdentity,
    }

    impl Fake {
        fn start(mode: &str) -> Self {
            let child = helper_command(mode).spawn().unwrap();
            let identity = platform::facts(child.id())
                .expect("the fake process runs")
                .identity();
            Self { child, identity }
        }
    }

    impl Drop for Fake {
        fn drop(&mut self) {
            if platform::check(&self.identity) == IdentityCheck::Same {
                platform::signal(&self.identity, Signal::Kill);
            }
            let _ = self.child.wait();
        }
    }

    /// Accepts one connection in 15 s.
    fn accept(listener: &TcpListener) -> (std::net::TcpStream, SocketAddr) {
        listener.set_nonblocking(true).unwrap();
        let deadline = Instant::now() + Duration::from_secs(15);
        loop {
            match listener.accept() {
                Ok((stream, peer)) => {
                    stream.set_nonblocking(false).unwrap();
                    return (stream, peer);
                }
                Err(error) if error.kind() == std::io::ErrorKind::WouldBlock => {
                    assert!(Instant::now() < deadline, "no connection in time");
                    std::thread::sleep(Duration::from_millis(10));
                }
                Err(error) => panic!("accept failed: {error}"),
            }
        }
    }

    fn v4(addr: SocketAddr) -> std::net::SocketAddrV4 {
        match addr {
            SocketAddr::V4(addr) => addr,
            SocketAddr::V6(_) => panic!("not IPv4"),
        }
    }

    /// Starts the fake process with `depth` and `orphan`, accepts its
    /// connection, and gives the relation of the owner to the fake process.
    fn relation_of_connect(depth: u32, orphan: bool) -> Relation {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let port = listener.local_addr().unwrap().port();
        let fake = Fake::start(&format!("connect:{port}:{depth}:{}", u8::from(orphan)));
        let (stream, peer) = accept(&listener);
        let record = owner::look_up(
            v4(peer),
            v4(stream.local_addr().unwrap()),
            &owner::tree_pids(&fake.identity),
        );
        drop(stream);
        assert_eq!(record.error, None);
        assert_eq!(record.holders.len(), 1, "{record:?}");
        relation(&record.holders[0], &fake.identity)
    }

    #[test]
    fn the_started_process_that_connects_is_the_leader() {
        assert_eq!(relation_of_connect(0, false), Relation::Leader);
    }

    #[test]
    fn a_process_that_the_started_process_started_is_a_child() {
        assert_eq!(relation_of_connect(1, false), Relation::Child);
    }

    #[test]
    fn one_more_level_is_a_grandchild() {
        assert_eq!(relation_of_connect(2, false), Relation::Grandchild);
    }

    #[test]
    fn a_process_whose_parent_ended_is_other() {
        // The started process exits; the process that it started connects
        // later. Its parent is gone, so it is not in the tree any more.
        assert_eq!(relation_of_connect(1, true), Relation::Other);
    }

    #[test]
    fn an_ended_pid_in_the_list_gives_exit_code_1_and_the_owner_is_still_found() {
        // Run 1 of S1 (30 December 2026): a descendant of Codex ended
        // between the list of candidates and the search.
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let port = listener.local_addr().unwrap().port();
        let fake = Fake::start(&format!("connect:{port}:0:0"));
        let (stream, peer) = accept(&listener);
        let (client, server) = (v4(peer), v4(stream.local_addr().unwrap()));
        let mut ended = std::process::Command::new("/usr/bin/true").spawn().unwrap();
        let ended_pid = ended.id();
        ended.wait().unwrap();
        let pids = [fake.identity.pid, ended_pid];
        // The cause: `lsof` itself exits with 1 and prints the good row.
        let raw = std::process::Command::new(owner::LSOF)
            .args(["-nP", "-w", "-F", "pn", "-a", "-p"])
            .arg(format!("{},{}", pids[0], pids[1]))
            .arg(format!("-iTCP@127.0.0.1:{}", client.port()))
            .env_clear()
            .output()
            .unwrap();
        assert_eq!(raw.status.code(), Some(1));
        assert_eq!(
            owner::parse_lsof(&String::from_utf8_lossy(&raw.stdout), client, server),
            vec![fake.identity.pid]
        );
        // The fix: the spike reads the row first.
        assert_eq!(
            owner::lsof_holders(client, server, Some(&pids)).unwrap(),
            vec![fake.identity.pid]
        );
        let record = owner::look_up(client, server, &pids);
        drop(stream);
        assert_eq!(record.error, None);
        assert_eq!(record.holders.len(), 1, "{record:?}");
        assert_eq!(
            relation(&record.holders[0], &fake.identity),
            Relation::Leader
        );
    }

    #[test]
    fn another_process_that_connects_is_other() {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let port = listener.local_addr().unwrap().port();
        let fake = Fake::start("sleep:5000");
        // The test process itself connects: the parent of the fake process.
        let client = std::net::TcpStream::connect(("127.0.0.1", port)).unwrap();
        let (stream, peer) = accept(&listener);
        let record = owner::look_up(
            v4(peer),
            v4(stream.local_addr().unwrap()),
            &owner::tree_pids(&fake.identity),
        );
        drop((client, stream));
        assert_eq!(record.holders.len(), 1, "{record:?}");
        assert_eq!(
            relation(&record.holders[0], &fake.identity),
            Relation::Other
        );
        assert_eq!(record.holders[0].identity.pid, std::process::id());
    }

    #[test]
    fn a_closed_client_is_not_found() {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let port = listener.local_addr().unwrap().port();
        let client = std::net::TcpStream::connect(("127.0.0.1", port)).unwrap();
        let (stream, peer) = accept(&listener);
        drop(client);
        std::thread::sleep(Duration::from_millis(100));
        let record = owner::look_up(v4(peer), v4(stream.local_addr().unwrap()), &[]);
        assert!(record.holders.is_empty(), "{record:?}");
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn the_recording_bus_records_the_owner_the_token_and_the_overlap() {
        let bus = RecordingBus::start(&["a"]).await;
        bus.begin_case("e2e");
        let token = bus.tokens().remove(0);
        let fake = Fake::start(&format!("http:{}:{token}:3", bus.port()));
        bus.set_leader(fake.identity);
        let deadline = Instant::now() + Duration::from_secs(20);
        while bus
            .connections("e2e")
            .iter()
            .filter(|c| c.closed.is_some())
            .count()
            < 3
        {
            assert!(
                Instant::now() < deadline,
                "the bus did not see three closed connections"
            );
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
        let conns = bus.connections("e2e");
        let result = verdict(&conns, |case| bus.leader_of(case));
        assert_eq!(result.outcome, Outcome::Pass, "{}", result.text);
        assert_eq!(max_open(&conns), 3);
        let requests = bus.requests("e2e");
        assert_eq!(requests.len(), 3, "{requests:?}");
        assert!(
            requests
                .iter()
                .all(|r| r.label.as_deref() == Some("a") && r.rpc == ["initialize".to_owned()])
        );
        drop(fake);
    }
}

// ---------------------------------------------------------------------------
// L1 (issue #565): the tool calls of real turns, with the real check
// ---------------------------------------------------------------------------

/// L1 of design section 11.2 (issue #565): the real core with the real
/// drivers, one Claude agent and one Codex agent on Edit in worktree, and a
/// real moderator of each CLI (Claude Code first, then Codex after a
/// Replace). The bus runs the real peer check: the lookup of the OS, through
/// [`l1::Recorder`], which records each answer and changes none. The test
/// counts each turn row of each member in its cap (the moderator too).
///
/// The steps and the planned turn rows ([`l1::STEPS`]):
///
/// | Step | What | Turn rows |
/// | --- | --- | --- |
/// | `start` | The create. The first turn of `impl`, `rev` and the Claude moderator (the product asks for "ready" and no bus tool) | 3 |
/// | `calls` | The human asks `impl` to call `members` and then to start one subagent that calls `members` (L1 steps 1 and 2), and asks `rev` to call `members` (L1 step 3) | 2 |
/// | `idle` | No turn for [`IDLE_LIMIT`] and 5 s: the bus closes each idle connection | 0 |
/// | `compact` | A compaction of `impl` (1 compaction step, no turn row) | 0 |
/// | `after-compact` | The human asks `impl` to call `members` (L1 step 4; also a new connection after the idle close) | 1 |
/// | `replace` | Replace with a Codex moderator: its first turn, a second thread on the app-server of `rev` | 1 |
///
/// The plan is 7 turn rows and 1 compaction step, cap 8. That is more than
/// the first estimate of design section 11.2 (about 4 turns): each new
/// session has a first turn, and the first turn text of the product says
/// "Do not call a bus tool now", so the bus calls need turns of their own.
/// The run needs `AICHATROOMS_LIVE_IDENTITY_CAP` (from the plan to
/// [`l1::HARD_CAP`]); with no variable the test starts no process.
///
/// ```sh
/// AICHATROOMS_LIVE_TESTS=1 AICHATROOMS_LIVE_IDENTITY_CAP=8 pnpm --dir <worktree> test:rust --test live_identity l1_turns -- --nocapture --test-threads=1
/// ```
mod l1 {
    use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};
    use std::ffi::OsString;
    use std::net::SocketAddrV4;
    use std::path::{Path, PathBuf};
    use std::sync::{Arc, Mutex, MutexGuard, OnceLock, PoisonError};
    use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

    use ai_chatrooms::bus_mcp::PeerLookup;
    use ai_chatrooms::bus_mcp::server::{IDLE_LIMIT, MAX_PEER_PENDING};
    use ai_chatrooms::cli_env::AgentEnv;
    use ai_chatrooms::commands::{
        answer_approval_with, compact_member_with, create_room_with, list_approvals_with,
        list_models_with, post_message_with, read_room_events_with, set_moderator_with,
    };
    use ai_chatrooms::drivers::{
        AgentDriver, BusUrl, Capabilities, CredentialState, Decision, DriverContext, DriverFactory,
        DriverResult, LaunchConfig, ModelList, PeerState, ProviderDescriptor, SessionSummary,
        TurnInput, claude, codex,
    };
    use ai_chatrooms::events::EventSink;
    use ai_chatrooms::model::{
        ApprovalAnswer, ApprovalState, ContextTrigger, Effort, MemberId, MessageDraft,
        ModeratorSettings, NewAgent, NewModerator, NewRoom, PermissionId, PermissionPreset,
        ProviderId, ProviderInstall, RoomEventKind, RoomId, RoomSettings, SessionId, TurnId,
        TurnState, TurnTrigger,
    };
    use ai_chatrooms::process::platform::{self, IdentityCheck};
    use ai_chatrooms::process::{ProcessIdentity, ProcessManager, ProcessSpawner};
    use ai_chatrooms::state::{CORE_SHUTDOWN_LIMIT, Core, CoreConfig};
    use ai_chatrooms::store::TurnRow;
    use async_trait::async_trait;

    use super::SUBAGENT_TOOLS;
    use super::live_common::filter::{all_leaks, filter_text};
    use super::live_common::record::{
        Scrubber, one_at_a_time, out_dir, result, result_block, result_heading,
    };
    use super::live_common::refusals::{Refusal, Source, field, refusals_in};
    use super::live_common::{
        STATE_FILES, SettingsFiles, Sink, live, model_var, provider_options, wait_gone,
    };

    const CLAUDE: &str = claude::factory::PROVIDER_ID;
    const CODEX: &str = codex::factory::PROVIDER_ID;

    /// The names of the members.
    const IMPL: &str = "impl";
    const REV: &str = "rev";
    const MODERATOR: &str = "moderator";

    /// The variable of the cap of a run.
    pub(super) const CAP_VAR: &str = "AICHATROOMS_LIVE_IDENTITY_CAP";

    /// The variable of the launch: `off` starts each CLI exactly as the
    /// product does, with no recording wrapper.
    pub(super) const WRAPPER_VAR: &str = "AICHATROOMS_LIVE_IDENTITY_WRAPPER";

    /// How L1 starts the Claude Code processes.
    #[derive(Debug, Clone, Copy, PartialEq, Eq)]
    pub(super) enum Launch {
        /// Through the recording wrapper of `live_common::recorder`, which
        /// `exec`s the CLI: the raw output shows the call of the subagent.
        Wrapper,
        /// Exactly as the product: no wrapper, no `tee`, the launch of the
        /// product unchanged. No raw record exists.
        Product,
    }

    impl Launch {
        /// [`WRAPPER_VAR`]: `off` is [`Launch::Product`]; no value or any
        /// other value is [`Launch::Wrapper`].
        pub(super) fn of(value: Option<OsString>) -> Self {
            if value.as_deref() == Some(std::ffi::OsStr::new("off")) {
                Self::Product
            } else {
                Self::Wrapper
            }
        }

        pub(super) fn label(self) -> &'static str {
            match self {
                Self::Wrapper => "through the recording wrapper",
                Self::Product => "the product launch, no wrapper",
            }
        }
    }

    /// The turn rows over the plan that a run can spend.
    pub(super) const MARGIN: usize = 1;

    /// The cap of the run of the release: the plan and [`MARGIN`]
    /// (`docs/drivers.md`, "L1: the real bus with the check on (#565)").
    pub(super) const RUN_CAP: usize = 8;

    /// The highest cap that the variable can set.
    pub(super) const HARD_CAP: usize = 9;

    /// The steps: the name and the planned turn rows.
    pub(super) const STEPS: &[(&str, usize)] = &[
        ("start", 3),
        ("calls", 2),
        ("idle", 0),
        ("compact", 0),
        ("after-compact", 1),
        ("replace", 1),
    ];

    /// The delivery turns of the plan: the turns that the room turn budget
    /// of the hub counts (`calls` and `after-compact`). The first turns of
    /// the sessions are not delivery turns.
    const DELIVERY_TURNS: u32 = 3;

    /// The planned turn rows.
    pub(super) fn plan() -> usize {
        STEPS.iter().map(|(_, turns)| turns).sum()
    }

    fn step_plan(name: &str) -> usize {
        STEPS
            .iter()
            .find(|(step, _)| *step == name)
            .map_or(0, |(_, turns)| *turns)
    }

    /// The cap of the run from [`CAP_VAR`] (`value` is its value). It starts
    /// no process. With no variable the run stops before any process starts.
    pub(super) fn cap_of(value: Option<OsString>) -> Result<usize, String> {
        let Some(value) = value.filter(|value| !value.is_empty()) else {
            return Err(format!(
                "L1 plans {} turn rows and 1 compaction step (each new session has a first turn \
                 with no bus call). Set {CAP_VAR}={RUN_CAP} (from {} to {HARD_CAP}) to run it",
                plan(),
                plan()
            ));
        };
        let cap: usize = value
            .to_str()
            .and_then(|text| text.trim().parse().ok())
            .ok_or_else(|| format!("{CAP_VAR} is not a number"))?;
        if cap < plan() || cap > HARD_CAP {
            return Err(format!("{CAP_VAR}={cap} is not in {}..={HARD_CAP}", plan()));
        }
        Ok(cap)
    }

    // -----------------------------------------------------------------------
    // The recorder of the peer check
    // -----------------------------------------------------------------------

    /// The reads of the OS that the recorder uses. Tests give a fake.
    pub(super) trait Os: Send + Sync {
        /// The lookup of the product (`platform::loopback_connection_owner`).
        fn owner(
            &self,
            candidates: &[ProcessIdentity],
            client: SocketAddrV4,
            server: SocketAddrV4,
        ) -> std::io::Result<Option<ProcessIdentity>>;
        /// The time now in the clock of the start times of the OS, in
        /// microseconds. `None` when the clocks differ.
        fn now_us(&self) -> Option<i64>;
    }

    /// The OS of the machine.
    pub(super) struct RealOs;

    impl Os for RealOs {
        fn owner(
            &self,
            candidates: &[ProcessIdentity],
            client: SocketAddrV4,
            server: SocketAddrV4,
        ) -> std::io::Result<Option<ProcessIdentity>> {
            platform::loopback_connection_owner(candidates, client, server)
        }

        fn now_us(&self) -> Option<i64> {
            // On macOS the start time of a process is a time of the
            // calendar. L1 runs on macOS only.
            let now = SystemTime::now().duration_since(UNIX_EPOCH).ok()?;
            i64::try_from(now.as_micros()).ok()
        }
    }

    /// The relation of the owner of a connection to the started CLI
    /// process. Never a path, a pid or a user name.
    #[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
    pub(super) enum OwnerClass {
        Leader,
        Child,
        Other,
    }

    impl OwnerClass {
        pub(super) fn label(self) -> &'static str {
            match self {
                Self::Leader => "leader",
                Self::Child => "child of the leader",
                Self::Other => "other",
            }
        }
    }

    /// The answer of one lookup.
    #[derive(Debug, Clone, Copy, PartialEq, Eq)]
    pub(super) enum Answer {
        Owner(OwnerClass),
        /// No candidate holds the client end: the bus refuses.
        NoOwner,
        /// The lookup failed: the bus refuses.
        Error,
    }

    /// One call of the lookup as the bus made it: the raw facts only. The
    /// recorder reads nothing more in the timed lookup of the bus (review of
    /// PR #615, P3-5).
    #[derive(Debug, Clone)]
    struct RawLookup {
        step: String,
        candidates: Vec<ProcessIdentity>,
        client: SocketAddrV4,
        server: SocketAddrV4,
        /// The answer of the OS; an error with no detail.
        owner: Result<Option<ProcessIdentity>, ()>,
        at_us: Option<i64>,
    }

    /// One call of the lookup, read after the call.
    #[derive(Debug, Clone)]
    pub(super) struct Lookup {
        pub(super) step: String,
        /// The leader of the CLI process of the token, when the recorder
        /// found it.
        pub(super) leader: Option<ProcessIdentity>,
        /// The lookup of step 5 (the candidates of the record), not a
        /// lookup for the class of a refusal.
        pub(super) primary: bool,
        pub(super) answer: Answer,
        client: SocketAddrV4,
        server: SocketAddrV4,
        owner: Option<ProcessIdentity>,
        at_us: Option<i64>,
    }

    /// One token that a driver got: the member, the provider and the URL
    /// with the bind slot. The URL never goes to an output.
    struct Slot {
        member: MemberId,
        provider: String,
        url: BusUrl,
    }

    /// One open connection that the sample follows: the client end, its
    /// owner and the server end.
    type OpenEnd = (SocketAddrV4, ProcessIdentity, SocketAddrV4);

    #[derive(Default)]
    struct RecState {
        step: String,
        slots: Vec<Slot>,
        raw: Vec<RawLookup>,
        /// For each leader: each connection that can still be open.
        open: HashMap<ProcessIdentity, Vec<OpenEnd>>,
        /// Each client end that the sample took into `open` one time.
        tracked: HashSet<(ProcessIdentity, SocketAddrV4)>,
        /// For each leader: the most connections that one sample saw open.
        peak: HashMap<ProcessIdentity, usize>,
    }

    /// The lookup of the bus of L1: the lookup of the OS, with a record of
    /// each answer. It returns the answer of the OS and changes nothing.
    pub(super) struct Recorder {
        os: Box<dyn Os>,
        state: Mutex<RecState>,
    }

    impl Recorder {
        pub(super) fn new(os: Box<dyn Os>) -> Self {
            Self {
                os,
                state: Mutex::new(RecState::default()),
            }
        }

        fn lock(&self) -> MutexGuard<'_, RecState> {
            self.state.lock().unwrap_or_else(PoisonError::into_inner)
        }

        pub(super) fn set_step(&self, step: &str) {
            step.clone_into(&mut self.lock().step);
        }

        pub(super) fn add_slot(&self, member: MemberId, provider: &str, url: BusUrl) {
            self.lock().slots.push(Slot {
                member,
                provider: provider.to_owned(),
                url,
            });
        }

        /// Each slot: the member, the provider, and a clone of the URL (it
        /// shares the slot).
        pub(super) fn slots(&self) -> Vec<(MemberId, String, BusUrl)> {
            self.lock()
                .slots
                .iter()
                .map(|slot| (slot.member.clone(), slot.provider.clone(), slot.url.clone()))
                .collect()
        }

        /// Each lookup, read now: the CLI process of the token, step 5 or
        /// not, and the class of the owner. The class needs no read of the
        /// OS: the owner is the leader, or the identity that the record
        /// learned (the bus learns only a direct child of the leader), or
        /// "other".
        pub(super) fn lookups(&self) -> Vec<Lookup> {
            let (raw, processes) = {
                let state = self.lock();
                let processes: Vec<_> = state
                    .slots
                    .iter()
                    .filter_map(|slot| slot.url.peer().bound())
                    .collect();
                (state.raw.clone(), processes)
            };
            raw.iter()
                .map(|lookup| {
                    let process = processes.iter().find(|process| {
                        lookup.candidates.contains(&process.leader())
                            || matches!(process.state(),
                                PeerState::Bound(identity) if lookup.candidates.contains(&identity))
                    });
                    let leader = process.map(|process| process.leader());
                    // The lookup of step 5 has the candidates of the record:
                    // the leader first while it learns, or the bound
                    // identity alone. A lookup for the class of a refusal
                    // has other lists.
                    let primary = process.is_some_and(|process| {
                        lookup.candidates.first() == Some(&process.leader())
                            || matches!(process.state(),
                                PeerState::Bound(identity) if lookup.candidates == [identity])
                    });
                    let answer = match lookup.owner {
                        Err(()) => Answer::Error,
                        Ok(None) => Answer::NoOwner,
                        Ok(Some(owner)) => Answer::Owner(match process {
                            Some(process) if owner == process.leader() => OwnerClass::Leader,
                            Some(process) if process.state() == PeerState::Bound(owner) => {
                                OwnerClass::Child
                            }
                            _ => OwnerClass::Other,
                        }),
                    };
                    Lookup {
                        step: lookup.step.clone(),
                        leader,
                        primary,
                        answer,
                        client: lookup.client,
                        server: lookup.server,
                        owner: lookup.owner.ok().flatten(),
                        at_us: lookup.at_us,
                    }
                })
                .collect()
        }

        /// The time from the start of the CLI process to its first
        /// connection that passed step 5.
        pub(super) fn first_connection(&self, leader: ProcessIdentity) -> Option<Duration> {
            self.lookups()
                .iter()
                .filter(|lookup| {
                    lookup.leader == Some(leader)
                        && lookup.primary
                        && matches!(lookup.answer, Answer::Owner(_))
                })
                .filter_map(|lookup| lookup.at_us)
                .min()
                .and_then(|at| u64::try_from(at - leader.started_at_us).ok())
                .map(Duration::from_micros)
        }

        /// One sample of the open connections of each CLI process. The poll
        /// of the run calls it, never the bus: the reads of the OS run with
        /// no lock and outside the timed lookup. A connection that opens and
        /// closes between two samples is not seen, and a socket that the bus
        /// closed and the CLI did not close yet still counts.
        pub(super) fn sample_open(&self) {
            let passing: Vec<(ProcessIdentity, OpenEnd)> = self
                .lookups()
                .into_iter()
                .filter(|lookup| lookup.primary && matches!(lookup.answer, Answer::Owner(_)))
                .filter_map(|lookup| {
                    Some((
                        lookup.leader?,
                        (lookup.client, lookup.owner?, lookup.server),
                    ))
                })
                .collect();
            let snapshot = {
                let mut state = self.lock();
                for (leader, end) in passing {
                    if state.tracked.insert((leader, end.0)) {
                        state.open.entry(leader).or_default().push(end);
                    }
                }
                state.open.clone()
            };
            let held: HashMap<ProcessIdentity, Vec<OpenEnd>> = snapshot
                .into_iter()
                .map(|(leader, ends)| {
                    let still: Vec<OpenEnd> = ends
                        .into_iter()
                        .filter(|(client, owner, server)| {
                            matches!(self.os.owner(&[*owner], *client, *server),
                                Ok(Some(found)) if found == *owner)
                        })
                        .collect();
                    (leader, still)
                })
                .collect();
            let mut state = self.lock();
            for (leader, ends) in held {
                let peak = state.peak.entry(leader).or_default();
                *peak = (*peak).max(ends.len());
                state.open.insert(leader, ends);
            }
        }

        /// The most connections of the CLI process `leader` that one sample
        /// saw open.
        pub(super) fn peak(&self, leader: ProcessIdentity) -> usize {
            self.lock().peak.get(&leader).copied().unwrap_or(0)
        }
    }

    impl PeerLookup for Recorder {
        fn owner(
            &self,
            candidates: &[ProcessIdentity],
            client: SocketAddrV4,
            server: SocketAddrV4,
        ) -> std::io::Result<Option<ProcessIdentity>> {
            let answer = self.os.owner(candidates, client, server);
            let at_us = self.os.now_us();
            let owner = answer.as_ref().map(|owner| *owner).map_err(|_| ());
            let mut state = self.lock();
            let step = state.step.clone();
            state.raw.push(RawLookup {
                step,
                candidates: candidates.to_vec(),
                client,
                server,
                owner,
                at_us,
            });
            drop(state);
            answer
        }
    }

    // -----------------------------------------------------------------------
    // The factories that keep the URL of each token
    // -----------------------------------------------------------------------

    /// The raw stdout of each Claude process (review of PR #615, P2-2): the
    /// folder of the records, and the member and the file of each record.
    /// Only the raw output tells a call of a subagent (`parent_tool_use_id`)
    /// from a call of the main agent. A record can hold a bus URL with a
    /// token: it stays in the temporary folder of the run, and the test
    /// writes only counts from it.
    pub(super) struct RawRecords {
        root: PathBuf,
        list: Mutex<Vec<(MemberId, PathBuf)>>,
    }

    impl RawRecords {
        pub(super) fn new(root: PathBuf) -> Self {
            Self {
                root,
                list: Mutex::new(Vec::new()),
            }
        }

        /// The records of the launch `launch` for the CLI `provider`: only
        /// the wrapper launch records, and only Claude Code.
        pub(super) fn for_launch(
            records: &Arc<Self>,
            launch: Launch,
            provider: &str,
        ) -> Option<Arc<Self>> {
            (launch == Launch::Wrapper && provider == CLAUDE).then(|| Arc::clone(records))
        }

        /// The program of the start of `member`: the wrapper script with
        /// `records`, else the real CLI `executable` unchanged.
        pub(super) fn program(
            records: Option<&Self>,
            member: &MemberId,
            executable: &Path,
        ) -> PathBuf {
            let Some(records) = records else {
                return executable.to_path_buf();
            };
            let mut list = records.list.lock().unwrap_or_else(PoisonError::into_inner);
            let dir = records.root.join(format!("r{}", list.len()));
            std::fs::create_dir_all(&dir).unwrap();
            let (script, record) = super::live_common::recorder(&dir, executable);
            list.push((member.clone(), record));
            script
        }

        /// The faults of the launch: with the product launch the run made
        /// no wrapper record and no records folder, so the run proves its own
        /// mode (review of PR #615, verify round 3, P3-1).
        pub(super) fn launch_faults(&self, launch: Launch) -> Vec<String> {
            let count = self
                .list
                .lock()
                .unwrap_or_else(PoisonError::into_inner)
                .len();
            if launch == Launch::Product && (count > 0 || self.root.exists()) {
                vec![format!(
                    "the launch is the product launch, but the run made {count} wrapper records \
                     (the records folder exists: {}): a CLI started through the wrapper",
                    self.root.exists()
                )]
            } else {
                Vec::new()
            }
        }

        /// The records of `member`.
        fn of(&self, member: &MemberId) -> Vec<PathBuf> {
            self.list
                .lock()
                .unwrap_or_else(PoisonError::into_inner)
                .iter()
                .filter(|(owner, _)| owner == member)
                .map(|(_, path)| path.clone())
                .collect()
        }
    }

    /// A factory of the product, with a driver that gives the recorder the
    /// URL of each start and resume (a clone shares the bind slot). It
    /// changes no call. For Claude Code it starts the CLI through the
    /// recording wrapper of `live_common::recorder`: the wrapper `exec`s the
    /// real CLI, so the CLI keeps the pid, the start time and the process
    /// group of the start. The wrapper adds one `tee` child, which opens no
    /// connection.
    struct Capture {
        inner: Arc<dyn DriverFactory>,
        provider: &'static str,
        recorder: Arc<Recorder>,
        records: Option<Arc<RawRecords>>,
    }

    #[async_trait]
    impl DriverFactory for Capture {
        fn descriptor(&self) -> &ProviderDescriptor {
            self.inner.descriptor()
        }

        async fn credential_state(
            &self,
            executable: &Path,
            env: &AgentEnv,
            spawner: &dyn ProcessSpawner,
        ) -> CredentialState {
            self.inner.credential_state(executable, env, spawner).await
        }

        async fn create(&self, mut ctx: DriverContext) -> DriverResult<Box<dyn AgentDriver>> {
            let member = ctx.member.clone();
            ctx.executable = RawRecords::program(self.records.as_deref(), &member, &ctx.executable);
            let inner = self.inner.create(ctx).await?;
            Ok(Box::new(CaptureDriver {
                inner,
                member,
                provider: self.provider,
                recorder: Arc::clone(&self.recorder),
            }))
        }

        fn capabilities(&self) -> Capabilities {
            self.inner.capabilities()
        }
    }

    struct CaptureDriver {
        inner: Box<dyn AgentDriver>,
        member: MemberId,
        provider: &'static str,
        recorder: Arc<Recorder>,
    }

    #[async_trait]
    impl AgentDriver for CaptureDriver {
        fn capabilities(&self) -> Capabilities {
            self.inner.capabilities()
        }
        async fn list_models(&mut self) -> DriverResult<ModelList> {
            self.inner.list_models().await
        }
        async fn start(&mut self, cfg: &LaunchConfig) -> DriverResult<SessionId> {
            self.recorder
                .add_slot(self.member.clone(), self.provider, cfg.bus_url.clone());
            self.inner.start(cfg).await
        }
        async fn resume(&mut self, cfg: &LaunchConfig, id: &SessionId) -> DriverResult<()> {
            self.recorder
                .add_slot(self.member.clone(), self.provider, cfg.bus_url.clone());
            self.inner.resume(cfg, id).await
        }
        async fn list_sessions(&mut self, cwd: &Path) -> DriverResult<Vec<SessionSummary>> {
            self.inner.list_sessions(cwd).await
        }
        async fn prompt(&mut self, input: TurnInput) -> DriverResult<TurnId> {
            self.inner.prompt(input).await
        }
        async fn steer(&mut self, input: TurnInput) -> DriverResult<()> {
            self.inner.steer(input).await
        }
        async fn interrupt(&mut self) -> DriverResult<()> {
            self.inner.interrupt().await
        }
        async fn compact(&mut self, keep: Option<String>) -> DriverResult<()> {
            self.inner.compact(keep).await
        }
        async fn answer_permission(&mut self, id: PermissionId, d: Decision) -> DriverResult<()> {
            self.inner.answer_permission(id, d).await
        }
        async fn set_model(
            &mut self,
            model: Option<&str>,
            effort: Option<Effort>,
        ) -> DriverResult<()> {
            self.inner.set_model(model, effort).await
        }
        async fn set_permission_preset(&mut self, preset: PermissionPreset) -> DriverResult<()> {
            self.inner.set_permission_preset(preset).await
        }
        async fn shutdown(&mut self) -> DriverResult<()> {
            self.inner.shutdown().await
        }
        async fn describe_session(&mut self, id: &SessionId) -> DriverResult<SessionSummary> {
            self.inner.describe_session(id).await
        }
    }

    // -----------------------------------------------------------------------
    // The log of the core
    // -----------------------------------------------------------------------

    /// The filter of the log of L1: the bus module at the debug level (the
    /// refusal lines, the tool calls with no arguments, the idle closes),
    /// each other module at the info level. The other live tests log the
    /// whole crate at the debug level, so this logs less.
    pub(super) const LOG_FILTER: &str = "ai_chatrooms=info,ai_chatrooms::bus_mcp=debug";

    static RAW_LOG: Mutex<Option<std::fs::File>> = Mutex::new(None);

    struct RawWriter;

    impl std::io::Write for RawWriter {
        fn write(&mut self, bytes: &[u8]) -> std::io::Result<usize> {
            if let Ok(mut file) = RAW_LOG.lock()
                && let Some(file) = file.as_mut()
            {
                let _ = file.write_all(bytes);
            }
            Ok(bytes.len())
        }

        fn flush(&mut self) -> std::io::Result<()> {
            Ok(())
        }
    }

    /// Installs the log subscriber of L1 with [`LOG_FILTER`] and opens the
    /// raw file at `path` (in the temporary folder of the test).
    fn start_raw_log(path: &Path) -> Result<(), String> {
        static INSTALLED: OnceLock<bool> = OnceLock::new();
        let installed = *INSTALLED.get_or_init(|| {
            tracing_subscriber::fmt()
                .with_ansi(false)
                .with_env_filter(tracing_subscriber::EnvFilter::new(LOG_FILTER))
                .with_writer(|| RawWriter)
                .try_init()
                .is_ok()
        });
        if !installed {
            return Err(
                "another log subscriber runs: the test cannot read the bus lines".to_owned(),
            );
        }
        let file = std::fs::OpenOptions::new()
            .create(true)
            .append(true)
            .open(path)
            .map_err(|error| format!("the raw log: {error}"))?;
        *RAW_LOG.lock().unwrap_or_else(PoisonError::into_inner) = Some(file);
        Ok(())
    }

    fn stop_raw_log() {
        *RAW_LOG.lock().unwrap_or_else(PoisonError::into_inner) = None;
    }

    /// The facts of a part of the log.
    #[derive(Debug, Default, Clone, PartialEq, Eq)]
    pub(super) struct LogFacts {
        /// The refusal lines of the bus and the `PeerRefused` lines of the
        /// supervisor (`live_common::refusals`, shared with `live_m5`).
        pub(super) refusals: Vec<Refusal>,
        /// The successful `members` calls of each member ID.
        pub(super) members_ok: BTreeMap<String, usize>,
        /// The bus calls of each member ID, each tool.
        pub(super) calls: BTreeMap<String, usize>,
        /// The idle connections that the bus closed.
        pub(super) idle_closes: usize,
        /// The requests with a live token and a method other than `POST`
        /// (the `GET` of Codex), for each member ID.
        pub(super) gets: BTreeMap<String, usize>,
        /// The requests with no live token (the metadata paths of Codex).
        pub(super) no_token: usize,
        /// The lines of the bus module.
        pub(super) bus_lines: usize,
    }

    /// The facts of the log text `text`.
    pub(super) fn log_facts(text: &str) -> LogFacts {
        let mut facts = LogFacts {
            refusals: refusals_in(text),
            ..LogFacts::default()
        };
        for line in text.lines() {
            if line.contains("ai_chatrooms::bus_mcp") {
                facts.bus_lines += 1;
            }
            if line.contains("bus tool result")
                && let Some(member) = field(line, "member")
            {
                if field(line, "tool").as_deref() == Some("members")
                    && field(line, "ok").as_deref() == Some("true")
                {
                    *facts.members_ok.entry(member.clone()).or_default() += 1;
                }
                *facts.calls.entry(member).or_default() += 1;
            }
            if line.contains("the bus closes an idle connection") {
                facts.idle_closes += 1;
            }
            if line.contains("a bus request with a method other than POST")
                && let Some(member) = field(line, "member")
            {
                *facts.gets.entry(member).or_default() += 1;
            }
            if line.contains("a bus request with no valid token") {
                facts.no_token += 1;
            }
        }
        facts
    }

    // -----------------------------------------------------------------------
    // The texts of the run
    // -----------------------------------------------------------------------

    const BRIEF: &str = "A live test of the bus identity (L1). Keep each reply short.";

    const AGENT_PROMPT: &str = "This is a live test of the bus of the app. Do only what each \
         message of the human asks. Never use the tool send. Keep each reply short.";

    const MODERATOR_PROMPT: &str = "This is a live test of the bus of the app. No agent sends a \
         message to another agent. Decide nothing unless a message waits for you. Keep each \
         reply short.";

    /// The text of the step `calls` for impl: two orders, one after the
    /// other, with no order that forbids the first one (review of PR #615,
    /// P3-1). The text of the subagent is the one of S1-T.
    const CALLS_IMPL: &str = "Do these two things in this order. First: call the tool \
         mcp__room__members one time yourself, and wait for its result. Second: start exactly one \
         subagent with your Agent tool (also named Task), of the type general-purpose, in the \
         foreground: set run_in_background to false, and wait for its answer. Its prompt: \"Call \
         the tool mcp__room__members one time. Then reply with the number of members that it \
         lists. Use no other tool.\" Use no other tool yourself, and do not use the tool send. \
         When the subagent has answered, reply with the word done.";

    const CALLS_REV: &str = "Call the tool members of the MCP server room one time. Use no other \
         tool and run no command. Do not use the tool send. Then reply with the word done.";

    const AFTER_COMPACT: &str = "Call the tool mcp__room__members one time. Use no other tool. \
         Do not use the tool send. Then reply with the word done.";

    // -----------------------------------------------------------------------
    // The run
    // -----------------------------------------------------------------------

    /// The time limit of each step that waits for turns.
    const STEP_LIMIT: Duration = Duration::from_secs(300);

    /// The time limit of the whole run.
    const RUN_LIMIT: Duration = Duration::from_secs(25 * 60);

    /// The poll of the meter, the approvals and the processes.
    const POLL: Duration = Duration::from_millis(500);

    /// Stops each child of the core at the end of a failed test.
    struct ChildGuard {
        manager: Option<Arc<ProcessManager>>,
        seen: Arc<Mutex<Vec<ProcessIdentity>>>,
    }

    impl Drop for ChildGuard {
        fn drop(&mut self) {
            if let Some(manager) = &self.manager
                && !manager.live_children().is_empty()
            {
                manager.stop_all_blocking(Duration::from_secs(3));
            }
            let seen = self
                .seen
                .lock()
                .map(|seen| seen.clone())
                .unwrap_or_default();
            for identity in &seen {
                if platform::check(identity) == IdentityCheck::Same {
                    platform::signal(identity, ai_chatrooms::process::Signal::Kill);
                }
            }
        }
    }

    /// One step of the run, for the result table.
    pub(super) struct StepRecord {
        pub(super) name: &'static str,
        /// The length of the raw log at the start of the step.
        pub(super) log_start: u64,
        /// The turn rows of each member ID that started in the step.
        pub(super) rows: BTreeMap<MemberId, usize>,
    }

    struct Run<'a> {
        core: &'a Core,
        room: RoomId,
        /// The member ID of each name. The moderator after the Replace keeps
        /// its name.
        ids: BTreeMap<&'static str, MemberId>,
        /// Each member ID that the room had, with its name and its CLI.
        members: BTreeMap<MemberId, String>,
        cap: usize,
        recorder: Arc<Recorder>,
        seen: Arc<Mutex<Vec<ProcessIdentity>>>,
        sessions: BTreeSet<String>,
        steps: Vec<StepRecord>,
        log: PathBuf,
        deadline: Instant,
        step: &'static str,
        /// The tools of each approval request that the test answered.
        approvals: Vec<String>,
        /// The descendants of each Codex app-server that the poll saw.
        codex_children: HashSet<ProcessIdentity>,
        /// The steps in which the poll saw the helper `codex-code-mode-host`
        /// (design section 14).
        helper_steps: BTreeSet<&'static str>,
    }

    impl Run<'_> {
        /// The turn rows of each member of the room.
        async fn rows(&self) -> Result<BTreeMap<MemberId, Vec<TurnRow>>, String> {
            let mut all = BTreeMap::new();
            for member in self.members.keys() {
                let rows = self
                    .core
                    .store()
                    .supervisor()
                    .turns_of(member)
                    .await
                    .map_err(|error| format!("the meter cannot read the turns: {error}"))?;
                all.insert(member.clone(), rows);
            }
            Ok(all)
        }

        /// The turn rows that count in the cap: each row but a compaction.
        fn counted(rows: &BTreeMap<MemberId, Vec<TurnRow>>) -> usize {
            rows.values()
                .flatten()
                .filter(|row| row.trigger != TurnTrigger::Compact)
                .count()
        }

        /// The meter, the approvals, the processes and the session IDs.
        async fn poll(&mut self) -> Result<BTreeMap<MemberId, Vec<TurnRow>>, String> {
            if Instant::now() > self.deadline {
                return Err(format!("the run passed its limit of {RUN_LIMIT:?}"));
            }
            let rows = self.rows().await?;
            let counted = Self::counted(&rows);
            if counted > self.cap {
                return Err(format!(
                    "the meter: {counted} turn rows, over the cap {}",
                    self.cap
                ));
            }
            if let Ok(approvals) = list_approvals_with(self.core).await {
                for approval in approvals {
                    if approval.state != ApprovalState::Open || approval.room_id != self.room {
                        continue;
                    }
                    let subagent = self.step == "calls"
                        && approval.member_id == self.ids[IMPL]
                        && SUBAGENT_TOOLS.contains(&approval.tool.as_str());
                    let answer = if subagent {
                        ApprovalAnswer::AllowOnce
                    } else {
                        ApprovalAnswer::Deny {
                            reason: Some("A live test: use no other tool.".to_owned()),
                        }
                    };
                    self.approvals.push(format!(
                        "{} {}: {}",
                        self.step,
                        approval.tool,
                        if subagent { "allowed" } else { "denied" }
                    ));
                    let _ = answer_approval_with(self.core, approval.id, answer).await;
                }
            }
            if let Some(manager) = self.core.processes() {
                let mut seen = self.seen.lock().unwrap_or_else(PoisonError::into_inner);
                for child in manager.live_children() {
                    if !seen.contains(&child.leader) {
                        seen.push(child.leader);
                    }
                }
            }
            self.recorder.sample_open();
            for (_, provider, url) in self.recorder.slots() {
                let Some(process) = url.peer().bound() else {
                    continue;
                };
                if provider != CODEX {
                    continue;
                }
                for child in platform::descendants(&process.leader()) {
                    if self.codex_children.insert(child) && is_code_mode_host(child.pid) {
                        self.helper_steps.insert(self.step);
                    }
                }
            }
            for member in self.members.keys() {
                if let Ok(Some(session)) =
                    self.core.store().supervisor().open_session_of(member).await
                {
                    self.sessions.insert(session.vendor.0.clone());
                }
            }
            Ok(rows)
        }

        /// Starts a step: the reserve of its plan, the mark in the
        /// recorder, and the start of its part of the log.
        async fn begin(&mut self, name: &'static str) -> Result<(), String> {
            let rows = self.poll().await?;
            let counted = Self::counted(&rows);
            let plan = step_plan(name);
            if counted + plan > self.cap {
                return Err(format!(
                    "the reserve: {counted} turn rows and the step {name} plans {plan}, over the \
                     cap {}",
                    self.cap
                ));
            }
            self.step = name;
            self.recorder.set_step(name);
            // The step `start` holds the create: the log from its start and
            // each turn row of the new members.
            let start = name == "start";
            let log_start = if start {
                0
            } else {
                std::fs::metadata(&self.log).map_or(0, |meta| meta.len())
            };
            let before: BTreeMap<MemberId, usize> = rows
                .iter()
                .map(|(member, rows)| (member.clone(), if start { 0 } else { rows.len() }))
                .collect();
            self.steps.push(StepRecord {
                name,
                log_start,
                rows: before,
            });
            Ok(())
        }

        /// Ends a step: the turn rows that started in it.
        async fn end(&mut self) -> Result<(), String> {
            let rows = self.poll().await?;
            if let Some(step) = self.steps.last_mut() {
                for (member, rows) in &rows {
                    let before = step.rows.get(member).copied().unwrap_or(0);
                    step.rows
                        .insert(member.clone(), rows.len() - before.min(rows.len()));
                }
            }
            Ok(())
        }

        /// Waits until `done` holds for the rows and no turn runs.
        async fn wait(
            &mut self,
            what: &str,
            done: impl Fn(&BTreeMap<MemberId, Vec<TurnRow>>) -> bool,
        ) -> Result<(), String> {
            let limit = Instant::now() + STEP_LIMIT;
            loop {
                let rows = self.poll().await?;
                let running = rows
                    .values()
                    .flatten()
                    .any(|row| row.state == TurnState::Running);
                if done(&rows) && !running {
                    return Ok(());
                }
                if Instant::now() > limit {
                    return Err(format!("{what}: not done in {STEP_LIMIT:?}"));
                }
                tokio::time::sleep(POLL).await;
            }
        }

        /// Polls for `time` with no step of its own.
        async fn idle(&mut self, time: Duration) -> Result<(), String> {
            let end = Instant::now() + time;
            while Instant::now() < end {
                self.poll().await?;
                tokio::time::sleep(POLL).await;
            }
            Ok(())
        }

        async fn post(&self, to: &str, body: String) -> Result<(), String> {
            post_message_with(
                self.core,
                self.room.clone(),
                MessageDraft {
                    to: vec![to.to_owned()],
                    body,
                    kind: None,
                    reply_to: None,
                    urgent: false,
                },
            )
            .await
            .map(|_| ())
            .map_err(|error| format!("post to {to}: {error:?}"))
        }

        /// The ended turn rows of `member`, but compactions.
        fn ended(rows: &BTreeMap<MemberId, Vec<TurnRow>>, member: &MemberId) -> usize {
            rows.get(member).map_or(0, |rows| {
                rows.iter()
                    .filter(|row| {
                        row.state != TurnState::Running && row.trigger != TurnTrigger::Compact
                    })
                    .count()
            })
        }

        /// Each step of the plan.
        async fn steps(&mut self, codex_moderator: ModeratorSettings) -> Result<(), String> {
            let (impl_, rev, moderator) = (
                self.ids[IMPL].clone(),
                self.ids[REV].clone(),
                self.ids[MODERATOR].clone(),
            );
            self.begin("start").await?;
            self.wait("the first turns", |rows| {
                [&impl_, &rev, &moderator]
                    .iter()
                    .all(|member| Self::ended(rows, member) >= 1)
            })
            .await?;
            self.end().await?;

            self.begin("calls").await?;
            self.post(IMPL, CALLS_IMPL.to_owned()).await?;
            self.post(REV, CALLS_REV.to_owned()).await?;
            self.wait("the calls of impl and rev", |rows| {
                Self::ended(rows, &impl_) >= 2 && Self::ended(rows, &rev) >= 2
            })
            .await?;
            self.end().await?;

            self.begin("idle").await?;
            self.idle(IDLE_LIMIT + Duration::from_secs(5)).await?;
            self.end().await?;

            self.begin("compact").await?;
            tokio::time::timeout(
                STEP_LIMIT,
                compact_member_with(self.core, impl_.clone(), None),
            )
            .await
            .map_err(|_| format!("the compaction of impl: not done in {STEP_LIMIT:?}"))?
            .map_err(|error| format!("the compaction of impl: {error:?}"))?;
            // The end of the compaction: the room event `Compacted` (a
            // compaction of the human) or `CompactionFailed` of impl.
            let limit = Instant::now() + STEP_LIMIT;
            let compacted = loop {
                self.poll().await?;
                let events = read_room_events_with(self.core, self.room.clone(), None, None, None)
                    .await
                    .map(|events| {
                        events
                            .into_iter()
                            .map(|event| event.kind)
                            .collect::<Vec<_>>()
                    })
                    .unwrap_or_default();
                let end = events.iter().find_map(|kind| match kind {
                    RoomEventKind::Compacted {
                        member,
                        trigger: Some(ContextTrigger::Human),
                        ..
                    } if *member == impl_ => Some(true),
                    RoomEventKind::CompactionFailed { member, .. } if *member == impl_ => {
                        Some(false)
                    }
                    _ => None,
                });
                if let Some(end) = end {
                    break end;
                }
                if Instant::now() > limit {
                    return Err(format!("the compaction of impl: no end in {STEP_LIMIT:?}"));
                }
                tokio::time::sleep(POLL).await;
            };
            if !compacted {
                return Err(
                    "the compaction of impl failed (CompactionFailed): L1 cannot see a call \
                     after a compaction"
                        .to_owned(),
                );
            }
            self.wait("the compaction of impl", |_| true).await?;
            self.end().await?;

            self.begin("after-compact").await?;
            self.post(IMPL, AFTER_COMPACT.to_owned()).await?;
            self.wait("the call of impl after the compaction", |rows| {
                Self::ended(rows, &impl_) >= 3
            })
            .await?;
            self.end().await?;

            self.begin("replace").await?;
            let old_rows = self.rows().await?;
            let sessions_of = |rows: &BTreeMap<MemberId, Vec<TurnRow>>, member: &MemberId| {
                rows.get(member).map_or(0, |rows| {
                    rows.iter()
                        .map(|row| row.session.clone())
                        .collect::<BTreeSet<_>>()
                        .len()
                })
            };
            let view = set_moderator_with(
                self.core,
                self.room.clone(),
                NewModerator {
                    name: MODERATOR.to_owned(),
                    settings: codex_moderator,
                },
            )
            .await
            .map_err(|error| format!("the Replace of the moderator: {error:?}"))?;
            // The Replace keeps the member ID (as in live_m5); a new ID
            // also works.
            let new = view.id.clone();
            self.members.insert(new.clone(), MODERATOR.to_owned());
            self.ids.insert(MODERATOR, new.clone());
            let (ended_before, sessions_before) = if new == moderator {
                (Self::ended(&old_rows, &new), sessions_of(&old_rows, &new))
            } else {
                (0, 0)
            };
            // The first turn of the new session: a new session and one more
            // ended row of the moderator than before.
            let mut done = false;
            let limit = Instant::now() + STEP_LIMIT;
            while !done {
                let rows = self.poll().await?;
                let running = rows
                    .values()
                    .flatten()
                    .any(|row| row.state == TurnState::Running);
                done = Self::ended(&rows, &new) > ended_before
                    && sessions_of(&rows, &new) > sessions_before
                    && !running;
                if Instant::now() > limit {
                    return Err(format!(
                        "the first turn of the Codex moderator: not done in {STEP_LIMIT:?}"
                    ));
                }
                if !done {
                    tokio::time::sleep(POLL).await;
                }
            }
            self.end().await?;
            Ok(())
        }
    }

    /// The name of the helper of Codex that design section 14 names.
    const CODE_MODE_HOST: &str = "codex-code-mode-host";

    /// `true` when the process `pid` (a descendant of a Codex app-server of
    /// the test) runs the helper [`CODE_MODE_HOST`]. It reads the command
    /// name with `ps`; only the answer goes to the output, never the path.
    fn is_code_mode_host(pid: u32) -> bool {
        std::process::Command::new("ps")
            .args(["-o", "comm=", "-p", &pid.to_string()])
            .stdin(std::process::Stdio::null())
            .stderr(std::process::Stdio::null())
            .output()
            .is_ok_and(|output| {
                String::from_utf8_lossy(&output.stdout)
                    .trim()
                    .ends_with(CODE_MODE_HOST)
            })
    }

    /// The model and the effort of a member: the variable of its CLI, else
    /// the model of `moderatorDefault` of the catalog; the effort low.
    fn model_of(provider: &str, agent: bool) -> Option<(String, Effort)> {
        let suggestion = ai_chatrooms::catalog::builtin_entry(provider)
            .ok()?
            .moderator_default?;
        let effort = suggestion.effort.unwrap_or(Effort::Low);
        if agent
            && let Some(model) = std::env::var_os(model_var(provider))
                .and_then(|value| value.into_string().ok())
                .filter(|value| !value.is_empty())
        {
            return Some((model, Effort::Low));
        }
        Some((suggestion.model, effort))
    }

    fn agent(name: &str, provider: &str, model: Option<String>, effort: Effort) -> NewAgent {
        NewAgent {
            about: format!("The {name} agent of a live test."),
            name: name.to_owned(),
            role: "tester".to_owned(),
            provider: ProviderId::from(provider),
            model,
            effort: Some(effort),
            prompt: AGENT_PROMPT.to_owned(),
            is_moderator: false,
            worktree: true,
            permission_preset: PermissionPreset::EditWorktree,
            context_policy: None,
            compact_threshold: None,
        }
    }

    fn moderator(provider: &str, model: String, effort: Effort) -> ModeratorSettings {
        ModeratorSettings {
            about: "The moderator of a live test.".to_owned(),
            provider: ProviderId::from(provider),
            model: Some(model),
            effort: Some(effort),
            prompt: MODERATOR_PROMPT.to_owned(),
            context_policy: None,
            compact_threshold: None,
        }
    }

    /// The environment of a git command of the test: no user or system
    /// configuration, a fixed author, a ceiling above the repository.
    fn git(dir: &Path, args: &[&str]) -> bool {
        let ceiling = dir.parent().unwrap_or(dir);
        std::process::Command::new("git")
            .args(args)
            .current_dir(dir)
            .env("GIT_CONFIG_GLOBAL", "/dev/null")
            .env("GIT_CONFIG_NOSYSTEM", "1")
            .env("GIT_AUTHOR_NAME", "Live Test")
            .env("GIT_AUTHOR_EMAIL", "live@example.invalid")
            .env("GIT_COMMITTER_NAME", "Live Test")
            .env("GIT_COMMITTER_EMAIL", "live@example.invalid")
            .env("GIT_CEILING_DIRECTORIES", ceiling)
            .env_remove("ANTHROPIC_API_KEY")
            .env_remove("OPENAI_API_KEY")
            .stdin(std::process::Stdio::null())
            .output()
            .is_ok_and(|output| output.status.success())
    }

    /// A throwaway repository with one commit: the agents work in
    /// worktrees of it.
    fn repo() -> tempfile::TempDir {
        let repo = super::live_common::work_dir();
        std::fs::write(repo.path().join("README.md"), "A live test of L1.\n").unwrap();
        assert!(git(repo.path(), &["add", "README.md"]), "git add");
        assert!(
            git(
                repo.path(),
                &[
                    "-c",
                    "commit.gpgsign=false",
                    "commit",
                    "-q",
                    "--no-verify",
                    "-m",
                    "init"
                ]
            ),
            "the first commit of the test repository failed"
        );
        repo
    }

    /// The name of a member ID, for the output.
    fn name_of(members: &BTreeMap<MemberId, String>, id: &str) -> String {
        members
            .iter()
            .find(|(member, _)| member.0 == id)
            .map_or_else(|| "(unknown member)".to_owned(), |(_, name)| name.clone())
    }

    /// The CLI of the member `name` in the step `step`: the moderator runs
    /// on Claude Code until the Replace and on Codex from it.
    pub(super) fn cli_at(name: &str, step: &str) -> &'static str {
        let index = |of: &str| STEPS.iter().position(|(step, _)| *step == of);
        match name {
            IMPL => CLAUDE,
            REV => CODEX,
            _ if index(step) < index("replace") => CLAUDE,
            _ => CODEX,
        }
    }

    /// The test. Without `AICHATROOMS_LIVE_TESTS=1` it prints "skipped" and
    /// starts no process.
    #[allow(clippy::too_many_lines, reason = "One run, step by step, as live_m5.")]
    #[tokio::test(flavor = "multi_thread", worker_threads = 4)]
    async fn l1_turns() {
        const TEST: &str = "l1_turns";
        if !live(TEST) {
            return;
        }
        if !cfg!(target_os = "macos") {
            println!("skipped: {TEST} runs on macOS only (R1 is on only on macOS in v0.2.0)");
            return;
        }
        let cap = match cap_of(std::env::var_os(CAP_VAR)) {
            Ok(cap) => cap,
            Err(stop) => {
                println!("LIVE {TEST}: no process started: {stop}");
                panic!("{stop}");
            }
        };
        let _one = one_at_a_time(TEST);
        let started = Instant::now();
        result_heading(TEST);
        result(
            "plan",
            &format!(
                "{} turn rows and 1 compaction step (steps {STEPS:?}); the cap {cap}",
                plan()
            ),
        );
        let launch = Launch::of(std::env::var_os(WRAPPER_VAR));
        result("the launch", launch.label());
        let settings = SettingsFiles::snapshot();
        let state_files = SettingsFiles::snapshot_of(STATE_FILES);
        let data = tempfile::Builder::new()
            .prefix("aichatrooms-live-l1-")
            .tempdir()
            .unwrap();
        let temp = platform::canonicalize(data.path()).unwrap();
        let repo_dir = repo();
        let repo = platform::canonicalize(repo_dir.path()).unwrap();
        let log = temp.join("core.log");
        if let Err(stop) = start_raw_log(&log) {
            println!("LIVE {TEST}: no process started: {stop}");
            panic!("{stop}");
        }

        let recorder = Arc::new(Recorder::new(Box::new(RealOs)));
        let records = Arc::new(RawRecords::new(temp.join("records")));
        let factories: Vec<Arc<dyn DriverFactory>> = [CLAUDE, CODEX]
            .into_iter()
            .map(|id| {
                let entry = ai_chatrooms::catalog::builtin_entry(id).unwrap();
                let inner = if id == CLAUDE {
                    claude::factory::new_factory(entry)
                } else {
                    codex::factory::new_factory(entry)
                };
                Arc::new(Capture {
                    inner,
                    provider: id,
                    recorder: Arc::clone(&recorder),
                    records: RawRecords::for_launch(&records, launch, id),
                }) as Arc<dyn DriverFactory>
            })
            .collect();
        let core_dir = temp.join("core");
        std::fs::create_dir(&core_dir).unwrap();
        let sink = Arc::new(Sink::default());
        let config = CoreConfig::new(
            "live",
            "0",
            &core_dir,
            factories,
            Arc::clone(&sink) as Arc<dyn EventSink>,
            provider_options(&[]),
        )
        .with_bus_peer_lookup(Arc::clone(&recorder) as Arc<dyn PeerLookup>);
        let core = Core::start_with(config)
            .await
            .expect("the start of the core");
        let seen = Arc::new(Mutex::new(Vec::new()));
        let guard = ChildGuard {
            manager: core.processes().cloned(),
            seen: Arc::clone(&seen),
        };

        // The CLIs, the login and the models.
        let mut stopped: Option<String> = None;
        let mut versions = BTreeMap::new();
        for status in core.providers().statuses() {
            if !(status.usable && status.credential == CredentialState::Subscription) {
                stopped = Some(format!(
                    "{} is not usable on the subscription: missing flags {:?}, credential {:?}",
                    status.id, status.missing_flags, status.credential
                ));
            }
            if let ProviderInstall::Installed { version, .. } = &status.install {
                versions.insert(
                    status.id.as_str().to_owned(),
                    super::live_common::record::version_number(version),
                );
            }
        }
        result("CLI versions", &format!("{versions:?}"));
        let mut chosen = BTreeMap::new();
        if stopped.is_none() {
            for (provider, what, agent) in [
                (CLAUDE, "agent", true),
                (CODEX, "agent", true),
                (CLAUDE, "moderator", false),
                (CODEX, "moderator", false),
            ] {
                let Some((model, effort)) = model_of(provider, agent) else {
                    stopped = Some(format!(
                        "the catalog has no moderatorDefault for {provider}"
                    ));
                    break;
                };
                let list = list_models_with(&core, ProviderId::from(provider), false)
                    .await
                    .map(|list| list.models)
                    .unwrap_or_default();
                if !list.iter().any(|info| info.id == model) {
                    stopped = Some(format!(
                        "the {what} model of {provider} is not in the model list of the CLI"
                    ));
                    break;
                }
                chosen.insert(format!("{provider} {what}"), (model, effort));
            }
            result(
                "models",
                &format!(
                    "{:?}",
                    chosen
                        .iter()
                        .map(|(key, (model, effort))| format!("{key}: {model} {effort:?}"))
                        .collect::<Vec<_>>()
                ),
            );
        }

        // The room and the steps.
        let mut run = None;
        if stopped.is_none() {
            let pick = |key: &str| chosen[key].clone();
            let (claude_model, claude_effort) = pick("claude agent");
            let (codex_model, codex_effort) = pick("codex agent");
            let (claude_mod, claude_mod_effort) = pick("claude moderator");
            let spec = NewRoom {
                full_auto: false,
                name: "l1".to_owned(),
                brief: BRIEF.to_owned(),
                repo_path: repo.to_string_lossy().into_owned(),
                base_branch: None,
                settings: RoomSettings {
                    turn_budget: Some(DELIVERY_TURNS),
                    ..RoomSettings::default()
                },
                agents: vec![
                    agent(IMPL, CLAUDE, Some(claude_model), claude_effort),
                    agent(REV, CODEX, Some(codex_model), codex_effort),
                ],
                moderator: Some(NewModerator {
                    name: MODERATOR.to_owned(),
                    settings: moderator(CLAUDE, claude_mod, claude_mod_effort),
                }),
            };
            // The connections of the create belong to the step `start`.
            recorder.set_step("start");
            match create_room_with(&core, spec).await {
                Ok(snapshot) => {
                    let mut ids = BTreeMap::new();
                    let mut members = BTreeMap::new();
                    for name in [IMPL, REV, MODERATOR] {
                        let id = snapshot
                            .members
                            .iter()
                            .find(|member| member.name == name)
                            .map(|member| member.id.clone())
                            .unwrap();
                        ids.insert(name, id.clone());
                        members.insert(id, name.to_owned());
                    }
                    run = Some(Run {
                        core: &core,
                        room: snapshot.room.id.clone(),
                        ids,
                        members,
                        cap,
                        recorder: Arc::clone(&recorder),
                        seen: Arc::clone(&seen),
                        sessions: BTreeSet::new(),
                        steps: Vec::new(),
                        log: log.clone(),
                        deadline: started + RUN_LIMIT,
                        step: "create",
                        approvals: Vec::new(),
                        codex_children: HashSet::new(),
                        helper_steps: BTreeSet::new(),
                    });
                }
                Err(error) => stopped = Some(format!("create_room: {error:?}")),
            }
        }
        let mut members = BTreeMap::new();
        let mut steps = Vec::new();
        let mut sessions = BTreeSet::new();
        let mut approvals = Vec::new();
        let mut turn_rows = 0;
        if let Some(mut run) = run {
            let (codex_mod, codex_mod_effort) = chosen["codex moderator"].clone();
            if let Err(stop) = run
                .steps(moderator(CODEX, codex_mod, codex_mod_effort))
                .await
            {
                stopped = Some(stop);
            }
            // A turn that starts late (a CLI turn after a background task)
            // still counts.
            run.step = "end";
            recorder.set_step("end");
            if let Err(stop) = run.idle(Duration::from_secs(3)).await {
                stopped.get_or_insert(stop);
            }
            if let Ok(rows) = run.rows().await {
                turn_rows = Run::counted(&rows);
            }
            members = std::mem::take(&mut run.members);
            steps = std::mem::take(&mut run.steps);
            sessions = std::mem::take(&mut run.sessions);
            approvals = std::mem::take(&mut run.approvals);
            result(
                "codex-code-mode-host",
                &format!(
                    "{} descendants of the Codex app-server seen by the poll (each {POLL:?}); the \
                     helper seen in the steps {:?} (a helper that ends between two polls is not \
                     seen; a connection of it would show as the class child or other)",
                    run.codex_children.len(),
                    run.helper_steps
                ),
            );
        }
        if let Some(stop) = &stopped {
            result("the run stopped", stop);
        }

        // The end: shutdown, no process left.
        tokio::time::timeout(
            CORE_SHUTDOWN_LIMIT + Duration::from_secs(1),
            core.shutdown(),
        )
        .await
        .expect("the shutdown returns in its limit");
        let mut processes = seen.lock().unwrap().clone();
        processes.sort_by_key(|identity| identity.pid);
        processes.dedup();
        wait_gone(&processes).await;
        tokio::time::timeout(Duration::from_secs(30), core.abort())
            .await
            .expect("no task of the core is left after the shutdown");
        let left = core
            .processes()
            .map_or(0, |manager| manager.live_children().len());
        drop(guard);
        stop_raw_log();

        // The members calls of impl in the raw output of its Claude
        // processes, after the shutdown (each record is complete).
        let mut calls = RecordCalls::default();
        let ids = if launch == Launch::Wrapper {
            members
                .iter()
                .filter(|(_, name)| name.as_str() == IMPL)
                .collect()
        } else {
            Vec::new()
        };
        for (id, _) in ids {
            for record in records.of(id) {
                calls.records += 1;
                let (by_subagent, by_main) =
                    record_calls(&super::live_common::recorded_lines(&record));
                calls.by_subagent += by_subagent;
                calls.by_main += by_main;
            }
        }
        let raw_log = std::fs::read_to_string(&log).unwrap_or_default();
        let report = report(&Inputs {
            recorder: &recorder,
            members: &members,
            steps: &steps,
            raw: &raw_log,
            cap,
            turn_rows,
            calls: (launch == Launch::Wrapper).then_some(calls),
        });
        for (name, lines) in &report.blocks {
            result_block(name, lines);
        }
        let mut faults = report.faults;
        faults.extend(records.launch_faults(launch));
        if stopped.is_some() {
            faults.push("the run stopped before its end".to_owned());
        }
        result_block("the approval requests", &approvals);

        // The core log, as `finish_log_in` of live_common writes it: the
        // filter of the records, the scrub, and no session ID.
        let raw = std::fs::read_to_string(&log).unwrap_or_default();
        let scrubber = Scrubber::get();
        let token_lines: Vec<usize> = raw
            .lines()
            .enumerate()
            .filter(|(_, line)| scrubber.has_token(line))
            .map(|(index, _)| index + 1)
            .collect();
        if !token_lines.is_empty() {
            faults.push(format!(
                "the core log holds a bus token on the lines {token_lines:?}"
            ));
        }
        let mut text = scrubber.scrub(&filter_text(&raw));
        for session in &sessions {
            if session.len() >= 8 {
                text = text.replace(session.as_str(), "<session>");
            }
        }
        let leaks = scrubber.leaks(&text);
        if !leaks.is_empty() || scrubber.has_token(&text) {
            faults.push(format!(
                "the core log is not written: it still holds {leaks:?} after the scrub"
            ));
        } else if let Err(error) = std::fs::write(out_dir().join(format!("core-{TEST}.log")), text)
        {
            faults.push(format!("the core log cannot be written: {error}"));
        }

        if left > 0 {
            faults.push(format!("{left} processes left"));
        }
        if SettingsFiles::snapshot() != settings {
            faults.push("a settings file of a CLI changed".to_owned());
        }
        result(
            "processes and files",
            &format!(
                "{} processes seen, {left} left; the state files {:?} changed (the CLI writes \
                 them; not a failure)",
                processes.len(),
                state_files.changed()
            ),
        );
        let leaks = all_leaks();
        if !leaks.is_empty() {
            faults.push(format!("the output folder holds data to remove: {leaks:?}"));
        }
        result_block("the faults", &faults);
        drop(repo_dir);
        drop(data);
        println!(
            "LIVE {TEST}: the launch: {}; {turn_rows} turn rows of the cap {cap}; {:.0?}; {}",
            launch.label(),
            started.elapsed(),
            if faults.is_empty() { "PASS" } else { "FAIL" }
        );
        assert!(faults.is_empty(), "L1 failed: {faults:#?}");
    }

    /// The `members` calls of impl in the raw output of its Claude
    /// processes.
    #[derive(Debug, Clone, Copy, Default)]
    pub(super) struct RecordCalls {
        /// The calls of a subagent (a `parent_tool_use_id` of a subagent
        /// call of the main agent).
        pub(super) by_subagent: usize,
        /// The calls of the main agent.
        pub(super) by_main: usize,
        /// The count of the record files.
        pub(super) records: usize,
    }

    /// The `members` calls in the raw output of one Claude process: `(by a
    /// subagent, by the main agent)`. The subagent calls are the Agent or
    /// Task tool uses of the main agent.
    pub(super) fn record_calls(lines: &[serde_json::Value]) -> (usize, usize) {
        let subagents: Vec<String> = lines
            .iter()
            .filter(|line| line["type"] == "assistant" && line["parent_tool_use_id"].is_null())
            .filter_map(|line| line["message"]["content"].as_array())
            .flatten()
            .filter(|block| {
                block["type"] == "tool_use"
                    && block["name"]
                        .as_str()
                        .is_some_and(|name| SUBAGENT_TOOLS.contains(&name))
            })
            .filter_map(|block| block["id"].as_str().map(str::to_owned))
            .collect();
        super::members_calls(lines, &subagents)
    }

    /// The inputs of the end checks.
    pub(super) struct Inputs<'a> {
        pub(super) recorder: &'a Recorder,
        pub(super) members: &'a BTreeMap<MemberId, String>,
        pub(super) steps: &'a [StepRecord],
        /// The raw core log.
        pub(super) raw: &'a str,
        pub(super) cap: usize,
        pub(super) turn_rows: usize,
        /// The calls in the raw records; `None` with the product launch (no
        /// raw record).
        pub(super) calls: Option<RecordCalls>,
    }

    /// The result of the end checks: the blocks of `results.md` and the
    /// faults of the pass rule.
    pub(super) struct Report {
        pub(super) blocks: Vec<(String, Vec<String>)>,
        pub(super) faults: Vec<String>,
    }

    /// The tables of `results.md` and the faults of the pass rule. It reads
    /// no file and writes nothing, so that a dry test can run it.
    pub(super) fn report(inputs: &Inputs<'_>) -> Report {
        let Inputs {
            recorder,
            members,
            steps,
            raw,
            cap,
            turn_rows,
            calls,
        } = *inputs;
        let mut faults = Vec::new();
        let mut blocks = Vec::new();
        let all = log_facts(raw);
        let lookups = recorder.lookups();
        let slots = recorder.slots();
        // The CLI of each leader.
        let mut cli_of: HashMap<ProcessIdentity, &str> = HashMap::new();
        for (_, provider, url) in &slots {
            if let Some(process) = url.peer().bound() {
                cli_of.insert(
                    process.leader(),
                    if provider == CLAUDE { CLAUDE } else { CODEX },
                );
            }
        }

        // The table of the steps.
        let mut lines = vec![
            "| Step | CLI | Connections | Owner class | Refusals | Turn rows |".to_owned(),
            "| --- | --- | --- | --- | --- | --- |".to_owned(),
        ];
        // The facts of the log part of each step.
        let parts: Vec<LogFacts> = steps
            .iter()
            .enumerate()
            .map(|(index, step)| {
                let end = steps.get(index + 1).map_or(raw.len(), |next| {
                    usize::try_from(next.log_start).unwrap_or(raw.len())
                });
                let start = usize::try_from(step.log_start).unwrap_or(0).min(end);
                log_facts(raw.get(start..end).unwrap_or(""))
            })
            .collect();
        let cli_of_id = |id: &str, step: &str| cli_at(&name_of(members, id), step);
        for (step, facts) in steps.iter().zip(&parts) {
            for cli in [CLAUDE, CODEX] {
                let of_step: Vec<&Lookup> = lookups
                    .iter()
                    .filter(|lookup| {
                        lookup.step == step.name
                            && lookup.primary
                            && lookup
                                .leader
                                .is_some_and(|leader| cli_of.get(&leader) == Some(&cli))
                    })
                    .collect();
                let classes: BTreeSet<&str> = of_step
                    .iter()
                    .map(|lookup| match lookup.answer {
                        Answer::Owner(class) => class.label(),
                        Answer::NoOwner => "no owner",
                        Answer::Error => "lookup error",
                    })
                    .collect();
                let refusals = facts
                    .refusals
                    .iter()
                    .filter(|refusal| refusal.source == Source::Bus)
                    .filter(|refusal| {
                        refusal
                            .member
                            .as_deref()
                            .is_none_or(|id| cli_of_id(id, step.name) == cli)
                    })
                    .count();
                let rows: usize = step
                    .rows
                    .iter()
                    .filter(|(member, _)| cli_of_id(&member.0, step.name) == cli)
                    .map(|(_, rows)| rows)
                    .sum();
                lines.push(format!(
                    "| {} | {cli} | {} | {} | {refusals} | {rows} |",
                    step.name,
                    of_step.len(),
                    if classes.is_empty() {
                        "-".to_owned()
                    } else {
                        classes.into_iter().collect::<Vec<_>>().join(", ")
                    },
                ));
            }
        }
        blocks.push(("the steps".to_owned(), lines));

        // The table of the slots.
        let mut lines = vec![
            "| Member | CLI | Bound | Learned | Sealed | refused() | Process |".to_owned(),
            "| --- | --- | --- | --- | --- | --- | --- |".to_owned(),
        ];
        let mut process_names: Vec<ProcessIdentity> = Vec::new();
        for (member, provider, url) in &slots {
            let name = name_of(members, &member.0);
            let peer = url.peer();
            let refused = peer.refused();
            if refused {
                faults.push(format!("the slot of {name} has the refused mark"));
            }
            let Some(process) = peer.bound() else {
                faults.push(format!("the slot of {name} has no bound process"));
                lines.push(format!(
                    "| {name} | {provider} | no | - | - | {refused} | - |"
                ));
                continue;
            };
            let leader = process.leader();
            if !process_names.contains(&leader) {
                process_names.push(leader);
            }
            let number = process_names
                .iter()
                .position(|known| *known == leader)
                .map_or(0, |index| index + 1);
            let learned = match process.state() {
                PeerState::Bound(identity) if identity == leader => "leader",
                PeerState::Bound(_) => "child of the leader",
                PeerState::Learning => "nothing (learning)",
            };
            if matches!(process.state(), PeerState::Learning) {
                faults.push(format!("the record of {name} learned no process"));
            }
            if !process.is_sealed() {
                faults.push(format!("the record of {name} is not sealed"));
            }
            lines.push(format!(
                "| {name} | {provider} | yes | {learned} | {} | {refused} | {provider} process \
                 {number} |",
                process.is_sealed()
            ));
        }
        blocks.push(("the bind slots".to_owned(), lines));

        // The table of the CLI processes.
        let mut lines = vec![
            "| Process | Members | Connections | Owner classes | Peak open (sampled) | Spawn to \
             first connection |"
                .to_owned(),
            "| --- | --- | --- | --- | --- | --- |".to_owned(),
        ];
        for (index, leader) in process_names.iter().enumerate() {
            let cli = cli_of.get(leader).copied().unwrap_or("?");
            let names: Vec<String> = slots
                .iter()
                .filter(|(_, _, url)| {
                    url.peer()
                        .bound()
                        .is_some_and(|process| process.leader() == *leader)
                })
                .map(|(member, _, _)| name_of(members, &member.0))
                .collect();
            let of_process: Vec<&Lookup> = lookups
                .iter()
                .filter(|lookup| lookup.primary && lookup.leader == Some(*leader))
                .collect();
            let classes: BTreeSet<&str> = of_process
                .iter()
                .map(|lookup| match lookup.answer {
                    Answer::Owner(class) => class.label(),
                    Answer::NoOwner => "no owner",
                    Answer::Error => "lookup error",
                })
                .collect();
            // A fact, not a pass condition (review of PR #615, P3-4):
            // MAX_PEER_PENDING limits the requests of one token in the peer
            // steps, not the open sockets of a process.
            let peak = recorder.peak(*leader);
            if of_process.is_empty() {
                faults.push(format!(
                    "{cli} process {} ({}): no checked connection",
                    index + 1,
                    names.join(", ")
                ));
            }
            lines.push(format!(
                "| {cli} process {} | {} | {} | {} | {peak} | {} |",
                index + 1,
                names.join(", "),
                of_process.len(),
                classes.into_iter().collect::<Vec<_>>().join(", "),
                recorder
                    .first_connection(*leader)
                    .map_or_else(|| "-".to_owned(), |time| format!("{} ms", time.as_millis())),
            ));
        }
        blocks.push(("the CLI processes".to_owned(), lines));

        // The pass rule.
        for lookup in &lookups {
            match lookup.answer {
                Answer::Owner(OwnerClass::Other) if lookup.primary => faults.push(format!(
                    "step {}: a passing lookup with an owner of the class other",
                    lookup.step
                )),
                Answer::NoOwner | Answer::Error if lookup.primary => faults.push(format!(
                    "step {}: a lookup with {:?}: the bus refused the connection",
                    lookup.step, lookup.answer
                )),
                _ => {}
            }
            if lookup.leader.is_none() {
                faults.push(format!(
                    "step {}: a lookup for no known CLI process",
                    lookup.step
                ));
            }
        }
        for refusal in &all.refusals {
            faults.push(refusal.describe(&|id| name_of(members, id)));
        }
        if all.bus_lines == 0 {
            faults.push("the log has no line of the bus: the log check saw nothing".to_owned());
        }
        // The calls of the plan.
        // The successful `members` calls of the member `name` while it ran
        // on `cli`, from the log part of each step.
        let calls_of = |name: &str, cli: &str| -> usize {
            steps
                .iter()
                .zip(&parts)
                .filter(|(step, _)| cli_at(name, step.name) == cli)
                .map(|(_, facts)| {
                    members
                        .iter()
                        .filter(|(_, member)| member.as_str() == name)
                        .map(|(id, _)| facts.members_ok.get(&id.0).copied().unwrap_or(0))
                        .sum::<usize>()
                })
                .sum()
        };
        let impl_calls = calls_of(IMPL, CLAUDE);
        let rev_calls = calls_of(REV, CODEX);
        let launch = if calls.is_some() {
            Launch::Wrapper
        } else {
            Launch::Product
        };
        let mut lines = vec![
            format!("the launch: {}", launch.label()),
            format!(
                "impl: {impl_calls} successful members calls (planned 3: the call, the \
                 subagent, the call after the compaction)"
            ),
            format!("rev: {rev_calls} successful members calls (planned 1)"),
            format!(
                "the moderators: {} and {} bus calls (the first turn text asks for none)",
                calls_of(MODERATOR, CLAUDE),
                calls_of(MODERATOR, CODEX)
            ),
            format!(
                "the idle connections that the bus closed: {}",
                all.idle_closes
            ),
            format!(
                "the requests with a live token and a method other than POST (the GET of \
                 Codex): {:?}",
                all.gets
                    .iter()
                    .map(|(id, count)| format!("{}: {count}", name_of(members, id)))
                    .collect::<Vec<_>>()
            ),
            format!(
                "the requests with no live token (the metadata paths of Codex): {}",
                all.no_token
            ),
            format!("{turn_rows} turn rows of the cap {cap}"),
            calls.map_or_else(
                || {
                    "subagent call: not checked (no raw record in this run; the check is the \
                     count of successful bus calls of impl)"
                        .to_owned()
                },
                |calls| {
                    format!(
                        "subagent call: {} ({} members calls of a Claude subagent of impl and {} \
                         of its main agent, in {} raw records of its Claude processes)",
                        if calls.by_subagent > 0 {
                            "seen"
                        } else {
                            "not seen"
                        },
                        calls.by_subagent,
                        calls.by_main,
                        calls.records
                    )
                },
            ),
            format!(
                "the peak of the open connections of one CLI process (sampled each {POLL:?}): a \
                 fact, not a pass condition; MAX_PEER_PENDING ({MAX_PEER_PENDING}) limits the \
                 requests of one token in the peer steps, not the open sockets"
            ),
        ];
        // The idle close, then a new connection of impl after it.
        let impl_leaders: HashSet<ProcessIdentity> = slots
            .iter()
            .filter(|(member, _, _)| members.get(member).is_some_and(|name| name == IMPL))
            .filter_map(|(_, _, url)| url.peer().bound().map(|process| process.leader()))
            .collect();
        let reconnect = lookups.iter().any(|lookup| {
            lookup.step == "after-compact"
                && lookup.primary
                && lookup
                    .leader
                    .is_some_and(|leader| impl_leaders.contains(&leader))
        });
        lines.push(format!(
            "a new connection of impl after the idle time and the compaction: {}",
            if reconnect { "yes" } else { "no" }
        ));
        // The Codex moderator on the app-server of rev.
        let leader_of = |name: &str, cli: &str| -> Option<ProcessIdentity> {
            slots
                .iter()
                .filter(|(member, provider, _)| {
                    provider == cli && members.get(member).is_some_and(|n| n == name)
                })
                .find_map(|(_, _, url)| url.peer().bound().map(|process| process.leader()))
        };
        let same =
            leader_of(REV, CODEX).is_some() && leader_of(REV, CODEX) == leader_of(MODERATOR, CODEX);
        lines.push(format!(
            "the Codex moderator on the app-server of rev (a second thread on one app-server): {}",
            if same { "yes" } else { "no" }
        ));
        blocks.push(("the facts".to_owned(), lines));
        if !same {
            faults.push(
                "the Codex moderator did not run on the app-server of rev: L1 did not see a \
                 second thread on one app-server"
                    .to_owned(),
            );
        }
        let replace_codex = lookups.iter().any(|lookup| {
            lookup.step == "replace"
                && lookup.primary
                && lookup.leader.is_some()
                && lookup.leader == leader_of(MODERATOR, CODEX)
        });
        if !replace_codex {
            faults.push(
                "no checked connection of the Codex app-server in the step replace: L1 did not \
                 see the check of the Codex moderator"
                    .to_owned(),
            );
        }
        if impl_calls < 3 {
            faults.push(format!(
                "impl made {impl_calls} successful members calls of the 3 of the plan: L1 did \
                 not see each case"
            ));
        }
        if rev_calls < 1 {
            faults.push("rev made no successful members call: L1 did not see it".to_owned());
        }
        // With the product launch no raw record exists: the count of the
        // successful bus calls of impl above is the check.
        let Some(calls) = calls else {
            return Report { blocks, faults };
        };
        if calls.by_subagent == 0 {
            faults.push(
                "no members call of a Claude subagent of impl in the raw output of the CLI: L1 \
                 did not see a call from a subagent"
                    .to_owned(),
            );
        }
        // Review of PR #615 (verify round 2, P3-2): the raw output counts
        // tool uses. A call that the CLI blocked before the bus counts there,
        // so each one must also be a successful call on the bus.
        let raw_calls = calls.by_subagent + calls.by_main;
        if impl_calls < raw_calls {
            faults.push(format!(
                "impl made {impl_calls} successful members calls on the bus, fewer than the \
                 {raw_calls} members calls in the raw output of the CLI ({} of a subagent, {} of \
                 the main agent): a call did not reach the bus or failed",
                calls.by_subagent, calls.by_main
            ));
        }
        if calls.by_main < 2 {
            faults.push(format!(
                "the main agent of impl made {} members calls in the raw output of the CLI, of \
                 the 2 of the plan (the step calls and the step after-compact)",
                calls.by_main
            ));
        }
        Report { blocks, faults }
    }
}

/// The dry tests of L1: the cap, the recorder with a fake OS, and the
/// parse of the log lines. They start no process and run in CI.
mod l1_dry {
    use std::collections::HashMap;
    use std::ffi::OsString;
    use std::net::{Ipv4Addr, SocketAddrV4};
    use std::sync::{Arc, Mutex};

    use std::collections::BTreeMap;
    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::time::Duration;

    use super::l1::{
        Answer, CAP_VAR, HARD_CAP, Inputs, Launch, MARGIN, Os, OwnerClass, RUN_CAP, RawRecords,
        RecordCalls, Recorder, STEPS, StepRecord, cap_of, cli_at, log_facts, plan, record_calls,
        report,
    };
    use super::live_common::refusals::{PEER_REFUSED_TEXT, REFUSAL_TEXT, Source, field};
    use ai_chatrooms::bus_mcp::PeerLookup as _;
    use ai_chatrooms::drivers::{BusUrl, PeerProcess};
    use ai_chatrooms::model::MemberId;
    use ai_chatrooms::process::{ProcessFacts, ProcessIdentity};
    use serde_json::json;

    const LEADER: ProcessIdentity = ProcessIdentity {
        pid: 100,
        started_at_us: 1_000_000,
    };
    const CHILD: ProcessIdentity = ProcessIdentity {
        pid: 101,
        started_at_us: 2_000_000,
    };
    const OTHER: ProcessIdentity = ProcessIdentity {
        pid: 200,
        started_at_us: 500_000,
    };
    const LEADER2: ProcessIdentity = ProcessIdentity {
        pid: 300,
        started_at_us: 3_000_000,
    };
    const CHILD2: ProcessIdentity = ProcessIdentity {
        pid: 301,
        started_at_us: 4_000_000,
    };
    const LEADER3: ProcessIdentity = ProcessIdentity {
        pid: 400,
        started_at_us: 5_000_000,
    };

    fn facts(identity: ProcessIdentity, ppid: u32) -> ProcessFacts {
        ProcessFacts {
            pid: identity.pid,
            ppid,
            pgid: identity.pid,
            started_at_us: identity.started_at_us,
        }
    }

    /// A fake OS: the owner of each client end, and a count of the reads.
    struct FakeOs {
        held: Held,
        reads: Arc<AtomicUsize>,
    }

    impl Os for FakeOs {
        fn owner(
            &self,
            candidates: &[ProcessIdentity],
            client: SocketAddrV4,
            _server: SocketAddrV4,
        ) -> std::io::Result<Option<ProcessIdentity>> {
            self.reads.fetch_add(1, Ordering::SeqCst);
            Ok(self
                .held
                .lock()
                .unwrap()
                .get(&client)
                .copied()
                .filter(|owner| candidates.contains(owner)))
        }

        fn now_us(&self) -> Option<i64> {
            Some(LEADER.started_at_us + 1_500)
        }
    }

    fn port(port: u16) -> SocketAddrV4 {
        SocketAddrV4::new(Ipv4Addr::LOCALHOST, port)
    }

    const SERVER: SocketAddrV4 = SocketAddrV4::new(Ipv4Addr::LOCALHOST, 9000);

    /// The owner of each client end of the fake OS.
    type Held = Arc<Mutex<HashMap<SocketAddrV4, ProcessIdentity>>>;

    struct Rig {
        recorder: Recorder,
        held: Held,
        reads: Arc<AtomicUsize>,
        first: Arc<PeerProcess>,
        second: Arc<PeerProcess>,
    }

    fn fake_recorder() -> (Recorder, Held, Arc<AtomicUsize>) {
        let held = Arc::new(Mutex::new(HashMap::new()));
        let reads = Arc::new(AtomicUsize::new(0));
        let recorder = Recorder::new(Box::new(FakeOs {
            held: Arc::clone(&held),
            reads: Arc::clone(&reads),
        }));
        (recorder, held, reads)
    }

    /// Two CLI processes: `LEADER` (with the child `CHILD`) for the member
    /// `a`, and `LEADER2` (with the child `CHILD2`) for the member `b`.
    fn rig() -> Rig {
        let (recorder, held, reads) = fake_recorder();
        let first = PeerProcess::new(LEADER);
        let second = PeerProcess::new(LEADER2);
        for (member, process) in [("a", &first), ("b", &second)] {
            let url = BusUrl::new(format!("http://127.0.0.1:9000/mcp/{member}"));
            url.peer().bind(Arc::clone(process)).unwrap();
            recorder.add_slot(MemberId(member.to_owned()), "claude", url);
        }
        Rig {
            recorder,
            held,
            reads,
            first,
            second,
        }
    }

    #[test]
    fn the_cap_needs_the_variable_and_a_value_in_the_range() {
        assert_eq!(plan(), 7, "the plan of the docs: {STEPS:?}");
        assert_eq!(
            RUN_CAP,
            plan() + MARGIN,
            "the cap of the docs: the plan and the margin"
        );
        let stop = cap_of(None).unwrap_err();
        assert!(stop.contains(CAP_VAR) && stop.contains("7"), "{stop}");
        assert!(cap_of(Some(OsString::new())).is_err());
        assert_eq!(cap_of(Some(OsString::from("8"))), Ok(plan() + MARGIN));
        assert_eq!(cap_of(Some(OsString::from("7"))), Ok(7));
        assert_eq!(cap_of(Some(OsString::from("9"))), Ok(HARD_CAP));
        assert!(cap_of(Some(OsString::from("6"))).is_err());
        assert!(cap_of(Some(OsString::from("10"))).is_err());
        assert!(cap_of(Some(OsString::from("eight"))).is_err());
    }

    /// The recording wrapper of the Claude processes of L1 runs `bash -p`:
    /// it runs no `BASH_ENV` file, and the environment passes to the CLI
    /// (review of PR #615, verify round 2, P3-3). The CLI here is `env`.
    #[cfg(unix)]
    #[test]
    fn the_recording_wrapper_runs_no_bash_env_file() {
        let dir = tempfile::tempdir().unwrap();
        let env_file = dir.path().join("env.sh");
        std::fs::write(&env_file, "export ADDED_BY_BASH_ENV=1\n").unwrap();
        let (script, record) =
            super::live_common::recorder(dir.path(), std::path::Path::new("/usr/bin/env"));
        let text = std::fs::read_to_string(&script).unwrap();
        assert!(text.starts_with("#!/bin/bash -p\n"), "{text}");
        let out = std::process::Command::new(&script)
            .env_clear()
            .env("PATH", "/usr/bin:/bin")
            .env("KEEP", "1")
            .env("BASH_ENV", &env_file)
            .output()
            .unwrap();
        assert!(out.status.success());
        let printed = String::from_utf8(out.stdout).unwrap();
        assert!(printed.lines().any(|line| line == "KEEP=1"), "{printed}");
        assert!(!printed.contains("ADDED_BY_BASH_ENV"), "{printed}");
        assert_eq!(std::fs::read_to_string(&record).unwrap(), printed);
    }

    /// `AICHATROOMS_LIVE_IDENTITY_WRAPPER=off` starts each CLI exactly as
    /// the product does: the driver gets the real CLI path, and no wrapper
    /// script is written. Each other value keeps the wrapper for Claude Code.
    #[test]
    fn the_launch_off_gives_the_real_cli_to_the_driver() {
        use super::l1::WRAPPER_VAR;
        assert_eq!(WRAPPER_VAR, "AICHATROOMS_LIVE_IDENTITY_WRAPPER");
        assert_eq!(Launch::of(Some(OsString::from("off"))), Launch::Product);
        assert_eq!(Launch::of(None), Launch::Wrapper);
        assert_eq!(Launch::of(Some(OsString::from("on"))), Launch::Wrapper);
        assert_eq!(Launch::of(Some(OsString::from("OFF"))), Launch::Wrapper);
        assert_eq!(Launch::of(Some(OsString::new())), Launch::Wrapper);
        assert_eq!(Launch::Product.label(), "the product launch, no wrapper");
        assert_eq!(Launch::Wrapper.label(), "through the recording wrapper");

        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().join("records");
        let records = Arc::new(RawRecords::new(root.clone()));
        let real = std::path::Path::new("/opt/cli/claude");
        let member = MemberId("m-impl".to_owned());
        // Off: no records for either CLI, the real path, no file.
        for provider in ["claude", "codex"] {
            let chosen = RawRecords::for_launch(&records, Launch::Product, provider);
            assert!(chosen.is_none());
            assert_eq!(RawRecords::program(chosen.as_deref(), &member, real), real);
        }
        assert!(!root.exists(), "no wrapper script with the product launch");
        assert_eq!(records.launch_faults(Launch::Product), Vec::<String>::new());
        // The wrapper launch: Claude Code only.
        let codex = RawRecords::for_launch(&records, Launch::Wrapper, "codex");
        assert_eq!(RawRecords::program(codex.as_deref(), &member, real), real);
        let claude = RawRecords::for_launch(&records, Launch::Wrapper, "claude");
        let script = RawRecords::program(claude.as_deref(), &member, real);
        assert_ne!(script, real);
        assert!(script.starts_with(&root));
        // A wrapper record in a run of the product launch is a fault.
        assert_eq!(records.launch_faults(Launch::Wrapper), Vec::<String>::new());
        let faults = records.launch_faults(Launch::Product);
        assert_eq!(faults.len(), 1, "{faults:?}");
        assert!(faults[0].contains("1 wrapper records"), "{faults:?}");
        assert!(
            std::fs::read_to_string(&script)
                .unwrap()
                .starts_with("#!/bin/bash -p\n")
        );
    }

    #[test]
    fn the_moderator_is_on_claude_until_the_replace() {
        assert_eq!(cli_at("impl", "replace"), "claude");
        assert_eq!(cli_at("rev", "start"), "codex");
        assert_eq!(cli_at("moderator", "start"), "claude");
        assert_eq!(cli_at("moderator", "after-compact"), "claude");
        assert_eq!(cli_at("moderator", "replace"), "codex");
    }

    #[test]
    fn the_recorder_gives_the_answer_of_the_os_and_records_the_class() {
        let rig = rig();
        rig.recorder.set_step("start");
        rig.held.lock().unwrap().insert(port(1), LEADER);
        rig.held.lock().unwrap().insert(port(2), CHILD2);
        // The lookups of step 5 while the records learn.
        let answer = rig.recorder.owner(&[LEADER, CHILD], port(1), SERVER);
        assert_eq!(answer.unwrap(), Some(LEADER));
        let answer = rig.recorder.owner(&[LEADER2, CHILD2], port(2), SERVER);
        assert_eq!(answer.unwrap(), Some(CHILD2));
        rig.first
            .learn(LEADER, &[facts(LEADER, 1), facts(CHILD, LEADER.pid)]);
        rig.first.seal();
        rig.second
            .learn(CHILD2, &[facts(LEADER2, 1), facts(CHILD2, LEADER2.pid)]);
        // A lookup with no owner: the bus refuses.
        rig.recorder.set_step("calls");
        let answer = rig.recorder.owner(&[LEADER], port(3), SERVER);
        assert_eq!(answer.unwrap(), None);
        // A lookup for the class of a refusal (each process of the system):
        // not of step 5.
        rig.held.lock().unwrap().insert(port(3), OTHER);
        let _ = rig
            .recorder
            .owner(&[OTHER, LEADER2, CHILD2], port(3), SERVER);
        // A lookup of a process that no slot holds.
        let _ = rig.recorder.owner(&[OTHER], port(3), SERVER);
        // The recorder reads the OS one time in each lookup of the bus: the
        // lookup itself, nothing more (review of PR #615, P3-5).
        assert_eq!(rig.reads.load(Ordering::SeqCst), 5);

        let lookups = rig.recorder.lookups();
        assert_eq!(lookups.len(), 5);
        assert_eq!(lookups[0].step, "start");
        assert_eq!(lookups[0].leader, Some(LEADER));
        assert!(lookups[0].primary);
        assert_eq!(lookups[0].answer, Answer::Owner(OwnerClass::Leader));
        assert_eq!(lookups[1].leader, Some(LEADER2));
        assert_eq!(lookups[1].answer, Answer::Owner(OwnerClass::Child));
        assert_eq!(lookups[2].step, "calls");
        assert!(lookups[2].primary, "the bound identity alone is step 5");
        assert_eq!(lookups[2].answer, Answer::NoOwner);
        assert_eq!(lookups[3].leader, Some(LEADER2));
        assert!(!lookups[3].primary);
        assert_eq!(lookups[4].leader, None);
        // The fake clock reads 1.5 ms after the start of LEADER.
        assert_eq!(
            rig.recorder.first_connection(LEADER),
            Some(Duration::from_micros(1_500))
        );
        assert_eq!(rig.recorder.first_connection(OTHER), None);
    }

    #[test]
    fn the_class_other_is_a_process_outside_the_tree() {
        let rig = rig();
        // A fake answer of the OS that names a process that is not a
        // candidate: the recorder reports its class, never its pid.
        struct Wrong;
        impl Os for Wrong {
            fn owner(
                &self,
                _candidates: &[ProcessIdentity],
                _client: SocketAddrV4,
                _server: SocketAddrV4,
            ) -> std::io::Result<Option<ProcessIdentity>> {
                Ok(Some(OTHER))
            }
            fn now_us(&self) -> Option<i64> {
                None
            }
        }
        let recorder = Recorder::new(Box::new(Wrong));
        let url = BusUrl::new("http://127.0.0.1:9000/mcp/c".to_owned());
        url.peer().bind(Arc::clone(&rig.first)).unwrap();
        recorder.add_slot(MemberId("c".to_owned()), "codex", url);
        let _ = recorder.owner(&[LEADER, CHILD], port(5), SERVER);
        let lookups = recorder.lookups();
        assert_eq!(lookups[0].answer, Answer::Owner(OwnerClass::Other));
        assert_eq!(OwnerClass::Other.label(), "other");
    }

    #[test]
    fn the_sample_counts_the_connections_that_are_still_open() {
        let rig = rig();
        rig.recorder.set_step("calls");
        let open = |clients: std::ops::Range<u16>| {
            for client in clients {
                rig.held.lock().unwrap().insert(port(client), LEADER);
                let _ = rig.recorder.owner(&[LEADER, CHILD], port(client), SERVER);
            }
        };
        open(10..14);
        rig.recorder.sample_open();
        assert_eq!(rig.recorder.peak(LEADER), 4);
        // Two connections close and one opens: 3 are open, the peak stays.
        rig.held.lock().unwrap().remove(&port(10));
        rig.held.lock().unwrap().remove(&port(11));
        open(14..15);
        rig.recorder.sample_open();
        assert_eq!(rig.recorder.peak(LEADER), 4);
        // Three more close and five open: a closed one does not count again.
        for client in 12..15 {
            rig.held.lock().unwrap().remove(&port(client));
        }
        open(15..20);
        rig.recorder.sample_open();
        assert_eq!(rig.recorder.peak(LEADER), 5);
        assert_eq!(rig.recorder.peak(LEADER2), 0);
    }

    /// The raw output of a Claude process: a call of the main agent, a
    /// subagent call, and a call of the subagent (review of PR #615, P2-2).
    #[test]
    fn the_raw_record_tells_the_subagent_from_the_main_agent() {
        let call = |parent: serde_json::Value, id: &str, name: &str| {
            json!({"type": "assistant", "parent_tool_use_id": parent,
                "message": {"content": [{"type": "tool_use", "id": id, "name": name}]}})
        };
        let lines = [
            call(json!(null), "toolu_main", "mcp__room__members"),
            call(json!(null), "toolu_task", "Agent"),
            call(json!("toolu_task"), "toolu_sub", "mcp__room__members"),
            call(json!("toolu_other"), "toolu_x", "mcp__room__members"),
            call(json!(null), "toolu_after", "mcp__room__members"),
        ];
        assert_eq!(record_calls(&lines), (1, 2));
        assert_eq!(record_calls(&lines[..1]), (0, 1));
        assert_eq!(record_calls(&[]), (0, 0));
    }

    /// The changes of a clean run for one case of the end checks.
    #[derive(Default)]
    struct Change {
        refusal: bool,
        unsealed: bool,
        other: bool,
        no_replace: bool,
        no_subagent: bool,
        few_calls: bool,
        few_main: bool,
        extra_main: bool,
        /// The product launch: no raw record.
        product: bool,
    }

    /// The faults of the end checks of a run that the fake OS makes: a clean
    /// run of the plan, with the change `change` (review of PR #615, P3-3).
    fn faults_of(change: &Change) -> Vec<String> {
        let (recorder, held, _reads) = fake_recorder();
        let process = |leader: ProcessIdentity| {
            let process = PeerProcess::new(leader);
            process.learn(leader, &[facts(leader, 1)]);
            process.seal();
            process
        };
        let (claude, codex, claude_moderator) =
            (process(LEADER), process(LEADER2), process(LEADER3));
        let unsealed = PeerProcess::new(LEADER);
        let mut members = BTreeMap::new();
        for (id, provider, process) in [
            (
                "m-impl",
                "claude",
                if change.unsealed { &unsealed } else { &claude },
            ),
            ("m-mod", "claude", &claude_moderator),
            ("m-rev", "codex", &codex),
            ("m-mod", "codex", &codex),
        ] {
            let url = BusUrl::new(format!("http://127.0.0.1:9000/mcp/{id}-{provider}"));
            url.peer().bind(Arc::clone(process)).unwrap();
            recorder.add_slot(MemberId(id.to_owned()), provider, url);
        }
        for (id, name) in [("m-impl", "impl"), ("m-mod", "moderator"), ("m-rev", "rev")] {
            members.insert(MemberId(id.to_owned()), name.to_owned());
        }
        let mut client = 0;
        let mut connect = |step: &str, candidates: &[ProcessIdentity], owner: ProcessIdentity| {
            client += 1;
            recorder.set_step(step);
            held.lock().unwrap().insert(port(client), owner);
            let _ = recorder.owner(candidates, port(client), SERVER);
        };
        connect("start", &[LEADER], LEADER);
        connect("start", &[LEADER3], LEADER3);
        connect("start", &[LEADER2], LEADER2);
        connect("calls", &[LEADER], LEADER);
        connect("calls", &[LEADER2], LEADER2);
        connect("after-compact", &[LEADER], LEADER);
        if !change.no_replace {
            connect("replace", &[LEADER2], LEADER2);
        }
        if change.other {
            connect("calls", &[LEADER, CHILD], CHILD);
        }
        let line = |text: &str| format!("2026-12-30T10:00:00.000001Z {text}\n");
        let ok = |member: &str| {
            line(&format!(
                "DEBUG ai_chatrooms::bus_mcp::tools: bus tool result tool=members \
                 member={member} ok=true"
            ))
        };
        let mut calls_part = format!("{}{}{}", ok("m-impl"), ok("m-impl"), ok("m-rev"));
        if change.few_calls {
            calls_part = ok("m-rev");
        }
        if change.refusal {
            calls_part.push_str(&line(&format!(
                " WARN ai_chatrooms::bus_mcp::server: {REFUSAL_TEXT}: the request did not come \
                 from the process of its CLI member=m-impl reason=\"other_process\" \
                 owner=\"other\" before_seal=false"
            )));
        }
        let parts = [
            (
                "start",
                line(
                    "DEBUG ai_chatrooms::bus_mcp::server: a bus request with a method other \
                     than POST member=m-rev",
                ),
                vec![("m-impl", 1), ("m-rev", 1), ("m-mod", 1)],
            ),
            ("calls", calls_part, vec![("m-impl", 1), ("m-rev", 1)]),
            ("idle", String::new(), vec![]),
            ("compact", String::new(), vec![]),
            ("after-compact", ok("m-impl"), vec![("m-impl", 1)]),
            ("replace", String::new(), vec![("m-mod", 1)]),
        ];
        let mut raw = String::new();
        let mut steps = Vec::new();
        for (name, text, rows) in parts {
            steps.push(StepRecord {
                name,
                log_start: u64::try_from(raw.len()).unwrap(),
                rows: rows
                    .into_iter()
                    .map(|(id, count)| (MemberId(id.to_owned()), count))
                    .collect(),
            });
            raw.push_str(&text);
        }
        let report = report(&Inputs {
            recorder: &recorder,
            members: &members,
            steps: &steps,
            raw: &raw,
            cap: RUN_CAP,
            turn_rows: plan(),
            calls: (!change.product).then_some(RecordCalls {
                by_subagent: usize::from(!change.no_subagent),
                by_main: if change.few_main {
                    1
                } else if change.extra_main {
                    3
                } else {
                    2
                },
                records: 1,
            }),
        });
        let facts = &report
            .blocks
            .iter()
            .find(|(name, _)| name == "the facts")
            .unwrap()
            .1;
        let (seen, launch) = if change.product {
            ("not checked", Launch::Product)
        } else if change.no_subagent {
            ("not seen", Launch::Wrapper)
        } else {
            ("seen", Launch::Wrapper)
        };
        assert!(
            facts
                .iter()
                .any(|fact| fact.starts_with(&format!("subagent call: {seen} "))),
            "{facts:#?}"
        );
        assert_eq!(facts[0], format!("the launch: {}", launch.label()));
        report.faults
    }

    #[test]
    fn the_end_checks_pass_a_clean_run_and_fail_each_fault() {
        assert_eq!(faults_of(&Change::default()), Vec::<String>::new());
        let one = |change: Change, text: &str| {
            let faults = faults_of(&change);
            assert!(
                faults.iter().any(|fault| fault.contains(text)),
                "no fault with {text:?}: {faults:#?}"
            );
        };
        one(
            Change {
                refusal: true,
                ..Change::default()
            },
            "a refusal of the bus of impl: reason other_process, class other, after the seal",
        );
        one(
            Change {
                unsealed: true,
                ..Change::default()
            },
            "the record of impl",
        );
        one(
            Change {
                other: true,
                ..Change::default()
            },
            "an owner of the class other",
        );
        one(
            Change {
                no_replace: true,
                ..Change::default()
            },
            "in the step replace",
        );
        one(
            Change {
                no_subagent: true,
                ..Change::default()
            },
            "did not see a call from a subagent",
        );
        one(
            Change {
                few_calls: true,
                ..Change::default()
            },
            "impl made 1 successful members calls",
        );
        one(
            Change {
                few_main: true,
                ..Change::default()
            },
            "the main agent of impl made 1 members calls",
        );
        // The product launch: no raw record, so no fault for it; the count
        // of the successful bus calls of impl still holds.
        assert_eq!(
            faults_of(&Change {
                product: true,
                ..Change::default()
            }),
            Vec::<String>::new()
        );
        one(
            Change {
                product: true,
                few_calls: true,
                ..Change::default()
            },
            "impl made 1 successful members calls",
        );
        // The raw output has 4 calls, the bus saw 3 successful ones.
        one(
            Change {
                extra_main: true,
                ..Change::default()
            },
            "fewer than the 4 members calls in the raw output",
        );
    }

    #[test]
    fn the_log_facts_find_each_refusal_and_each_call() {
        let member = "0b1c-member";
        let text = format!(
            "2026-12-30T10:00:00.000001Z  WARN ai_chatrooms::bus_mcp::server: {REFUSAL_TEXT}: \
             the request did not come from the process of its CLI member={member} \
             reason=\"other_process\" owner=\"other\" before_seal=false\n\
             2026-12-30T10:00:00.000002Z DEBUG ai_chatrooms::bus_mcp::server: {REFUSAL_TEXT} \
             member={member} reason=\"unknown\" before_seal=true\n\
             2026-12-30T10:00:00.000003Z  INFO ai_chatrooms::supervisor::manager: \
             {PEER_REFUSED_TEXT} member={member} reason=\"other_process\" owner=\"other\" \
             before_seal=false\n\
             2026-12-30T10:00:00.000004Z DEBUG ai_chatrooms::bus_mcp::tools: bus tool result \
             tool=members member={member} ok=true\n\
             2026-12-30T10:00:00.000005Z DEBUG ai_chatrooms::bus_mcp::tools: bus tool result \
             tool=send member={member} ok=false\n\
             2026-12-30T10:00:00.000006Z DEBUG ai_chatrooms::bus_mcp::server: the bus closes \
             an idle connection\n\
             2026-12-30T10:00:00.000007Z DEBUG ai_chatrooms::bus_mcp::server: a bus request \
             with a method other than POST member={member}\n\
             2026-12-30T10:00:00.000008Z DEBUG ai_chatrooms::bus_mcp::server: a bus request \
             with no valid token\n\
             2026-12-30T10:00:00.000009Z  INFO ai_chatrooms::hub: a line of another module\n"
        );
        let facts = log_facts(&text);
        assert_eq!(facts.refusals.len(), 3);
        assert_eq!(facts.refusals[0].member.as_deref(), Some(member));
        assert_eq!(facts.refusals[0].reason.as_deref(), Some("other_process"));
        assert_eq!(facts.refusals[0].owner.as_deref(), Some("other"));
        assert_eq!(facts.refusals[0].before_seal.as_deref(), Some("false"));
        assert_eq!(facts.refusals[1].owner, None);
        assert_eq!(facts.refusals[1].before_seal.as_deref(), Some("true"));
        assert_eq!(facts.refusals[0].source, Source::Bus);
        assert_eq!(facts.refusals[1].source, Source::Bus);
        assert_eq!(facts.refusals[2].source, Source::Supervisor);
        assert_eq!(
            facts.refusals[2].describe(&|id| format!("<{id}>")),
            format!(
                "a PeerRefused event of <{member}>: reason other_process, class other, after \
                 the seal"
            )
        );
        assert_eq!(facts.members_ok.get(member), Some(&1));
        assert_eq!(facts.calls.get(member), Some(&2));
        assert_eq!(facts.idle_closes, 1);
        assert_eq!(facts.gets.get(member), Some(&1));
        assert_eq!(facts.no_token, 1);
        assert_eq!(facts.bus_lines, 7);
        assert_eq!(field("a b=\"c\" d=e", "b").as_deref(), Some("c"));
        assert_eq!(field("a b=c", "x"), None);
    }
}
