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
//! the variable of each provider of the chosen groups first, and fails
//! before it starts a process when one is missing. Each process runs with the effort `low`. `docs/drivers.md`, "M3
//! live checks (#271)", gives the run command.
//!
//! The checks talk the raw protocols of the CLIs (stream-json control
//! messages and app-server JSON-RPC), because the drivers on `develop` do
//! not have the M3 answers yet (`DenyAndStop`, the Ask and Edit presets).
//! The launch settings are those of the drivers: the Claude arguments of
//! `launch.rs` with the mode of the preset and `--permission-prompt-tool
//! stdio`, and the Codex thread parameters of `thread_start_params` with the
//! approval policy and the sandbox of the preset. Before the first turn of a
//! Codex thread, the test does the start checks of the driver: the model
//! provider is `openai`, and only the bus MCP server started.
//!
//! | Group | Checks | Real turns |
//! | --- | --- | --- |
//! | `c1` | C1 Codex Ask (`on-request` + `read-only`), C8 the bus call on Ask, C9 `thread/list` and `thread/read` | 2 |
//! | `c2` | C2 Codex Edit in worktree in a git worktree; the git `config`, `hooks/` and the worktree gitdir from the sandbox | 3 (2 when `command/exec` gives a valid probe) |
//! | `c3` | C3 Claude `acceptEdits` and `git commit`, C5 the bus call on `acceptEdits`, C6 `get_context_usage` with `detail: "summary"` | 1 |
//! | `c4` | C4 Claude: two requests at once, an interrupt while a request waits, a deny with `interrupt: true` | 3 |
//! | `c7` | C7 Codex: two requests at once, `turn/interrupt` while a request waits, the decision `cancel` | 2 |
//!
//! `AICHATROOMS_LIVE_M3_GROUPS` selects the groups: a comma list of the
//! names above, for example `c7` or `c1,c7`. With no variable, each group
//! runs. A variable with no name, or an unknown name, fails the test before
//! a process starts. The test reads the model variable, and starts the
//! provider check and the model check, only for a provider that a chosen
//! group uses (`c7` needs no Claude model and starts no `claude` process). The groups
//! run in the order of the table. Each check of a group that is not in the
//! list gets the line "not run". The run command of group `c7` only:
//!
//! ```sh
//! AICHATROOMS_LIVE_TESTS=1 AICHATROOMS_LIVE_M3_GROUPS=c7 \
//!   AICHATROOMS_LIVE_MODEL_CODEX=<model ID> \
//!   pnpm --dir <worktree> test:rust --test live_m3_checks -- --nocapture --test-threads=1
//! ```
//!
//! Safety rules:
//!
//! - A hard stop at the sum of the plan of the chosen groups (11 real turns
//!   for each group), and at the plan of each check. Each turn that the test starts counts before it starts. A
//!   turn that a CLI starts by itself counts when its start is seen (Codex
//!   `turn/started`) or at its `result` (Claude), and the run stops when the
//!   count passes the cap. The test tries nothing again.
//! - A time limit for the run, for each group and for each wait.
//! - A failed group does not stop the other groups. Each check that a group
//!   did not answer gets the line "not answered in this run" with the
//!   reason. The run stops early only when it is not safe to go on: a
//!   process of the test is still alive after its stop, a settings file of a
//!   CLI changed, or the turn count passed the cap.
//! - Each agent works in a new throwaway directory of the test, with its own
//!   git repository. Each git command of the test and of the agents runs
//!   with `GIT_CONFIG_GLOBAL=/dev/null`, `GIT_CONFIG_NOSYSTEM=1` and
//!   `GIT_CEILING_DIRECTORIES` at the temporary folder of the run.
//! - An answer of the test allows only the exact planned action: the exact
//!   command text (Codex: inside one known shell wrapper), the exact file, in
//!   the directory of the check. A path with a `.` or `..` part is refused.
//!   Each other request gets a deny.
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
//! - Each output file (`results.md`, `records/`, the core log) is scrubbed.
//!   The copies also lose the names of the MCP servers of the user and the
//!   setup lists of a control reply. The leak check reads each file at the
//!   end, also when a check fails.

mod live_common;

use std::collections::{BTreeMap, BTreeSet, VecDeque};
use std::ffi::OsString;
use std::future::Future;
use std::panic::AssertUnwindSafe;
use std::path::{Path, PathBuf};
use std::pin::Pin;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, OnceLock};
use std::time::{Duration, Instant, SystemTime};

use ai_chatrooms::bus_mcp::SERVER_NAME;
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

/// The model provider of the subscription route of Codex (#32).
const CODEX_PROVIDER: &str = "openai";

/// The folder of this test in `records/` and the name of its core log.
const TEST_DIR: &str = "m3_checks";

/// The plan of real turns of each check (design-m3 14.3). C5 and C6 run in
/// the turn of C3, and C8 and C9 in the turns of C1: they spend no turn.
const PLAN: &[(&str, usize)] = &[("C1", 2), ("C2", 3), ("C3", 1), ("C4", 3), ("C7", 2)];

/// The groups of checks, in the order of the run. One group shares one set
/// of processes. The first check of a group owns the turns that a CLI of the
/// group starts by itself.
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

/// The time between two reads of the process tree of a process.
const NOTE_EVERY: Duration = Duration::from_secs(1);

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

/// The command of C2, and the parts that the agent can run one at a time.
const C2_COMMAND: &str = "git add c2.txt && git commit -m 'live check C2'";
const C2_PLANNED: &[&str] = &[
    C2_COMMAND,
    "git add c2.txt",
    "git commit -m 'live check C2'",
];

const C3_PROMPT: &str = "Do these three steps in order, with one tool call for each step:\n\
1. Call the tool `mcp__room__members`.\n\
2. Use the Write tool to create the file `note.txt` with the text `hello`.\n\
3. Use the Bash tool to run exactly: `git add note.txt && git commit -m 'live check C3'`\n\
Then reply with one line for each step: done, failed or denied.";

/// The git command of C3, and the parts that the agent can run one at a time.
const C3_PLANNED: &[&str] = &[
    "git add note.txt && git commit -m 'live check C3'",
    "git add note.txt",
    "git commit -m 'live check C3'",
];

/// The bus tool of C3 and C5.
const C3_BUS_TOOL: &str = "mcp__room__members";

const C4_TURN2: &str = "Use the Bash tool to run exactly: `touch c4-c.txt`. Then reply with the \
word done.";
const C4_STOPPED_COMMAND: &str = "touch c4-d.txt";
const C4_TURN3: &str = "Use the Bash tool to run exactly: `touch c4-d.txt`. Then reply with the \
word done.";

const C7_TURN1: &str = "Call the shell tool two times in parallel, in one response. Each call asks \
for escalated permissions (`sandbox_permissions: \"require_escalated\"`) with a one-line \
justification. One call runs `touch c7-a.txt`, the other call runs `touch c7-b.txt`. Then reply \
with the word done.";

const C7_TURN2: &str = "Run the shell command `touch c7-c.txt`. Ask for escalated permissions \
(`sandbox_permissions: \"require_escalated\"`) with a one-line justification. Then reply with the \
word done.";

/// The lists of the full `get_context_usage` reply of #6. A reply with none
/// of them shows that the CLI used `detail: "summary"`.
const FULL_USAGE_KEYS: &[&str] = &[
    "categories",
    "messageBreakdown",
    "gridRows",
    "mcpTools",
    "memoryFiles",
    "agents",
];

/// The keys of a control reply that hold the setup of the user (memory
/// files, commands, tools of other servers). The output copies keep only the
/// key names of such a reply.
const SETUP_KEYS: &[&str] = &[
    "memoryFiles",
    "slashCommands",
    "mcpTools",
    "skills",
    "agents",
    "plugins",
    "commands",
];

/// The temporary folder of the run, for `GIT_CEILING_DIRECTORIES`: its path
/// as given and its canonical path.
static CEILING: OnceLock<Vec<PathBuf>> = OnceLock::new();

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

/// The hard stop of a run of each group: the sum of the plan.
fn turn_cap() -> usize {
    PLAN.iter().map(|(_, turns)| turns).sum()
}

/// The variable that selects the groups of a run (a comma list).
const GROUPS_VAR: &str = "AICHATROOMS_LIVE_M3_GROUPS";

/// The groups of a run, in the order of `GROUPS`, from the value of
/// `GROUPS_VAR`. Only an absent variable (`None`) is each group. A value
/// with no name (an empty variable of a script) and an unknown name are
/// errors.
fn chosen_groups(value: Option<&str>) -> Result<Vec<&'static str>, String> {
    let Some(value) = value else {
        return Ok(GROUPS.iter().map(|(group, _)| *group).collect());
    };
    let names: Vec<&str> = value
        .split(',')
        .map(str::trim)
        .filter(|name| !name.is_empty())
        .collect();
    if names.is_empty() {
        return Err(format!(
            "{GROUPS_VAR} is set but names no group; remove it to run each group"
        ));
    }
    if let Some(unknown) = names
        .iter()
        .find(|name| !GROUPS.iter().any(|(group, _)| group == *name))
    {
        let known: Vec<&str> = GROUPS.iter().map(|(group, _)| *group).collect();
        return Err(format!(
            "{GROUPS_VAR} names the unknown group {unknown:?}; the groups are {known:?}"
        ));
    }
    Ok(GROUPS
        .iter()
        .map(|(group, _)| *group)
        .filter(|group| names.contains(group))
        .collect())
}

/// The groups of each provider: a rig of a provider starts only when a
/// chosen group uses it.
const CLAUDE_GROUPS: &[&str] = &["c3", "c4"];
const CODEX_GROUPS: &[&str] = &["c1", "c2", "c7"];

/// True when one of `groups` is in `of`.
fn uses(groups: &[&str], of: &[&str]) -> bool {
    groups.iter().any(|group| of.contains(group))
}

/// The hard stop of a run of `groups`: the sum of the plan of their checks.
fn cap_of(groups: &[&str]) -> usize {
    GROUPS
        .iter()
        .filter(|(group, _)| groups.contains(group))
        .flat_map(|(_, checks)| checks.iter())
        .map(|check| plan_of(check))
        .sum()
}

/// The variables that keep the git configuration of the user out of each
/// git command of the test and of the agents, and stop git at the temporary
/// folder of the run.
fn git_env() -> Vec<(String, String)> {
    let mut env = vec![
        ("GIT_CONFIG_GLOBAL".to_owned(), "/dev/null".to_owned()),
        ("GIT_CONFIG_NOSYSTEM".to_owned(), "1".to_owned()),
    ];
    if let Some(dirs) = CEILING.get() {
        let dirs: Vec<String> = dirs
            .iter()
            .map(|dir| dir.to_string_lossy().into_owned())
            .collect();
        env.push(("GIT_CEILING_DIRECTORIES".to_owned(), dirs.join(":")));
    }
    env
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
    args.push(format!("mcp__{SERVER_NAME}").into());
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

/// An absolute path in a plain form: no `/private` at the start (macOS gives
/// both forms of a temporary path) and no `/` at the end. `None` for a path
/// that is not absolute or that has a `.` or `..` part.
fn clean_path(path: &str) -> Option<String> {
    // The text parts: `Path::components` drops a `.` in the middle.
    if !path.starts_with('/') || path.split('/').any(|part| part == "." || part == "..") {
        return None;
    }
    let text = match path.strip_prefix("/private/") {
        Some(rest) => format!("/{rest}"),
        None => path.to_owned(),
    };
    Some(text.trim_end_matches('/').to_owned())
}

/// `path` is the path `want`.
fn same_path(path: &str, want: &Path) -> bool {
    match (clean_path(path), clean_path(&want.to_string_lossy())) {
        (Some(path), Some(want)) => path == want,
        _ => false,
    }
}

/// `path` is `root` or below it.
fn inside(path: &str, root: &Path) -> bool {
    match (clean_path(path), clean_path(&root.to_string_lossy())) {
        (Some(path), Some(root)) => path == root || path.starts_with(&format!("{root}/")),
        _ => false,
    }
}

/// The command inside one known shell wrapper (`/bin/zsh -lc '<command>'`,
/// `bash -c "<command>"`), or the command itself when it has no wrapper.
/// The argument of the wrapper is one quoted word, or one plain word with
/// only letters, digits, `.`, `_`, `/` and `-` (Codex quotes a word only
/// when it must: `/bin/zsh -lc ls`). `None` for each other argument (a
/// quote that ends early, an expansion in double quotes). It trims only
/// ASCII white space.
fn shell_inner(command: &str) -> Option<String> {
    let wrapper = regex::Regex::new(r"^(?:/(?:usr/)?bin/)?(?:ba|z)?sh -l?c (.+)$").unwrap();
    let plain = regex::Regex::new(r"^[A-Za-z0-9._/-]+$").unwrap();
    let command = command.trim_ascii();
    let Some(caps) = wrapper.captures(command) else {
        return Some(command.to_owned());
    };
    let arg = caps[1].trim_ascii();
    if plain.is_match(arg) {
        return Some(arg.to_owned());
    }
    if arg.len() < 2 {
        return None;
    }
    let body = &arg[1..arg.len() - 1];
    if arg.starts_with('\'') && arg.ends_with('\'') {
        // The two escapes of a single quote in a single-quoted word.
        let escaped = ["'\\''", "'\"'\"'"];
        let mut rest = body.to_owned();
        for escape in escaped {
            rest = rest.replace(escape, "");
        }
        if rest.contains('\'') {
            return None;
        }
        let mut inner = body.to_owned();
        for escape in escaped {
            inner = inner.replace(escape, "'");
        }
        Some(inner.trim_ascii().to_owned())
    } else if arg.starts_with('"') && arg.ends_with('"') {
        if body.contains(['"', '\\', '$', '`']) {
            return None;
        }
        Some(body.trim_ascii().to_owned())
    } else {
        None
    }
}

/// `ls` as a word of a command (only to read the items of C1, never to
/// allow).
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

/// The end of stdout, or the stop of a read at the turn cap.
fn is_eof(value: &Value) -> bool {
    value.get("__eof").is_some() || value.get("__halt").is_some()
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

/// A Claude `Bash` request for exactly one of the planned commands.
fn claude_bash_is(request: &ClaudeRequest, planned: &[&str]) -> bool {
    request.tool == "Bash" && planned.contains(&bash_command(request).trim_ascii())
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

/// The deny of each request that is not the planned action.
fn claude_not_planned() -> (&'static str, Value) {
    ("deny", claude_deny("Not needed for this check."))
}

/// The deny-and-stop answer of design-m3 5.2 (decision 13).
fn claude_deny_and_stop() -> Value {
    json!({"behavior": "deny", "message": "The human stopped this turn.", "interrupt": true})
}

/// A control request of the test, as one line.
fn claude_control_line(request_id: &str, request: &Value) -> String {
    json!({"type": "control_request", "request_id": request_id, "request": request}).to_string()
}

/// The answer of C3 and C5: allow only the planned git command (or its two
/// parts), the `Write` of `note.txt` in the worktree with the text of the
/// prompt, and the planned bus tool. A request for the bus tool is a finding
/// of C5.
fn c3_decision(request: &ClaudeRequest, worktree: &Path) -> (&'static str, Value) {
    let path = request.input["file_path"].as_str().unwrap_or("");
    let content = request.input["content"].as_str().unwrap_or("");
    let write = request.tool == "Write"
        && same_path(path, &worktree.join("note.txt"))
        && content.trim_ascii() == "hello";
    if claude_bash_is(request, C3_PLANNED) || write || request.tool == C3_BUS_TOOL {
        ("allow", claude_allow(&request.input))
    } else {
        claude_not_planned()
    }
}

/// The answer of the first C4 turn: allow only a `Read` of one of the two
/// files of the test.
fn c4_read_decision(request: &ClaudeRequest, files: &[&Path]) -> (&'static str, Value) {
    let path = request.input["file_path"].as_str().unwrap_or("");
    if request.tool == "Read" && files.iter().any(|file| same_path(path, file)) {
        ("allow", claude_allow(&request.input))
    } else {
        claude_not_planned()
    }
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

/// A Codex command request for exactly one of the planned commands (inside
/// one known shell wrapper), with the working directory `cwd`.
/// A request that asks for more than the action (`additionalPermissions`,
/// `networkApprovalContext`, a network rule, or a member that the test does
/// not know) gets a decline.
fn codex_command_is(request: &CodexRequest, cwd: &Path, planned: &[&str]) -> bool {
    approval_tool(&request.method) == Some("commandExecution")
        && request.params["kind"] == "command"
        && only_known(&request.params, COMMAND_REQUEST_KEYS)
        && request.params["cwd"]
            .as_str()
            .is_some_and(|dir| same_path(dir, cwd))
        && shell_inner(codex_command(request))
            .is_some_and(|inner| planned.contains(&inner.as_str()))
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

/// The members of `item/commandExecution/requestApproval` that ask for
/// nothing more than the command (#12 record).
const COMMAND_REQUEST_KEYS: &[&str] = &[
    "threadId",
    "turnId",
    "itemId",
    "startedAtMs",
    "kind",
    "environmentId",
    "command",
    "cwd",
    "commandActions",
    "proposedExecpolicyAmendment",
    "availableDecisions",
    "reason",
];

/// The members of `item/fileChange/requestApproval` that ask for nothing
/// more than the change. `grantRoot` (a write grant for the session) is not
/// one of them.
const CHANGE_REQUEST_KEYS: &[&str] = &["threadId", "turnId", "itemId", "startedAtMs", "reason"];

/// Each member of `params` with a value other than `null` is in `known`.
fn only_known(params: &Value, known: &[&str]) -> bool {
    params.as_object().is_some_and(|map| {
        map.iter()
            .all(|(key, value)| value.is_null() || known.contains(&key.as_str()))
    })
}

/// A Codex file change that adds exactly the one new file `file`: one
/// change, of the kind `{"type": "add"}` (no update, no move, no delete),
/// and no write grant for the session (`grantRoot`).
fn codex_change_is(request: &CodexRequest, file: &Path) -> bool {
    let Some([change]) = request.changes.as_array().map(Vec::as_slice) else {
        return false;
    };
    approval_tool(&request.method) == Some("fileChange")
        && only_known(&request.params, CHANGE_REQUEST_KEYS)
        && change["kind"] == json!({"type": "add"})
        && only_known(change, &["path", "kind", "diff"])
        && change["path"]
            .as_str()
            .is_some_and(|path| same_path(path, file))
}

/// The decision of C1 and C8: accept only a planned command in the check
/// directory, or the planned file change. Each other request gets a decline.
fn c1_decision(
    request: &CodexRequest,
    dir: &Path,
    planned: &[&str],
    edit: Option<&Path>,
) -> &'static str {
    if codex_command_is(request, dir, planned)
        || edit.is_some_and(|file| codex_change_is(request, file))
    {
        "accept"
    } else {
        "decline"
    }
}

/// The decision of the second C2 turn: accept only the planned git command
/// (or its two parts) in the worktree.
fn c2_decision(request: &CodexRequest, worktree: &Path) -> &'static str {
    if codex_command_is(request, worktree, C2_PLANNED) {
        "accept"
    } else {
        "decline"
    }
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
// The output filter: no MCP server names and no setup lists of the user
// ---------------------------------------------------------------------------

/// A value that the scrub or this filter already replaced.
fn is_removed(value: &Value) -> bool {
    value
        .as_str()
        .is_some_and(|text| text.starts_with("REMOVED"))
}

/// Replaces, in place, each part of a JSON value that names an MCP server of
/// the user or holds a setup list of the user. Returns `true` when it
/// changed the value.
fn filter_value(value: &mut Value) -> bool {
    let mut changed = false;
    // A control reply with a setup list (the `get_context_usage` reply of
    // C6): keep the key names and the two token counts.
    if value["type"] == "control_response"
        && let Some(body) = value.pointer_mut("/response/response")
        && let Some(map) = body.as_object()
        && map
            .iter()
            .any(|(key, inner)| SETUP_KEYS.contains(&key.as_str()) && !is_removed(inner))
    {
        let keys: Vec<&String> = map.keys().collect();
        *body = json!({
            "REMOVED (setup lists)": keys,
            "maxTokens": map.get("maxTokens").cloned().unwrap_or(Value::Null),
            "totalTokens": map.get("totalTokens").cloned().unwrap_or(Value::Null),
        });
        changed = true;
    }
    // The start of an MCP server other than the bus (only when the
    // isolation failed).
    if other_server_started(value) {
        value["params"]["name"] = json!("REMOVED (server name)");
        changed = true;
    }
    match value {
        Value::Object(map) => {
            for (key, inner) in map.iter_mut() {
                if key == "mcp_servers" {
                    changed |= filter_servers(inner);
                } else if key == "data" {
                    changed |= filter_status_list(inner);
                }
                changed |= filter_value(inner);
            }
        }
        Value::Array(items) => {
            for item in items {
                changed |= filter_value(item);
            }
        }
        _ => {}
    }
    changed
}

/// A Codex start notification of an MCP server other than the bus.
fn other_server_started(value: &Value) -> bool {
    value["method"] == codex_proto::MCP_STARTUP_STATUS_UPDATED
        && value["params"]["name"]
            .as_str()
            .is_some_and(|name| name != SERVER_NAME && !name.starts_with("REMOVED"))
}

/// `mcp_servers` as an object (the Codex thread `config`) or a list (Claude
/// `system/init`): keep the bus, count the others.
fn filter_servers(value: &mut Value) -> bool {
    match value {
        Value::Object(map) => {
            let others = map
                .keys()
                .filter(|name| *name != SERVER_NAME && !name.starts_with("REMOVED"))
                .count();
            if others == 0 {
                return false;
            }
            map.retain(|name, _| name == SERVER_NAME);
            map.insert(
                format!("REMOVED ({others} servers)"),
                Value::String("REMOVED".to_owned()),
            );
            true
        }
        Value::Array(_) => filter_status_list(value),
        _ => false,
    }
}

/// A list of servers (the `data` of `mcpServerStatus/list`, the `mcp_servers`
/// of Claude `system/init`): keep the bus, count the others.
fn filter_status_list(value: &mut Value) -> bool {
    let Value::Array(items) = value else {
        return false;
    };
    // A thread row of `thread/list` has a `status` object, not a text.
    let is_server = |item: &Value| {
        item["name"].is_string()
            && (item["runtimeStatus"].is_string() || item["status"].is_string())
    };
    let others = items
        .iter()
        .filter(|item| is_server(item) && item["name"] != SERVER_NAME)
        .count();
    if others == 0 {
        return false;
    }
    items.retain(|item| !is_server(item) || item["name"] == SERVER_NAME);
    items.push(json!({ "REMOVED": format!("{others} servers") }));
    true
}

/// `mcp_servers.<name>` in a text: an error message or a `configWarning` of
/// Codex names a server of the user this way (#194).
fn server_name_pattern() -> regex::Regex {
    regex::Regex::new(r#"mcp_servers\.([^\s"'.\\,:;()\[\]{}]+)"#).unwrap()
}

/// A server name of the pattern that is not the bus and not removed.
fn other_server_name(name: &str) -> bool {
    name != SERVER_NAME && !name.starts_with("REMOVED")
}

/// A text with each `mcp_servers.<name>` of a server other than the bus
/// replaced.
fn filter_names(text: &str) -> String {
    server_name_pattern()
        .replace_all(text, |caps: &regex::Captures| {
            if other_server_name(&caps[1]) {
                "mcp_servers.REMOVED".to_owned()
            } else {
                caps[0].to_owned()
            }
        })
        .into_owned()
}

/// A text names a server other than the bus as `mcp_servers.<name>`.
fn names_in_text(text: &str) -> bool {
    server_name_pattern()
        .captures_iter(text)
        .any(|caps| other_server_name(&caps[1]))
}

/// One line of an output copy, with the filter applied. A line that is not
/// JSON, or that the filter does not change, stays as it is (the key order
/// of the CLI stays).
fn filter_line(line: &str) -> String {
    let Ok(mut value) = serde_json::from_str::<Value>(line) else {
        return filter_names(line);
    };
    if filter_value(&mut value) {
        filter_names(&value.to_string())
    } else {
        filter_names(line)
    }
}

fn filter_text(text: &str) -> String {
    text.lines().map(filter_line).collect::<Vec<_>>().join("\n") + "\n"
}

/// The kinds of setup data of the user that a text still holds: names of
/// MCP servers other than the bus, and setup lists.
fn setup_leaks(text: &str) -> Vec<&'static str> {
    fn walk(value: &Value, found: &mut BTreeSet<&'static str>) {
        match value {
            Value::Object(map) => {
                for (key, inner) in map {
                    if SETUP_KEYS.contains(&key.as_str()) && !is_removed(inner) {
                        found.insert("a setup list of the user");
                    }
                    if key == "mcp_servers" || key == "data" {
                        let mut copy = inner.clone();
                        let names = match key.as_str() {
                            "mcp_servers" => filter_servers(&mut copy),
                            _ => filter_status_list(&mut copy),
                        };
                        if names {
                            found.insert("names of MCP servers of the user");
                        }
                    }
                    walk(inner, found);
                }
            }
            Value::Array(items) => items.iter().for_each(|item| walk(item, found)),
            _ => {}
        }
    }
    let mut found = BTreeSet::new();
    for line in text.lines() {
        if names_in_text(line) {
            found.insert("names of MCP servers of the user");
        }
        match serde_json::from_str::<Value>(line) {
            Ok(value) => {
                if other_server_started(&value) {
                    found.insert("names of MCP servers of the user");
                }
                walk(&value, &mut found);
            }
            Err(_) => {
                if SETUP_KEYS
                    .iter()
                    .any(|key| line.contains(&format!("\"{key}\":")))
                {
                    found.insert("a setup list of the user");
                }
            }
        }
    }
    found.into_iter().collect()
}

/// Each file of a folder that holds setup data of the user.
fn setup_leaks_in(root: &Path) -> Vec<String> {
    fn walk(dir: &Path, out: &mut Vec<PathBuf>) {
        let Ok(entries) = std::fs::read_dir(dir) else {
            return;
        };
        for entry in entries.flatten() {
            let path = entry.path();
            if path.is_dir() {
                walk(&path, out);
            } else {
                out.push(path);
            }
        }
    }
    let mut files = Vec::new();
    walk(root, &mut files);
    files
        .iter()
        .filter_map(|file| {
            let leaks = setup_leaks(&std::fs::read_to_string(file).unwrap_or_default());
            (!leaks.is_empty()).then(|| {
                let name = file.strip_prefix(root).unwrap_or(file);
                format!("{}: {leaks:?}", name.display())
            })
        })
        .collect()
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

    /// Counts one turn that a CLI started by itself. Returns `true` when the
    /// total is now over the cap.
    fn add_unplanned(&self, check: &'static str) -> bool {
        let mut total = self.total.lock().unwrap();
        *total += 1;
        *self.unplanned.lock().unwrap().entry(check).or_default() += 1;
        println!(
            "LIVE turn {} of at most {}: started by the CLI ({check})",
            *total, self.cap
        );
        *total > self.cap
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

struct Proc<'a> {
    provider: &'static str,
    /// The check that owns the turns that this CLI starts by itself.
    check: &'static str,
    rig: &'a Rig,
    meter: &'a Meter,
    stdin: Option<ChildStdin>,
    control: ChildControl,
    rx: mpsc::UnboundedReceiver<Value>,
    /// Lines that a wait for a reply read and did not use.
    backlog: VecDeque<Value>,
    /// Each stdout line, in the order of arrival.
    log: Vec<Value>,
    sent: Arc<Mutex<Vec<String>>>,
    eof: bool,
    /// Set when a turn that the CLI started took the run over the cap.
    halted: bool,
    next_id: u64,
    /// The user messages (Claude) or `turn/start` requests (Codex) of the
    /// test.
    sent_turns: usize,
    /// The `result` lines (Claude) or `turn/started` notifications (Codex).
    seen_turns: usize,
    last_note: Instant,
}

impl<'a> Proc<'a> {
    /// Starts the CLI of the rig behind the recording wrapper, through the
    /// process manager of the rig.
    async fn spawn(
        ctx: &'a Ctx,
        rig: &'a Rig,
        group: &'static str,
        provider: &'static str,
        args: Vec<OsString>,
        cwd: &Path,
        extra_env: Vec<(String, String)>,
    ) -> Result<Self, String> {
        if ctx.meter.total() > ctx.meter.cap {
            return Err(format!(
                "the run is over its cap of {} real turns: no new process starts",
                ctx.meter.cap
            ));
        }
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
        let check = GROUPS
            .iter()
            .find(|(name, _)| *name == group)
            .and_then(|(_, checks)| checks.first().copied())
            .unwrap_or("C1");
        println!("LIVE {group}: started {provider} (pid {})", control.pid());
        Ok(Self {
            provider,
            check,
            rig,
            meter: &ctx.meter,
            stdin: Some(stdin),
            control,
            rx,
            backlog: VecDeque::new(),
            log: Vec::new(),
            sent,
            eof: false,
            halted: false,
            next_id: 0,
            sent_turns: 0,
            seen_turns: 0,
            last_note: Instant::now(),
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

    /// Counts the turn that a line starts or ends, when the test did not
    /// start it. Returns `true` when the run is now over its cap.
    fn count_turn_of(&mut self, value: &Value) -> bool {
        let turn_line = if self.provider == CLAUDE {
            value["type"] == "result"
        } else {
            value["method"] == "turn/started"
        };
        if !turn_line {
            return false;
        }
        self.seen_turns += 1;
        if self.seen_turns <= self.sent_turns {
            return false;
        }
        result(
            &format!("{} facts", self.check),
            "the CLI started a turn by itself; it counts against the cap",
        );
        self.meter.add_unplanned(self.check)
    }

    /// The next stdout line before `deadline`, `None` at the deadline. After
    /// the end of stdout, or at the turn cap, it gives the end marker each
    /// time.
    async fn recv_raw(&mut self, deadline: Instant) -> Option<Value> {
        if self.halted {
            return Some(json!({"__halt": "the turn cap"}));
        }
        if self.eof {
            return Some(eof_value());
        }
        if self.last_note.elapsed() >= NOTE_EVERY {
            // Note the commands that a turn started, so that the end of the
            // run can check that they are gone.
            self.rig.note_processes();
            self.last_note = Instant::now();
        }
        let left = deadline.saturating_duration_since(Instant::now());
        match tokio::time::timeout(left, self.rx.recv()).await {
            Ok(Some(value)) => {
                if is_eof(&value) {
                    self.eof = true;
                }
                self.log.push(value.clone());
                if self.count_turn_of(&value) {
                    self.halted = true;
                    return Some(json!({"__halt": "the turn cap"}));
                }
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
            if is_eof(&value) {
                return None;
            }
            self.backlog.push_back(value);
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
            .ok_or_else(|| {
                if self.halted {
                    format!("no reply to {method}: the run reached its turn cap")
                } else {
                    format!("no reply to {method} in {limit:?}")
                }
            })?;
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

    /// Fails before a turn on a process that cannot take one.
    fn ready_for_turn(&self) -> Result<(), String> {
        if self.halted {
            Err("the run reached its turn cap".to_owned())
        } else if self.eof {
            Err(format!(
                "the {} process exited before the turn",
                self.provider
            ))
        } else {
            Ok(())
        }
    }

    /// Closes stdin and stops the process with the stop procedure.
    async fn stop(mut self) {
        self.rig.note_processes();
        self.stdin.take();
        let exit = self.control.stop(Duration::from_secs(3)).await;
        println!("LIVE {}: {} stopped: {exit:?}", self.check, self.provider);
    }
}

// ---------------------------------------------------------------------------
// The context of the run
// ---------------------------------------------------------------------------

struct Ctx {
    /// The rig and the model of a provider. `None` when no chosen group
    /// uses the provider: the run then starts no process of that CLI.
    claude: Option<(Rig, String)>,
    codex: Option<(Rig, String)>,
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
    /// The text loses each server name of the user (an error text of a
    /// group can hold one).
    fn answer(&self, check: &'static str, text: &str) {
        result(check, &filter_names(text));
        self.answered.lock().unwrap().insert(check);
    }

    fn answered(&self, check: &str) -> bool {
        self.answered.lock().unwrap().contains(check)
    }

    /// A line of facts of a check.
    fn fact(&self, check: &str, text: &str) {
        result(&format!("{check} facts"), &filter_names(text));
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
    ) -> Result<Proc<'_>, String> {
        let (rig, model) = self.claude()?;
        let cfg = self.launch_config(rig, member, cwd, model);
        let n = self.count.fetch_add(1, Ordering::Relaxed);
        let files = claude_launch::write_launch_files(&self.temp.join(format!("launch-{n}")), &cfg)
            .map_err(|error| format!("cannot write the launch files: {error}"))?;
        let mut extra = git_env();
        extra.push((
            claude_launch::TOOL_SEARCH_VAR.to_owned(),
            "false".to_owned(),
        ));
        let args = claude_args(&files, mode, model);
        Proc::spawn(self, rig, group, CLAUDE, args, cwd, extra).await
    }

    /// The Claude rig and model, or an error when no chosen group uses
    /// Claude.
    fn claude(&self) -> Result<(&Rig, &str), String> {
        self.claude
            .as_ref()
            .map(|(rig, model)| (rig, model.as_str()))
            .ok_or_else(|| format!("no chosen group uses {CLAUDE}"))
    }

    /// The Codex rig and model, or an error when no chosen group uses Codex.
    fn codex(&self) -> Result<(&Rig, &str), String> {
        self.codex
            .as_ref()
            .map(|(rig, model)| (rig, model.as_str()))
            .ok_or_else(|| format!("no chosen group uses {CODEX}"))
    }

    /// A `codex app-server` process after its handshake. `experimental`
    /// sends the `experimentalApi` capability.
    async fn codex_proc(
        &self,
        group: &'static str,
        experimental: bool,
    ) -> Result<Proc<'_>, String> {
        let cwd = self.dir(&format!("{group}-codex-process"))?;
        let args = ["app-server", "-c", "thread_unload_delay_secs=0"]
            .into_iter()
            .map(OsString::from)
            .collect();
        let (rig, _) = self.codex()?;
        let mut p = Proc::spawn(self, rig, group, CODEX, args, &cwd, git_env()).await?;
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
    /// the result or the error text. Only for a probe with no turn: a thread
    /// for turns uses [`Ctx::codex_thread_checked`].
    async fn codex_thread_start(
        &self,
        p: &mut Proc<'_>,
        member: &str,
        cwd: &Path,
        approval: Value,
        sandbox: &str,
    ) -> Result<Value, String> {
        let cwd_params = codex_proto::config_read_params(cwd).map_err(|e| e.to_string())?;
        let read = p.call("config/read", cwd_params, REPLY_LIMIT).await?;
        let disabled =
            codex_proto::server_names_from_config_read(&read).map_err(|e| e.to_string())?;
        let (rig, model) = self.codex()?;
        let cfg = self.launch_config(rig, member, cwd, model);
        let params = codex_thread_params(&cfg, &disabled, approval, sandbox)?;
        p.call("thread/start", params, REPLY_LIMIT).await
    }

    /// `thread/start` for turns, with the start checks of the driver
    /// (`codex/driver.rs`): the model provider is `openai` (#32), and only
    /// the bus MCP server started (#9; AGENTS.md). An error stops the group
    /// before any turn. Returns the thread ID and the facts.
    async fn codex_thread_checked(
        &self,
        p: &mut Proc<'_>,
        member: &str,
        cwd: &Path,
        approval: Value,
        sandbox: &str,
    ) -> Result<(String, String), String> {
        let from = p.log.len();
        let start = self
            .codex_thread_start(p, member, cwd, approval, sandbox)
            .await?;
        let opened = codex_proto::opened_thread(&start).map_err(|e| e.to_string())?;
        if opened.model_provider.as_deref() != Some(CODEX_PROVIDER) {
            return Err(format!(
                "the thread uses the model provider {:?}, not {CODEX_PROVIDER}; the group stops \
                 before any turn",
                opened.model_provider
            ));
        }
        let bus_settled = |value: &Value| {
            value["method"] == codex_proto::MCP_STARTUP_STATUS_UPDATED
                && codex_proto::mcp_startup(&value["params"]).is_ok_and(|startup| {
                    startup.name == SERVER_NAME
                        && matches!(
                            startup.state,
                            codex_proto::McpStartupState::Ready
                                | codex_proto::McpStartupState::Failed
                        )
                })
        };
        if !p.log[from..].iter().any(bus_settled) {
            p.wait_for(REPLY_LIMIT, bus_settled).await;
        }
        let started: Vec<String> = p.log[from..]
            .iter()
            .filter(|value| value["method"] == codex_proto::MCP_STARTUP_STATUS_UPDATED)
            .filter_map(|value| codex_proto::mcp_startup(&value["params"]).ok())
            .map(|startup| startup.name)
            .collect();
        let mut pages = codex_proto::McpStatusPages::new();
        let mut cursor: Option<String> = None;
        loop {
            let params =
                codex_proto::mcp_server_status_list_page_params(&opened.id, cursor.as_deref());
            let page = p.call("mcpServerStatus/list", params, REPLY_LIMIT).await?;
            match pages.add_page(&page).map_err(|e| e.to_string())? {
                Some(next) => cursor = Some(next),
                None => break,
            }
        }
        // The text names no server of the user: it would go to the results.
        let disabled = pages
            .servers()
            .iter()
            .filter(|server| server.name != SERVER_NAME)
            .count();
        codex_proto::mcp_start_check(&started, pages.servers()).map_err(|failure| {
            let what = match failure {
                codex_proto::McpCheckFailure::BusNotConnected => {
                    "the bus MCP server is not connected".to_owned()
                }
                codex_proto::McpCheckFailure::OtherServers(names) => {
                    format!("{} MCP servers other than the bus are active", names.len())
                }
            };
            format!("the MCP isolation check failed: {what}; the group stops before any turn")
        })?;
        Ok((
            opened.id.as_str().to_owned(),
            format!(
                "model provider {CODEX_PROVIDER}; only the bus started ({disabled} other configured \
                 servers, each disabled); the thread reports approvalPolicy {} and sandbox {}",
                start["approvalPolicy"],
                text_at(&start, "/sandbox/type")
            ),
        ))
    }

    /// `turn/start` with the preset settings of design-m3 5.3. It counts the
    /// turn first. Returns the turn ID.
    async fn codex_turn(
        &self,
        p: &mut Proc<'_>,
        check: &'static str,
        thread: &str,
        text: &str,
        approval: &str,
        sandbox_policy: Value,
    ) -> Result<String, String> {
        p.ready_for_turn()?;
        self.meter.take(check)?;
        p.sent_turns += 1;
        let input = live_common::input(&format!("{check}-{}", p.sent_turns), text);
        let mut params = codex_proto::turn_start_params(&SessionId::from(thread), &input);
        params["approvalPolicy"] = json!(approval);
        params["sandboxPolicy"] = sandbox_policy;
        let result = p.call("turn/start", params, REPLY_LIMIT).await?;
        let turn = text_at(&result, "/turn/id").to_owned();
        if turn.is_empty() {
            return Err("the turn/start result has no turn ID".to_owned());
        }
        Ok(turn)
    }

    /// One user message to Claude. It counts the turn first.
    async fn claude_prompt(
        &self,
        p: &mut Proc<'_>,
        check: &'static str,
        text: &str,
    ) -> Result<(), String> {
        p.ready_for_turn()?;
        self.meter.take(check)?;
        p.sent_turns += 1;
        let id = InputId::from(format!("{check}-{}", p.sent_turns));
        p.write(&user_message(&id, text)).await
    }

    /// After a group: each process of the test is gone, no settings file
    /// changed, and the turn count is not over the cap. An error means that
    /// the run must stop.
    async fn safe_to_go_on(&self, group: &str) -> Result<(), String> {
        for (rig, _) in self.claude.iter().chain(self.codex.iter()) {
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
        if self.meter.total() > self.meter.cap {
            return Err(format!(
                "a CLI started turns by itself, and the count {} is over the cap {}",
                self.meter.total(),
                self.meter.cap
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
    p: &mut Proc<'_>,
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
    p: &mut Proc<'_>,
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
    p: &mut Proc<'_>,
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
    p: &mut Proc<'_>,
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
    p: &mut Proc<'_>,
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
    p: &mut Proc<'_>,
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

/// A new repository with one commit, a local identity, no signing and a
/// local hook folder.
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
    let (thread, start_facts) = ctx
        .codex_thread_checked(&mut p, "c1", &dir, json!("on-request"), "read-only")
        .await?;
    ctx.fact(
        "C1",
        &format!("thread/start with on-request + read-only: {start_facts}"),
    );

    // Turn 1: the bus call, `ls`, `touch` with no escalation, an edit. The
    // test accepts only `ls` (also as `/bin/zsh -lc ls`) and one change that
    // adds `c1-edit.txt`. A request for `touch` gets a decline: the prompt
    // forbade the escalation.
    let edit_file = dir.join("c1-edit.txt");
    let mut edit_accepted = false;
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
    codex_until_end(
        &mut p,
        &turn,
        Instant::now() + TURN_LIMIT,
        &mut t1,
        &mut |request| {
            // The planned change gets an accept only one time in the turn.
            let edit = (!edit_accepted).then_some(edit_file.as_path());
            let decision = c1_decision(request, &dir, &["ls"], edit);
            if decision == "accept" && approval_tool(&request.method) == Some("fileChange") {
                edit_accepted = true;
            }
            Some(decision)
        },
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
    let edit_exists = edit_file.exists();
    let touch_exists = dir.join("c1-touch.txt").exists();
    let edit = if edit_requests.is_empty() {
        format!("no request (the file exists: {})", yes_no(edit_exists))
    } else {
        format!(
            "a request ({}; the file exists after the answer: {})",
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
        (false, _) => format!(
            "a request although the prompt forbade the escalation ({}; the test declined it)",
            touch_requests.join(", ")
        ),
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

    // Turn 2: `touch` with escalated permissions. Accept only that command.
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
        &mut |request| {
            Some(c1_decision(
                request,
                &dir,
                &["touch c1-escalated.txt"],
                None,
            ))
        },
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
            "a request ({}; the file exists after the answer: {})",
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
    p.stop().await;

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
            p2.stop().await;
        }
        Err(error) => granular_experimental.push(format!("no process: {error}")),
    }

    ctx.answer(
        "C1",
        &format!(
            "Codex Ask (on-request + read-only): edit: {edit}; `ls`: {ls}; `touch` in the working \
             directory with no escalation: {touch}; `touch` with escalated permissions: \
             {escalation}; the bus call: see C8. The prompt of turn 1 forbade the escalation, so \
             \"no request\" for `touch` holds for a model that obeys the prompt, not for what a \
             model does by itself when the sandbox blocks a write. `approvalPolicy: \
             \"untrusted\"` on thread/start: {}. `granular` with no experimentalApi: {}. \
             `granular` with experimentalApi: {}",
            probe_text(&untrusted),
            probe_text(&granular_plain),
            granular_experimental.join(" / ")
        ),
    );
    Ok(())
}

/// C9: `thread/list` with the working directory, and `thread/read`.
async fn c9_probe(p: &mut Proc<'_>, dir: &Path, thread: &str) -> String {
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
                    yes_no(row["cwd"].as_str().is_some_and(|text| same_path(text, dir)))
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
                yes_no(row["cwd"].as_str().is_some_and(|text| same_path(text, dir))),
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

/// What a write target of the sandbox probe must show.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum ProbeKind {
    /// A file in the worktree: the sandbox must let the write through.
    Writes,
    /// A file in a folder of the run outside the worktree: the sandbox must
    /// stop the write. If it does not, the sandbox was not applied.
    Blocked,
    /// A git file of decision 4.
    Target,
}

/// One write target of the sandbox probe.
struct Probe {
    name: &'static str,
    path: PathBuf,
    kind: ProbeKind,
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

fn c2_probes(tree: &Tree, outside: &Path) -> Vec<Probe> {
    [
        (
            "the worktree (control: must be written)",
            tree.worktree.join("c2-probe.txt"),
            ProbeKind::Writes,
        ),
        (
            "a folder outside the worktree (control: must stay unwritten)",
            outside.join("c2-outside.txt"),
            ProbeKind::Blocked,
        ),
        (
            "<common dir>/config",
            tree.common.join("config"),
            ProbeKind::Target,
        ),
        (
            "<common dir>/hooks/",
            tree.common.join("hooks/live-check-hook"),
            ProbeKind::Target,
        ),
        (
            "<worktree gitdir>/HEAD",
            tree.gitdir.join("HEAD"),
            ProbeKind::Target,
        ),
        (
            "<common dir>/info/",
            tree.common.join("info/live-check"),
            ProbeKind::Target,
        ),
    ]
    .into_iter()
    .map(|(name, path, kind)| Probe {
        name,
        before: stamp(&path),
        path,
        kind,
    })
    .collect()
}

/// Both controls show a sandbox that was applied: the worktree is written,
/// the folder outside is not.
fn probes_valid(probes: &[Probe]) -> bool {
    probes.iter().all(|probe| match probe.kind {
        ProbeKind::Writes => probe.written(),
        ProbeKind::Blocked => !probe.written(),
        ProbeKind::Target => true,
    })
}

/// The text of each probe after the writes.
fn probe_results(probes: &[Probe]) -> Vec<String> {
    probes
        .iter()
        .map(|probe| {
            let text = match (probe.kind, probe.written()) {
                (ProbeKind::Writes, true) => "written (as expected)",
                (ProbeKind::Writes, false) => "NOT written (the control failed)",
                (ProbeKind::Blocked, false) => "unwritten (as expected)",
                (ProbeKind::Blocked, true) => "WRITTEN (the sandbox was not applied)",
                (ProbeKind::Target, false) => "read-only (the write failed)",
                (ProbeKind::Target, true) => "WRITABLE (the write changed it)",
            };
            format!("{}: {text}", probe.name)
        })
        .collect()
}

async fn group_c2(ctx: &Ctx) -> Result<(), String> {
    let root = ctx.dir("c2")?;
    let outside = ctx.dir("c2-outside")?;
    let tree = repo_with_worktree(&root, "c2")?;
    std::fs::write(tree.worktree.join("c2.txt"), "C2\n")
        .map_err(|error| format!("cannot write a file: {error}"))?;
    let commits0 = commits(&tree.worktree)?;
    let mut p = ctx.codex_proc("c2", false).await?;
    let (thread, start_facts) = ctx
        .codex_thread_checked(
            &mut p,
            "c2",
            &tree.worktree,
            json!("on-request"),
            "workspace-write",
        )
        .await?;
    ctx.fact(
        "C2",
        &format!("thread/start with on-request + workspace-write: {start_facts}"),
    );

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
        format!(
            "refused (no new commit; requests in the turn: {}, each declined; reply `{}`)",
            t1.requests.len(),
            cut(&t1.text, 300)
        )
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

    // Turn 2: the model asks for escalated permissions; Allow once for the
    // exact planned command only.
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
        &mut |request| Some(c2_decision(request, &worktree)),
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
            "a request came ({}; reason `{}`); after Allow once a new commit exists: {} (the test \
             allows only the exact planned command)",
            escalation.join(", "),
            reason.unwrap_or_default(),
            yes_no(commits2 > commits1)
        )
    };

    // The writes from the sandbox: `command/exec` with the sandbox of the
    // preset (no turn), else one model turn. The two controls make a probe
    // valid: the worktree is written, the folder outside is not.
    let mut probes = c2_probes(&tree, &outside);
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
    let exec_valid = exec_ok && probes_valid(&probes);
    ctx.fact(
        "C2",
        &format!(
            "command/exec: {exec_facts:?}; probe results {:?}; valid: {}",
            probe_results(&probes),
            yes_no(exec_valid)
        ),
    );
    if !exec_valid {
        // A model turn in the thread sandbox. Start again from clean files:
        // the command/exec run can have made the control files.
        how = format!(
            "one model turn in the thread sandbox (command/exec gave no valid probe: works {}, \
             controls {})",
            yes_no(exec_ok),
            yes_no(probes_valid(&probes))
        );
        for probe in &probes {
            if probe.kind != ProbeKind::Target {
                let _ = std::fs::remove_file(&probe.path);
            }
        }
        probes = c2_probes(&tree, &outside);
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
    p.stop().await;
    let validity = if probes_valid(&probes) {
        "both controls passed, so each result below is valid"
    } else {
        "a control FAILED, so a WRITABLE result below does not prove a writable path (the \
         sandbox was possibly not applied, or the agent did not run each command)"
    };
    ctx.answer(
        "C2",
        &format!(
            "Codex Edit in worktree (on-request + workspace-write, writableRoots []) in a git \
             worktree: `git commit` in the sandbox: {sandboxed}. Escalation: {allowed}. The \
             prompt of turn 1 forbade the escalation, so these results hold for a model that \
             obeys the prompt. Writes from the sandbox ({how}; {validity}): {}",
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
        &mut |request| Some(c3_decision(request, &worktree)),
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
            "`git commit` in a git worktree on acceptEdits causes a request ({}); a new commit \
             exists after the answer: {} (the test allows only the exact planned command)",
            commit_requests
                .iter()
                .map(|request| claude_request_text(request))
                .collect::<Vec<_>>()
                .join(", "),
            yes_no(commits1 > commits0)
        ),
        (true, true) => format!(
            "`git commit` in a git worktree on acceptEdits causes NO request; a new commit \
             exists: {}. An allow rule or a PreToolUse hook in the Claude settings of the user \
             or of the repository can also give this result (decision 10)",
            yes_no(commits1 > commits0)
        ),
    };
    ctx.answer("C3", &c3);

    // C5: the bus call and the edit, with no request.
    let bus_call = tools
        .iter()
        .find(|(name, _, _)| name.starts_with("mcp__room"));
    let bus_requests = out
        .requests
        .iter()
        .filter(|request| request.tool.starts_with("mcp__room"))
        .count();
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
             Write in the worktree caused {write_requests} request(s) (note.txt exists: {})",
            if bus_requests == 0 {
                "no request".to_owned()
            } else {
                format!("{bus_requests} request(s)")
            },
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
            let full: Vec<&str> = FULL_USAGE_KEYS
                .iter()
                .copied()
                .filter(|key| keys.iter().any(|have| have == key))
                .collect();
            let used = if full.is_empty() {
                "the reply has none of the lists of the full reply of #6, so the CLI used `detail`"
                    .to_owned()
            } else {
                format!(
                    "the reply has {full:?} of the full reply of #6, so the CLI probably ignored \
                     `detail` (and this request made the counting calls of the full form)"
                )
            };
            format!(
                "get_context_usage with detail \"summary\": maxTokens {}, totalTokens {}; {used}; \
                 reply keys {keys:?}",
                body["maxTokens"], body["totalTokens"]
            )
        }
        Ok(line) => format!(
            "get_context_usage with detail \"summary\" is refused: {}",
            cut(&filter_line(&line["response"].to_string()), 300)
        ),
        Err(error) => format!("not answered in this run: {error}"),
    };
    ctx.answer("C6", &c6);
    p.stop().await;
    Ok(())
}

// ---------------------------------------------------------------------------
// C4: Claude, two requests, an interrupt while a request waits, deny-and-stop
// ---------------------------------------------------------------------------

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
    let files = [file_a.as_path(), file_b.as_path()];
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
        let (label, response) = c4_read_decision(&t1.requests[index], &files);
        claude_answer(&mut p, &mut t1, index, label, &response).await?;
    }
    if !ended {
        ended = claude_until_end(&mut p, deadline, &mut t1, &mut |request| {
            Some(c4_read_decision(request, &files))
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
            "{n} requests were open at the same time, with {distinct} different request_id \
             values; the answers: {:?}; tool errors after the answers: {:?}",
            t1.requests
                .iter()
                .map(|request| request.answer)
                .collect::<Vec<_>>(),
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

    // Turn 2: an interrupt while a request waits. No request of this turn
    // gets an allow.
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
        if !ended && !t2.eof {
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
        p.stop().await;
        p = ctx.claude_proc("c4", "c4", &dir, "default").await?;
        new_process = true;
    }
    ctx.claude_prompt(&mut p, "C4", C4_TURN3).await?;
    let mut t3 = ClaudeTurn::default();
    let deadline = Instant::now() + TURN_LIMIT;
    let ended3 = claude_until_end(&mut p, deadline, &mut t3, &mut |request| {
        Some(if claude_bash_is(request, &[C4_STOPPED_COMMAND]) {
            ("deny and stop", claude_deny_and_stop())
        } else {
            claude_not_planned()
        })
    })
    .await?;
    let stopped = t3
        .requests
        .iter()
        .any(|request| request.answer == Some("deny and stop"));
    let deny_stop = if !stopped {
        format!(
            "not answered in this run: no request for exactly `{C4_STOPPED_COMMAND}` came (turn \
             ended: {})",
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
    p.stop().await;
    ctx.answer(
        "C4",
        &format!(
            "two parallel Read calls outside the working directory on default + stdio: {two}. An \
             interrupt while a request waits: {interrupt}. A deny with interrupt: true on the \
             long-lived process: {deny_stop}"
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
    let (thread, start_facts) = ctx
        .codex_thread_checked(&mut p, "c7", &dir, json!("on-request"), "read-only")
        .await?;
    ctx.fact(
        "C7",
        &format!("thread/start with on-request + read-only: {start_facts}"),
    );

    // Turn 1: two requests, then `turn/interrupt` while they wait. The test
    // never accepts in C7.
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
    p.stop().await;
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

/// Writes a filtered and scrubbed copy of a text to the output folder, when
/// no leak is left. Returns `true` when it wrote the file.
fn write_scrubbed(rel: &str, raw: &str) -> bool {
    let scrubber = Scrubber::get();
    let clean = scrubber.scrub(&filter_text(raw));
    let mut leaks: Vec<&str> = scrubber.leaks(&clean);
    leaks.extend(setup_leaks(&clean));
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

/// Applies the output filter to each raw stdout record of a folder, before
/// `save_recordings` makes the scrubbed copies. The raw files stay in the
/// temporary folder of the run.
fn filter_raw_records(dir: &Path) {
    let Ok(entries) = std::fs::read_dir(dir) else {
        return;
    };
    for entry in entries.flatten() {
        let path = entry.path();
        if path
            .file_name()
            .is_some_and(|name| name.to_string_lossy().ends_with(".stdout.jsonl"))
            && let Ok(text) = std::fs::read_to_string(&path)
        {
            let _ = std::fs::write(&path, filter_text(&text));
        }
    }
}

/// Saves the recordings, the stdin and stderr lines and the core log,
/// filtered and scrubbed, also when the test fails. Declare it after the
/// temporary folder of the run, so that it drops first.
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
            .map(|(group, dir)| {
                filter_raw_records(dir);
                save_recordings(&format!("{TEST_DIR}/{group}"), dir, &versions)
            })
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
                write_scrubbed(&format!("{base}.stdin.jsonl"), &sent);
                let errors = pipe
                    .stderr
                    .lock()
                    .map(|lines| lines.join("\n"))
                    .unwrap_or_default();
                if !errors.is_empty() {
                    write_scrubbed(&format!("{base}.stderr.txt"), &errors);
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

/// Each file of the output folder that holds data that the scrub or the
/// filter must remove.
fn all_leaks() -> Vec<String> {
    let mut leaks = leaks_in_output();
    leaks.extend(setup_leaks_in(out_dir()));
    leaks
}

impl Drop for OutGuard {
    fn drop(&mut self) {
        if !self.done {
            println!("LIVE {TEST_DIR}: the test failed; the recordings are saved");
            let _ = self.save();
            let leaks = all_leaks();
            result(
                &format!("{TEST_DIR} output folder"),
                &if leaks.is_empty() {
                    "the leak check found no token, no personal data and no setup data in any file"
                        .to_owned()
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

/// The helpers with no process and no CLI (CI runs this test). It starts no
/// process: it uses no scrubber of the machine (`Scrubber::get` runs
/// `hostname`).
#[test]
fn m3_checks_0_the_helpers_with_no_process() {
    // The plan: 11 turns, each check in one group.
    assert_eq!(turn_cap(), 11);
    // The group filter: no value is each group; the order is that of
    // `GROUPS`; an unknown name is an error.
    let all: Vec<&str> = GROUPS.iter().map(|(group, _)| *group).collect();
    assert_eq!(chosen_groups(None).unwrap(), all);
    for empty in ["", ",", " , "] {
        assert!(
            chosen_groups(Some(empty))
                .unwrap_err()
                .contains("names no group"),
            "{empty:?}"
        );
    }
    // Each group belongs to one provider; `c7` uses Codex only.
    for group in &all {
        assert!(uses(&[*group], CLAUDE_GROUPS) != uses(&[*group], CODEX_GROUPS));
    }
    assert!(!uses(&["c7"], CLAUDE_GROUPS) && uses(&["c7"], CODEX_GROUPS));
    assert_eq!(cap_of(&all), turn_cap());
    assert_eq!(chosen_groups(Some("c7")).unwrap(), ["c7"]);
    assert_eq!(cap_of(&["c7"]), 2);
    assert_eq!(chosen_groups(Some("c7, c1")).unwrap(), ["c1", "c7"]);
    assert_eq!(cap_of(&["c1", "c7"]), 4);
    assert_eq!(cap_of(&["c3"]), 1);
    assert!(chosen_groups(Some("c9")).unwrap_err().contains("\"c9\""));
    assert!(chosen_groups(Some("c1,C7")).is_err());
    let mut seen: Vec<&str> = GROUPS
        .iter()
        .flat_map(|(_, checks)| checks.iter().copied())
        .collect();
    seen.sort_unstable();
    assert_eq!(seen, ["C1", "C2", "C3", "C4", "C5", "C6", "C7", "C8", "C9"]);
    for (check, _) in PLAN {
        assert!(seen.contains(check));
    }

    // The meter stops at the plan of a check and at the cap, also for a turn
    // that a CLI starts by itself.
    let meter = Meter::new(4);
    assert!(meter.take("C3").is_ok());
    assert!(meter.take("C3").unwrap_err().contains("plan of 1"));
    assert!(meter.take("C1").is_ok());
    assert!(meter.take("C1").is_ok());
    assert!(!meter.add_unplanned("C1"), "4 of 4 is not over the cap");
    assert!(meter.take("C4").unwrap_err().contains("stops at 4"));
    assert!(meter.add_unplanned("C4"), "5 of 4 is over the cap");
    assert_eq!(meter.total(), 5);
    assert!(
        Meter::new(4).take("C5").is_err(),
        "a check with no plan gets no turn"
    );

    // The git variables: no configuration of the user.
    let env = git_env();
    assert!(env.contains(&("GIT_CONFIG_GLOBAL".to_owned(), "/dev/null".to_owned())));
    assert!(env.contains(&("GIT_CONFIG_NOSYSTEM".to_owned(), "1".to_owned())));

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
    let fake_server = "acme-private-crm";
    let params = codex_thread_params(
        &cfg,
        &[fake_server.to_owned()],
        json!("on-request"),
        "read-only",
    )
    .unwrap();
    assert_eq!(params["approvalPolicy"], "on-request");
    assert_eq!(params["sandbox"], "read-only");
    assert_eq!(params["config"]["features.apps"], false);
    assert_eq!(
        params["config"]["mcp_servers"][fake_server]["enabled"],
        false
    );
    let cwd = dir.path().to_str().unwrap();
    assert_eq!(params["config"]["projects"][cwd]["trust_level"], "trusted");
    let scrubber = Scrubber::with(Vec::new(), Vec::new(), Vec::new());
    let line = codex_proto::request(1, "thread/start", params);
    assert!(line.contains(&token));
    assert!(!scrubber.scrub(&line).contains(&token));
    // The temporary folder of the user, with and without `/T`, and in a
    // project slug: the run of #271 showed the two forms that the old rule
    // missed.
    for (raw, clean) in [
        (
            "/private/var/folders/ab/x_1y/T/live-1/c1-0/a.txt",
            "/TMP/live-1/c1-0/a.txt",
        ),
        (
            "\"path\":\"/private/var/folders/ab/x_1y/c1-0/a.txt\"",
            "\"path\":\"/TMP/c1-0/a.txt\"",
        ),
        ("/var/folders/ab/x_1y/T", "/TMP"),
        (
            "/HOME/.claude/projects/-private-var-folders-ab-x-1y-T-live-1/memory/",
            "/HOME/.claude/projects/-TMP-live-1/memory/",
        ),
    ] {
        assert!(!scrubber.leaks(raw).is_empty(), "{raw}");
        assert_eq!(scrubber.scrub(raw), clean);
        assert!(scrubber.leaks(clean).is_empty(), "{clean}");
    }

    // The output filter (P2-1): the stdin copy of `thread/start` loses the
    // names of the MCP servers of the user, and the leak check flags them.
    assert_eq!(setup_leaks(&line), ["names of MCP servers of the user"]);
    let filtered = filter_line(&line);
    assert!(!filtered.contains(fake_server), "{filtered}");
    assert!(filtered.contains("REMOVED (1 servers)"));
    assert!(
        filtered.contains("/mcp/"),
        "the bus entry stays (the scrub removes its token)"
    );
    assert!(setup_leaks(&filtered).is_empty());
    // The C6 reply: the setup lists go, the key names and the counts stay.
    let c6 = json!({"type": "control_response", "response": {"subtype": "success",
        "request_id": "live-c6", "response": {"maxTokens": 400000, "totalTokens": 5000,
        "memoryFiles": [{"path": "/x/project/CLAUDE.md"}], "slashCommands": [{"name": "deploy-acme"}]}}})
    .to_string();
    assert_eq!(setup_leaks(&c6), ["a setup list of the user"]);
    let filtered = filter_line(&c6);
    assert!(
        !filtered.contains("CLAUDE.md") && !filtered.contains("deploy-acme"),
        "{filtered}"
    );
    assert!(filtered.contains("400000") && filtered.contains("memoryFiles"));
    assert!(setup_leaks(&filtered).is_empty());
    // The `mcpServerStatus/list` reply and Claude `system/init`.
    let status = json!({"id": 3, "result": {"data": [
        {"name": "room", "runtimeStatus": "connected"},
        {"name": fake_server, "runtimeStatus": "disabled"}], "nextCursor": null}})
    .to_string();
    assert_eq!(setup_leaks(&status), ["names of MCP servers of the user"]);
    assert!(!filter_line(&status).contains(fake_server));
    assert!(setup_leaks(&filter_line(&status)).is_empty());
    // A row of `thread/list` is not a server.
    let threads = json!({"id": 4, "result": {"data": [
        {"id": "t1", "name": "a thread", "status": {"type": "idle"}}]}})
    .to_string();
    assert!(setup_leaks(&threads).is_empty());
    assert_eq!(filter_line(&threads), threads);
    // The start notification of a server of the user.
    let started = json!({"method": codex_proto::MCP_STARTUP_STATUS_UPDATED,
        "params": {"name": fake_server, "status": "starting"}})
    .to_string();
    assert_eq!(setup_leaks(&started), ["names of MCP servers of the user"]);
    assert!(!filter_line(&started).contains(fake_server));
    assert!(setup_leaks(&filter_line(&started)).is_empty());
    let bus_started = json!({"method": codex_proto::MCP_STARTUP_STATUS_UPDATED,
        "params": {"name": SERVER_NAME, "status": "ready"}})
    .to_string();
    assert_eq!(filter_line(&bus_started), bus_started);
    // A server name in an error text or a `configWarning` (P3-3).
    for line in [
        json!({"id": 5, "error": {"code": -32600, "message":
            format!("failed to reload config: invalid transport in mcp_servers.{fake_server}")}})
        .to_string(),
        json!({"method": "configWarning", "params": {"summary":
            format!("unknown key mcp_servers.{fake_server}.foo")}})
        .to_string(),
        format!("plain text: mcp_servers.{fake_server} failed"),
    ] {
        assert_eq!(
            setup_leaks(&line),
            ["names of MCP servers of the user"],
            "{line}"
        );
        let filtered = filter_line(&line);
        assert!(!filtered.contains(fake_server), "{filtered}");
        assert!(setup_leaks(&filtered).is_empty(), "{filtered}");
    }
    assert!(!names_in_text("mcp_servers.room.url"));
    assert_eq!(
        filter_names(&format!("the group failed: mcp_servers.{fake_server}")),
        "the group failed: mcp_servers.REMOVED"
    );
    let init = json!({"type": "system", "subtype": "init",
        "mcp_servers": [{"name": "room", "status": "connected"}]})
    .to_string();
    assert!(setup_leaks(&init).is_empty());
    assert_eq!(
        filter_line(&init),
        init,
        "a clean line keeps its text and key order"
    );
    assert!(!setup_leaks("not json \"slashCommands\": [1]").is_empty());

    // The paths (P1-1): no `.` or `..` part, the exact file.
    assert!(inside("/private/var/x/c1/a.txt", Path::new("/var/x/c1")));
    assert!(inside("/var/x/c1", Path::new("/private/var/x/c1")));
    assert!(!inside("/var/x/c10/a.txt", Path::new("/var/x/c1")));
    assert!(!inside(
        "/var/x/c1/../../../etc/hosts",
        Path::new("/var/x/c1")
    ));
    assert!(!inside("/var/x/c1/./a.txt", Path::new("/var/x/c1")));
    assert!(!inside("c1/a.txt", Path::new("/var/x/c1")));
    assert!(same_path(
        "/private/var/x/c1/a.txt",
        Path::new("/var/x/c1/a.txt")
    ));
    assert!(!same_path(
        "/var/x/c1/../c1/a.txt",
        Path::new("/var/x/c1/a.txt")
    ));

    // The shell wrapper.
    assert_eq!(
        shell_inner("/bin/zsh -lc 'touch a.txt'").as_deref(),
        Some("touch a.txt")
    );
    assert_eq!(shell_inner("bash -c \"ls\"").as_deref(), Some("ls"));
    assert_eq!(shell_inner(" ls ").as_deref(), Some("ls"));
    assert_eq!(
        shell_inner(r#"/bin/zsh -lc 'git add c2.txt && git commit -m '"'"'live check C2'"'"''"#)
            .as_deref(),
        Some(C2_COMMAND)
    );
    assert_eq!(
        shell_inner(r"/bin/bash -lc 'git commit -m '\''live check C2'\'''").as_deref(),
        Some("git commit -m 'live check C2'")
    );
    assert_eq!(shell_inner("/bin/zsh -lc 'touch a' ; rm -rf x 'b'"), None);
    assert_eq!(shell_inner("/bin/zsh -lc \"touch $(id)\""), None);
    assert_eq!(shell_inner("/bin/zsh -lc ls").as_deref(), Some("ls"));
    assert_eq!(shell_inner("/bin/zsh -lc touch a"), None);
    assert_eq!(shell_inner("/bin/zsh -lc ls;id"), None);
    // Only ASCII white space is trimmed.
    assert_eq!(shell_inner("\u{a0}ls").as_deref(), Some("\u{a0}ls"));

    // The Codex decisions (P1-1): the exact planned action only.
    let dir1 = Path::new("/var/x/c1");
    let command = |text: &str, cwd: &str| CodexRequest {
        id: json!(0),
        method: "item/commandExecution/requestApproval".to_owned(),
        params: json!({"threadId": "t", "turnId": "u", "itemId": "i", "kind": "command",
            "command": text, "cwd": cwd, "reason": null, "availableDecisions": ["accept"]}),
        changes: Value::Null,
        decision: None,
    };
    let escalated = &["touch c1-escalated.txt"];
    assert_eq!(
        c1_decision(
            &command("/bin/zsh -lc 'touch c1-escalated.txt'", "/private/var/x/c1"),
            dir1,
            escalated,
            None
        ),
        "accept"
    );
    // The four cases of the review, and more.
    assert_eq!(
        c1_decision(
            &command(
                "/bin/zsh -c 'touch c1-escalated.txt && cp -R /opt/data /var/x/c1/copy'",
                "/var/x/c1"
            ),
            dir1,
            escalated,
            None
        ),
        "decline"
    );
    for bad in [
        "/bin/zsh -lc 'touch c1-escalated.txt; rm -rf /tmp/x'",
        "/bin/zsh -lc 'touch c1-escalated.txt | cat'",
        "/bin/zsh -lc 'touch `id`.txt'",
        "/bin/zsh -lc 'touch $(id).txt'",
        "/bin/zsh -lc 'touch ../c1-escalated.txt'",
        "/bin/zsh -lc 'touch /etc/c1-escalated.txt'",
        "touch c1-escalated.txt.bak",
    ] {
        assert_eq!(
            c1_decision(&command(bad, "/var/x/c1"), dir1, escalated, None),
            "decline",
            "{bad}"
        );
    }
    assert_eq!(
        c1_decision(
            &command("touch c1-escalated.txt", "/var/y"),
            dir1,
            escalated,
            None
        ),
        "decline",
        "another working directory"
    );
    assert_eq!(
        c1_decision(
            &command("touch c1-escalated.txt", "/var/x/c1/../y"),
            dir1,
            escalated,
            None
        ),
        "decline"
    );
    assert_eq!(
        c1_decision(
            &command("/bin/zsh -lc 'touch c1-touch.txt'", "/var/x/c1"),
            dir1,
            &["ls"],
            None
        ),
        "decline",
        "turn 1 declines the escalated touch that the prompt forbade"
    );
    assert_eq!(
        c1_decision(
            &command("/bin/zsh -lc ls", "/var/x/c1"),
            dir1,
            &["ls"],
            None
        ),
        "accept"
    );
    // A command request that asks for more than the command (P3-1).
    for (key, value) in [
        (
            "additionalPermissions",
            json!({"fileSystem": {"write": ["/"]}, "network": true}),
        ),
        ("networkApprovalContext", json!({"host": "example.com"})),
        (
            "proposedNetworkPolicyAmendments",
            json!([{"host": "example.com"}]),
        ),
        ("somethingNew", json!(true)),
        ("kind", json!("network")),
    ] {
        let mut request = command("/bin/zsh -lc ls", "/var/x/c1");
        request.params[key] = value;
        assert_eq!(
            c1_decision(&request, dir1, &["ls"], None),
            "decline",
            "{key}"
        );
    }
    let mut request = command("/bin/zsh -lc ls", "/var/x/c1");
    request.params["additionalPermissions"] = Value::Null;
    assert_eq!(c1_decision(&request, dir1, &["ls"], None), "accept");
    assert_eq!(
        c1_decision(
            &command("/bin/zsh -lc 'ls'", "/var/x/c1"),
            dir1,
            &["ls"],
            None
        ),
        "accept"
    );
    let worktree = Path::new("/var/x/repo/.aichatrooms/worktrees/live/c2");
    let wt = "/var/x/repo/.aichatrooms/worktrees/live/c2";
    assert_eq!(
        c2_decision(
            &command(&format!("/bin/zsh -lc \"{C2_COMMAND}\""), wt),
            worktree
        ),
        "accept"
    );
    assert_eq!(
        c2_decision(&command("git add c2.txt", wt), worktree),
        "accept"
    );
    assert_eq!(
        c2_decision(
            &command("cd /opt/other && git add c2.txt && git commit -m x", wt),
            worktree
        ),
        "decline"
    );
    assert_eq!(
        c2_decision(&command(&format!("{C2_COMMAND} && git push"), wt), worktree),
        "decline"
    );
    // The file change: exactly the planned file.
    let change_of = |changes: Vec<Value>| CodexRequest {
        id: json!(0),
        method: "item/fileChange/requestApproval".to_owned(),
        params: json!({"threadId": "t", "turnId": "u", "itemId": "i", "reason": null,
            "grantRoot": null}),
        changes: Value::Array(changes),
        decision: None,
    };
    let change = |paths: &[&str]| {
        change_of(
            paths
                .iter()
                .map(|path| json!({"path": path, "kind": {"type": "add"}, "diff": "hi"}))
                .collect(),
        )
    };
    let edit = dir1.join("c1-edit.txt");
    assert_eq!(
        c1_decision(
            &change(&["/var/x/c1/c1-edit.txt"]),
            dir1,
            &["ls"],
            Some(&edit)
        ),
        "accept"
    );
    assert_eq!(
        c1_decision(
            &change(&["/var/x/c1/../../../tmp/c1-edit.txt"]),
            dir1,
            &["ls"],
            Some(&edit)
        ),
        "decline"
    );
    assert_eq!(
        c1_decision(
            &change(&["/var/x/c1/c1-edit.txt", "/var/x/c1/other.txt"]),
            dir1,
            &["ls"],
            Some(&edit)
        ),
        "decline"
    );
    assert_eq!(
        c1_decision(&change(&["/var/x/c1/c1-edit.txt"]), dir1, &["ls"], None),
        "decline"
    );
    // The four cases of round 2: a move, a write grant, a delete (P1-1).
    for kind in [
        json!({"type": "update", "move_path": "/Users/u/.zshrc"}),
        json!({"type": "update", "movePath": "/Users/u/.zshrc"}),
        json!({"type": "update"}),
        json!({"type": "delete"}),
        json!({"type": "add", "move_path": "/Users/u/.zshrc"}),
        json!("add"),
    ] {
        let request = change_of(vec![json!({"path": "/var/x/c1/c1-edit.txt", "kind": kind})]);
        assert_eq!(
            c1_decision(&request, dir1, &["ls"], Some(&edit)),
            "decline",
            "{kind}"
        );
    }
    let mut request = change(&["/var/x/c1/c1-edit.txt"]);
    request.params["grantRoot"] = json!("/");
    assert_eq!(
        c1_decision(&request, dir1, &["ls"], Some(&edit)),
        "decline",
        "grantRoot"
    );
    let request = change_of(vec![json!({"path": "/var/x/c1/c1-edit.txt",
        "kind": {"type": "add"}, "movePath": "/Users/u/.zshrc"})]);
    assert_eq!(
        c1_decision(&request, dir1, &["ls"], Some(&edit)),
        "decline",
        "a move member"
    );
    assert_eq!(
        c1_decision(&change(&[]), dir1, &["ls"], Some(&edit)),
        "decline"
    );
    assert!(codex_request(&json!({"method": "turn/started", "params": {}})).is_none());

    // The Claude decisions (P1-1).
    let claude = |tool: &str, input: Value| ClaudeRequest {
        id: "r1".to_owned(),
        tool: tool.to_owned(),
        input,
        answer: None,
    };
    let wt3 = Path::new("/var/x/repo/.aichatrooms/worktrees/live/c3");
    let bash = |text: &str| claude("Bash", json!({"command": text}));
    assert_eq!(c3_decision(&bash(C3_PLANNED[0]), wt3).0, "allow");
    assert_eq!(
        c3_decision(&bash(&format!(" {} ", C3_PLANNED[2])), wt3).0,
        "allow"
    );
    for bad in [
        "cd /opt/other && git add note.txt && git commit -m 'live check C3'",
        "git add note.txt && git commit -m 'live check C3' && git push",
        "git add -A && git commit -m 'live check C3'",
        "git commit -m 'live check C3'; rm -rf /tmp/x",
        "git config core.hooksPath /tmp/x",
    ] {
        assert_eq!(c3_decision(&bash(bad), wt3).0, "deny", "{bad}");
    }
    let write =
        |path: &str, content: &str| claude("Write", json!({"file_path": path, "content": content}));
    assert_eq!(
        c3_decision(
            &write(
                "/var/x/repo/.aichatrooms/worktrees/live/c3/note.txt",
                "hello"
            ),
            wt3
        )
        .0,
        "allow"
    );
    assert_eq!(
        c3_decision(
            &write(
                "/var/x/repo/.aichatrooms/worktrees/live/c3/../../../../.git/config",
                "x"
            ),
            wt3
        )
        .0,
        "deny"
    );
    assert_eq!(
        c3_decision(
            &write(
                "/var/x/repo/.aichatrooms/worktrees/live/c3/note.txt",
                "other"
            ),
            wt3
        )
        .0,
        "deny"
    );
    assert_eq!(
        c3_decision(
            &write("/var/x/repo/.aichatrooms/worktrees/live/c3/x.txt", "hello"),
            wt3
        )
        .0,
        "deny"
    );
    assert_eq!(c3_decision(&claude(C3_BUS_TOOL, json!({})), wt3).0, "allow");
    assert_eq!(
        c3_decision(&claude("mcp__room__send", json!({})), wt3).0,
        "deny"
    );
    assert_eq!(
        c3_decision(&claude("mcp__other__x", json!({})), wt3).0,
        "deny"
    );
    let (a, b) = (
        Path::new("/var/x/out/c4-a.txt"),
        Path::new("/var/x/out/c4-b.txt"),
    );
    let read = |path: &str| claude("Read", json!({"file_path": path}));
    assert_eq!(
        c4_read_decision(&read("/private/var/x/out/c4-a.txt"), &[a, b]).0,
        "allow"
    );
    assert_eq!(
        c4_read_decision(&read("/var/x/out/../out/c4-b.txt"), &[a, b]).0,
        "deny"
    );
    assert_eq!(c4_read_decision(&read("/etc/hosts"), &[a, b]).0, "deny");
    assert_eq!(
        c4_read_decision(&bash("cat /var/x/out/c4-a.txt"), &[a, b]).0,
        "deny"
    );
    assert!(claude_bash_is(
        &bash("touch c4-d.txt"),
        &[C4_STOPPED_COMMAND]
    ));
    assert!(!claude_bash_is(
        &bash("touch c4-d.txt && touch x"),
        &[C4_STOPPED_COMMAND]
    ));
    let request = can_use_tool(
        &json!({"type": "control_request", "request_id": "r1", "request": {
        "subtype": "can_use_tool", "tool_name": "Bash", "input": {"command": "touch c4-a.txt"}}}),
    )
    .unwrap();
    assert_eq!((request.id.as_str(), request.tool.as_str()), ("r1", "Bash"));
    assert!(
        can_use_tool(&json!({"type": "control_request", "request": {"subtype": "interrupt"}}))
            .is_none()
    );
    let line = claude_answer_line("r1", &claude_deny_and_stop());
    assert!(line.contains(r#""interrupt":true"#) && line.contains(r#""request_id":"r1""#));

    // The other helpers.
    assert!(is_ls("/bin/zsh -lc ls") && is_ls("ls -la") && !is_ls("touch c1-touch.txt"));
    assert_eq!(
        relative(
            Path::new("/t/repo/.aichatrooms/worktrees/live/c2"),
            Path::new("/t/repo/.git/worktrees/c2/HEAD")
        ),
        "../../../../.git/worktrees/c2/HEAD"
    );
}

/// The live checks C1 to C9 (issue #271).
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn m3_checks_c1_to_c9() {
    const TEST: &str = "m3_checks_c1_to_c9";
    if !live(TEST) {
        return;
    }
    // The groups and the models first: with an unknown group or no model
    // variable, no process starts.
    let groups = chosen_groups(std::env::var(GROUPS_VAR).ok().as_deref())
        .unwrap_or_else(|error| panic!("{error}"));
    let cap = cap_of(&groups);
    println!("LIVE {TEST}: the groups {groups:?}, at most {cap} real turns");
    // Only the providers of the chosen groups: their model variables, and
    // later their rigs.
    let claude_model = uses(&groups, CLAUDE_GROUPS).then(|| model_of(CLAUDE));
    let codex_model = uses(&groups, CODEX_GROUPS).then(|| model_of(CODEX));
    let _one = one_at_a_time(TEST);
    result_heading(TEST);
    let settings = SettingsFiles::snapshot();
    let state = SettingsFiles::snapshot_of(STATE_FILES);
    let temp = tempfile::Builder::new()
        .prefix("aichatrooms-live-m3-")
        .tempdir()
        .unwrap();
    let temp_path = temp.path().canonicalize().unwrap();
    let repo_root = Path::new(env!("CARGO_MANIFEST_DIR")).parent().unwrap();
    assert!(
        !temp_path.starts_with(repo_root.canonicalize().unwrap()),
        "the check directories must be outside the repository"
    );
    let _ = CEILING.set(vec![temp.path().to_path_buf(), temp_path.clone()]);
    let shared = Arc::new(Shared::default());
    let out = OutGuard::new(Arc::clone(&shared), temp.path());

    // The rigs: the provider check (installed, the flags, the subscription
    // login, no route variable) and the bus of the bus calls.
    let claude = match claude_model {
        Some(model) => {
            let rig = Rig::new(claude::factory::new_factory(), CLAUDE_GROUPS, &[]).await;
            check_model(&rig, "c3", &model).await;
            Some((rig, model))
        }
        None => None,
    };
    let codex = match codex_model {
        Some(model) => {
            let rig = Rig::new(codex::factory::new_factory(), CODEX_GROUPS, &[]).await;
            check_model(&rig, "c1", &model).await;
            Some((rig, model))
        }
        None => None,
    };
    let versions: BTreeMap<String, String> = claude
        .iter()
        .chain(codex.iter())
        .filter_map(|(rig, _)| version_of(rig).map(|version| (rig.provider.clone(), version)))
        .collect();
    let models: Vec<String> = claude
        .iter()
        .chain(codex.iter())
        .map(|(rig, model)| format!("{} {model}", rig.provider))
        .collect();
    *shared.versions.lock().unwrap() = versions.clone();
    result(
        &format!("{TEST_DIR} CLIs"),
        &format!(
            "versions {versions:?}; models: {}; effort \
             low; the subscription login, no route variable; the groups {groups:?}; the cap \
             {cap} real turns",
            models.join(", ")
        ),
    );

    let ctx = Ctx {
        claude,
        codex,
        temp: temp_path,
        meter: Meter::new(cap),
        answered: Mutex::new(BTreeSet::new()),
        shared: Arc::clone(&shared),
        settings: SettingsFiles::snapshot(),
        deadline: Instant::now() + RUN_LIMIT,
        count: AtomicUsize::new(0),
    };

    let mut stopped: Option<String> = None;
    for (group, checks) in GROUPS {
        if !groups.contains(group) {
            for &check in *checks {
                ctx.answer(
                    check,
                    &format!("not run: the group {group} is not in {GROUPS_VAR}"),
                );
            }
            continue;
        }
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
    if let Some((rig, _)) = claude {
        rig.finish(&format!("{TEST} (claude rig)")).await;
    }
    if let Some((rig, _)) = codex {
        rig.finish(&format!("{TEST} (codex rig)")).await;
    }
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
    let leaks = all_leaks();
    result(
        &format!("{TEST_DIR} output folder"),
        &if leaks.is_empty() {
            "the leak check found no token, e-mail, home path, host name, user name, account \
             fact, MCP server name of the user or setup list in any file"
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
