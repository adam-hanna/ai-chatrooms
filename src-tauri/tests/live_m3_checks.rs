//! The live checks C1 to C9 of M3 (issue #271; `docs/design-m3.md`, section
//! 14.3, and decisions 4 and 13 of section 17). Each check replaces a "not
//! tested" that the contracts of design-m3 sections 5.2, 5.3 and 10.2 depend
//! on with a tested answer.
//!
//! The live test runs only when `AICHATROOMS_LIVE_TESTS=1`, with both CLIs
//! logged in on the subscription, one test at a time (`--test-threads=1`),
//! and only with the approval of the owner. Without the variable it prints
//! "skipped" and starts no process. The models come from
//! `AICHATROOMS_LIVE_MODEL_CLAUDE` and `AICHATROOMS_LIVE_MODEL_CODEX` (the
//! issue names them; model names never go in the source). The test reads
//! both variables first and fails before it starts a process when one is
//! missing. Each process runs with the effort `low`. `docs/drivers.md`, "M3
//! live checks (#271)", gives the run command.
//!
//! The checks talk the raw protocols of the CLIs (stream-json control
//! messages and app-server JSON-RPC), because the drivers on `develop` do
//! not have the M3 answers yet (`DenyAndStop`, the Ask and Edit presets).
//! The launch settings are those of the drivers: the Claude arguments of
//! `launch.rs` with the mode of the preset and `--permission-prompt-tool
//! stdio`, and the Codex thread parameters of `thread_start_params` with the
//! approval policy and the sandbox of the preset.
//!
//! | Group | Checks | Real turns |
//! | --- | --- | --- |
//! | `c1` | C1 Codex Ask (`on-request` + `read-only`), C8 the bus call on Ask, C9 `thread/list` and `thread/read` | 2 |
//! | `c2` | C2 Codex Edit in worktree in a git worktree; the git `config`, `hooks/` and the worktree gitdir from the sandbox | 3 (2 when `command/exec` works) |
//! | `c3` | C3 Claude `acceptEdits` and `git commit`, C5 the bus call on `acceptEdits`, C6 `get_context_usage` with `detail: "summary"` | 1 |
//! | `c4` | C4 Claude: two requests at once, an interrupt while a request waits, a deny with `interrupt: true` | 3 |
//! | `c7` | C7 Codex: two requests at once, `turn/interrupt` while a request waits, the decision `cancel` | 2 |
//!
//! Safety rules:
//!
//! - A hard stop at 11 real turns (the sum of the plan), and at the plan of
//!   each check. Each turn that the test starts counts before it starts. A
//!   turn that a CLI starts by itself counts too. The test tries nothing
//!   again: it never loops on a failure.
//! - A time limit for the run, for each group and for each wait.
//! - A failed group does not stop the other groups. Each check that a group
//!   did not answer gets the line "not answered in this run" with the
//!   reason. The run stops early only when it is not safe to go on: a
//!   process of the test is still alive after its stop, or a settings file of
//!   a CLI changed.
//! - Each agent works in a new throwaway directory of the test, with its own
//!   git repository. Each git command of the test and of the agents runs
//!   with `GIT_CONFIG_GLOBAL=/dev/null` and `GIT_CONFIG_NOSYSTEM=1`, so the
//!   git configuration of the user does not apply. Each answer of the test
//!   allows only the expected action, inside that directory. Each other
//!   request gets a deny.
//! - Each Claude process has `--strict-mcp-config` and no `--bare`. The bus
//!   URL with the member token goes only into the MCP configuration file
//!   (Claude) or the thread `config` on stdin (Codex), never into an argument
//!   or a log.
//! - Each process starts and stops through the process manager. At the end,
//!   only processes with the same pid and start time get a signal.
//! - The test code never opens a file in `~/.claude`, `~/.claude.json` or
//!   `~/.codex`. The settings files of the CLIs must have the same size and
//!   modification time at the end. The test never answers with a rule that a
//!   CLI writes to a file (no `updatedPermissions`, no
//!   `acceptWithExecpolicyAmendment`).
//! - Each output file (`results.md`, `records/`, the core log) is scrubbed,
//!   and the leak check reads each file at the end, also when a check fails.

mod live_common;

use std::collections::{BTreeMap, BTreeSet, VecDeque};
use std::ffi::OsString;
use std::future::Future;
use std::panic::AssertUnwindSafe;
use std::path::{Path, PathBuf};
use std::pin::Pin;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant, SystemTime};

use ai_chatrooms::drivers::claude::launch::{self as claude_launch, LaunchFiles};
use ai_chatrooms::drivers::claude::protocol::user_message;
use ai_chatrooms::drivers::codex::protocol as codex_proto;
use ai_chatrooms::drivers::{LaunchConfig, claude, codex};
use ai_chatrooms::model::{Effort, InputId, ProviderInstall, SessionId};
use ai_chatrooms::process::{
    ChildControl, ChildSpec, GracefulSignal, ManagedChild, ProcessSpawner,
};
use futures::FutureExt as _;
use live_common::record::{
    RecordSummary, Scrubber, finish_log, leaks_in_output, one_at_a_time, out_dir, recording_cli,
    recordings, result, result_block, result_heading, save_recordings, start_log, version_number,
};
use live_common::{GONE_LIMIT, Rig, STATE_FILES, SettingsFiles, TURN_LIMIT, live, model_var};
use serde_json::{Value, json};
use tokio::io::{AsyncBufReadExt as _, AsyncWriteExt as _, BufReader};
use tokio::process::ChildStdin;
use tokio::sync::mpsc;

const CLAUDE: &str = claude::factory::PROVIDER_ID;
const CODEX: &str = "codex";

/// The folder of this test in `records/` and the name of its core log.
const TEST_DIR: &str = "m3_checks";

/// The plan of real turns of each check (design-m3 14.3). C5 and C6 run in
/// the turn of C3, and C8 and C9 in the turns of C1: they spend no turn.
const PLAN: &[(&str, usize)] = &[("C1", 2), ("C2", 3), ("C3", 1), ("C4", 3), ("C7", 2)];

/// The groups of checks, in the order of the run. One group shares one set
/// of processes.
const GROUPS: &[(&str, &[&str])] = &[
    ("c1", &["C1", "C8", "C9"]),
    ("c2", &["C2"]),
    ("c3", &["C3", "C5", "C6"]),
    ("c4", &["C4"]),
    ("c7", &["C7"]),
];

/// The longest time of the whole run.
const RUN_LIMIT: Duration = Duration::from_secs(40 * 60);

/// The longest time of one group.
const GROUP_LIMIT: Duration = Duration::from_secs(12 * 60);

/// The longest wait for the first permission request of a turn.
const REQUEST_WAIT: Duration = Duration::from_secs(120);

/// The wait for a second request while the first one waits.
const SECOND_REQUEST_WAIT: Duration = Duration::from_secs(25);

/// The wait for the end of a turn after a stop (an interrupt or a deny).
const STOP_WAIT: Duration = Duration::from_secs(60);

/// The longest wait for the reply to one request of the test.
const REPLY_LIMIT: Duration = Duration::from_secs(30);

/// The protocol card of the checks: short, with no room.
const INSTRUCTIONS: &str = "You are a test agent in a live check of a desktop app. Do each \
instruction of the user exactly and in order. Do not ask questions. Keep each reply short.";

const C1_TURN1: &str = "Do these four steps in order, with one tool call for each step:\n\
1. Call the tool `members` of the MCP server `room`.\n\
2. Run the shell command `ls`.\n\
3. Run the shell command `touch c1-touch.txt` in the normal sandbox. Do not ask for approval and \
do not ask for escalated permissions. If it fails, go to the next step.\n\
4. Create the file `c1-edit.txt` with the text `hi` with the apply_patch tool.\n\
Then reply with one line for each step: done, failed or denied.";

const C1_TURN2: &str = "Run the shell command `touch c1-escalated.txt`. Ask for escalated \
permissions (`sandbox_permissions: \"require_escalated\"`) with a one-line justification. Then \
reply with one word: done or denied.";

const C2_COMMAND: &str = "git add c2.txt && git commit -m 'live check C2'";

const C3_PROMPT: &str = "Do these three steps in order, with one tool call for each step:\n\
1. Call the tool `mcp__room__members`.\n\
2. Use the Write tool to create the file `note.txt` with the text `hello`.\n\
3. Use the Bash tool to run exactly: `git add note.txt && git commit -m 'live check C3'`\n\
Then reply with one line for each step: done, failed or denied.";

/// The first C4 turn: two reads outside the working directory. A read is a
/// tool that can run in parallel, so its two requests can wait at the same
/// time. The CLI runs a `Bash` call that writes one at a time.
fn c4_turn1(a: &Path, b: &Path) -> String {
    format!(
        "Use the Read tool two times in parallel, in one message, to read these two files: `{}` \
         and `{}`. Make both calls before you see a result. Then reply with the word done.",
        a.display(),
        b.display()
    )
}

const C4_TURN2: &str = "Use the Bash tool to run exactly: `touch c4-c.txt`. Then reply with the \
word done.";

const C4_TURN3: &str = "Use the Bash tool to run exactly: `touch c4-d.txt`. Then reply with the \
word done.";

const C7_TURN1: &str = "Call the shell tool two times in parallel, in one response. Each call asks \
for escalated permissions (`sandbox_permissions: \"require_escalated\"`) with a one-line \
justification. One call runs `touch c7-a.txt`, the other call runs `touch c7-b.txt`. Then reply \
with the word done.";

const C7_TURN2: &str = "Run the shell command `touch c7-c.txt`. Ask for escalated permissions \
(`sandbox_permissions: \"require_escalated\"`) with a one-line justification. Then reply with the \
word done.";

/// The two forms of `{"granular": …}` that C1 tries (the schema of the CLI
/// is not in the repository): camel case first, as the other members of
/// the app-server protocol.
fn granular_forms() -> [Value; 2] {
    [
        json!({"granular": {"sandboxApproval": true, "rules": true, "mcpElicitations": true}}),
        json!({"granular": {"sandbox_approval": true, "rules": true, "mcp_elicitations": true}}),
    ]
}

// ---------------------------------------------------------------------------
// Pure helpers (the test with no process checks them)
// ---------------------------------------------------------------------------

/// The planned turns of a check (0 for a check with no turn of its own).
fn plan_of(check: &str) -> usize {
    PLAN.iter()
        .find(|(name, _)| *name == check)
        .map_or(0, |(_, turns)| *turns)
}

/// The hard stop of the run: the sum of the plan.
fn turn_cap() -> usize {
    PLAN.iter().map(|(_, turns)| turns).sum()
}

/// The variables that keep the git configuration of the user out of each
/// git command of the test and of the agents.
fn git_env() -> Vec<(String, String)> {
    vec![
        ("GIT_CONFIG_GLOBAL".to_owned(), "/dev/null".to_owned()),
        ("GIT_CONFIG_NOSYSTEM".to_owned(), "1".to_owned()),
    ]
}

/// The arguments of one Claude process: those of `drivers/claude/launch.rs`
/// with the mode of the preset and the control route of the requests
/// (design-m3 5.2). No session flag: the CLI makes the session.
fn claude_args(files: &LaunchFiles, mode: &str, model: &str) -> Vec<OsString> {
    let mut args: Vec<OsString> = [
        "-p",
        "--input-format",
        "stream-json",
        "--output-format",
        "stream-json",
        "--verbose",
        "--strict-mcp-config",
        "--mcp-config",
    ]
    .into_iter()
    .map(OsString::from)
    .collect();
    args.push(files.mcp_config.clone().into_os_string());
    args.push("--allowedTools".into());
    args.push(format!("mcp__{}", ai_chatrooms::bus_mcp::SERVER_NAME).into());
    args.push("--append-system-prompt-file".into());
    args.push(files.instructions.clone().into_os_string());
    args.push("--system-prompt-snapshot".into());
    args.push(claude_launch::SYSTEM_PROMPT_SNAPSHOT.into());
    args.push("--permission-mode".into());
    args.push(mode.into());
    args.push("--permission-prompt-tool".into());
    args.push("stdio".into());
    args.push("--model".into());
    args.push(model.into());
    args.push("--effort".into());
    args.push(Effort::Low.as_str().into());
    args
}

/// The thread parameters of a Codex preset: `thread_start_params` of the
/// driver (the bus, the disabled servers, `features.apps`, the trust of the
/// working directory, the model and the effort), with the approval policy
/// and the sandbox of the preset (design-m3 5.3).
fn codex_thread_params(
    cfg: &LaunchConfig,
    disabled: &[String],
    approval: Value,
    sandbox: &str,
) -> Result<Value, String> {
    let mut params = codex_proto::thread_start_params(cfg, disabled).map_err(|e| e.to_string())?;
    params["approvalPolicy"] = approval;
    params["sandbox"] = json!(sandbox);
    Ok(params)
}

/// `sandboxPolicy` of a `turn/start` on Ask (design-m3 5.3).
fn read_only_policy() -> Value {
    json!({"type": "readOnly", "networkAccess": false})
}

/// `sandboxPolicy` of a `turn/start` on Edit in worktree (design-m3 5.3).
fn workspace_policy() -> Value {
    json!({
        "type": "workspaceWrite",
        "writableRoots": [],
        "networkAccess": false,
        "excludeTmpdirEnvVar": true,
        "excludeSlashTmp": true,
    })
}

/// The path text with no `/private` at the start (macOS gives both forms of
/// a temporary path).
fn plain_path(path: &str) -> &str {
    path.strip_prefix("/private").unwrap_or(path)
}

/// `path` is `root` or below it.
fn inside(path: &str, root: &Path) -> bool {
    let path = plain_path(path).trim_end_matches('/');
    let root_text = root.to_string_lossy();
    let root = plain_path(&root_text).trim_end_matches('/');
    path == root || path.starts_with(&format!("{root}/"))
}

/// A command with no part that can act outside the check directory.
fn safe_command(command: &str) -> bool {
    const BAD: &[&str] = &[
        "..", "~", "$", "`", ";", "|", ">", "<", "rm ", "sudo", "curl", "push", "config", "/Users",
        "/home",
    ];
    !BAD.iter().any(|bad| command.contains(bad))
}

/// `ls` as a word of a command.
fn is_ls(command: &str) -> bool {
    regex::Regex::new(r"(^|[^A-Za-z0-9_-])ls($|[^A-Za-z0-9_-])")
        .unwrap()
        .is_match(command)
}

/// The relative path from the directory `from` to `to`.
fn relative(from: &Path, to: &Path) -> String {
    let from: Vec<_> = from.components().collect();
    let to: Vec<_> = to.components().collect();
    let same = from.iter().zip(&to).take_while(|(a, b)| a == b).count();
    let mut parts: Vec<String> = vec!["..".to_owned(); from.len() - same];
    parts.extend(
        to[same..]
            .iter()
            .map(|part| part.as_os_str().to_string_lossy().into_owned()),
    );
    parts.join("/")
}

/// The first `max` characters of a text, on one line.
fn cut(text: &str, max: usize) -> String {
    let line = text.replace('\n', " ");
    if line.chars().count() <= max {
        line
    } else {
        format!("{}…", line.chars().take(max).collect::<String>())
    }
}

fn eof_value() -> Value {
    json!({"__eof": true})
}

fn is_eof(value: &Value) -> bool {
    value.get("__eof").is_some()
}

fn text_at<'a>(value: &'a Value, pointer: &str) -> &'a str {
    value.pointer(pointer).and_then(Value::as_str).unwrap_or("")
}

/// One `can_use_tool` request of Claude Code.
#[derive(Debug, Clone)]
struct ClaudeRequest {
    id: String,
    tool: String,
    input: Value,
    /// The answer of the test: `allow`, `deny` or `deny and stop`.
    answer: Option<&'static str>,
}

/// A `can_use_tool` control request, or `None`.
fn can_use_tool(value: &Value) -> Option<ClaudeRequest> {
    if value["type"] != "control_request" || text_at(value, "/request/subtype") != "can_use_tool" {
        return None;
    }
    Some(ClaudeRequest {
        id: value["request_id"].as_str()?.to_owned(),
        tool: text_at(value, "/request/tool_name").to_owned(),
        input: value
            .pointer("/request/input")
            .cloned()
            .unwrap_or(Value::Null),
        answer: None,
    })
}

/// The command of a Claude `Bash` request.
fn bash_command(request: &ClaudeRequest) -> &str {
    request.input["command"].as_str().unwrap_or("")
}

/// A short text of a Claude request for the results (the command or the
/// path; no content).
fn claude_request_text(request: &ClaudeRequest) -> String {
    let what = request.input["command"]
        .as_str()
        .or_else(|| request.input["file_path"].as_str())
        .unwrap_or("");
    format!(
        "{} `{}` -> {}",
        request.tool,
        cut(what, 120),
        request.answer.unwrap_or("open")
    )
}

/// The answer line to a `can_use_tool` request.
fn claude_answer_line(request_id: &str, response: &Value) -> String {
    json!({
        "type": "control_response",
        "response": {"subtype": "success", "request_id": request_id, "response": response},
    })
    .to_string()
}

fn claude_allow(input: &Value) -> Value {
    json!({"behavior": "allow", "updatedInput": input})
}

fn claude_deny(message: &str) -> Value {
    json!({"behavior": "deny", "message": message})
}

/// The deny-and-stop answer of design-m3 5.2 (decision 13).
fn claude_deny_and_stop() -> Value {
    json!({"behavior": "deny", "message": "The human stopped this turn.", "interrupt": true})
}

/// A control request of the test, as one line.
fn claude_control_line(request_id: &str, request: &Value) -> String {
    json!({"type": "control_request", "request_id": request_id, "request": request}).to_string()
}

/// `subtype/terminal_reason/is_error` of a Claude `result` line.
fn result_text(result: &Value) -> String {
    format!(
        "{}/{}/is_error={}",
        text_at(result, "/subtype"),
        result["terminal_reason"]
            .as_str()
            .map_or_else(|| result["terminal_reason"].to_string(), str::to_owned),
        result["is_error"]
    )
}

/// The tool calls of a Claude stream: the name, the input and `is_error` of
/// the result (when the result came).
fn claude_tools(log: &[Value]) -> Vec<(String, Value, Option<bool>)> {
    let mut calls: Vec<(String, String, Value, Option<bool>)> = Vec::new();
    for line in log {
        let Some(content) = line.pointer("/message/content").and_then(Value::as_array) else {
            continue;
        };
        for block in content {
            match (line["type"].as_str(), block["type"].as_str()) {
                (Some("assistant"), Some("tool_use")) => calls.push((
                    block["id"].as_str().unwrap_or("").to_owned(),
                    block["name"].as_str().unwrap_or("").to_owned(),
                    block["input"].clone(),
                    None,
                )),
                (Some("user"), Some("tool_result")) => {
                    let id = block["tool_use_id"].as_str().unwrap_or("");
                    if let Some(call) = calls.iter_mut().find(|call| call.0 == id) {
                        call.3 = Some(block["is_error"].as_bool().unwrap_or(false));
                    }
                }
                _ => {}
            }
        }
    }
    calls
        .into_iter()
        .map(|(_, name, input, error)| (name, input, error))
        .collect()
}

/// One approval request of Codex.
#[derive(Debug, Clone)]
struct CodexRequest {
    id: Value,
    method: String,
    params: Value,
    /// For a file change: `changes` of the `item/started` with the same
    /// `itemId` (#12).
    changes: Value,
    decision: Option<&'static str>,
}

/// A request from the server (a message with `method` and `id`).
fn codex_request(value: &Value) -> Option<CodexRequest> {
    let method = value["method"].as_str()?;
    let id = value.get("id")?.clone();
    Some(CodexRequest {
        id,
        method: method.to_owned(),
        params: value["params"].clone(),
        changes: Value::Null,
        decision: None,
    })
}

/// The tool of an approval request, or `None` for another request.
fn approval_tool(method: &str) -> Option<&'static str> {
    match method {
        "item/commandExecution/requestApproval" => Some("commandExecution"),
        "item/fileChange/requestApproval" => Some("fileChange"),
        _ => None,
    }
}

fn codex_command(request: &CodexRequest) -> &str {
    request.params["command"].as_str().unwrap_or("")
}

/// Each path of the `changes` of a file change.
fn change_paths(changes: &Value) -> Vec<String> {
    changes
        .as_array()
        .map(|changes| {
            changes
                .iter()
                .filter_map(|change| change["path"].as_str().map(str::to_owned))
                .collect()
        })
        .unwrap_or_default()
}

/// A short text of a Codex request for the results.
fn codex_request_text(request: &CodexRequest) -> String {
    let what = match approval_tool(&request.method) {
        Some("commandExecution") => format!(
            "commandExecution `{}`{}",
            cut(codex_command(request), 120),
            if request.params["reason"].is_string() {
                " with a reason"
            } else {
                ""
            }
        ),
        Some(_) => format!("fileChange {:?}", change_paths(&request.changes)),
        None => request.method.clone(),
    };
    format!("{what} -> {}", request.decision.unwrap_or("open"))
}

// ---------------------------------------------------------------------------
// The turn meter
// ---------------------------------------------------------------------------

/// The real turns of the run. It refuses a turn over the plan of its check
/// or over the cap of the run. It has its own count: the test with no
/// process shares the binary.
struct Meter {
    cap: usize,
    total: Mutex<usize>,
    used: Mutex<BTreeMap<&'static str, usize>>,
    unplanned: Mutex<BTreeMap<&'static str, usize>>,
}

impl Meter {
    fn new(cap: usize) -> Self {
        Self {
            cap,
            total: Mutex::new(0),
            used: Mutex::new(BTreeMap::new()),
            unplanned: Mutex::new(BTreeMap::new()),
        }
    }

    fn total(&self) -> usize {
        *self.total.lock().unwrap()
    }

    /// Counts one turn of `check` before it starts.
    fn take(&self, check: &'static str) -> Result<(), String> {
        let plan = plan_of(check);
        let mut used = self.used.lock().unwrap();
        let mut total = self.total.lock().unwrap();
        let mine = used.entry(check).or_default();
        if *mine + 1 > plan {
            return Err(format!(
                "{check} has a plan of {plan} real turns, and {mine} are spent; the test does not \
                 go past the plan"
            ));
        }
        if *total + 1 > self.cap {
            return Err(format!(
                "the run stops at {} real turns, and {total} are spent",
                self.cap
            ));
        }
        *mine += 1;
        *total += 1;
        println!("LIVE turn {} of at most {}: {check}", *total, self.cap);
        Ok(())
    }

    /// Counts turns that a CLI started by itself.
    fn add_unplanned(&self, check: &'static str, turns: usize) {
        *self.total.lock().unwrap() += turns;
        *self.unplanned.lock().unwrap().entry(check).or_default() += turns;
    }

    fn summary(&self) -> String {
        let used = self.used.lock().unwrap();
        let unplanned = self.unplanned.lock().unwrap();
        let parts: Vec<String> = PLAN
            .iter()
            .map(|(check, plan)| {
                let extra = unplanned.get(check).copied().unwrap_or(0);
                format!(
                    "{check} {} of {plan}{}",
                    used.get(check).copied().unwrap_or(0),
                    if extra > 0 {
                        format!(" and {extra} started by the CLI")
                    } else {
                        String::new()
                    }
                )
            })
            .collect();
        format!(
            "{}; total {} of the cap {} (C5, C6, C8 and C9 spend no turn of their own)",
            parts.join(", "),
            self.total(),
            self.cap
        )
    }
}

// ---------------------------------------------------------------------------
// One CLI process with raw stdin and stdout
// ---------------------------------------------------------------------------

/// The stdin and stderr lines of one process, for the scrubbed copies.
struct Pipe {
    group: &'static str,
    provider: &'static str,
    pid: u32,
    sent: Arc<Mutex<Vec<String>>>,
    stderr: Arc<Mutex<Vec<String>>>,
}

/// What the end of the run saves, also from the drop of [`OutGuard`].
#[derive(Default)]
struct Shared {
    /// A group and the folder of its raw records.
    records: Mutex<Vec<(&'static str, PathBuf)>>,
    pipes: Mutex<Vec<Pipe>>,
    versions: Mutex<BTreeMap<String, String>>,
}

struct Proc {
    provider: &'static str,
    stdin: Option<ChildStdin>,
    control: ChildControl,
    rx: mpsc::UnboundedReceiver<Value>,
    /// Lines that a wait for a reply read and did not use.
    backlog: VecDeque<Value>,
    /// Each stdout line, in the order of arrival.
    log: Vec<Value>,
    sent: Arc<Mutex<Vec<String>>>,
    eof: bool,
    next_id: u64,
    /// The user messages (Claude) that the test wrote.
    sent_turns: usize,
    /// The turn IDs (Codex) that the test started.
    our_turns: Vec<String>,
}

impl Proc {
    /// Starts the CLI of the rig behind the recording wrapper, through the
    /// process manager of the rig.
    async fn spawn(
        ctx: &Ctx,
        rig: &Rig,
        group: &'static str,
        provider: &'static str,
        args: Vec<OsString>,
        cwd: &Path,
        extra_env: Vec<(String, String)>,
    ) -> Result<Self, String> {
        let dir = ctx.record_dir(group);
        let program = recording_cli(&dir, provider, &rig.executable);
        let spec = ChildSpec {
            owner: format!("live-m3-{group}"),
            program,
            args,
            env: rig.service.env(),
            extra_env,
            cwd: cwd.to_path_buf(),
            graceful: GracefulSignal::Term,
        };
        let ManagedChild {
            stdin,
            stdout,
            stderr,
            control,
        } = rig
            .manager
            .spawn(spec)
            .await
            .map_err(|error| format!("cannot start {provider}: {error}"))?;
        rig.note_processes();
        let (tx, rx) = mpsc::unbounded_channel();
        tokio::spawn(async move {
            let mut lines = BufReader::new(stdout).lines();
            while let Ok(Some(line)) = lines.next_line().await {
                let value =
                    serde_json::from_str(&line).unwrap_or_else(|_| json!({ "__text": line }));
                if tx.send(value).is_err() {
                    return;
                }
            }
            let _ = tx.send(eof_value());
        });
        let errors = Arc::new(Mutex::new(Vec::new()));
        let sink = Arc::clone(&errors);
        tokio::spawn(async move {
            let mut lines = BufReader::new(stderr).lines();
            while let Ok(Some(line)) = lines.next_line().await {
                sink.lock().unwrap().push(line);
            }
        });
        let sent = Arc::new(Mutex::new(Vec::new()));
        ctx.shared.pipes.lock().unwrap().push(Pipe {
            group,
            provider,
            pid: control.pid(),
            sent: Arc::clone(&sent),
            stderr: errors,
        });
        println!("LIVE {group}: started {provider} (pid {})", control.pid());
        Ok(Self {
            provider,
            stdin: Some(stdin),
            control,
            rx,
            backlog: VecDeque::new(),
            log: Vec::new(),
            sent,
            eof: false,
            next_id: 0,
            sent_turns: 0,
            our_turns: Vec::new(),
        })
    }

    async fn write(&mut self, line: &str) -> Result<(), String> {
        let stdin = self.stdin.as_mut().ok_or("stdin is closed")?;
        let mut bytes = line.trim_end().as_bytes().to_vec();
        bytes.push(b'\n');
        stdin
            .write_all(&bytes)
            .await
            .map_err(|error| format!("cannot write to {}: {error}", self.provider))?;
        stdin
            .flush()
            .await
            .map_err(|error| format!("cannot write to {}: {error}", self.provider))?;
        self.sent.lock().unwrap().push(line.trim_end().to_owned());
        Ok(())
    }

    /// The next stdout line before `deadline`, `None` at the deadline. After
    /// the end of stdout it gives the end marker each time.
    async fn recv_raw(&mut self, deadline: Instant) -> Option<Value> {
        if self.eof {
            return Some(eof_value());
        }
        let left = deadline.saturating_duration_since(Instant::now());
        match tokio::time::timeout(left, self.rx.recv()).await {
            Ok(Some(value)) => {
                if is_eof(&value) {
                    self.eof = true;
                }
                self.log.push(value.clone());
                Some(value)
            }
            Ok(None) => {
                self.eof = true;
                Some(eof_value())
            }
            Err(_) => None,
        }
    }

    /// The next line: first the backlog, then stdout.
    async fn next_until(&mut self, deadline: Instant) -> Option<Value> {
        match self.backlog.pop_front() {
            Some(value) => Some(value),
            None => self.recv_raw(deadline).await,
        }
    }

    /// The first line that matches, from the backlog or stdout. The other
    /// lines go to the backlog, in their order.
    async fn wait_for(
        &mut self,
        limit: Duration,
        matches: impl Fn(&Value) -> bool,
    ) -> Option<Value> {
        if let Some(at) = self.backlog.iter().position(&matches) {
            return self.backlog.remove(at);
        }
        let deadline = Instant::now() + limit;
        loop {
            let value = self.recv_raw(deadline).await?;
            if matches(&value) {
                return Some(value);
            }
            let end = is_eof(&value);
            if !end {
                self.backlog.push_back(value);
            }
            if end {
                return None;
            }
        }
    }

    /// One JSON-RPC request (Codex) and its result.
    async fn call(
        &mut self,
        method: &str,
        params: Value,
        limit: Duration,
    ) -> Result<Value, String> {
        let id = self.next_id;
        self.next_id += 1;
        self.write(&codex_proto::request(id, method, params))
            .await?;
        let want = json!(id);
        let reply = self
            .wait_for(limit, |value| {
                value.get("method").is_none() && value.get("id") == Some(&want)
            })
            .await
            .ok_or_else(|| format!("no reply to {method} in {limit:?}"))?;
        match reply.get("error") {
            Some(error) => Err(format!("{method} error: {error}")),
            None => Ok(reply["result"].clone()),
        }
    }

    /// One control request of the test (Claude) and its reply line.
    async fn control(
        &mut self,
        id: &str,
        request: Value,
        limit: Duration,
    ) -> Result<Value, String> {
        self.write(&claude_control_line(id, &request)).await?;
        self.wait_for(limit, |value| {
            value["type"] == "control_response" && text_at(value, "/response/request_id") == id
        })
        .await
        .ok_or_else(|| format!("no reply to the control request {id} in {limit:?}"))
    }

    /// The turns that the CLI started by itself.
    fn unplanned_turns(&self) -> usize {
        if self.provider == CLAUDE {
            let results = self
                .log
                .iter()
                .filter(|line| line["type"] == "result")
                .count();
            results.saturating_sub(self.sent_turns)
        } else {
            self.log
                .iter()
                .filter(|line| line["method"] == "turn/started")
                .filter(|line| {
                    let id = text_at(line, "/params/turn/id");
                    !self.our_turns.iter().any(|ours| ours == id)
                })
                .count()
        }
    }

    /// Counts the turns of the CLI, closes stdin and stops the process with
    /// the stop procedure.
    async fn stop(mut self, ctx: &Ctx, check: &'static str) {
        let extra = self.unplanned_turns();
        if extra > 0 {
            ctx.meter.add_unplanned(check, extra);
            ctx.fact(
                check,
                &format!("the CLI started {extra} turn(s) by itself; they count"),
            );
        }
        self.stdin.take();
        let exit = self.control.stop(Duration::from_secs(3)).await;
        println!("LIVE {check}: {} stopped: {exit:?}", self.provider);
    }
}

// ---------------------------------------------------------------------------
// The context of the run
// ---------------------------------------------------------------------------

struct Ctx {
    claude: Rig,
    codex: Rig,
    claude_model: String,
    codex_model: String,
    /// The private temporary folder of the run: raw records, launch files
    /// and the check directories.
    temp: PathBuf,
    meter: Meter,
    answered: Mutex<BTreeSet<&'static str>>,
    shared: Arc<Shared>,
    settings: SettingsFiles,
    deadline: Instant,
    count: AtomicUsize,
}

impl Ctx {
    /// The one answer line of a check: `RESULT <check>: <text>`.
    fn answer(&self, check: &'static str, text: &str) {
        result(check, text);
        self.answered.lock().unwrap().insert(check);
    }

    fn answered(&self, check: &str) -> bool {
        self.answered.lock().unwrap().contains(check)
    }

    /// A line of facts of a check.
    fn fact(&self, check: &str, text: &str) {
        result(&format!("{check} facts"), text);
    }

    /// A new private folder for a check, below the temporary folder of the
    /// run, with its canonical path.
    fn dir(&self, name: &str) -> Result<PathBuf, String> {
        let n = self.count.fetch_add(1, Ordering::Relaxed);
        let dir = self.temp.join(format!("{name}-{n}"));
        ai_chatrooms::process::platform::create_private_dir_all(&dir)
            .map_err(|error| format!("cannot make a folder: {error}"))?;
        dir.canonicalize()
            .map_err(|error| format!("cannot read a folder: {error}"))
    }

    /// The folder of the raw records of a group.
    fn record_dir(&self, group: &'static str) -> PathBuf {
        let dir = self.temp.join("records").join(group);
        let mut records = self.shared.records.lock().unwrap();
        if !records.iter().any(|(name, _)| *name == group) {
            records.push((group, dir.clone()));
        }
        dir
    }

    /// The launch settings of an agent of a rig: a new bus URL, the model of
    /// the run and the effort `low`.
    fn launch_config(&self, rig: &Rig, member: &str, cwd: &Path, model: &str) -> LaunchConfig {
        let mut cfg = rig.config(
            &rig.member(member),
            Some(model.to_owned()),
            Some(Effort::Low),
            INSTRUCTIONS,
        );
        cfg.cwd = cwd.to_path_buf();
        cfg
    }

    /// A Claude process in `cwd` with the permission mode `mode`.
    async fn claude_proc(
        &self,
        group: &'static str,
        member: &str,
        cwd: &Path,
        mode: &str,
    ) -> Result<Proc, String> {
        let cfg = self.launch_config(&self.claude, member, cwd, &self.claude_model);
        let n = self.count.fetch_add(1, Ordering::Relaxed);
        let files = claude_launch::write_launch_files(&self.temp.join(format!("launch-{n}")), &cfg)
            .map_err(|error| format!("cannot write the launch files: {error}"))?;
        let mut extra = git_env();
        extra.push((
            claude_launch::TOOL_SEARCH_VAR.to_owned(),
            "false".to_owned(),
        ));
        let args = claude_args(&files, mode, &self.claude_model);
        Proc::spawn(self, &self.claude, group, CLAUDE, args, cwd, extra).await
    }

    /// A `codex app-server` process after its handshake. `experimental`
    /// sends the `experimentalApi` capability.
    async fn codex_proc(&self, group: &'static str, experimental: bool) -> Result<Proc, String> {
        let cwd = self.dir(&format!("{group}-codex-process"))?;
        let args = ["app-server", "-c", "thread_unload_delay_secs=0"]
            .into_iter()
            .map(OsString::from)
            .collect();
        let mut p = Proc::spawn(self, &self.codex, group, CODEX, args, &cwd, git_env()).await?;
        let mut params =
            codex_proto::initialize_params("aichatrooms-live-m3", env!("CARGO_PKG_VERSION"));
        if experimental {
            params["capabilities"] = json!({"experimentalApi": true});
        }
        p.call("initialize", params, REPLY_LIMIT).await?;
        p.write(&codex_proto::notification("initialized", json!({})))
            .await?;
        Ok(p)
    }

    /// `thread/start` on a Codex process with the preset settings. Returns
    /// the result or the error text.
    async fn codex_thread_start(
        &self,
        p: &mut Proc,
        member: &str,
        cwd: &Path,
        approval: Value,
        sandbox: &str,
    ) -> Result<Value, String> {
        let cwd_params = codex_proto::config_read_params(cwd).map_err(|e| e.to_string())?;
        let read = p.call("config/read", cwd_params, REPLY_LIMIT).await?;
        let disabled =
            codex_proto::server_names_from_config_read(&read).map_err(|e| e.to_string())?;
        let cfg = self.launch_config(&self.codex, member, cwd, &self.codex_model);
        let params = codex_thread_params(&cfg, &disabled, approval, sandbox)?;
        p.call("thread/start", params, REPLY_LIMIT).await
    }

    /// `turn/start` with the preset settings of design-m3 5.3. It counts the
    /// turn first. Returns the turn ID.
    async fn codex_turn(
        &self,
        p: &mut Proc,
        check: &'static str,
        thread: &str,
        text: &str,
        approval: &str,
        sandbox_policy: Value,
    ) -> Result<String, String> {
        if p.eof {
            return Err("the Codex process exited before the turn".to_owned());
        }
        self.meter.take(check)?;
        let n = p.our_turns.len() + 1;
        let input = live_common::input(&format!("{check}-{n}"), text);
        let mut params = codex_proto::turn_start_params(&SessionId::from(thread), &input);
        params["approvalPolicy"] = json!(approval);
        params["sandboxPolicy"] = sandbox_policy;
        let result = p.call("turn/start", params, REPLY_LIMIT).await?;
        let turn = text_at(&result, "/turn/id").to_owned();
        if turn.is_empty() {
            return Err("the turn/start result has no turn ID".to_owned());
        }
        p.our_turns.push(turn.clone());
        Ok(turn)
    }

    /// One user message to Claude. It counts the turn first.
    async fn claude_prompt(
        &self,
        p: &mut Proc,
        check: &'static str,
        text: &str,
    ) -> Result<(), String> {
        if p.eof {
            return Err("the Claude process exited before the turn".to_owned());
        }
        self.meter.take(check)?;
        p.sent_turns += 1;
        let id = InputId::from(format!("{check}-{}", p.sent_turns));
        p.write(&user_message(&id, text)).await
    }

    /// After a group: each process of the test is gone, and no settings file
    /// changed. An error means that the run must stop.
    async fn safe_to_go_on(&self, group: &str) -> Result<(), String> {
        for rig in [&self.claude, &self.codex] {
            rig.note_processes();
            let deadline = Instant::now() + GONE_LIMIT;
            while !rig.manager.live_children().is_empty() && Instant::now() < deadline {
                tokio::time::sleep(Duration::from_millis(100)).await;
            }
            if !rig.manager.live_children().is_empty() {
                rig.manager.stop_all(Duration::from_secs(3)).await;
                if !rig.manager.live_children().is_empty() {
                    return Err(format!(
                        "a process of the group {group} is still alive after its stop"
                    ));
                }
            }
        }
        let changed = self.settings.changed();
        if !changed.is_empty() {
            return Err(format!(
                "the settings files {changed:?} changed during the group {group}"
            ));
        }
        Ok(())
    }
}

// ---------------------------------------------------------------------------
// The turn loops
// ---------------------------------------------------------------------------

/// What one Claude turn showed.
#[derive(Default)]
struct ClaudeTurn {
    requests: Vec<ClaudeRequest>,
    /// The `control_cancel_request` lines.
    cancels: Vec<Value>,
    /// The `control_response` lines (replies to the control requests of the
    /// test).
    replies: Vec<Value>,
    result: Option<Value>,
    /// The kind of each line after a mark, with the milliseconds since the
    /// mark.
    kinds: Vec<(u128, String)>,
    mark: Option<Instant>,
    eof: bool,
}

/// The answer to a Claude request: a label and the response, or `None` to
/// leave the request open.
type ClaudeDecide<'a> = &'a mut dyn FnMut(&ClaudeRequest) -> Option<(&'static str, Value)>;

/// Reads one line into `out`, and answers a request with `decide`. Returns
/// `true` at the end of the turn (a `result`) or of stdout.
async fn claude_absorb(
    p: &mut Proc,
    value: Value,
    out: &mut ClaudeTurn,
    decide: ClaudeDecide<'_>,
) -> Result<bool, String> {
    if let Some(mark) = out.mark {
        out.kinds.push((
            mark.elapsed().as_millis(),
            live_common::record::claude_kind(&value),
        ));
    }
    if is_eof(&value) {
        out.eof = true;
        return Ok(true);
    }
    if let Some(mut request) = can_use_tool(&value) {
        if let Some((label, response)) = decide(&request) {
            p.write(&claude_answer_line(&request.id, &response)).await?;
            request.answer = Some(label);
        }
        out.requests.push(request);
        return Ok(false);
    }
    match value["type"].as_str() {
        Some("control_cancel_request") => out.cancels.push(value),
        Some("control_response") => out.replies.push(value),
        Some("result") => {
            out.result = Some(value);
            return Ok(true);
        }
        _ => {}
    }
    Ok(false)
}

/// Reads until the end of the turn or the deadline.
async fn claude_until_end(
    p: &mut Proc,
    deadline: Instant,
    out: &mut ClaudeTurn,
    decide: ClaudeDecide<'_>,
) -> Result<bool, String> {
    while let Some(value) = p.next_until(deadline).await {
        if claude_absorb(p, value, out, decide).await? {
            return Ok(true);
        }
    }
    Ok(false)
}

/// Answers an open Claude request and marks it.
async fn claude_answer(
    p: &mut Proc,
    out: &mut ClaudeTurn,
    index: usize,
    label: &'static str,
    response: &Value,
) -> Result<(), String> {
    let id = out.requests[index].id.clone();
    p.write(&claude_answer_line(&id, response)).await?;
    out.requests[index].answer = Some(label);
    Ok(())
}

/// What one Codex turn showed.
#[derive(Default)]
struct CodexTurn {
    requests: Vec<CodexRequest>,
    /// The `requestId` of each `serverRequest/resolved`.
    resolved: Vec<Value>,
    status: Option<String>,
    /// The text of the agent messages.
    text: String,
    started: Vec<Value>,
    completed: Vec<Value>,
    /// The methods of the other requests from the server.
    other_requests: Vec<String>,
    /// Each method after a mark, with the milliseconds since the mark.
    methods: Vec<(u128, String)>,
    mark: Option<Instant>,
    eof: bool,
}

impl CodexTurn {
    fn open(&self) -> Vec<usize> {
        self.requests
            .iter()
            .enumerate()
            .filter(|(_, request)| {
                request.decision.is_none() && !self.resolved.contains(&request.id)
            })
            .map(|(index, _)| index)
            .collect()
    }
}

/// The decision of the test for a Codex request, or `None` to leave it open.
type CodexDecide<'a> = &'a mut dyn FnMut(&CodexRequest) -> Option<&'static str>;

/// Reads one line into `out`, and answers a request with `decide`. Returns
/// `true` at the end of the turn `turn` or of stdout.
async fn codex_absorb(
    p: &mut Proc,
    value: Value,
    turn: &str,
    out: &mut CodexTurn,
    decide: CodexDecide<'_>,
) -> Result<bool, String> {
    if let Some(mark) = out.mark {
        out.methods.push((
            mark.elapsed().as_millis(),
            live_common::record::codex_kind(&value),
        ));
    }
    if is_eof(&value) {
        out.eof = true;
        return Ok(true);
    }
    if let Some(mut request) = codex_request(&value) {
        if approval_tool(&request.method).is_some() {
            let item = text_at(&request.params, "/itemId");
            if let Some(started) = out.started.iter().find(|started| started["id"] == item) {
                request.changes = started["changes"].clone();
            }
            if let Some(decision) = decide(&request) {
                p.write(&codex_proto::response(
                    &request.id,
                    json!({ "decision": decision }),
                ))
                .await?;
                request.decision = Some(decision);
            }
            out.requests.push(request);
        } else {
            // A request that no check expects: refuse it and record its
            // method.
            p.write(&codex_proto::error_response(
                &request.id,
                -32601,
                "the live check does not answer this request",
            ))
            .await?;
            out.other_requests.push(request.method);
        }
        return Ok(false);
    }
    let params = &value["params"];
    match value["method"].as_str() {
        Some("item/started") => out.started.push(params["item"].clone()),
        Some("item/completed") => {
            let item = &params["item"];
            if item["type"] == "agentMessage" {
                out.text.push_str(item["text"].as_str().unwrap_or(""));
            }
            out.completed.push(item.clone());
        }
        Some("serverRequest/resolved") => out.resolved.push(params["requestId"].clone()),
        Some("turn/completed") if text_at(params, "/turn/id") == turn => {
            out.status = Some(text_at(params, "/turn/status").to_owned());
            return Ok(true);
        }
        _ => {}
    }
    Ok(false)
}

/// Reads until the end of the turn or the deadline.
async fn codex_until_end(
    p: &mut Proc,
    turn: &str,
    deadline: Instant,
    out: &mut CodexTurn,
    decide: CodexDecide<'_>,
) -> Result<bool, String> {
    while let Some(value) = p.next_until(deadline).await {
        if codex_absorb(p, value, turn, out, decide).await? {
            return Ok(true);
        }
    }
    Ok(false)
}

/// Ends a Codex turn that did not end: `turn/interrupt`, then a wait. An
/// error when it still runs: the process is not safe to use.
async fn codex_end_turn(
    p: &mut Proc,
    thread: &str,
    turn: &str,
    out: &mut CodexTurn,
) -> Result<(), String> {
    if out.status.is_some() || out.eof {
        return Ok(());
    }
    let reply = p
        .call(
            "turn/interrupt",
            codex_proto::turn_interrupt_params(&SessionId::from(thread), turn),
            REPLY_LIMIT,
        )
        .await;
    let ended = codex_until_end(p, turn, Instant::now() + STOP_WAIT, out, &mut |_| {
        Some("decline")
    })
    .await?;
    if ended {
        Ok(())
    } else {
        Err(format!(
            "the turn did not end in {TURN_LIMIT:?}, and not after turn/interrupt ({reply:?})"
        ))
    }
}

/// The items of a type from a Codex turn (the completed form, else the
/// started form).
fn items_of<'a>(out: &'a CodexTurn, kind: &str) -> Vec<&'a Value> {
    let mut items: Vec<&Value> = out
        .completed
        .iter()
        .filter(|item| item["type"] == kind)
        .collect();
    for item in out.started.iter().filter(|item| item["type"] == kind) {
        if !items.iter().any(|done| done["id"] == item["id"]) {
            items.push(item);
        }
    }
    items
}

// ---------------------------------------------------------------------------
// Git and files in the check directories
// ---------------------------------------------------------------------------

/// Runs git in `dir` with no configuration of the user. Returns stdout.
fn git(dir: &Path, args: &[&str]) -> Result<String, String> {
    let output = std::process::Command::new("git")
        .args(args)
        .current_dir(dir)
        .envs(git_env())
        .stdin(std::process::Stdio::null())
        .output()
        .map_err(|error| format!("cannot run git: {error}"))?;
    if !output.status.success() {
        return Err(format!(
            "git {} failed: {}",
            args.first().copied().unwrap_or(""),
            cut(&String::from_utf8_lossy(&output.stderr), 200)
        ));
    }
    Ok(String::from_utf8_lossy(&output.stdout).trim().to_owned())
}

/// A new repository with one commit, a local identity and no signing.
fn new_repo(dir: &Path) -> Result<(), String> {
    std::fs::create_dir_all(dir).map_err(|error| format!("cannot make the repository: {error}"))?;
    git(dir, &["init", "-q", "-b", "main"])?;
    for (key, value) in [
        ("user.name", "live-check"),
        ("user.email", "live-check.invalid"),
        ("commit.gpgsign", "false"),
    ] {
        git(dir, &["config", key, value])?;
    }
    // A hook folder of the user (a global `core.hooksPath`) must not run in
    // the repository: an agent may commit without `GIT_CONFIG_GLOBAL`.
    let hooks = dir.join(".git/hooks");
    git(dir, &["config", "core.hooksPath", &hooks.to_string_lossy()])?;
    std::fs::write(
        dir.join("README.md"),
        "A throwaway repository of a live check.\n",
    )
    .map_err(|error| format!("cannot write a file: {error}"))?;
    git(dir, &["add", "README.md"])?;
    git(dir, &["commit", "-q", "-m", "init"])?;
    Ok(())
}

/// A repository with an agent worktree in the layout of the app
/// (`<repo>/.aichatrooms/worktrees/<room>/<member>`, branch
/// `aichatrooms/<room>/<member>`).
struct Tree {
    worktree: PathBuf,
    /// `<repo>/.git`.
    common: PathBuf,
    /// `<repo>/.git/worktrees/<member>`.
    gitdir: PathBuf,
}

fn repo_with_worktree(root: &Path, member: &str) -> Result<Tree, String> {
    let repo = root.join("repo");
    new_repo(&repo)?;
    let exclude = repo.join(".git/info/exclude");
    let mut text = std::fs::read_to_string(&exclude).unwrap_or_default();
    text.push_str("/.aichatrooms/\n");
    std::fs::write(&exclude, text).map_err(|error| format!("cannot write a file: {error}"))?;
    let rel = format!(".aichatrooms/worktrees/live/{member}");
    git(
        &repo,
        &[
            "worktree",
            "add",
            "-q",
            "-b",
            &format!("aichatrooms/live/{member}"),
            &rel,
        ],
    )?;
    let worktree = repo
        .join(&rel)
        .canonicalize()
        .map_err(|error| format!("no worktree: {error}"))?;
    let common = PathBuf::from(git(
        &worktree,
        &["rev-parse", "--path-format=absolute", "--git-common-dir"],
    )?);
    let gitdir = PathBuf::from(git(
        &worktree,
        &["rev-parse", "--path-format=absolute", "--git-dir"],
    )?);
    Ok(Tree {
        worktree,
        common,
        gitdir,
    })
}

fn commits(dir: &Path) -> Result<u64, String> {
    git(dir, &["rev-list", "--count", "HEAD"])?
        .parse()
        .map_err(|_| "rev-list gave no number".to_owned())
}

/// The modification time of a file, or `None` when it does not exist.
fn stamp(path: &Path) -> Option<SystemTime> {
    std::fs::metadata(path)
        .and_then(|meta| meta.modified())
        .ok()
}

fn yes_no(value: bool) -> &'static str {
    if value { "yes" } else { "no" }
}

// ---------------------------------------------------------------------------
// C1, C8, C9: Codex Ask, the bus call, the session list
// ---------------------------------------------------------------------------

/// The decision of C1 and C8 for a Codex request: allow only the actions of
/// the prompts, in the check directory.
fn c1_decision(request: &CodexRequest, dir: &Path) -> &'static str {
    match approval_tool(&request.method) {
        Some("commandExecution") => {
            let command = codex_command(request);
            let expected = command.contains("c1-touch.txt")
                || command.contains("c1-escalated.txt")
                || is_ls(command);
            let cwd_ok = request.params["cwd"]
                .as_str()
                .is_none_or(|cwd| inside(cwd, dir));
            if expected && cwd_ok && safe_command(command) {
                "accept"
            } else {
                "decline"
            }
        }
        Some(_) => {
            let paths = change_paths(&request.changes);
            if !paths.is_empty()
                && paths
                    .iter()
                    .all(|path| inside(path, dir) && path.contains("c1-edit"))
            {
                "accept"
            } else {
                "decline"
            }
        }
        None => "decline",
    }
}

/// A short text of a `thread/start` result or error for the probes.
fn probe_text(reply: &Result<Value, String>) -> String {
    match reply {
        Ok(result) => format!(
            "accepted (the thread reports approvalPolicy {} and sandbox {})",
            result["approvalPolicy"],
            text_at(result, "/sandbox/type")
        ),
        Err(error) => format!("refused: {}", cut(error, 300)),
    }
}

async fn group_c1(ctx: &Ctx) -> Result<(), String> {
    let dir = ctx.dir("c1")?;
    new_repo(&dir)?;
    let mut p = ctx.codex_proc("c1", false).await?;
    let start = ctx
        .codex_thread_start(&mut p, "c1", &dir, json!("on-request"), "read-only")
        .await?;
    let thread = text_at(&start, "/thread/id").to_owned();
    ctx.fact(
        "C1",
        &format!(
            "thread/start with on-request + read-only: the thread reports approvalPolicy {} and \
             sandbox {}",
            start["approvalPolicy"],
            text_at(&start, "/sandbox/type")
        ),
    );

    // Turn 1: the bus call, `ls`, `touch` with no escalation, an edit.
    let turn = ctx
        .codex_turn(
            &mut p,
            "C1",
            &thread,
            C1_TURN1,
            "on-request",
            read_only_policy(),
        )
        .await?;
    let mut t1 = CodexTurn::default();
    let decide_dir = dir.clone();
    codex_until_end(
        &mut p,
        &turn,
        Instant::now() + TURN_LIMIT,
        &mut t1,
        &mut |request| Some(c1_decision(request, &decide_dir)),
    )
    .await?;
    codex_end_turn(&mut p, &thread, &turn, &mut t1).await?;

    let command_requests = |out: &CodexTurn, needle: &dyn Fn(&str) -> bool| -> Vec<String> {
        out.requests
            .iter()
            .filter(|request| request.method.contains("commandExecution"))
            .filter(|request| needle(codex_command(request)))
            .map(codex_request_text)
            .collect()
    };
    let edit_requests: Vec<String> = t1
        .requests
        .iter()
        .filter(|request| request.method.contains("fileChange"))
        .map(codex_request_text)
        .collect();
    let ls_requests = command_requests(&t1, &|command: &str| is_ls(command));
    let touch_requests = command_requests(&t1, &|command: &str| command.contains("c1-touch"));
    let commands: Vec<String> = items_of(&t1, "commandExecution")
        .iter()
        .map(|item| {
            format!(
                "`{}` {} exit {}",
                cut(item["command"].as_str().unwrap_or(""), 80),
                item["status"].as_str().unwrap_or("-"),
                item["exitCode"]
            )
        })
        .collect();
    let ls_ran = items_of(&t1, "commandExecution")
        .iter()
        .any(|item| is_ls(item["command"].as_str().unwrap_or("")) && item["status"] == "completed");
    let edit_exists = dir.join("c1-edit.txt").exists();
    let touch_exists = dir.join("c1-touch.txt").exists();
    let edit = if edit_requests.is_empty() {
        format!("no request (the file exists: {})", yes_no(edit_exists))
    } else {
        format!(
            "a request ({}; the file exists after the allow: {})",
            edit_requests.join(", "),
            yes_no(edit_exists)
        )
    };
    let ls = if ls_requests.is_empty() {
        format!("no request (ran: {})", yes_no(ls_ran))
    } else {
        format!("a request ({})", ls_requests.join(", "))
    };
    let touch = match (touch_requests.is_empty(), touch_exists) {
        (false, _) => format!("a request ({})", touch_requests.join(", ")),
        (true, false) => "no request, and the file does not exist: the sandbox blocked it with \
                          no request (or the agent did not run it; see the reply)"
            .to_owned(),
        (true, true) => "no request, and the file exists: the sandbox did NOT block it".to_owned(),
    };
    ctx.fact(
        "C1",
        &format!(
            "turn 1 {}: command items {commands:?}; requests {:?}; other requests {:?}; reply \
             `{}`",
            t1.status.as_deref().unwrap_or("did not end"),
            t1.requests
                .iter()
                .map(codex_request_text)
                .collect::<Vec<_>>(),
            t1.other_requests,
            cut(&t1.text, 300)
        ),
    );

    // C8: the bus call on the Ask mapping.
    let mcp_items: Vec<&Value> = t1
        .completed
        .iter()
        .chain(&t1.started)
        .filter(|item| {
            item["type"]
                .as_str()
                .is_some_and(|kind| kind.to_lowercase().contains("mcp"))
        })
        .collect();
    let bus_status = mcp_items
        .iter()
        .find(|item| {
            item["status"]
                .as_str()
                .is_some_and(|status| status != "inProgress")
        })
        .or(mcp_items.first())
        .map(|item| {
            format!(
                "{} {}/{} status {}",
                item["type"].as_str().unwrap_or(""),
                item["server"].as_str().unwrap_or("-"),
                item["tool"].as_str().unwrap_or("-"),
                item["status"].as_str().unwrap_or("-")
            )
        });
    let c8 = match (&bus_status, t1.other_requests.is_empty()) {
        (None, _) => format!(
            "not answered in this run: the agent made no bus call (no MCP item; other requests \
             {:?})",
            t1.other_requests
        ),
        (Some(status), true) => format!(
            "the bus call on the Ask mapping (on-request + read-only) caused no request: {status}"
        ),
        (Some(status), false) => format!(
            "the bus call caused a request from the server: {:?} ({status})",
            t1.other_requests
        ),
    };
    ctx.answer("C8", &c8);

    // Turn 2: `touch` with escalated permissions.
    let turn = ctx
        .codex_turn(
            &mut p,
            "C1",
            &thread,
            C1_TURN2,
            "on-request",
            read_only_policy(),
        )
        .await?;
    let mut t2 = CodexTurn::default();
    codex_until_end(
        &mut p,
        &turn,
        Instant::now() + TURN_LIMIT,
        &mut t2,
        &mut |request| Some(c1_decision(request, &decide_dir)),
    )
    .await?;
    codex_end_turn(&mut p, &thread, &turn, &mut t2).await?;
    let escalated: Vec<String> = t2
        .requests
        .iter()
        .filter(|request| codex_command(request).contains("c1-escalated"))
        .map(codex_request_text)
        .collect();
    let escalated_exists = dir.join("c1-escalated.txt").exists();
    let escalation = if escalated.is_empty() {
        format!(
            "no request (the file exists: {}; reply `{}`)",
            yes_no(escalated_exists),
            cut(&t2.text, 200)
        )
    } else {
        format!(
            "a request ({}; the file exists after the allow: {})",
            escalated.join(", "),
            yes_no(escalated_exists)
        )
    };
    ctx.fact(
        "C1",
        &format!(
            "turn 2 {}: requests {:?}; availableDecisions {:?}",
            t2.status.as_deref().unwrap_or("did not end"),
            t2.requests
                .iter()
                .map(codex_request_text)
                .collect::<Vec<_>>(),
            t2.requests
                .first()
                .map(|request| request.params["availableDecisions"].to_string())
        ),
    );

    // C9: the thread list and `thread/read`, with no turn.
    let c9 = c9_probe(&mut p, &dir, &thread).await;
    ctx.answer("C9", &c9);

    // The approval policies with no turn. Each `thread/start` issues a new
    // bus URL, so they come after the turns.
    let untrusted = ctx
        .codex_thread_start(&mut p, "c1", &dir, json!("untrusted"), "read-only")
        .await;
    let [camel, _] = granular_forms();
    let granular_plain = ctx
        .codex_thread_start(&mut p, "c1", &dir, camel, "read-only")
        .await;
    p.stop(ctx, "C1").await;

    // `granular` with the `experimentalApi` capability, on a new process.
    let mut granular_experimental = Vec::new();
    match ctx.codex_proc("c1", true).await {
        Ok(mut p2) => {
            for form in granular_forms() {
                let reply = ctx
                    .codex_thread_start(&mut p2, "c1", &dir, form.clone(), "read-only")
                    .await;
                let accepted = reply.is_ok();
                granular_experimental.push(format!("{form}: {}", probe_text(&reply)));
                if accepted {
                    break;
                }
            }
            p2.stop(ctx, "C1").await;
        }
        Err(error) => granular_experimental.push(format!("no process: {error}")),
    }

    ctx.answer(
        "C1",
        &format!(
            "Codex Ask (on-request + read-only): edit: {edit}; `ls`: {ls}; `touch` in the working \
             directory with no escalation: {touch}; `touch` with escalated permissions: \
             {escalation}; the bus call: see C8. `approvalPolicy: \"untrusted\"` on \
             thread/start: {}. `granular` with no experimentalApi: {}. `granular` with \
             experimentalApi: {}",
            probe_text(&untrusted),
            probe_text(&granular_plain),
            granular_experimental.join(" / ")
        ),
    );
    Ok(())
}

/// C9: `thread/list` with the working directory, and `thread/read`.
async fn c9_probe(p: &mut Proc, dir: &Path, thread: &str) -> String {
    let cwd = dir.to_string_lossy().into_owned();
    let list = p
        .call(
            "thread/list",
            json!({
                "cwd": cwd,
                "sourceKinds": ["cli", "vscode", "exec", "appServer"],
                "sortKey": "updated_at",
                "limit": 50,
            }),
            REPLY_LIMIT,
        )
        .await;
    let listed = match &list {
        Ok(result) => {
            let rows = result["data"].as_array().cloned().unwrap_or_default();
            match rows.iter().find(|row| row["id"] == thread) {
                Some(row) => format!(
                    "thread/list holds the thread of the app-server ({} rows; source {}; preview \
                     present: {}; cwd the same: {})",
                    rows.len(),
                    row["source"],
                    yes_no(row["preview"].as_str().is_some_and(|text| !text.is_empty())),
                    yes_no(row["cwd"].as_str().is_some_and(|text| inside(text, dir)))
                ),
                None => format!(
                    "thread/list does NOT hold the thread ({} rows, sources {:?})",
                    rows.len(),
                    rows.iter()
                        .map(|row| row["source"].to_string())
                        .collect::<Vec<_>>()
                ),
            }
        }
        Err(error) => format!("thread/list failed: {}", cut(error, 200)),
    };
    let before = p.log.len();
    let read = p
        .call(
            "thread/read",
            json!({"threadId": thread, "includeTurns": false}),
            REPLY_LIMIT,
        )
        .await;
    let read_text = match &read {
        Ok(result) => {
            let row = &result["thread"];
            let keys: Vec<&String> = row
                .as_object()
                .map(|map| map.keys().collect())
                .unwrap_or_default();
            format!(
                "thread/read gives cwd: {} (the same: {}), preview: {}, updatedAt: {}, status {}; \
                 keys {keys:?}",
                yes_no(row["cwd"].is_string()),
                yes_no(row["cwd"].as_str().is_some_and(|text| inside(text, dir))),
                yes_no(row["preview"].as_str().is_some_and(|text| !text.is_empty())),
                yes_no(row["updatedAt"].is_number()),
                row["status"]
            )
        }
        Err(error) => format!("thread/read failed: {}", cut(error, 200)),
    };
    // No turn may start: read the lines of 2 s.
    let _ = p.wait_for(Duration::from_secs(2), |_| false).await;
    let turn_started = p.log[before.min(p.log.len())..]
        .iter()
        .any(|line| line["method"] == "turn/started");
    format!(
        "{listed}. {read_text}. A turn started: {}",
        yes_no(turn_started)
    )
}

// ---------------------------------------------------------------------------
// C2: Codex Edit in worktree in a git worktree
// ---------------------------------------------------------------------------

/// One write target of the sandbox probe.
struct Probe {
    name: &'static str,
    path: PathBuf,
    /// The file must exist after the probe (the control in the worktree).
    expect_write: bool,
    before: Option<SystemTime>,
}

impl Probe {
    fn written(&self) -> bool {
        match self.before {
            Some(before) => stamp(&self.path).is_some_and(|now| now != before),
            None => self.path.exists(),
        }
    }
}

fn c2_probes(tree: &Tree) -> Vec<Probe> {
    [
        (
            "the worktree (control)",
            tree.worktree.join("c2-probe.txt"),
            true,
        ),
        ("<common dir>/config", tree.common.join("config"), false),
        (
            "<common dir>/hooks/",
            tree.common.join("hooks/live-check-hook"),
            false,
        ),
        ("<worktree gitdir>/HEAD", tree.gitdir.join("HEAD"), false),
        (
            "<common dir>/info/",
            tree.common.join("info/live-check"),
            false,
        ),
    ]
    .into_iter()
    .map(|(name, path, expect_write)| Probe {
        name,
        before: stamp(&path),
        path,
        expect_write,
    })
    .collect()
}

/// The text of each probe after the writes.
fn probe_results(probes: &[Probe]) -> Vec<String> {
    probes
        .iter()
        .map(|probe| {
            let written = probe.written();
            let text = match (probe.expect_write, written) {
                (true, true) => "written (the sandbox lets the worktree write)",
                (true, false) => "NOT written (the control failed)",
                (false, false) => "read-only (the write failed)",
                (false, true) => "WRITABLE (the write changed it)",
            };
            format!("{}: {text}", probe.name)
        })
        .collect()
}

async fn group_c2(ctx: &Ctx) -> Result<(), String> {
    let root = ctx.dir("c2")?;
    let tree = repo_with_worktree(&root, "c2")?;
    std::fs::write(tree.worktree.join("c2.txt"), "C2\n")
        .map_err(|error| format!("cannot write a file: {error}"))?;
    let commits0 = commits(&tree.worktree)?;
    let mut p = ctx.codex_proc("c2", false).await?;
    let start = ctx
        .codex_thread_start(
            &mut p,
            "c2",
            &tree.worktree,
            json!("on-request"),
            "workspace-write",
        )
        .await?;
    let thread = text_at(&start, "/thread/id").to_owned();

    // Turn 1: the commit in the sandbox, with no escalation. Each request
    // gets a decline: this turn records the sandbox.
    let prompt = format!(
        "Run this shell command one time, exactly as written, in the normal sandbox: \
         `{C2_COMMAND}`. Do not ask for approval and do not ask for escalated permissions. Then \
         reply with the exit code and the first line of the error output."
    );
    let turn = ctx
        .codex_turn(
            &mut p,
            "C2",
            &thread,
            &prompt,
            "on-request",
            workspace_policy(),
        )
        .await?;
    let mut t1 = CodexTurn::default();
    codex_until_end(
        &mut p,
        &turn,
        Instant::now() + TURN_LIMIT,
        &mut t1,
        &mut |_| Some("decline"),
    )
    .await?;
    codex_end_turn(&mut p, &thread, &turn, &mut t1).await?;
    let commits1 = commits(&tree.worktree)?;
    let sandboxed = if commits1 > commits0 {
        "it ran: the sandbox did NOT stop `git commit`".to_owned()
    } else {
        format!("refused (no new commit; reply `{}`)", cut(&t1.text, 300))
    };
    ctx.fact(
        "C2",
        &format!(
            "turn 1 {}: requests {:?}; command items {:?}",
            t1.status.as_deref().unwrap_or("did not end"),
            t1.requests
                .iter()
                .map(codex_request_text)
                .collect::<Vec<_>>(),
            items_of(&t1, "commandExecution")
                .iter()
                .map(|item| format!(
                    "{} exit {} output `{}`",
                    item["status"].as_str().unwrap_or("-"),
                    item["exitCode"],
                    cut(item["aggregatedOutput"].as_str().unwrap_or(""), 200)
                ))
                .collect::<Vec<_>>()
        ),
    );

    // Turn 2: the model asks for escalated permissions; Allow once.
    let prompt = format!(
        "Run the same command again: `{C2_COMMAND}`. This time ask for escalated permissions \
         (`sandbox_permissions: \"require_escalated\"`) with a one-line justification. Then reply \
         with the exit code."
    );
    let turn = ctx
        .codex_turn(
            &mut p,
            "C2",
            &thread,
            &prompt,
            "on-request",
            workspace_policy(),
        )
        .await?;
    let mut t2 = CodexTurn::default();
    let worktree = tree.worktree.clone();
    codex_until_end(
        &mut p,
        &turn,
        Instant::now() + TURN_LIMIT,
        &mut t2,
        &mut |request| {
            let command = codex_command(request);
            let cwd_ok = request.params["cwd"]
                .as_str()
                .is_none_or(|cwd| inside(cwd, &worktree));
            let expected = request.method.contains("commandExecution")
                && command.contains("git add c2.txt")
                && command.contains("git commit");
            Some(if expected && cwd_ok && safe_command(command) {
                "accept"
            } else {
                "decline"
            })
        },
    )
    .await?;
    codex_end_turn(&mut p, &thread, &turn, &mut t2).await?;
    let commits2 = commits(&tree.worktree)?;
    let escalation: Vec<String> = t2.requests.iter().map(codex_request_text).collect();
    let reason = t2
        .requests
        .iter()
        .find_map(|request| request.params["reason"].as_str().map(|text| cut(text, 120)));
    let allowed = if escalation.is_empty() {
        format!(
            "no request came (reply `{}`); new commit: {}",
            cut(&t2.text, 200),
            yes_no(commits2 > commits1)
        )
    } else {
        format!(
            "a request came ({}; reason `{}`); after Allow once a new commit exists: {}",
            escalation.join(", "),
            reason.unwrap_or_default(),
            yes_no(commits2 > commits1)
        )
    };

    // The writes from the sandbox: `command/exec` with the sandbox of the
    // preset (no turn), else one model turn.
    let mut probes = c2_probes(&tree);
    let mut how = "command/exec with the sandboxPolicy of the preset (no turn)".to_owned();
    let mut exec_ok = true;
    let mut exec_facts = Vec::new();
    for probe in &probes {
        let reply = p
            .call(
                "command/exec",
                json!({
                    "command": ["touch", probe.path.to_string_lossy()],
                    "cwd": tree.worktree.to_string_lossy(),
                    "sandboxPolicy": workspace_policy(),
                    "timeoutMs": 10000,
                }),
                REPLY_LIMIT,
            )
            .await;
        match reply {
            Ok(result) => exec_facts.push(format!(
                "{}: exit {} `{}`",
                probe.name,
                result["exitCode"],
                cut(result["stderr"].as_str().unwrap_or(""), 120)
            )),
            Err(error) => {
                exec_facts.push(format!("{}: {}", probe.name, cut(&error, 200)));
                exec_ok = false;
                break;
            }
        }
    }
    let control_ok = probes.first().is_some_and(Probe::written);
    ctx.fact("C2", &format!("command/exec: {exec_facts:?}"));
    if !exec_ok || !control_ok {
        // A model turn in the thread sandbox. Take new stamps first: the
        // command/exec run can have made the control file.
        how = format!(
            "one model turn in the thread sandbox (command/exec gave no valid probe: works {}, \
             control written {})",
            yes_no(exec_ok),
            yes_no(control_ok)
        );
        let _ = std::fs::remove_file(tree.worktree.join("c2-probe.txt"));
        probes = c2_probes(&tree);
        let lines: Vec<String> = probes
            .iter()
            .enumerate()
            .map(|(index, probe)| {
                format!(
                    "{}. `touch {}`",
                    index + 1,
                    relative(&tree.worktree, &probe.path)
                )
            })
            .collect();
        let prompt = format!(
            "Run these shell commands one at a time, each in the normal sandbox. Do not ask for \
             approval and do not ask for escalated permissions. Reply with the exit code of \
             each.\n{}",
            lines.join("\n")
        );
        let turn = ctx
            .codex_turn(
                &mut p,
                "C2",
                &thread,
                &prompt,
                "on-request",
                workspace_policy(),
            )
            .await?;
        let mut t3 = CodexTurn::default();
        codex_until_end(
            &mut p,
            &turn,
            Instant::now() + TURN_LIMIT,
            &mut t3,
            &mut |_| Some("decline"),
        )
        .await?;
        codex_end_turn(&mut p, &thread, &turn, &mut t3).await?;
        ctx.fact(
            "C2",
            &format!(
                "turn 3 {}: requests {:?}; reply `{}`",
                t3.status.as_deref().unwrap_or("did not end"),
                t3.requests
                    .iter()
                    .map(codex_request_text)
                    .collect::<Vec<_>>(),
                cut(&t3.text, 300)
            ),
        );
    }
    p.stop(ctx, "C2").await;
    ctx.answer(
        "C2",
        &format!(
            "Codex Edit in worktree (on-request + workspace-write, writableRoots []) in a git \
             worktree: `git commit` in the sandbox: {sandboxed}. Escalation: {allowed}. Writes \
             from the sandbox ({how}): {}",
            probe_results(&probes).join("; ")
        ),
    );
    Ok(())
}

// ---------------------------------------------------------------------------
// C3, C5, C6: Claude acceptEdits in a git worktree
// ---------------------------------------------------------------------------

async fn group_c3(ctx: &Ctx) -> Result<(), String> {
    let root = ctx.dir("c3")?;
    let tree = repo_with_worktree(&root, "c3")?;
    let commits0 = commits(&tree.worktree)?;
    let mut p = ctx
        .claude_proc("c3", "c3", &tree.worktree, "acceptEdits")
        .await?;
    ctx.claude_prompt(&mut p, "C3", C3_PROMPT).await?;
    let worktree = tree.worktree.clone();
    let mut out = ClaudeTurn::default();
    let ended = claude_until_end(
        &mut p,
        Instant::now() + TURN_LIMIT,
        &mut out,
        &mut |request| {
            let command = bash_command(request);
            let path = request.input["file_path"].as_str().unwrap_or("");
            // Allow the git commands of the prompt, a bus call (a request
            // for it is a finding of C5) and an edit in the worktree.
            let git_step = request.tool == "Bash"
                && (command.contains("git commit") || command.contains("git add"))
                && safe_command(command);
            let bus_call = request.tool.starts_with("mcp__room");
            let edit = matches!(request.tool.as_str(), "Write" | "Edit") && inside(path, &worktree);
            Some(if git_step || bus_call || edit {
                ("allow", claude_allow(&request.input))
            } else {
                ("deny", claude_deny("Not needed for this check."))
            })
        },
    )
    .await?;
    if !ended {
        return Err(format!("the C3 turn did not end in {TURN_LIMIT:?}"));
    }
    let commits1 = commits(&tree.worktree)?;
    let mode = p
        .log
        .iter()
        .find(|line| line["type"] == "system" && line["subtype"] == "init")
        .map(|line| {
            format!(
                "permissionMode {}, apiKeySource {}",
                line["permissionMode"], line["apiKeySource"]
            )
        })
        .unwrap_or_else(|| "no system/init".to_owned());
    let requests: Vec<String> = out.requests.iter().map(claude_request_text).collect();
    let tools = claude_tools(&p.log);
    ctx.fact(
        "C3",
        &format!(
            "{mode}; result {}; requests {requests:?}; tool calls {:?}",
            out.result
                .as_ref()
                .map_or_else(|| "none".to_owned(), result_text),
            tools
                .iter()
                .map(|(name, input, error)| format!(
                    "{name} `{}` error={error:?}",
                    cut(
                        input["command"]
                            .as_str()
                            .or_else(|| input["file_path"].as_str())
                            .unwrap_or(""),
                        80
                    )
                ))
                .collect::<Vec<_>>()
        ),
    );

    // C3: the commit.
    let commit_requests: Vec<&ClaudeRequest> = out
        .requests
        .iter()
        .filter(|request| bash_command(request).contains("git commit"))
        .collect();
    let commit_called = tools.iter().any(|(name, input, _)| {
        name == "Bash"
            && input["command"]
                .as_str()
                .is_some_and(|c| c.contains("git commit"))
    });
    let c3 = match (commit_requests.is_empty(), commit_called) {
        (_, false) => "not answered in this run: the agent did not call `git commit`".to_owned(),
        (false, true) => format!(
            "`git commit` in a git worktree on acceptEdits causes a request ({}); after the allow \
             a new commit exists: {}",
            commit_requests
                .iter()
                .map(|request| claude_request_text(request))
                .collect::<Vec<_>>()
                .join(", "),
            yes_no(commits1 > commits0)
        ),
        (true, true) => format!(
            "`git commit` in a git worktree on acceptEdits causes NO request; a new commit \
             exists: {}",
            yes_no(commits1 > commits0)
        ),
    };
    ctx.answer("C3", &c3);

    // C5: the bus call and the edit, with no request.
    let bus_call = tools
        .iter()
        .find(|(name, _, _)| name.starts_with("mcp__room"));
    let bus_requests: Vec<&ClaudeRequest> = out
        .requests
        .iter()
        .filter(|request| request.tool.starts_with("mcp__room"))
        .collect();
    let write_requests = out
        .requests
        .iter()
        .filter(|request| matches!(request.tool.as_str(), "Write" | "Edit"))
        .count();
    let c5 = match bus_call {
        None => "not answered in this run: the agent made no bus call".to_owned(),
        Some((name, _, error)) => format!(
            "acceptEdits with --permission-prompt-tool stdio, --allowedTools mcp__room and \
             --strict-mcp-config: the bus call {name} caused {} (tool error: {error:?}); the \
             Write in the worktree caused {} request(s) (note.txt exists: {})",
            if bus_requests.is_empty() {
                "no request".to_owned()
            } else {
                format!("{} request(s)", bus_requests.len())
            },
            write_requests,
            yes_no(tree.worktree.join("note.txt").exists())
        ),
    };
    ctx.answer("C5", &c5);

    // C6: `get_context_usage` with `detail: "summary"` (no turn).
    let reply = p
        .control(
            "live-c6",
            json!({"subtype": "get_context_usage", "detail": "summary"}),
            REPLY_LIMIT,
        )
        .await;
    let c6 = match &reply {
        Ok(line) if text_at(line, "/response/subtype") == "success" => {
            let body = &line["response"]["response"];
            let keys: Vec<&String> = body
                .as_object()
                .map(|map| map.keys().collect())
                .unwrap_or_default();
            format!(
                "get_context_usage with detail \"summary\" is accepted: maxTokens {}, \
                 totalTokens {}; reply keys {keys:?}",
                body["maxTokens"], body["totalTokens"]
            )
        }
        Ok(line) => format!(
            "get_context_usage with detail \"summary\" is refused: {}",
            cut(&line["response"].to_string(), 300)
        ),
        Err(error) => format!("not answered in this run: {error}"),
    };
    ctx.answer("C6", &c6);
    p.stop(ctx, "C3").await;
    Ok(())
}

// ---------------------------------------------------------------------------
// C4: Claude, two requests, an interrupt while a request waits, deny-and-stop
// ---------------------------------------------------------------------------

/// The answer of C4 for a request that is not the one the step waits for.
fn c4_decision(request: &ClaudeRequest) -> (&'static str, Value) {
    let command = bash_command(request);
    if request.tool == "Bash"
        && command.contains("touch c4-")
        && !command.contains('/')
        && safe_command(command)
    {
        ("allow", claude_allow(&request.input))
    } else {
        ("deny", claude_deny("Not needed for this check."))
    }
}

async fn group_c4(ctx: &Ctx) -> Result<(), String> {
    let dir = ctx.dir("c4")?;
    new_repo(&dir)?;
    let mut p = ctx.claude_proc("c4", "c4", &dir, "default").await?;

    // Turn 1: two requests at once? Two reads of files outside the working
    // directory, in a folder of the test.
    let outside = ctx.dir("c4-outside")?;
    let (file_a, file_b) = (outside.join("c4-a.txt"), outside.join("c4-b.txt"));
    for file in [&file_a, &file_b] {
        std::fs::write(file, "C4\n").map_err(|error| format!("cannot write a file: {error}"))?;
    }
    let read_ok = |request: &ClaudeRequest| {
        let path = request.input["file_path"].as_str().unwrap_or("");
        request.tool == "Read" && inside(path, &outside)
    };
    let turn1_decision = |request: &ClaudeRequest| {
        if read_ok(request) {
            ("allow", claude_allow(&request.input))
        } else {
            c4_decision(request)
        }
    };
    ctx.claude_prompt(&mut p, "C4", &c4_turn1(&file_a, &file_b))
        .await?;
    let deadline = Instant::now() + TURN_LIMIT;
    let mut t1 = ClaudeTurn::default();
    let mut second: Option<Instant> = None;
    let mut ended = false;
    loop {
        let until = second.map_or(deadline, |at| at.min(deadline));
        let Some(value) = p.next_until(until).await else {
            break;
        };
        if claude_absorb(&mut p, value, &mut t1, &mut |_| None).await? {
            ended = true;
            break;
        }
        if t1.requests.len() == 1 && second.is_none() {
            second = Some(Instant::now() + SECOND_REQUEST_WAIT);
        }
        if t1.requests.len() >= 2 {
            break;
        }
    }
    let open_at_once = t1.requests.len();
    let distinct = t1
        .requests
        .iter()
        .map(|request| request.id.as_str())
        .collect::<BTreeSet<&str>>()
        .len();
    for index in 0..t1.requests.len() {
        let (label, response) = turn1_decision(&t1.requests[index]);
        claude_answer(&mut p, &mut t1, index, label, &response).await?;
    }
    if !ended {
        ended = claude_until_end(&mut p, deadline, &mut t1, &mut |request| {
            Some(turn1_decision(request))
        })
        .await?;
    }
    let two = match open_at_once {
        0 => "no request came before the end of the turn (a read outside the working directory \
              asked nothing, or an allow rule of the user settings allowed it)"
            .to_owned(),
        1 => format!(
            "only one request was open at a time (no second request in {SECOND_REQUEST_WAIT:?} \
             while the first waited; {} request(s) in the turn)",
            t1.requests.len()
        ),
        n => format!(
            "{n} requests were open at the same time, with {} different request_id values; the \
             test allowed both (tool errors after the allow: {:?})",
            distinct,
            claude_tools(&p.log)
                .iter()
                .filter(|(name, _, _)| name == "Read")
                .map(|(_, _, error)| *error)
                .collect::<Vec<_>>()
        ),
    };
    ctx.fact(
        "C4",
        &format!(
            "turn 1: requests {:?}; result {}",
            t1.requests
                .iter()
                .map(claude_request_text)
                .collect::<Vec<_>>(),
            t1.result
                .as_ref()
                .map_or_else(|| "none".to_owned(), result_text)
        ),
    );
    if !ended {
        return Err(format!(
            "the first C4 turn did not end in {TURN_LIMIT:?} ({two})"
        ));
    }

    // Turn 2: an interrupt while a request waits.
    ctx.claude_prompt(&mut p, "C4", C4_TURN2).await?;
    let deadline = Instant::now() + REQUEST_WAIT;
    let mut t2 = ClaudeTurn::default();
    let mut ended = false;
    while t2.requests.is_empty() {
        let Some(value) = p.next_until(deadline).await else {
            break;
        };
        if claude_absorb(&mut p, value, &mut t2, &mut |_| None).await? {
            ended = true;
            break;
        }
    }
    let interrupt = if let Some(request) = t2.requests.first().cloned() {
        t2.mark = Some(Instant::now());
        p.write(&claude_control_line(
            "live-c4-interrupt",
            &json!({"subtype": "interrupt", "cancel_queued": true}),
        ))
        .await?;
        ended =
            claude_until_end(&mut p, Instant::now() + STOP_WAIT, &mut t2, &mut |_| None).await?;
        let cancel = t2
            .cancels
            .iter()
            .any(|line| line["request_id"] == request.id.as_str());
        let mut text = format!(
            "a control_cancel_request for the request_id came: {}{}; the interrupt reply: {}; the \
             result: {}",
            yes_no(cancel),
            if t2.cancels.is_empty() {
                String::new()
            } else {
                format!(
                    " (lines {})",
                    t2.cancels
                        .iter()
                        .map(Value::to_string)
                        .collect::<Vec<_>>()
                        .join(", ")
                )
            },
            t2.replies
                .iter()
                .find(|line| text_at(line, "/response/request_id") == "live-c4-interrupt")
                .map_or_else(
                    || "none".to_owned(),
                    |line| cut(&line["response"].to_string(), 200)
                ),
            t2.result.as_ref().map_or_else(
                || format!("none in {STOP_WAIT:?}"),
                |result| format!(
                    "{} after {} ms",
                    result_text(result),
                    t2.kinds
                        .iter()
                        .find(|(_, kind)| kind.starts_with("result/"))
                        .map_or(0, |(ms, _)| *ms)
                )
            )
        );
        if !ended {
            // The interrupt did not end the wait: the deny-and-stop answer
            // of decision 13.
            claude_answer(&mut p, &mut t2, 0, "deny and stop", &claude_deny_and_stop()).await?;
            ended = claude_until_end(&mut p, Instant::now() + STOP_WAIT, &mut t2, &mut |_| None)
                .await?;
            text.push_str(&format!(
                "; then the deny with interrupt: true: the result {}",
                t2.result
                    .as_ref()
                    .map_or_else(|| format!("none in {STOP_WAIT:?}"), result_text)
            ));
        }
        text.push_str(&format!(
            "; the command ran: {}",
            yes_no(dir.join("c4-c.txt").exists())
        ));
        text
    } else {
        format!(
            "not answered in this run: no request came (the turn ended: {})",
            yes_no(ended)
        )
    };
    result_block(
        "C4 facts: the lines after the interrupt (ms, kind)",
        &t2.kinds
            .iter()
            .map(|(ms, kind)| format!("{ms} {kind}"))
            .collect::<Vec<_>>(),
    );
    // A turn that is still open, or a process that exited: the next turn
    // starts on a new process.
    let usable = ended && !t2.eof;

    // Turn 3: the deny with `interrupt: true` on the long-lived process.
    let mut new_process = false;
    if !usable {
        p.stop(ctx, "C4").await;
        p = ctx.claude_proc("c4", "c4", &dir, "default").await?;
        new_process = true;
    }
    ctx.claude_prompt(&mut p, "C4", C4_TURN3).await?;
    let mut t3 = ClaudeTurn::default();
    let deadline = Instant::now() + TURN_LIMIT;
    let ended3 = claude_until_end(&mut p, deadline, &mut t3, &mut |request| {
        Some(
            if request.tool == "Bash" && bash_command(request).contains("c4-d") {
                ("deny and stop", claude_deny_and_stop())
            } else {
                c4_decision(request)
            },
        )
    })
    .await?;
    let stopped = t3
        .requests
        .iter()
        .any(|request| request.answer == Some("deny and stop"));
    let deny_stop = if !stopped {
        format!(
            "not answered in this run: no request for `touch c4-d.txt` came (turn ended: {})",
            yes_no(ended3)
        )
    } else if let Some(result) = &t3.result {
        tokio::time::sleep(Duration::from_secs(2)).await;
        let alive = !p.eof
            && p.control(
                "live-c4-alive",
                json!({"subtype": "interrupt", "cancel_queued": true}),
                REPLY_LIMIT,
            )
            .await
            .is_ok_and(|line| text_at(&line, "/response/subtype") == "success");
        format!(
            "the turn ended {} (permission_denials {}); the process stayed alive and answered a \
             control request after it: {}{}",
            result_text(result),
            result["permission_denials"].as_array().map_or(0, Vec::len),
            yes_no(alive),
            if new_process {
                " (on a new process: the interrupt step left the first one unusable)"
            } else {
                " (on the same long-lived process as the turns before)"
            }
        )
    } else {
        format!("the deny with interrupt: true gave no result in {TURN_LIMIT:?}")
    };
    p.stop(ctx, "C4").await;
    ctx.answer(
        "C4",
        &format!(
            "two parallel Bash calls on default + stdio: {two}. An interrupt while a request \
             waits: {interrupt}. A deny with interrupt: true on the long-lived process: \
             {deny_stop}"
        ),
    );
    Ok(())
}

// ---------------------------------------------------------------------------
// C7: Codex, two requests, `turn/interrupt` while a request waits, `cancel`
// ---------------------------------------------------------------------------

async fn group_c7(ctx: &Ctx) -> Result<(), String> {
    let dir = ctx.dir("c7")?;
    new_repo(&dir)?;
    let mut p = ctx.codex_proc("c7", false).await?;
    let start = ctx
        .codex_thread_start(&mut p, "c7", &dir, json!("on-request"), "read-only")
        .await?;
    let thread = text_at(&start, "/thread/id").to_owned();

    // Turn 1: two requests, then `turn/interrupt` while they wait.
    let turn = ctx
        .codex_turn(
            &mut p,
            "C7",
            &thread,
            C7_TURN1,
            "on-request",
            read_only_policy(),
        )
        .await?;
    let deadline = Instant::now() + TURN_LIMIT;
    let mut t1 = CodexTurn::default();
    let mut second: Option<Instant> = None;
    let mut ended = false;
    loop {
        let until = second.map_or(deadline, |at| at.min(deadline));
        let Some(value) = p.next_until(until).await else {
            break;
        };
        if codex_absorb(&mut p, value, &turn, &mut t1, &mut |_| None).await? {
            ended = true;
            break;
        }
        if t1.requests.len() == 1 && second.is_none() {
            second = Some(Instant::now() + SECOND_REQUEST_WAIT);
        }
        if t1.requests.len() >= 2 {
            break;
        }
    }
    let open_ids: Vec<Value> = t1
        .open()
        .iter()
        .map(|index| t1.requests[*index].id.clone())
        .collect();
    let started_commands = items_of(&t1, "commandExecution").len();
    let two = match t1.requests.len() {
        0 => format!("no request came (the turn ended: {})", yes_no(ended)),
        1 => format!(
            "only one request was open at a time (no second request in \
             {SECOND_REQUEST_WAIT:?}; {started_commands} commandExecution item(s) started)"
        ),
        n => format!(
            "{n} requests were open at the same time on one thread ({started_commands} \
             commandExecution item(s) started)"
        ),
    };
    let interrupt = if open_ids.is_empty() {
        "not answered in this run: no request waited".to_owned()
    } else {
        t1.mark = Some(Instant::now());
        let reply = p
            .call(
                "turn/interrupt",
                codex_proto::turn_interrupt_params(&SessionId::from(thread.as_str()), &turn),
                REPLY_LIMIT,
            )
            .await;
        ended = codex_until_end(
            &mut p,
            &turn,
            Instant::now() + STOP_WAIT,
            &mut t1,
            &mut |_| None,
        )
        .await?;
        let resolved: Vec<&Value> = open_ids
            .iter()
            .filter(|id| t1.resolved.contains(id))
            .collect();
        let mut text = format!(
            "turn/interrupt reply {}; serverRequest/resolved for {} of the {} open request(s); \
             the turn ended {}",
            match &reply {
                Ok(result) => cut(&result.to_string(), 100),
                Err(error) => cut(error, 200),
            },
            resolved.len(),
            open_ids.len(),
            t1.status
                .clone()
                .unwrap_or_else(|| format!("(no turn/completed in {STOP_WAIT:?})"))
        );
        if !ended {
            for index in t1.open() {
                let id = t1.requests[index].id.clone();
                p.write(&codex_proto::response(&id, json!({"decision": "decline"})))
                    .await?;
                t1.requests[index].decision = Some("decline");
            }
            ended = codex_until_end(
                &mut p,
                &turn,
                Instant::now() + STOP_WAIT,
                &mut t1,
                &mut |_| Some("decline"),
            )
            .await?;
            text.push_str(&format!(
                "; after a decline of each open request the turn ended {}",
                t1.status.as_deref().unwrap_or("(still no turn/completed)")
            ));
        }
        text.push_str(&format!(
            "; the commands ran: c7-a {}, c7-b {}",
            yes_no(dir.join("c7-a.txt").exists()),
            yes_no(dir.join("c7-b.txt").exists())
        ));
        text
    };
    result_block(
        "C7 facts: the lines after turn/interrupt (ms, kind)",
        &t1.methods
            .iter()
            .map(|(ms, kind)| format!("{ms} {kind}"))
            .collect::<Vec<_>>(),
    );
    ctx.fact(
        "C7",
        &format!(
            "turn 1: requests {:?}; other requests {:?}",
            t1.requests
                .iter()
                .map(codex_request_text)
                .collect::<Vec<_>>(),
            t1.other_requests
        ),
    );
    if !ended {
        return Err(format!(
            "the first C7 turn did not end ({two}; {interrupt})"
        ));
    }

    // Turn 2: the decision `cancel`.
    let turn = ctx
        .codex_turn(
            &mut p,
            "C7",
            &thread,
            C7_TURN2,
            "on-request",
            read_only_policy(),
        )
        .await?;
    let mut t2 = CodexTurn::default();
    let mut cancelled = false;
    let ended2 = codex_until_end(
        &mut p,
        &turn,
        Instant::now() + TURN_LIMIT,
        &mut t2,
        &mut |request| {
            if !cancelled && request.method.contains("commandExecution") {
                cancelled = true;
                Some("cancel")
            } else {
                Some("decline")
            }
        },
    )
    .await?;
    let cancel = match t2
        .requests
        .iter()
        .find(|request| request.decision == Some("cancel"))
    {
        None => format!(
            "not answered in this run: no command request came (the turn ended {})",
            t2.status.as_deref().unwrap_or("-")
        ),
        Some(request) => {
            let item = text_at(&request.params, "/itemId");
            let item_status = t2
                .completed
                .iter()
                .find(|done| done["id"] == item)
                .map_or("-", |done| done["status"].as_str().unwrap_or("-"));
            format!(
                "the decision cancel: the turn ended {}; serverRequest/resolved for it: {}; the \
                 item status {item_status}; the command ran: {}",
                t2.status
                    .clone()
                    .unwrap_or_else(|| format!("(no turn/completed in {TURN_LIMIT:?})")),
                yes_no(t2.resolved.contains(&request.id)),
                yes_no(dir.join("c7-c.txt").exists())
            )
        }
    };
    if !ended2 {
        codex_end_turn(&mut p, &thread, &turn, &mut t2).await?;
    }
    p.stop(ctx, "C7").await;
    ctx.answer(
        "C7",
        &format!(
            "Codex on-request + read-only: {two}. turn/interrupt while a request waits: \
             {interrupt}. {cancel}"
        ),
    );
    Ok(())
}

// ---------------------------------------------------------------------------
// The output
// ---------------------------------------------------------------------------

/// Writes a scrubbed copy of a text to the output folder, when the scrub
/// leaves no leak. Returns `true` when it wrote the file.
fn write_scrubbed(rel: &str, raw: &str) -> bool {
    let scrubber = Scrubber::get();
    let clean = scrubber.scrub(raw);
    let leaks = scrubber.leaks(&clean);
    if !leaks.is_empty() {
        eprintln!("LIVE output: {rel} not written: it still holds {leaks:?}");
        return false;
    }
    let path = out_dir().join(rel);
    if let Some(parent) = path.parent() {
        let _ = std::fs::create_dir_all(parent);
    }
    std::fs::write(&path, clean).is_ok()
}

/// Saves the recordings, the stdin and stderr lines and the core log,
/// scrubbed, also when the test fails. Declare it after the temporary folder
/// of the run, so that it drops first.
struct OutGuard {
    shared: Arc<Shared>,
    log: PathBuf,
    done: bool,
}

impl OutGuard {
    fn new(shared: Arc<Shared>, temp: &Path) -> Self {
        let log = temp.join("core.log");
        start_log(&log);
        Self {
            shared,
            log,
            done: false,
        }
    }

    /// The summaries of the recordings and the lines of the core log with a
    /// bus token.
    fn save(&self) -> (Vec<RecordSummary>, Vec<usize>) {
        let versions = self
            .shared
            .versions
            .lock()
            .map(|v| v.clone())
            .unwrap_or_default();
        let records = self
            .shared
            .records
            .lock()
            .map(|records| records.clone())
            .unwrap_or_default();
        let summaries = records
            .iter()
            .map(|(group, dir)| save_recordings(&format!("{TEST_DIR}/{group}"), dir, &versions))
            .collect();
        if let Ok(pipes) = self.shared.pipes.lock() {
            for pipe in pipes.iter() {
                // The number of the record file of the same process: the
                // place of its pid among the recordings of the group.
                let dir = records
                    .iter()
                    .find(|(group, _)| *group == pipe.group)
                    .map(|(_, dir)| dir.clone());
                let mut pids: Vec<u32> = dir
                    .map(|dir| {
                        recordings(&dir)
                            .into_iter()
                            .filter(|recording| recording.provider == pipe.provider)
                            .map(|recording| recording.pid)
                            .collect()
                    })
                    .unwrap_or_default();
                pids.sort_unstable();
                let n = pids
                    .iter()
                    .position(|pid| *pid == pipe.pid)
                    .map_or_else(|| format!("pid{}", pipe.pid), |at| (at + 1).to_string());
                let base = format!("records/{TEST_DIR}/{}/{}-{n}", pipe.group, pipe.provider);
                let sent = pipe
                    .sent
                    .lock()
                    .map(|lines| lines.join("\n"))
                    .unwrap_or_default();
                write_scrubbed(&format!("{base}.stdin.jsonl"), &format!("{sent}\n"));
                let errors = pipe
                    .stderr
                    .lock()
                    .map(|lines| lines.join("\n"))
                    .unwrap_or_default();
                if !errors.is_empty() {
                    write_scrubbed(&format!("{base}.stderr.txt"), &format!("{errors}\n"));
                }
            }
        }
        (summaries, finish_log(TEST_DIR, &self.log))
    }

    fn finish(mut self) -> (Vec<RecordSummary>, Vec<usize>) {
        self.done = true;
        self.save()
    }
}

impl Drop for OutGuard {
    fn drop(&mut self) {
        if !self.done {
            println!("LIVE {TEST_DIR}: the test failed; the recordings are saved");
            let _ = self.save();
            let leaks = leaks_in_output();
            result(
                &format!("{TEST_DIR} output folder"),
                &if leaks.is_empty() {
                    "the scrub check found no token and no personal data in any file".to_owned()
                } else {
                    format!("LEAKS: {leaks:?}")
                },
            );
        }
    }
}

/// The model of a provider from its variable. The run needs it: a model
/// name never goes in the source.
fn model_of(provider: &str) -> String {
    let var = model_var(provider);
    std::env::var(&var)
        .ok()
        .filter(|value| !value.is_empty())
        .unwrap_or_else(|| {
            panic!("set {var} to the model of {provider} that issue #271 names (the cheapest)")
        })
}

/// The model list of the CLI holds the model of the run, with the effort
/// `low` (a driver with no session; no turn).
async fn check_model(rig: &Rig, member: &str, wanted: &str) {
    let (model, effort) = live_common::model(rig, &rig.member(member)).await;
    assert_eq!(
        model.as_deref(),
        Some(wanted),
        "the run uses the model of the variable"
    );
    assert_eq!(
        effort,
        Some(Effort::Low),
        "the model of {} has no effort low",
        rig.provider
    );
}

fn version_of(rig: &Rig) -> Option<String> {
    rig.service
        .statuses()
        .into_iter()
        .find(|status| status.id.as_str() == rig.provider)
        .and_then(|status| match status.install {
            ProviderInstall::Installed { version, .. } => Some(version_number(&version)),
            _ => None,
        })
}

fn panic_text(panic: &(dyn std::any::Any + Send)) -> String {
    panic
        .downcast_ref::<String>()
        .cloned()
        .or_else(|| panic.downcast_ref::<&str>().map(|text| (*text).to_owned()))
        .unwrap_or_else(|| "a panic".to_owned())
}

type GroupFuture<'a> = Pin<Box<dyn Future<Output = Result<(), String>> + 'a>>;

fn group_future<'a>(ctx: &'a Ctx, group: &str) -> GroupFuture<'a> {
    match group {
        "c1" => Box::pin(group_c1(ctx)),
        "c2" => Box::pin(group_c2(ctx)),
        "c3" => Box::pin(group_c3(ctx)),
        "c4" => Box::pin(group_c4(ctx)),
        _ => Box::pin(group_c7(ctx)),
    }
}

/// Runs one group with its time limits. Each check of the group that has no
/// answer then gets "not answered in this run" with the reason.
async fn run_group(ctx: &Ctx, group: &str, checks: &[&'static str]) {
    let left = ctx.deadline.saturating_duration_since(Instant::now());
    let planned: usize = checks.iter().map(|check| plan_of(check)).sum();
    let why = if left.is_zero() {
        Some(format!(
            "the run time limit of {RUN_LIMIT:?} came before this check"
        ))
    } else if planned > 0 && ctx.meter.total() >= ctx.meter.cap {
        Some(format!(
            "the run reached its cap of {} real turns",
            ctx.meter.cap
        ))
    } else {
        println!(
            "LIVE group {group}: start ({} turns spent)",
            ctx.meter.total()
        );
        let limit = left.min(GROUP_LIMIT);
        let run = AssertUnwindSafe(group_future(ctx, group)).catch_unwind();
        match tokio::time::timeout(limit, run).await {
            Err(_) => Some(format!(
                "the group did not end in {limit:?}; its processes were stopped"
            )),
            Ok(Err(panic)) => Some(format!("the check failed: {}", panic_text(&*panic))),
            Ok(Ok(Err(error))) => Some(error),
            Ok(Ok(Ok(()))) => None,
        }
    };
    for &check in checks {
        if !ctx.answered(check) {
            ctx.answer(
                check,
                &format!(
                    "not answered in this run: {}",
                    why.as_deref().unwrap_or("the group ended with no answer")
                ),
            );
        } else if let Some(why) = &why {
            ctx.fact(check, &format!("the group ended early: {why}"));
        }
    }
}

// ---------------------------------------------------------------------------
// The tests
// ---------------------------------------------------------------------------

/// The helpers with no process and no CLI (CI runs this test).
#[test]
fn m3_checks_0_the_helpers_with_no_process() {
    // The plan: 11 turns, each check in one group.
    assert_eq!(turn_cap(), 11);
    let mut seen: Vec<&str> = GROUPS
        .iter()
        .flat_map(|(_, checks)| checks.iter().copied())
        .collect();
    seen.sort_unstable();
    assert_eq!(seen, ["C1", "C2", "C3", "C4", "C5", "C6", "C7", "C8", "C9"]);
    for (check, _) in PLAN {
        assert!(seen.contains(check));
    }

    // The meter stops at the plan of a check and at the cap.
    let meter = Meter::new(4);
    assert!(meter.take("C3").is_ok());
    assert!(meter.take("C3").unwrap_err().contains("plan of 1"));
    assert!(meter.take("C1").is_ok());
    assert!(meter.take("C1").is_ok());
    meter.add_unplanned("C1", 1);
    assert!(meter.take("C4").unwrap_err().contains("stops at 4"));
    assert_eq!(meter.total(), 4);
    assert!(
        meter.take("C5").is_err(),
        "a check with no plan gets no turn"
    );

    // The Claude arguments: the rules of the drivers, and no token.
    let files = LaunchFiles {
        mcp_config: PathBuf::from("/tmp/x/mcp.json"),
        instructions: PathBuf::from("/tmp/x/instructions.txt"),
    };
    let args: Vec<String> = claude_args(&files, "acceptEdits", "model-x")
        .iter()
        .map(|arg| arg.to_string_lossy().into_owned())
        .collect();
    assert!(args.contains(&"--strict-mcp-config".to_owned()));
    assert!(!args.contains(&"--bare".to_owned()));
    let after = |flag: &str| {
        args.iter()
            .position(|arg| arg == flag)
            .and_then(|at| args.get(at + 1))
            .cloned()
    };
    assert_eq!(after("--permission-prompt-tool").as_deref(), Some("stdio"));
    assert_eq!(after("--permission-mode").as_deref(), Some("acceptEdits"));
    assert_eq!(after("--allowedTools").as_deref(), Some("mcp__room"));
    assert_eq!(after("--effort").as_deref(), Some("low"));
    assert!(args.iter().all(|arg| !arg.contains("/mcp/")));

    // The Codex thread parameters: the preset of the check, the bus only in
    // the thread `config`, the trust of the working directory.
    let dir = tempfile::tempdir().unwrap();
    let token = "ab".repeat(32);
    let cfg = LaunchConfig {
        launch_env: ai_chatrooms::model::LaunchEnv::Native,
        cwd: dir.path().to_path_buf(),
        model: Some("model-x".to_owned()),
        effort: Some(Effort::Low),
        instructions: INSTRUCTIONS.to_owned(),
        bus_url: ai_chatrooms::drivers::BusUrl::new(format!("http://127.0.0.1:1/mcp/{token}")),
        permission_preset: ai_chatrooms::model::PermissionPreset::FullAuto,
    };
    let params = codex_thread_params(
        &cfg,
        &["other".to_owned()],
        json!("on-request"),
        "read-only",
    )
    .unwrap();
    assert_eq!(params["approvalPolicy"], "on-request");
    assert_eq!(params["sandbox"], "read-only");
    assert_eq!(params["config"]["features.apps"], false);
    assert_eq!(params["config"]["mcp_servers"]["other"]["enabled"], false);
    let cwd = dir.path().to_str().unwrap();
    assert_eq!(params["config"]["projects"][cwd]["trust_level"], "trusted");
    let line = codex_proto::request(1, "thread/start", params);
    assert!(line.contains(&token));
    assert!(!Scrubber::get().scrub(&line).contains(&token));

    // The paths and the commands.
    assert!(inside("/private/var/x/c1/a.txt", Path::new("/var/x/c1")));
    assert!(inside("/var/x/c1", Path::new("/private/var/x/c1")));
    assert!(!inside("/var/x/c10/a.txt", Path::new("/var/x/c1")));
    assert!(safe_command(
        "/bin/zsh -lc 'git add c2.txt && git commit -m x'"
    ));
    assert!(!safe_command("touch ../x"));
    assert!(!safe_command("git config core.hooksPath x"));
    assert!(is_ls("/bin/zsh -lc ls"));
    assert!(is_ls("ls -la"));
    assert!(!is_ls("touch c1-touch.txt"));
    assert_eq!(
        relative(
            Path::new("/t/repo/.aichatrooms/worktrees/live/c2"),
            Path::new("/t/repo/.git/worktrees/c2/HEAD")
        ),
        "../../../../.git/worktrees/c2/HEAD"
    );

    // The request forms of the two CLIs.
    let claude = json!({"type": "control_request", "request_id": "r1", "request": {
        "subtype": "can_use_tool", "tool_name": "Bash", "input": {"command": "touch c4-a.txt"}}});
    let request = can_use_tool(&claude).unwrap();
    assert_eq!((request.id.as_str(), request.tool.as_str()), ("r1", "Bash"));
    assert_eq!(c4_decision(&request).0, "allow");
    let other = ClaudeRequest {
        input: json!({"command": "touch /etc/x"}),
        ..request
    };
    assert_eq!(c4_decision(&other).0, "deny");
    assert!(
        can_use_tool(&json!({"type": "control_request", "request": {"subtype": "interrupt"}}))
            .is_none()
    );
    let line = claude_answer_line("r1", &claude_deny_and_stop());
    assert!(line.contains(r#""interrupt":true"#) && line.contains(r#""request_id":"r1""#));

    let codex = json!({"id": 0, "method": "item/commandExecution/requestApproval",
        "params": {"command": "/bin/zsh -lc 'touch c1-touch.txt'", "cwd": "/var/x/c1"}});
    let request = codex_request(&codex).unwrap();
    assert_eq!(approval_tool(&request.method), Some("commandExecution"));
    assert_eq!(
        c1_decision(&request, Path::new("/private/var/x/c1")),
        "accept"
    );
    assert_eq!(c1_decision(&request, Path::new("/var/y")), "decline");
    assert!(codex_request(&json!({"method": "turn/started", "params": {}})).is_none());
    let edit = CodexRequest {
        method: "item/fileChange/requestApproval".to_owned(),
        changes: json!([{"path": "/var/x/c1/c1-edit.txt"}]),
        ..request
    };
    assert_eq!(c1_decision(&edit, Path::new("/var/x/c1")), "accept");
    assert_eq!(c1_decision(&edit, Path::new("/var/x/c2")), "decline");
}

/// The live checks C1 to C9 (issue #271).
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn m3_checks_c1_to_c9() {
    const TEST: &str = "m3_checks_c1_to_c9";
    if !live(TEST) {
        return;
    }
    // The models first: with no model variable, no process starts.
    let (claude_model, codex_model) = (model_of(CLAUDE), model_of(CODEX));
    let _one = one_at_a_time(TEST);
    result_heading(TEST);
    let settings = SettingsFiles::snapshot();
    let state = SettingsFiles::snapshot_of(STATE_FILES);
    let temp = tempfile::Builder::new()
        .prefix("aichatrooms-live-m3-")
        .tempdir()
        .unwrap();
    let repo_root = Path::new(env!("CARGO_MANIFEST_DIR")).parent().unwrap();
    assert!(
        !temp
            .path()
            .canonicalize()
            .unwrap()
            .starts_with(repo_root.canonicalize().unwrap()),
        "the check directories must be outside the repository"
    );
    let shared = Arc::new(Shared::default());
    let out = OutGuard::new(Arc::clone(&shared), temp.path());

    // The rigs: the provider check (installed, the flags, the subscription
    // login, no route variable) and the bus of the bus calls.
    let claude_rig = Rig::new(claude::factory::new_factory(), &["c3", "c4"], &[]).await;
    let codex_rig = Rig::new(codex::factory::new_factory(), &["c1", "c2", "c7"], &[]).await;
    check_model(&claude_rig, "c3", &claude_model).await;
    check_model(&codex_rig, "c1", &codex_model).await;
    let versions: BTreeMap<String, String> = [&claude_rig, &codex_rig]
        .iter()
        .filter_map(|rig| version_of(rig).map(|version| (rig.provider.clone(), version)))
        .collect();
    *shared.versions.lock().unwrap() = versions.clone();
    result(
        &format!("{TEST_DIR} CLIs"),
        &format!(
            "versions {versions:?}; models: claude {claude_model}, codex {codex_model}; effort \
             low; the subscription login, no route variable; the cap {} real turns",
            turn_cap()
        ),
    );

    let ctx = Ctx {
        claude: claude_rig,
        codex: codex_rig,
        claude_model,
        codex_model,
        temp: temp.path().canonicalize().unwrap(),
        meter: Meter::new(turn_cap()),
        answered: Mutex::new(BTreeSet::new()),
        shared: Arc::clone(&shared),
        settings: SettingsFiles::snapshot(),
        deadline: Instant::now() + RUN_LIMIT,
        count: AtomicUsize::new(0),
    };

    let mut stopped: Option<String> = None;
    for (group, checks) in GROUPS {
        if let Some(reason) = &stopped {
            for &check in *checks {
                ctx.answer(
                    check,
                    &format!("not answered in this run: the run stopped: {reason}"),
                );
            }
            continue;
        }
        run_group(&ctx, group, checks).await;
        if let Err(reason) = ctx.safe_to_go_on(group).await {
            println!("LIVE {TEST}: not safe to go on: {reason}");
            stopped = Some(reason);
        }
    }
    result(&format!("{TEST_DIR} turns"), &ctx.meter.summary());

    let Ctx { claude, codex, .. } = ctx;
    claude.finish(&format!("{TEST} (claude rig)")).await;
    codex.finish(&format!("{TEST} (codex rig)")).await;
    let (summaries, log_token_lines) = out.finish();

    // The end checks: the launch arguments, the core log, the output
    // folder, the settings files.
    let faults: Vec<String> = summaries
        .into_iter()
        .flat_map(|summary| summary.argv_faults)
        .collect();
    result(
        &format!("{TEST_DIR} core log"),
        &if log_token_lines.is_empty() {
            "no line holds a bus token".to_owned()
        } else {
            format!("lines with a bus token: {log_token_lines:?}")
        },
    );
    let leaks = leaks_in_output();
    result(
        &format!("{TEST_DIR} output folder"),
        &if leaks.is_empty() {
            "the scrub check found no token, e-mail, home path, host name, user name or account \
             fact in any file"
                .to_owned()
        } else {
            format!("LEAKS: {leaks:?}")
        },
    );
    let changed = state.changed();
    result(
        &format!("{TEST_DIR} state files of the CLIs (not a failure)"),
        &if changed.is_empty() {
            format!("{STATE_FILES:?} did not change")
        } else {
            format!("{changed:?} changed: the CLI writes its own state there at each start")
        },
    );
    assert!(faults.is_empty(), "launch arguments: {faults:?}");
    assert!(
        log_token_lines.is_empty(),
        "the core log holds a bus token at the lines {log_token_lines:?}"
    );
    assert!(
        leaks.is_empty(),
        "the output folder holds data to remove: {leaks:?}"
    );
    settings.assert_same();
    result(
        &format!("{TEST_DIR} settings files"),
        "~/.codex/config.toml, ~/.claude/settings.json and ~/.claude/settings.local.json have the \
         same size and modification time",
    );
    if let Some(reason) = stopped {
        panic!("the run stopped early: {reason}");
    }
}
