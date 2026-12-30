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
