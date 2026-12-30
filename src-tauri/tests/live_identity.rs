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
//!   `CODEX_HOME`, the XDG folders). It does not read or write `~/.claude`,
//!   `~/.claude.json` or `~/.codex`. Claude Code looks for its login in the
//!   Keychain under the throwaway folder and finds none; the test itself
//!   never reads the Keychain.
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
//!   `moderatorDefault` of `providers.json`, the effort `low`.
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
use std::time::Duration;

use ai_chatrooms::bus_mcp::SERVER_NAME;
use ai_chatrooms::drivers::{BusUrl, DriverFactory, LaunchConfig};
use ai_chatrooms::model::{Effort, LaunchEnv, PermissionPreset, RepoTrust};
use ai_chatrooms::process::ProcessManager;
use ai_chatrooms::process::platform::ProcessIdentity;
use ai_chatrooms::store::{DATABASE_FILE, Store};
use identity_spike::bus::{ConnRecord, RecordingBus, max_open};
use identity_spike::cli::{Proc, Seen, Throwaway, proxy_env};
use identity_spike::scan::{ProxyListener, files_with_token};
use identity_spike::{Budget, owner_label, verdict};
use live_common::record::{
    Scrubber, leaks_in_output, one_at_a_time, out_dir, result, result_heading,
};
use live_common::{SettingsFiles, live};
use serde_json::json;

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

/// The version text of a CLI, with the throwaway environment. No login and
/// no turn.
fn version(program: &Path) -> String {
    let throwaway = Throwaway::new();
    let env = throwaway.env(&[]);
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
}

/// The result of one run of Claude Code with no turn.
struct ClaudeRun {
    init: Result<(), String>,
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
        throwaway.env(extra),
        &throwaway.launch,
    )
    .await;
    ctx.bus.set_leader(proc.leader);
    ctx.seen.note(ctx.manager);
    let init = proc
        .control(json!({ "subtype": "initialize" }))
        .await
        .map(|_| ());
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
        state,
        reconnect,
        files_with_token,
    }
}

/// The result of one run of Codex with no turn.
struct CodexRun {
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
        throwaway.env(extra),
        &throwaway.work,
    )
    .await;
    ctx.bus.set_leader(proc.leader);
    ctx.seen.note(ctx.manager);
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
    let data = tempfile::tempdir().unwrap();
    let store = Store::open(&data.path().join(DATABASE_FILE)).await.unwrap();
    let manager = ProcessManager::without_watchdog(store.process_log());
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
    };

    // Cases 1 and 3: Claude Code, the start and the reconnect.
    let c1 = claude_run(&ctx, "c1", Some("c3"), &claude, "claude", &[]).await;
    let mut claude_conns = bus.connections("c1");
    claude_conns.extend(bus.connections("c3"));
    let claude_verdict = verdict_of(&bus, &claude_conns);
    let c1_pass = c1.init.is_ok()
        && matches!(&c1.state, Ok(state) if state == "connected")
        && claude_verdict.pass;
    report.case(
        "c1 claude start",
        if c1_pass { Status::Pass } else { Status::Fail },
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
    let c2_pass = c2.threads.iter().all(Result::is_ok)
        && c2.calls.iter().all(|call| matches!(call, Ok(true)))
        && c2_labels.len() == 2
        && codex_verdict.pass;
    report.case(
        "c2 codex two threads and mcpServer/tool/call",
        if c2_pass { Status::Pass } else { Status::Fail },
        &format!(
            "threads {:?}; tool calls {:?}; token labels seen {c2_labels:?}; tools {:?}; {}",
            c2.threads.iter().map(|t| t.is_ok()).collect::<Vec<_>>(),
            c2.calls.iter().map(show).collect::<Vec<_>>(),
            tools_of(&bus, "c2"),
            codex_verdict.text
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
                    run.threads.first().map(show).unwrap_or_default(),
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
        } else if ok && seen_by_proxy.to_bus == 0 && bus_conns > 0 {
            Status::Pass
        } else {
            Status::Fail
        };
        report.case(
            &format!("{case} (NO_PROXY {})", if r3 { "of R3" } else { "absent" }),
            status,
            &text,
        );
    }

    // Case 6: an npm install, when the owner gives one.
    let mut claude_npm_ok = true;
    match npm_program(NPM_CLAUDE_VAR) {
        Some(program) => {
            let run = claude_run(&ctx, "c6-claude", None, &program, "claude-npm", &[]).await;
            let v = verdict_of(&bus, &bus.connections("c6-claude"));
            claude_npm_ok = matches!(&run.state, Ok(state) if state == "connected") && v.pass;
            report.case(
                "c6 claude npm install",
                if claude_npm_ok {
                    Status::Pass
                } else {
                    Status::Fail
                },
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
    let mut codex_npm_ok = true;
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
            codex_npm_ok = run.threads.iter().all(Result::is_ok)
                && run.calls.iter().all(|call| matches!(call, Ok(true)))
                && v.pass;
            report.case(
                "c6 codex npm install",
                if codex_npm_ok {
                    Status::Pass
                } else {
                    Status::Fail
                },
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
            "claude {claude_max}, codex {codex_max} (input for MAX_PEER_PENDING, design value 4{})",
            if claude_max.max(codex_max) >= 4 {
                "; issue #563 must set a higher value"
            } else {
                ""
            }
        ),
    );

    let claude_ship = c1_pass && claude_npm_ok;
    let codex_ship = c2_pass && codex_npm_ok;
    report.case(
        "S1 verdict",
        Status::Info,
        &format!(
            "R1 as designed can ship for Claude Code: {}; for Codex: {} (the pass criterion of \
             design section 11.2; the turn cases are S1-T)",
            if claude_ship { "yes" } else { "no" },
            if codex_ship { "yes" } else { "no" }
        ),
    );

    // The end: no process is left, the settings files did not change, and
    // the output folder holds no token.
    seen.note(&manager);
    manager.stop_all(Duration::from_secs(3)).await;
    live_common::wait_gone(&seen.all()).await;
    assert!(manager.live_children().is_empty());
    bus.stop();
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

/// The launch settings of an agent of S1-T, with the bus URL of the spike.
fn turn_config(cwd: &Path, provider: &str, bus_url: BusUrl) -> LaunchConfig {
    let (model, effort) = cheap_model(provider);
    LaunchConfig {
        launch_env: LaunchEnv::Native,
        cwd: cwd.to_path_buf(),
        model,
        effort,
        instructions: S1T_INSTRUCTIONS.to_owned(),
        bus_url,
        // No supervisor answers a permission request in this test.
        permission_preset: PermissionPreset::FullAuto,
        repo_trust: RepoTrust::NotTrusted,
    }
}

/// The leader of the live child whose owner matches.
fn leader_where(manager: &ProcessManager, owner: impl Fn(&str) -> bool) -> Option<ProcessIdentity> {
    manager
        .live_children()
        .into_iter()
        .find(|child| owner(&child.owner))
        .map(|child| child.leader)
}

fn used_tool(events: &[ai_chatrooms::drivers::DriverEvent], names: &[&str]) -> bool {
    events.iter().any(|event| {
        matches!(event, ai_chatrooms::drivers::DriverEvent::ToolCall { name, .. }
            if names.iter().any(|wanted| name == wanted))
    })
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
    let mut budget = Budget::default();

    // Claude Code: a subagent, a compaction, a call after it.
    let rig = live_common::Rig::new(claude_factory(), &["agent"], &[]).await;
    let member = rig.member("agent");
    let cfg = turn_config(rig.work.path(), "claude", bus.url("claude"));
    bus.begin_case("tc0-start");
    let (mut driver, mut events, _id) = live_common::started(&rig, &member, &cfg, None).await;
    let claude_leader = leader_where(&rig.manager, |owner| owner == member.0)
        .expect("the Claude process is a live child");
    bus.set_leader(claude_leader);

    budget.turn("tc1").unwrap();
    bus.begin_case("tc1-subagent");
    bus.set_leader(claude_leader);
    let out = live_common::turn(&rig, &mut driver, &mut events, "tc1", PROMPT_SUBAGENT).await;
    let subagent = used_tool(&out, &["Agent", "Task"]);
    let tc1_members = tools_of(&bus, "tc1")
        .iter()
        .filter(|tool| *tool == "members")
        .count();

    budget.compaction("tc2").unwrap();
    bus.begin_case("tc2-compact");
    bus.set_leader(leader_where(&rig.manager, |owner| owner == member.0).unwrap_or(claude_leader));
    let compacted = driver
        .compact(None)
        .await
        .map_err(|error| error.to_string());
    // The events of the compaction stay out of the events of the next turn.
    tokio::time::sleep(Duration::from_millis(500)).await;
    while events.try_recv().is_ok() {}
    rig.note_processes();

    budget.turn("tc3").unwrap();
    bus.begin_case("tc3-after-compact");
    let after_leader =
        leader_where(&rig.manager, |owner| owner == member.0).unwrap_or(claude_leader);
    bus.set_leader(after_leader);
    let _out =
        live_common::turn(&rig, &mut driver, &mut events, "tc3", PROMPT_MEMBERS_CLAUDE).await;
    let tc3_members = tools_of(&bus, "tc3")
        .iter()
        .filter(|tool| *tool == "members")
        .count();
    driver.shutdown().await.unwrap();
    rig.finish("s1t_turns claude").await;

    let claude_verdict = verdict_of(&bus, &bus.connections("tc"));
    let tc1_status = match (subagent, tc1_members) {
        (true, n) if n > 0 => Status::Pass,
        _ => Status::NotDecided,
    };
    report.case(
        "t1 claude subagent calls members",
        if !claude_verdict.pass {
            Status::Fail
        } else {
            tc1_status
        },
        &format!(
            "subagent started {subagent}; members calls on the bus {tc1_members}; Claude process \
             over all its cases: {}",
            claude_verdict.text
        ),
    );
    report.case(
        "t3 claude members after a compaction",
        if !claude_verdict.pass {
            Status::Fail
        } else if compacted.is_ok() && tc3_members > 0 {
            Status::Pass
        } else {
            Status::NotDecided
        },
        &format!(
            "compaction {}; same process after it {}; members calls on the bus {tc3_members}",
            show(&compacted),
            after_leader == claude_leader
        ),
    );

    // Codex: a call in a turn.
    let rig = live_common::Rig::new(codex_factory(), &["agent"], &[]).await;
    let member = rig.member("agent");
    let cfg = turn_config(rig.work.path(), "codex", bus.url("codex"));
    bus.begin_case("tx0-start");
    let (mut driver, mut events, _id) = live_common::started(&rig, &member, &cfg, None).await;
    let codex_leader = leader_where(&rig.manager, |owner| owner.starts_with("provider:"))
        .expect("the Codex process is a live child");
    bus.set_leader(codex_leader);
    budget.turn("tx1").unwrap();
    bus.begin_case("tx1-members");
    bus.set_leader(codex_leader);
    let _out = live_common::turn(&rig, &mut driver, &mut events, "tx1", PROMPT_MEMBERS_CODEX).await;
    let tx1_members = tools_of(&bus, "tx1")
        .iter()
        .filter(|tool| *tool == "members")
        .count();
    driver.shutdown().await.unwrap();
    rig.finish("s1t_turns codex").await;

    let codex_verdict = verdict_of(&bus, &bus.connections("tx"));
    report.case(
        "t2 codex members in a turn",
        if !codex_verdict.pass {
            Status::Fail
        } else if tx1_members > 0 {
            Status::Pass
        } else {
            Status::NotDecided
        },
        &format!(
            "members calls on the bus {tx1_members}; Codex process over all its cases: {}",
            codex_verdict.text
        ),
    );

    let (turns, compactions) = budget.spent();
    report.case(
        "S1-T verdict",
        Status::Info,
        &format!(
            "R1 as designed can ship for Claude Code: {}; for Codex: {} (the pass criterion of \
             design section 11.2 over the turn cases); {turns} real turns, {compactions} \
             compaction step",
            if claude_verdict.pass { "yes" } else { "no" },
            if codex_verdict.pass { "yes" } else { "no" }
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
    use super::identity_spike::cli::{proxy_env, removed_variable, room_state};
    use super::identity_spike::owner::{OwnerRecord, Relation, parse_lsof};
    use super::identity_spike::scan::{files_with_token, kind_of, targets_bus};
    use super::identity_spike::{
        Budget, S1T_COMPACTION_CAP, S1T_TURN_CAP, chain, relation_of, verdict,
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
        assert!(verdict(&all_leader, leader).pass);
        let all_child = [
            conn("a", vec![chain(11, &[10])]),
            conn("a", vec![chain(11, &[10])]),
        ];
        assert!(verdict(&all_child, leader).pass);
        // Two owners for one leader, also when each one is a direct child.
        let two = [
            conn("a", vec![chain(11, &[10])]),
            conn("a", vec![chain(12, &[10])]),
        ];
        let two_verdict = verdict(&two, leader);
        assert!(!two_verdict.pass);
        assert!(
            two_verdict.text.contains("distinct owner processes: 2"),
            "{}",
            two_verdict.text
        );
        let leader_and_child = [
            conn("a", vec![chain(10, &[1])]),
            conn("a", vec![chain(11, &[10])]),
        ];
        assert!(!verdict(&leader_and_child, leader).pass);
        assert!(!verdict(&[conn("a", vec![chain(12, &[11, 10])])], leader).pass);
        assert!(!verdict(&[conn("a", vec![chain(20, &[1])])], leader).pass);
        assert!(!verdict(&[conn("a", vec![])], leader).pass);
        assert!(!verdict(&[conn("a", vec![chain(10, &[]), chain(11, &[10])])], leader).pass);
        assert!(!verdict(&[], leader).pass);
        assert!(!verdict(&[conn("a", vec![chain(10, &[1])])], |_: &str| None).pass);
        let mut failed = conn("a", vec![chain(10, &[1])]);
        failed.owner.error = Some("lsof failed".to_owned());
        assert!(!verdict(&[failed], leader).pass);
        // Two leaders (two processes of one CLI), each with its own owner.
        let by_case = |case: &str| Some(if case == "a" { id(10) } else { id(30) });
        let two_leaders = [
            conn("a", vec![chain(10, &[1])]),
            conn("b", vec![chain(30, &[1])]),
        ];
        assert!(verdict(&two_leaders, by_case).pass);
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
            "GITHUB_TOKEN",
        ] {
            assert!(removed_variable(name), "{name}");
        }
        for name in ["PATH", "LANG", "TMPDIR"] {
            assert!(!removed_variable(name), "{name}");
        }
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
// Tests with fake processes (macOS: the lookup uses `lsof`)
// ---------------------------------------------------------------------------

#[cfg(target_os = "macos")]
mod fake_processes {
    use std::net::{SocketAddr, TcpListener};
    use std::time::{Duration, Instant};

    use super::helper_command;
    use super::identity_spike::bus::{RecordingBus, max_open};
    use super::identity_spike::owner::{self, Relation, relation};
    use super::identity_spike::verdict;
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
        assert!(result.pass, "{}", result.text);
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
