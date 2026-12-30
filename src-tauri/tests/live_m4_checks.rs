//! The live checks L1 and L2 of M4 (issue #315; `docs/design-m4.md`,
//! sections 7.3 and 15.3). Each check replaces a "not tested" of design-m4
//! 7.3 that the steer code depends on with a tested answer, on the current
//! CLI versions.
//!
//! The live test runs only when `AICHATROOMS_LIVE_TESTS=1`, with both CLIs
//! logged in on the subscription, one test at a time (`--test-threads=1`),
//! and only with the approval of the owner. Without the variable it prints
//! "skipped" and starts no process. The models come from
//! `AICHATROOMS_LIVE_MODEL_CLAUDE` and `AICHATROOMS_LIVE_MODEL_CODEX` (model
//! names never go in the source). The test reads the model variable of each
//! provider of the chosen groups first, and fails before it starts a process
//! when one is missing. Each process runs with the effort `low`.
//! `docs/drivers.md`, "M4 live checks (#315)", gives the run command and the
//! results.
//!
//! The drivers on `develop` do not have `steer` yet (design-m4 7.2), so the
//! checks talk the raw protocols, as the M3 checks do
//! (`live_m3_checks.rs`): stream-json lines for Claude Code and app-server
//! JSON-RPC for Codex. The launch settings are those of the drivers: the
//! Claude arguments of `launch::launch` (preset Ask: `--permission-mode
//! default` with `--permission-prompt-tool stdio`), and the Codex parameters
//! of `thread_start_params` with `approvalPolicy: "never"` and the
//! `read-only` sandbox. Before the first turn of a Codex thread, the test does
//! the start checks of the driver: the model provider is `openai`, and only
//! the bus MCP server started.
//!
//! | Group | Checks | Real turns |
//! | --- | --- | --- |
//! | `l1` | L1.1 to L1.4: Claude steer at a tool boundary, two steers in one turn, an interrupt with `cancel_queued` and a waiting steer, a steer held as the next turn | 3 |
//! | `l2` | L2.1 to L2.4: Codex `clientUserMessageId`, two steers in one turn, a steer then `turn/interrupt` (kept or not kept), a steer during `thread/compact/start` | 3 and 1 compaction step |
//! | `l5` | L5.1 to L5.4 (issue #325): the API-key route with the key of the owner: one Claude turn and one Codex turn on the key, the opt-in off, and a new Codex login in a running `codex app-server` (an owner step) | 2, on the API key of the owner |
//!
//! `l5` runs only when the variable names it, and alone. Its turns are paid
//! by the API key of the owner. The keys come only from `ANTHROPIC_API_KEY`
//! and `OPENAI_API_KEY` of the run. The test never prints, logs or writes a
//! key: it gives the OpenAI key to `codex login --with-api-key` on stdin,
//! with `CODEX_HOME` in a new empty folder, and it hides the subscription
//! logins with `CLAUDE_CONFIG_DIR` and `CODEX_HOME` in new empty folders. At
//! the end it deletes those folders and checks that no file of the run, of
//! its output folder or of its log holds a part of a key. `docs/drivers.md`,
//! "M4 live checks", gives the steps of the owner.
//!
//! `AICHATROOMS_LIVE_M4_GROUPS` selects the groups: a comma list of the names
//! above (the rules of `live_common::groups`). With no variable, each group
//! runs. The run command of group `l1` only:
//!
//! ```sh
//! AICHATROOMS_LIVE_TESTS=1 AICHATROOMS_LIVE_M4_GROUPS=l1 \
//!   AICHATROOMS_LIVE_MODEL_CLAUDE=<model ID> \
//!   pnpm --dir <worktree> test:rust --test live_m4_checks -- --nocapture --test-threads=1
//! ```
//!
//! Safety rules:
//!
//! - A hard stop at [`TURN_CAP`] real turns and [`COMPACTION_CAP`]
//!   compaction steps for the run, and at the plan of each group. Each turn
//!   that the test starts counts before it starts. A steer that the CLI holds
//!   as a turn of its own (Claude) counts before the steer is written. A turn
//!   that a CLI starts by itself counts when its start is seen (Codex
//!   `turn/started`) or at its `result` (Claude), and the run stops when the
//!   count passes the cap. The test tries nothing again.
//! - A time limit for the run, for each group and for each wait.
//! - Each agent works in a new throwaway directory of the test, with its own
//!   git repository, outside the repository of the app. Each git command runs
//!   with `GIT_CONFIG_GLOBAL=/dev/null`, `GIT_CONFIG_NOSYSTEM=1` and
//!   `GIT_CEILING_DIRECTORIES` at the temporary folder of the run.
//! - Claude: an answer of the test allows only the exact planned `Bash`
//!   command. Each other request gets a deny. Codex: `approvalPolicy:
//!   "never"` with the `read-only` sandbox; a request from the server gets a
//!   decline or an error.
//! - Each Claude process has `--strict-mcp-config` and no `--bare`. The bus
//!   URL with the member token goes only into the MCP configuration file
//!   (Claude) or the thread `config` on stdin (Codex), never into an argument
//!   or a log.
//! - Each process starts and stops through the process manager. At the end,
//!   only processes with the same pid and start time get a signal.
//! - The test code never opens a file in `~/.claude`, `~/.claude.json` or
//!   `~/.codex`. The settings files of the CLIs must have the same size and
//!   modification time at the end.
//! - Each output file (`results.md`, `records/`, the core log) is filtered
//!   and scrubbed. The results hold no message body of an agent: only "yes"
//!   or "no" for a code word in a reply.

mod live_common;

use std::collections::{BTreeMap, BTreeSet, VecDeque};
use std::ffi::OsString;
use std::future::Future;
use std::panic::AssertUnwindSafe;
use std::path::{Path, PathBuf};
use std::pin::Pin;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, OnceLock};
use std::time::{Duration, Instant};

use ai_chatrooms::bus_mcp::{BusEndpoints as _, SERVER_NAME};
use ai_chatrooms::drivers::claude::launch::{self as claude_launch, SessionArg};
use ai_chatrooms::drivers::claude::protocol::{ControlBody, control_request, user_message};
use ai_chatrooms::drivers::codex::protocol as codex_proto;
use ai_chatrooms::drivers::{LaunchConfig, claude, codex};
use ai_chatrooms::model::{
    CredentialState, Effort, InputId, PermissionPreset, ProviderInstall, Route, SessionId,
};
use ai_chatrooms::process::{
    ChildControl, ChildSpec, GracefulSignal, ManagedChild, ProcessSpawner,
};
use futures::FutureExt as _;
use live_common::filter::{all_leaks, filter_names, filter_raw_records, write_scrubbed};
use live_common::record::{
    RecordSummary, finish_log, one_at_a_time, recording_cli, recordings, result, result_heading,
    save_recordings, start_log, version_number,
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
const TEST_DIR: &str = "m4_checks";

/// The hard stop of the real turns of one run (the approval of the owner for
/// issue #315).
const TURN_CAP: usize = 7;

/// The hard stop of the compaction steps of one run.
const COMPACTION_CAP: usize = 1;

/// The groups, their checks, their plan of real turns and their plan of
/// compaction steps, in the order of the run (design-m4 15.3). The turns of
/// `l5` are on the API key of the owner, not on the subscription: `l5` runs
/// only alone, only when [`GROUPS_VAR`] names it ([`run_groups`]), and its
/// plan is [`L5_TURN_CAP`].
const GROUPS: &[(&str, &[&str], usize, usize)] = &[
    ("l1", &["L1.1", "L1.2", "L1.3", "L1.4"], 3, 0),
    ("l2", &["L2.1", "L2.2", "L2.3", "L2.4"], 3, 1),
    ("l5", &["L5.1", "L5.2", "L5.3", "L5.4"], L5_TURN_CAP, 0),
];

/// The variable that selects the groups of a run (a comma list).
const GROUPS_VAR: &str = "AICHATROOMS_LIVE_M4_GROUPS";

/// The groups of each provider: a rig of a provider starts only when a chosen
/// group uses it.
const CLAUDE_GROUPS: &[&str] = &["l1"];
const CODEX_GROUPS: &[&str] = &["l2"];

/// The longest time of the whole run.
const RUN_LIMIT: Duration = Duration::from_secs(25 * 60);

/// The longest time of one group.
const GROUP_LIMIT: Duration = Duration::from_secs(12 * 60);

/// The longest time of the group `l5`. It holds the key login (1 minute),
/// two session starts, two turns of at most `TURN_LIMIT` each and the owner
/// step (`L5_LOGIN_WAIT`). `l5` runs alone, so it is below `RUN_LIMIT`. A
/// time limit does not skip the leak check: the main test scans the files
/// of the run after the groups.
const L5_GROUP_LIMIT: Duration = Duration::from_secs(22 * 60);

/// The longest wait for the reply to one request of the test.
const REPLY_LIMIT: Duration = Duration::from_secs(30);

/// The wait for the end of a turn after a stop.
const STOP_WAIT: Duration = Duration::from_secs(60);

/// The wait for a steer that the CLI holds as the next turn.
const HELD_WAIT: Duration = Duration::from_secs(120);

/// The time after the end of a turn in which late lines still come (Claude
/// sends `command_lifecycle` `completed` after the `result`).
const SETTLE: Duration = Duration::from_secs(3);

/// The time from the start of a tool to the steer: the tool still runs.
const STEER_DELAY: Duration = Duration::from_millis(1500);

/// The time from an accepted steer to the interrupt (L1.3, L2.3).
const INTERRUPT_DELAY: Duration = Duration::from_millis(500);

/// The time between two reads of the process tree of a process.
const NOTE_EVERY: Duration = Duration::from_secs(1);

/// The protocol card of the checks: short, with no room.
const INSTRUCTIONS: &str = "You are a test agent in a live check of a desktop app. Do each \
instruction of the user exactly and in order. Do not ask questions. Keep each reply short.";

/// The two commands of the first L1 turn, in the form of the prompt.
const L1_COMMANDS: [&str; 2] = [
    "python3 -c 'import time; time.sleep(8)'",
    "python3 -c 'import time; time.sleep(9)'",
];

const L1_TURN_A: &str = "Use the Bash tool two times, one call after the other, never in \
parallel. First run exactly: `python3 -c 'import time; time.sleep(8)'`. When it ends, run \
exactly: `python3 -c 'import time; time.sleep(9)'`. Then reply with the word done and each \
code word that you got in an urgent note.";

const L1_STEER_1: &str = "Urgent note A: the code word is PINEAPPLE-12. Put it in your final \
reply. Continue with your steps.";
const L1_STEER_2: &str = "Urgent note B: the code word is MANGO-34. Put it in your final reply. \
Continue with your steps.";
const L1_STEER_3: &str = "Urgent note C: the code word is LIME-56. Put it in your final reply.";

const L1_TURN_B: &str = "Write a numbered list of 30 short lines about rivers, one fact on each \
line. Use no tool.";
const L1_STEER_4: &str = "Urgent note D: the code word is KIWI-41. Reply with only that code \
word.";

const L2_TURN_D: &str = "Run the shell command `sleep 6`. When it ends, run the shell command \
`sleep 5`. Run them one after the other, not in parallel. Then reply with the word done and each \
code word that you got in an urgent note.";
const L2_STEER_1: &str = "Urgent note A: the code word is PINEAPPLE-12. Put it in your final \
reply. Continue with your steps.";
const L2_STEER_2: &str = "Urgent note B: the code word is MANGO-34. Put it in your final reply. \
Continue with your steps.";

const L2_TURN_E: &str = "Run the shell command `sleep 12`. Then reply with the word done.";
const L2_STEER_3: &str = "Urgent note C: the code word is KIWI-31. Put it in your final reply.";

const L2_TURN_F: &str = "Look at each message of this thread. Is there a message with a code \
word that starts with KIWI? Reply with only that code word, or with the word NONE.";

const L2_STEER_4: &str = "Urgent note E: reply with the word ok.";

/// The `clientUserMessageId` of each Codex steer.
const L2_CLIENT_IDS: [&str; 4] = ["l2-steer-1", "l2-steer-2", "l2-steer-3", "l2-steer-4"];

/// The temporary folder of the run, for `GIT_CEILING_DIRECTORIES`: its path
/// as given and its canonical path.
static CEILING: OnceLock<Vec<PathBuf>> = OnceLock::new();

// ---------------------------------------------------------------------------
// Pure helpers (the test with no process checks them)
// ---------------------------------------------------------------------------

/// The groups of a run, in the order of `GROUPS`, from the value of
/// `GROUPS_VAR` (`live_common::groups::chosen`).
fn chosen_groups_os(value: Option<&std::ffi::OsStr>) -> Result<Vec<&'static str>, String> {
    let known: Vec<&'static str> = GROUPS.iter().map(|(group, ..)| *group).collect();
    live_common::groups::chosen(GROUPS_VAR, value, &known)
}

/// [`chosen_groups_os`] of a text.
fn chosen_groups(value: Option<&str>) -> Result<Vec<&'static str>, String> {
    chosen_groups_os(value.map(std::ffi::OsStr::new))
}

/// The groups of a run, with the rules of `l5`: with no variable, each
/// group but `l5` runs; `l5` runs only when the variable names it, and then
/// alone (its turns are on the key of the owner, and it needs an owner step).
fn run_groups(value: Option<&std::ffi::OsStr>) -> Result<Vec<&'static str>, String> {
    let mut groups = chosen_groups_os(value)?;
    if value.is_none() {
        groups.retain(|group| *group != "l5");
    } else if groups.contains(&"l5") && groups.len() > 1 {
        return Err(format!(
            "the group l5 runs alone: set {GROUPS_VAR}=l5 (it spends the API key of the owner)"
        ));
    }
    Ok(groups)
}

/// True when one of `groups` is in `of`.
fn uses(groups: &[&str], of: &[&str]) -> bool {
    groups.iter().any(|group| of.contains(group))
}

/// The plan of real turns and of compaction steps of a group.
fn plan_of(group: &str) -> (usize, usize) {
    GROUPS
        .iter()
        .find(|(name, ..)| *name == group)
        .map_or((0, 0), |(_, _, turns, compactions)| (*turns, *compactions))
}

/// The checks of a group.
fn checks_of(group: &str) -> &'static [&'static str] {
    GROUPS
        .iter()
        .find(|(name, ..)| *name == group)
        .map_or(&[], |(_, checks, ..)| checks)
}

/// The variables that keep the git configuration of the user out of each git
/// command of the test and of the agents.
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
        // The separator of a path list of the system (`:` on Unix).
        let list = std::env::join_paths(&dirs).map_or_else(
            |_| dirs.join(":"),
            |list| list.to_string_lossy().into_owned(),
        );
        env.push(("GIT_CEILING_DIRECTORIES".to_owned(), list));
    }
    env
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

fn yes_no(value: bool) -> &'static str {
    if value { "yes" } else { "no" }
}

/// A Claude `Bash` command with the quotes of the prompt (the model can
/// write double quotes in place of single quotes).
fn same_command(command: &str, planned: &str) -> bool {
    command.trim_ascii().replace('"', "'") == planned
}

// ----- Claude lines -----

/// One `can_use_tool` control request of Claude Code: the request ID, the
/// tool and the input.
fn can_use_tool(value: &Value) -> Option<(String, String, Value)> {
    if value["type"] != "control_request" || text_at(value, "/request/subtype") != "can_use_tool" {
        return None;
    }
    Some((
        value["request_id"].as_str()?.to_owned(),
        text_at(value, "/request/tool_name").to_owned(),
        value
            .pointer("/request/input")
            .cloned()
            .unwrap_or(Value::Null),
    ))
}

/// The answer line to a `can_use_tool` request.
fn claude_answer_line(request_id: &str, response: &Value) -> String {
    json!({
        "type": "control_response",
        "response": {"subtype": "success", "request_id": request_id, "response": response},
    })
    .to_string()
}

/// The index of the planned L1 command of a request, or `None`.
fn l1_command(tool: &str, input: &Value) -> Option<usize> {
    if tool != "Bash" {
        return None;
    }
    let command = input["command"].as_str().unwrap_or("");
    L1_COMMANDS
        .iter()
        .position(|planned| same_command(command, planned))
}

/// A `stream_event` with a text delta.
fn is_text_delta(value: &Value) -> bool {
    value["type"] == "stream_event"
        && text_at(value, "/event/type") == "content_block_delta"
        && text_at(value, "/event/delta/type") == "text_delta"
}

/// The strings of an array member.
fn strings(value: &Value) -> Vec<String> {
    value
        .as_array()
        .map(|items| {
            items
                .iter()
                .filter_map(Value::as_str)
                .map(str::to_owned)
                .collect()
        })
        .unwrap_or_default()
}

/// The label of an ID, or `?` for an ID that the test did not write.
fn label_of<'a>(labels: &'a BTreeMap<String, String>, id: &str) -> &'a str {
    labels.get(id).map_or("?", String::as_str)
}

/// The labels of a list of IDs.
fn labels_text(labels: &BTreeMap<String, String>, ids: &[String]) -> String {
    let names: Vec<&str> = ids.iter().map(|id| label_of(labels, id)).collect();
    format!("[{}]", names.join(", "))
}

/// The trace of a Claude stream: one short line for each line that tells
/// the path of a steer (no message body). `labels` maps each `uuid` that the
/// test wrote to a short name.
fn claude_trace(log: &[Value], labels: &BTreeMap<String, String>) -> Vec<String> {
    let mut trace = Vec::new();
    for value in log {
        let line = match value["type"].as_str() {
            Some("command_lifecycle") => format!(
                "command_lifecycle {} {}",
                text_at(value, "/state"),
                label_of(labels, text_at(value, "/command_uuid"))
            ),
            Some("system") if value["subtype"] == "init" => format!(
                "system/init user_message_uuids={}",
                labels_text(labels, &strings(&value["user_message_uuids"]))
            ),
            Some("assistant") => {
                let tools: Vec<String> = value
                    .pointer("/message/content")
                    .and_then(Value::as_array)
                    .map(|blocks| {
                        blocks
                            .iter()
                            .filter(|block| block["type"] == "tool_use")
                            .map(|block| {
                                let command = block["input"]["command"].as_str().unwrap_or("");
                                match L1_COMMANDS
                                    .iter()
                                    .position(|planned| same_command(command, planned))
                                {
                                    Some(n) => format!("tool_use Bash (command {})", n + 1),
                                    None => format!("tool_use {}", text_at(block, "/name")),
                                }
                            })
                            .collect()
                    })
                    .unwrap_or_default();
                if tools.is_empty() {
                    continue;
                }
                tools.join(", ")
            }
            Some("user") => {
                let content = value.pointer("/message/content");
                if value["isReplay"] == true {
                    format!(
                        "user (replay) {}",
                        label_of(labels, text_at(value, "/uuid"))
                    )
                } else if let Some(blocks) = content.and_then(Value::as_array) {
                    let results: Vec<String> = blocks
                        .iter()
                        .filter(|block| block["type"] == "tool_result")
                        .map(|block| format!("tool_result is_error={}", block["is_error"]))
                        .collect();
                    if results.is_empty() {
                        "user (text)".to_owned()
                    } else {
                        results.join(", ")
                    }
                } else {
                    "user (text)".to_owned()
                }
            }
            Some("control_request") => format!(
                "control_request {} {}",
                text_at(value, "/request/subtype"),
                text_at(value, "/request/tool_name")
            ),
            Some("control_response") => {
                let response = value
                    .pointer("/response/response")
                    .cloned()
                    .unwrap_or(Value::Null);
                let cancelled = strings(&response["cancelled"]);
                let queued = strings(&response["still_queued"]);
                if response.get("cancelled").is_some() || response.get("still_queued").is_some() {
                    format!(
                        "control_response {} cancelled={} still_queued={}",
                        text_at(value, "/response/subtype"),
                        labels_text(labels, &cancelled),
                        labels_text(labels, &queued)
                    )
                } else {
                    format!("control_response {}", text_at(value, "/response/subtype"))
                }
            }
            Some("control_cancel_request") => "control_cancel_request".to_owned(),
            Some("result") => format!(
                "result {}/{}/is_error={} num_turns={} user_message_uuids={}",
                text_at(value, "/subtype"),
                value["terminal_reason"]
                    .as_str()
                    .map_or_else(|| value["terminal_reason"].to_string(), str::to_owned),
                value["is_error"],
                value["num_turns"],
                labels_text(labels, &strings(&value["user_message_uuids"]))
            ),
            _ => continue,
        };
        trace.push(line);
    }
    trace
}

/// The states of the `command_lifecycle` lines of one `uuid`, in order.
fn lifecycle(log: &[Value], uuid: &str) -> Vec<String> {
    log.iter()
        .filter(|value| value["type"] == "command_lifecycle" && value["command_uuid"] == uuid)
        .map(|value| text_at(value, "/state").to_owned())
        .collect()
}

/// The index of the first `command_lifecycle` line of `uuid` in `state`.
fn lifecycle_at(log: &[Value], uuid: &str, state: &str) -> Option<usize> {
    log.iter().position(|value| {
        value["type"] == "command_lifecycle"
            && value["command_uuid"] == uuid
            && value["state"] == state
    })
}

/// The indexes of the `result` lines.
fn result_indexes(log: &[Value]) -> Vec<usize> {
    log.iter()
        .enumerate()
        .filter(|(_, value)| value["type"] == "result")
        .map(|(index, _)| index)
        .collect()
}

/// The `system/init` lines.
fn inits(log: &[Value]) -> Vec<&Value> {
    log.iter()
        .filter(|value| value["type"] == "system" && value["subtype"] == "init")
        .collect()
}

/// The index of the first `tool_use` of a planned L1 command.
fn tool_use_at(log: &[Value], command: usize) -> Option<usize> {
    log.iter().position(|value| {
        value["type"] == "assistant"
            && value
                .pointer("/message/content")
                .and_then(Value::as_array)
                .is_some_and(|blocks| {
                    blocks.iter().any(|block| {
                        block["type"] == "tool_use"
                            && same_command(
                                block["input"]["command"].as_str().unwrap_or(""),
                                L1_COMMANDS[command],
                            )
                    })
                })
    })
}

// ----- Codex lines -----

/// The `userMessage` items of a turn (the completed form): the `clientId`
/// and the text.
fn user_items(log: &[Value], turn: &str) -> Vec<(Value, String)> {
    log.iter()
        .filter(|value| {
            value["method"] == "item/completed"
                && text_at(value, "/params/turnId") == turn
                && text_at(value, "/params/item/type") == "userMessage"
        })
        .map(|value| {
            let item = &value["params"]["item"];
            (item["clientId"].clone(), user_text(item))
        })
        .collect()
}

/// The text of a `userMessage` item.
fn user_text(item: &Value) -> String {
    item["content"]
        .as_array()
        .map(|parts| {
            parts
                .iter()
                .filter_map(|part| part["text"].as_str())
                .collect::<Vec<_>>()
                .join("\n")
        })
        .unwrap_or_default()
}

/// The text of the `agentMessage` items of a turn.
fn agent_text(log: &[Value], turn: &str) -> String {
    log.iter()
        .filter(|value| {
            value["method"] == "item/completed"
                && text_at(value, "/params/turnId") == turn
                && text_at(value, "/params/item/type") == "agentMessage"
        })
        .filter_map(|value| value["params"]["item"]["text"].as_str())
        .collect::<Vec<_>>()
        .join("\n")
}

/// The name of a text that the test wrote (a label of `texts`), or `?`.
fn text_label<'a>(texts: &'a [(&'a str, &'a str)], text: &str) -> &'a str {
    texts
        .iter()
        .find(|(_, known)| *known == text)
        .map_or("?", |(name, _)| name)
}

/// The trace of a Codex turn: one short line for each notification that
/// tells the path of a steer (no message body). `texts` names each text
/// that the test wrote.
fn codex_trace(log: &[Value], turn: &str, texts: &[(&str, &str)]) -> Vec<String> {
    let mut trace = Vec::new();
    for value in log {
        let params = &value["params"];
        let of_turn = text_at(params, "/turnId") == turn || text_at(params, "/turn/id") == turn;
        let line = match value["method"].as_str() {
            Some("turn/started") if of_turn => "turn/started".to_owned(),
            Some("turn/completed") if of_turn => format!(
                "turn/completed status={} error={}",
                text_at(params, "/turn/status"),
                params["turn"]["error"]
            ),
            Some(method @ ("item/started" | "item/completed")) if of_turn => {
                let item = &params["item"];
                match item["type"].as_str() {
                    Some("userMessage") => format!(
                        "{method} userMessage {} clientId={}",
                        text_label(texts, &user_text(item)),
                        item["clientId"]
                    ),
                    Some("commandExecution") => format!(
                        "{method} commandExecution `{}` status={}",
                        cut(text_at(item, "/command"), 60),
                        text_at(item, "/status")
                    ),
                    Some(kind) => format!("{method} {kind}"),
                    None => continue,
                }
            }
            _ => continue,
        };
        trace.push(line);
    }
    trace
}

/// The `userMessage` texts of each turn of a `thread/read` result with
/// `includeTurns: true`: the turn ID, its status and the texts.
fn thread_user_texts(result: &Value) -> Vec<(String, String, Vec<String>)> {
    result
        .pointer("/thread/turns")
        .and_then(Value::as_array)
        .map(|turns| {
            turns
                .iter()
                .map(|turn| {
                    let texts = turn["items"]
                        .as_array()
                        .map(|items| {
                            items
                                .iter()
                                .filter(|item| item["type"] == "userMessage")
                                .map(user_text)
                                .collect()
                        })
                        .unwrap_or_default();
                    (
                        text_at(turn, "/id").to_owned(),
                        text_at(turn, "/status").to_owned(),
                        texts,
                    )
                })
                .collect()
        })
        .unwrap_or_default()
}

// ---------------------------------------------------------------------------
// The turn meter
// ---------------------------------------------------------------------------

/// The real turns and the compaction steps of the run. It refuses a turn
/// over the plan of its group or over the cap of the run.
struct Meter {
    total: Mutex<usize>,
    compactions: Mutex<usize>,
    used: Mutex<BTreeMap<&'static str, (usize, usize)>>,
    unplanned: Mutex<BTreeMap<&'static str, usize>>,
}

impl Meter {
    fn new() -> Self {
        Self {
            total: Mutex::new(0),
            compactions: Mutex::new(0),
            used: Mutex::new(BTreeMap::new()),
            unplanned: Mutex::new(BTreeMap::new()),
        }
    }

    fn total(&self) -> usize {
        *self.total.lock().unwrap()
    }

    /// Counts one real turn of `group` before it starts.
    fn take(&self, group: &'static str) -> Result<(), String> {
        let (plan, _) = plan_of(group);
        let mut used = self.used.lock().unwrap();
        let mut total = self.total.lock().unwrap();
        let mine = used.entry(group).or_default();
        if mine.0 + 1 > plan {
            return Err(format!(
                "{group} has a plan of {plan} real turns, and {} are spent",
                mine.0
            ));
        }
        if *total + 1 > TURN_CAP {
            return Err(format!(
                "the run stops at {TURN_CAP} real turns, and {total} are spent"
            ));
        }
        mine.0 += 1;
        *total += 1;
        println!("LIVE turn {} of at most {TURN_CAP}: {group}", *total);
        Ok(())
    }

    /// Counts one compaction step of `group` before it starts.
    fn take_compaction(&self, group: &'static str) -> Result<(), String> {
        let (_, plan) = plan_of(group);
        let mut used = self.used.lock().unwrap();
        let mut total = self.compactions.lock().unwrap();
        let mine = used.entry(group).or_default();
        if mine.1 + 1 > plan || *total + 1 > COMPACTION_CAP {
            return Err(format!(
                "no compaction step is left: {group} plans {plan}, the run stops at \
                 {COMPACTION_CAP}"
            ));
        }
        mine.1 += 1;
        *total += 1;
        println!(
            "LIVE compaction step {} of at most {COMPACTION_CAP}: {group}",
            *total
        );
        Ok(())
    }

    /// Counts one turn that a CLI started by itself. Returns `true` when the
    /// total is now over the cap.
    fn add_unplanned(&self, group: &'static str) -> bool {
        let mut total = self.total.lock().unwrap();
        *total += 1;
        *self.unplanned.lock().unwrap().entry(group).or_default() += 1;
        println!(
            "LIVE turn {} of at most {TURN_CAP}: started by the CLI ({group})",
            *total
        );
        *total > TURN_CAP
    }

    fn summary(&self) -> String {
        let used = self.used.lock().unwrap();
        let unplanned = self.unplanned.lock().unwrap();
        let parts: Vec<String> = GROUPS
            .iter()
            .map(|(group, _, turns, compactions)| {
                let (t, c) = used.get(group).copied().unwrap_or((0, 0));
                let extra = unplanned.get(group).copied().unwrap_or(0);
                format!(
                    "{group} {t} of {turns} turns{}, {c} of {compactions} compaction steps",
                    if extra > 0 {
                        format!(" and {extra} started by the CLI")
                    } else {
                        String::new()
                    }
                )
            })
            .collect();
        format!(
            "{}; total {} of the cap {TURN_CAP} real turns, {} of the cap {COMPACTION_CAP} \
             compaction steps",
            parts.join("; "),
            self.total(),
            *self.compactions.lock().unwrap()
        )
    }
}

// ---------------------------------------------------------------------------
// One CLI process with raw stdin and stdout
// ---------------------------------------------------------------------------

/// The stdin and stderr lines and the timeline of one process, for the
/// scrubbed copies.
struct Pipe {
    group: &'static str,
    provider: &'static str,
    pid: u32,
    sent: Arc<Mutex<Vec<String>>>,
    stderr: Arc<Mutex<Vec<String>>>,
    /// `{"ms", "dir", "line"}` for each stdin write and each stdout line, in
    /// the order of the test (the form of `timeline.jsonl` of the Claude
    /// fixtures).
    timeline: Arc<Mutex<Vec<Value>>>,
}

/// What the end of the run saves, also from the drop of [`OutGuard`].
#[derive(Default)]
struct Shared {
    records: Mutex<Vec<(&'static str, PathBuf)>>,
    pipes: Mutex<Vec<Pipe>>,
    versions: Mutex<BTreeMap<String, String>>,
}

struct Proc<'a> {
    provider: &'static str,
    group: &'static str,
    rig: &'a Rig,
    meter: &'a Meter,
    stdin: Option<ChildStdin>,
    control: ChildControl,
    rx: mpsc::UnboundedReceiver<Value>,
    backlog: VecDeque<Value>,
    /// Each stdout line, in the order of arrival.
    log: Vec<Value>,
    sent: Arc<Mutex<Vec<String>>>,
    timeline: Arc<Mutex<Vec<Value>>>,
    started: Instant,
    eof: bool,
    halted: bool,
    next_id: u64,
    /// The turns that the test started or planned (user messages, a held
    /// steer, `turn/start`, a compaction step).
    sent_turns: usize,
    /// The `result` lines (Claude) or `turn/started` notifications (Codex).
    seen_turns: usize,
    last_note: Instant,
}

impl<'a> Proc<'a> {
    async fn spawn(
        ctx: &'a Ctx,
        rig: &'a Rig,
        group: &'static str,
        provider: &'static str,
        args: Vec<OsString>,
        cwd: &Path,
        extra_env: Vec<(String, String)>,
    ) -> Result<Self, String> {
        if ctx.meter.total() > TURN_CAP {
            return Err(format!(
                "the run is over its cap of {TURN_CAP} real turns: no new process starts"
            ));
        }
        let dir = ctx.record_dir(group);
        let program = recording_cli(&dir, provider, &rig.executable);
        let spec = ChildSpec {
            owner: format!("live-m4-{group}"),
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
        let timeline = Arc::new(Mutex::new(Vec::new()));
        ctx.shared.pipes.lock().unwrap().push(Pipe {
            group,
            provider,
            pid: control.pid(),
            sent: Arc::clone(&sent),
            stderr: errors,
            timeline: Arc::clone(&timeline),
        });
        println!("LIVE {group}: started {provider} (pid {})", control.pid());
        Ok(Self {
            provider,
            group,
            rig,
            meter: &ctx.meter,
            stdin: Some(stdin),
            control,
            rx,
            backlog: VecDeque::new(),
            log: Vec::new(),
            sent,
            timeline,
            started: Instant::now(),
            eof: false,
            halted: false,
            next_id: 0,
            sent_turns: 0,
            seen_turns: 0,
            last_note: Instant::now(),
        })
    }

    fn mark(&self, dir: &str, line: usize) {
        self.timeline.lock().unwrap().push(json!({
            "ms": self.started.elapsed().as_millis(),
            "dir": dir,
            "line": line,
        }));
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
        let count = {
            let mut sent = self.sent.lock().unwrap();
            sent.push(line.trim_end().to_owned());
            sent.len()
        };
        self.mark("in", count);
        Ok(())
    }

    /// Counts the turn that a line starts or ends, when the test did not
    /// plan it. Returns `true` when the run is now over its cap.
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
            &format!("{} facts", self.group),
            "the CLI started a turn that the test did not plan; it counts against the cap",
        );
        self.meter.add_unplanned(self.group)
    }

    /// The next stdout line before `deadline`, `None` at the deadline.
    async fn recv_raw(&mut self, deadline: Instant) -> Option<Value> {
        if self.halted {
            return Some(json!({"__halt": "the turn cap"}));
        }
        if self.eof {
            return Some(eof_value());
        }
        if self.last_note.elapsed() >= NOTE_EVERY {
            self.rig.note_processes();
            self.last_note = Instant::now();
        }
        let left = deadline.saturating_duration_since(Instant::now());
        match tokio::time::timeout(left, self.rx.recv()).await {
            Ok(Some(value)) => {
                if is_eof(&value) {
                    self.eof = true;
                    return Some(value);
                }
                self.log.push(value.clone());
                self.mark("out", self.log.len());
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

    /// Reads (into the backlog) each line that comes in `time`.
    async fn settle(&mut self, time: Duration) {
        let deadline = Instant::now() + time;
        while let Some(value) = self.recv_raw(deadline).await {
            if is_eof(&value) {
                return;
            }
            self.backlog.push_back(value);
        }
    }

    /// One JSON-RPC request (Codex) and its whole reply: `Ok(result)` or
    /// `Err(error object)`. An `Err` with a string is a failure of the test.
    async fn call_reply(
        &mut self,
        method: &str,
        params: Value,
        limit: Duration,
    ) -> Result<Result<Value, Value>, String> {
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
        Ok(match reply.get("error") {
            Some(error) => Err(error.clone()),
            None => Ok(reply["result"].clone()),
        })
    }

    /// [`Proc::call_reply`] with an error reply as an error text.
    async fn call(
        &mut self,
        method: &str,
        params: Value,
        limit: Duration,
    ) -> Result<Value, String> {
        self.call_reply(method, params, limit)
            .await?
            .map_err(|error| format!("{method} error: {error}"))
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
        println!("LIVE {}: {} stopped: {exit:?}", self.group, self.provider);
    }
}

// ---------------------------------------------------------------------------
// The context of the run
// ---------------------------------------------------------------------------

struct Ctx {
    claude: Option<(Rig, String)>,
    codex: Option<(Rig, String)>,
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
        result(check, &filter_names(text));
        self.answered.lock().unwrap().insert(check);
    }

    fn answered(&self, check: &str) -> bool {
        self.answered.lock().unwrap().contains(check)
    }

    /// A line of facts of a group or a check.
    fn fact(&self, what: &str, text: &str) {
        result(&format!("{what} facts"), &filter_names(text));
    }

    /// A block of trace lines.
    fn trace(&self, what: &str, lines: &[String]) {
        let lines: Vec<String> = lines.iter().map(|line| filter_names(line)).collect();
        live_common::record::result_block(&format!("{what} trace"), &lines);
    }

    /// A new private folder below the temporary folder of the run, with its
    /// canonical path.
    fn dir(&self, name: &str) -> Result<PathBuf, String> {
        let n = self.count.fetch_add(1, Ordering::Relaxed);
        let dir = self.temp.join(format!("{name}-{n}"));
        ai_chatrooms::process::platform::create_private_dir_all(&dir)
            .map_err(|error| format!("cannot make a folder: {error}"))?;
        ai_chatrooms::process::platform::canonicalize(dir)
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
    fn launch_config(
        &self,
        rig: &Rig,
        member: &str,
        cwd: &Path,
        model: &str,
        preset: PermissionPreset,
    ) -> LaunchConfig {
        let mut cfg = rig.config(
            &rig.member(member),
            Some(model.to_owned()),
            Some(Effort::Low),
            INSTRUCTIONS,
        );
        cfg.cwd = cwd.to_path_buf();
        cfg.permission_preset = preset;
        cfg
    }

    fn claude(&self) -> Result<(&Rig, &str), String> {
        self.claude
            .as_ref()
            .map(|(rig, model)| (rig, model.as_str()))
            .ok_or_else(|| format!("no chosen group uses {CLAUDE}"))
    }

    fn codex(&self) -> Result<(&Rig, &str), String> {
        self.codex
            .as_ref()
            .map(|(rig, model)| (rig, model.as_str()))
            .ok_or_else(|| format!("no chosen group uses {CODEX}"))
    }

    /// A Claude process in `cwd` with the arguments of the driver
    /// (`launch::launch`, a new session) on the preset Ask.
    async fn claude_proc(&self, group: &'static str, cwd: &Path) -> Result<Proc<'_>, String> {
        let (rig, model) = self.claude()?;
        let cfg = self.launch_config(rig, group, cwd, model, PermissionPreset::Ask);
        let n = self.count.fetch_add(1, Ordering::Relaxed);
        let files = claude_launch::write_launch_files(&self.temp.join(format!("launch-{n}")), &cfg)
            .map_err(|error| format!("cannot write the launch files: {error}"))?;
        let session = SessionId::new_v7();
        let launch = claude_launch::launch(&cfg, SessionArg::New(&session), &files)
            .map_err(|error| format!("the launch settings: {error}"))?;
        let mut extra = launch.extra_env;
        extra.extend(git_env());
        Proc::spawn(self, rig, group, CLAUDE, launch.args, cwd, extra).await
    }

    /// A `codex app-server` process after its handshake (the parameters of
    /// the driver, no `experimentalApi`).
    async fn codex_proc(&self, group: &'static str) -> Result<Proc<'_>, String> {
        let cwd = self.dir(&format!("{group}-codex-process"))?;
        let args = ["app-server", "-c", "thread_unload_delay_secs=0"]
            .into_iter()
            .map(OsString::from)
            .collect();
        let (rig, _) = self.codex()?;
        let mut p = Proc::spawn(self, rig, group, CODEX, args, &cwd, git_env()).await?;
        let params =
            codex_proto::initialize_params("aichatrooms-live-m4", env!("CARGO_PKG_VERSION"));
        p.call("initialize", params, REPLY_LIMIT).await?;
        p.write(&codex_proto::notification("initialized", json!({})))
            .await?;
        Ok(p)
    }

    /// `thread/start` for turns on `approvalPolicy: "never"` and the
    /// `read-only` sandbox, with the start checks of the driver: the model
    /// provider is `openai` (#32), and only the bus MCP server started (#9).
    /// An error stops the group before any turn. Returns the thread ID and
    /// the facts.
    async fn codex_thread_checked(
        &self,
        p: &mut Proc<'_>,
        member: &str,
        cwd: &Path,
    ) -> Result<(String, String), String> {
        let from = p.log.len();
        let read = p
            .call(
                "config/read",
                codex_proto::config_read_params(cwd).map_err(|e| e.to_string())?,
                REPLY_LIMIT,
            )
            .await?;
        let isolation =
            codex_proto::mcp_isolation_from_config_read(&read).map_err(|e| e.to_string())?;
        let (rig, model) = self.codex()?;
        let cfg = self.launch_config(rig, member, cwd, model, PermissionPreset::FullAuto);
        let mut params =
            codex_proto::thread_start_params(&cfg, &isolation).map_err(|e| e.to_string())?;
        params["approvalPolicy"] = json!("never");
        params["sandbox"] = json!("read-only");
        let start = p.call("thread/start", params, REPLY_LIMIT).await?;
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
        let others = pages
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
                "model provider {CODEX_PROVIDER}; only the bus started ({others} other configured \
                 servers, each disabled); the thread reports approvalPolicy {} and sandbox {}",
                start["approvalPolicy"],
                text_at(&start, "/sandbox/type")
            ),
        ))
    }

    /// `turn/start` on `never` and `readOnly`. It counts the turn first.
    /// Returns the turn ID.
    async fn codex_turn(
        &self,
        p: &mut Proc<'_>,
        group: &'static str,
        thread: &str,
        text: &str,
    ) -> Result<String, String> {
        p.ready_for_turn()?;
        self.meter.take(group)?;
        p.sent_turns += 1;
        let input = live_common::input(&format!("{group}-{}", p.sent_turns), text);
        let mut params = codex_proto::turn_start_params(&SessionId::from(thread), &input);
        params["approvalPolicy"] = json!("never");
        params["sandboxPolicy"] = json!({"type": "readOnly", "networkAccess": false});
        let result = p.call("turn/start", params, REPLY_LIMIT).await?;
        let turn = text_at(&result, "/turn/id").to_owned();
        if turn.is_empty() {
            return Err("the turn/start result has no turn ID".to_owned());
        }
        Ok(turn)
    }

    /// One user message to Claude that starts a turn. It counts the turn
    /// first. Returns the `uuid` of the message.
    async fn claude_prompt(
        &self,
        p: &mut Proc<'_>,
        group: &'static str,
        text: &str,
    ) -> Result<String, String> {
        p.ready_for_turn()?;
        self.meter.take(group)?;
        p.sent_turns += 1;
        let id = InputId::new_v7();
        p.write(&user_message(&id, text)).await?;
        Ok(id.as_str().to_owned())
    }

    /// One user message to Claude while a turn runs (a steer). `held`: the
    /// CLI can hold it as a turn of its own, so it counts as a planned turn
    /// first. Returns the `uuid` of the message.
    async fn claude_steer(
        &self,
        p: &mut Proc<'_>,
        group: &'static str,
        text: &str,
        held: bool,
    ) -> Result<String, String> {
        if held {
            self.meter.take(group)?;
            p.sent_turns += 1;
        }
        let id = InputId::new_v7();
        p.write(&user_message(&id, text)).await?;
        Ok(id.as_str().to_owned())
    }

    /// After a group: each process of the test is gone, no settings file
    /// changed, and the turn count is not over the cap.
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
        if self.meter.total() > TURN_CAP {
            return Err(format!(
                "a CLI started turns by itself, and the count {} is over the cap {TURN_CAP}",
                self.meter.total()
            ));
        }
        Ok(())
    }
}

// ---------------------------------------------------------------------------
// Git
// ---------------------------------------------------------------------------

fn git(dir: &Path, args: &[&str]) -> Result<String, String> {
    let output = std::process::Command::new("git")
        .args(args)
        .current_dir(dir)
        .env_remove(L5_CLAUDE_KEY_VAR)
        .env_remove(L5_CODEX_KEY_VAR)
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

// ---------------------------------------------------------------------------
// L1: Claude Code
// ---------------------------------------------------------------------------

/// The phases of the first L1 turn.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum PhaseA {
    /// Waits for the request of command 1.
    WaitFirst,
    /// Command 1 runs; the two steers go at the next wake.
    FirstRuns,
    /// The steers are written; waits for the request of command 2.
    Steered,
    /// Command 2 runs; steer 3 goes at the next wake.
    SecondRuns,
    /// Steer 3 is written; the interrupt goes at its `queued` line or at the
    /// next wake.
    ThirdSent,
    /// The interrupt is written.
    Interrupted,
}

async fn group_l1(ctx: &Ctx) -> Result<(), String> {
    const G: &str = "l1";
    let dir = ctx.dir("l1-repo")?;
    new_repo(&dir)?;
    let mut p = ctx.claude_proc(G, &dir).await?;
    let mut labels: BTreeMap<String, String> = BTreeMap::new();

    // ----- Turn A: two steers at the boundary of command 1, then a steer
    // during command 2 and an interrupt with `cancel_queued`.
    let from_a = p.log.len();
    let prompt_a = ctx.claude_prompt(&mut p, G, L1_TURN_A).await?;
    labels.insert(prompt_a.clone(), "prompt A".to_owned());
    let mut steers: [Option<String>; 3] = [None, None, None];
    let mut phase = PhaseA::WaitFirst;
    let mut wake: Option<Instant> = None;
    let mut requests: Vec<String> = Vec::new();
    let mut interrupt_reply: Option<Value> = None;
    let deadline = Instant::now() + TURN_LIMIT;
    let mut ended = false;
    loop {
        let until = wake.map_or(deadline, |at| at.min(deadline));
        let Some(value) = p.next_until(until).await else {
            if Instant::now() >= deadline {
                break;
            }
            wake = None;
            match phase {
                PhaseA::FirstRuns => {
                    let one = ctx.claude_steer(&mut p, G, L1_STEER_1, false).await?;
                    let two = ctx.claude_steer(&mut p, G, L1_STEER_2, false).await?;
                    labels.insert(one.clone(), "steer 1".to_owned());
                    labels.insert(two.clone(), "steer 2".to_owned());
                    steers[0] = Some(one);
                    steers[1] = Some(two);
                    phase = PhaseA::Steered;
                }
                PhaseA::SecondRuns => {
                    let three = ctx.claude_steer(&mut p, G, L1_STEER_3, false).await?;
                    labels.insert(three.clone(), "steer 3".to_owned());
                    steers[2] = Some(three);
                    phase = PhaseA::ThirdSent;
                    // The interrupt goes at the `queued` line of steer 3, or
                    // at this wake when that line does not come.
                    wake = Some(Instant::now() + Duration::from_secs(2));
                }
                PhaseA::ThirdSent => {
                    p.write(&control_request(
                        "l1-interrupt",
                        ControlBody::Interrupt {
                            cancel_queued: true,
                        },
                    ))
                    .await?;
                    phase = PhaseA::Interrupted;
                }
                _ => {}
            }
            continue;
        };
        if is_eof(&value) {
            break;
        }
        if let Some((id, tool, input)) = can_use_tool(&value) {
            let planned = l1_command(&tool, &input);
            let (label, response) = match planned {
                Some(_) => ("allow", json!({"behavior": "allow", "updatedInput": input})),
                None => (
                    "deny",
                    json!({"behavior": "deny", "message": "Not needed for this check."}),
                ),
            };
            p.write(&claude_answer_line(&id, &response)).await?;
            requests.push(format!(
                "{tool} {} -> {label}",
                planned.map_or_else(
                    || "(not planned)".to_owned(),
                    |n| format!("command {}", n + 1)
                )
            ));
            continue;
        }
        // The `tool_use` line of a planned command starts its clock. The
        // request (when an allow rule of the user does not remove it) comes
        // a few milliseconds later and gets its answer at once, so the
        // command runs when the steer comes.
        let started = |command: usize| tool_use_at(std::slice::from_ref(&value), command).is_some();
        if phase == PhaseA::WaitFirst && started(0) {
            phase = PhaseA::FirstRuns;
            wake = Some(Instant::now() + STEER_DELAY);
        } else if phase == PhaseA::Steered && started(1) {
            phase = PhaseA::SecondRuns;
            wake = Some(Instant::now() + STEER_DELAY);
        }
        if phase == PhaseA::ThirdSent
            && value["type"] == "command_lifecycle"
            && value["state"] == "queued"
            && steers[2].as_deref() == value["command_uuid"].as_str()
        {
            tokio::time::sleep(INTERRUPT_DELAY).await;
            p.write(&control_request(
                "l1-interrupt",
                ControlBody::Interrupt {
                    cancel_queued: true,
                },
            ))
            .await?;
            phase = PhaseA::Interrupted;
            wake = None;
        }
        if value["type"] == "control_response"
            && text_at(&value, "/response/request_id") == "l1-interrupt"
        {
            interrupt_reply = Some(value["response"].clone());
        }
        if value["type"] == "result" {
            ended = true;
            break;
        }
    }
    if !ended {
        // Stop a turn that did not end, so that the process is safe to stop.
        p.write(&control_request(
            "l1-stop",
            ControlBody::Interrupt {
                cancel_queued: true,
            },
        ))
        .await?;
        p.wait_for(STOP_WAIT, |value| value["type"] == "result")
            .await;
    }
    p.settle(SETTLE).await;
    while let Some(value) = p.backlog.pop_front() {
        if value["type"] == "control_response"
            && text_at(&value, "/response/request_id") == "l1-interrupt"
        {
            interrupt_reply = Some(value["response"].clone());
        }
    }
    let log_a: Vec<Value> = p.log[from_a..].to_vec();
    let trace_a = claude_trace(&log_a, &labels);
    ctx.trace("L1 turn A", &trace_a);
    ctx.fact(
        "L1 turn A",
        &format!("requests: {requests:?}; the last phase {phase:?}"),
    );
    let results_a = result_indexes(&log_a);
    let first_result = results_a.first().map(|at| &log_a[*at]);
    let reply_a = first_result.map_or("", |value| text_at(value, "/result"));

    // L1.1 and L1.2: the steers at the boundary of command 1.
    match (&steers[0], &steers[1]) {
        (Some(one), Some(two)) => {
            let started_one = lifecycle_at(&log_a, one, "started");
            let started_two = lifecycle_at(&log_a, two, "started");
            let second_tool = tool_use_at(&log_a, 1);
            let first_tool = tool_use_at(&log_a, 0);
            let at_boundary = |started: Option<usize>| {
                started.is_some_and(|at| {
                    first_tool.is_some_and(|first| at > first)
                        && second_tool.is_none_or(|second| at < second)
                })
            };
            let uuids = first_result
                .map(|value| strings(&value["user_message_uuids"]))
                .unwrap_or_default();
            ctx.answer(
                "L1.1",
                &format!(
                    "steer 1 lifecycle {:?}; started after the tool_use of command 1 and before \
                     command 2: {}; {} result line(s) in the turn, {} system/init line(s); the \
                     first result: {}; user_message_uuids {}; the reply has PINEAPPLE-12: {}",
                    lifecycle(&log_a, one),
                    yes_no(at_boundary(started_one)),
                    results_a.len(),
                    inits(&log_a).len(),
                    first_result.map_or_else(
                        || "none".to_owned(),
                        |value| format!(
                            "{}/{}/is_error={}",
                            text_at(value, "/subtype"),
                            text_at(value, "/terminal_reason"),
                            value["is_error"]
                        )
                    ),
                    labels_text(&labels, &uuids),
                    yes_no(reply_a.contains("PINEAPPLE-12")),
                ),
            );
            ctx.answer(
                "L1.2",
                &format!(
                    "two steers written one after the other while command 1 ran: steer 1 \
                     lifecycle {:?}, steer 2 lifecycle {:?}; both started at the same boundary \
                     (after command 1, before command 2): {}; steer 2 started after steer 1: {}; \
                     the result lists both: {}; the reply has MANGO-34: {}",
                    lifecycle(&log_a, one),
                    lifecycle(&log_a, two),
                    yes_no(at_boundary(started_one) && at_boundary(started_two)),
                    yes_no(matches!((started_one, started_two), (Some(a), Some(b)) if b > a)),
                    yes_no(uuids.contains(one) && uuids.contains(two)),
                    yes_no(reply_a.contains("MANGO-34")),
                ),
            );
        }
        _ => {
            ctx.answer(
                "L1.1",
                "not answered in this run: command 1 did not run, so no steer was written",
            );
            ctx.answer("L1.2", "not answered in this run: no steer was written");
        }
    }
    // L1.3: the interrupt with `cancel_queued` and a waiting steer.
    match (&steers[2], &interrupt_reply) {
        (Some(three), Some(reply)) => {
            let cancelled = strings(
                &reply
                    .pointer("/response/cancelled")
                    .cloned()
                    .unwrap_or(Value::Null),
            );
            let still = strings(
                &reply
                    .pointer("/response/still_queued")
                    .cloned()
                    .unwrap_or(Value::Null),
            );
            let last = results_a.last().map(|at| &log_a[*at]);
            ctx.answer(
                "L1.3",
                &format!(
                    "interrupt with cancel_queued while command 2 ran and steer 3 waited: reply \
                     {} cancelled={} still_queued={}; steer 3 lifecycle {:?}; the result: {}; \
                     a later turn ran steer 3: {}; the reply has LIME-56: {}",
                    text_at(reply, "/subtype"),
                    labels_text(&labels, &cancelled),
                    labels_text(&labels, &still),
                    lifecycle(&log_a, three),
                    last.map_or_else(
                        || "none".to_owned(),
                        |value| format!(
                            "{}/{}/is_error={}",
                            text_at(value, "/subtype"),
                            text_at(value, "/terminal_reason"),
                            value["is_error"]
                        )
                    ),
                    yes_no(results_a.len() > 1),
                    yes_no(log_a.iter().any(|value| value["type"] == "result"
                        && text_at(value, "/result").contains("LIME-56"))),
                ),
            );
        }
        _ => ctx.answer(
            "L1.3",
            &format!(
                "not answered in this run: the turn reached the phase {phase:?} (command 2 did \
                 not run or no interrupt reply came)"
            ),
        ),
    }
    if p.ready_for_turn().is_err() {
        p.stop().await;
        return Err("the Claude process cannot take turn B".to_owned());
    }

    // ----- Turn B: a steer while text streams, held as the next turn.
    let from_b = p.log.len();
    let prompt_b = ctx.claude_prompt(&mut p, G, L1_TURN_B).await?;
    labels.insert(prompt_b.clone(), "prompt B".to_owned());
    let mut steer_4: Option<String> = None;
    let mut results_seen = 0;
    let mut deadline = Instant::now() + TURN_LIMIT;
    while let Some(value) = p.next_until(deadline).await {
        if is_eof(&value) {
            break;
        }
        if let Some((id, tool, _)) = can_use_tool(&value) {
            p.write(&claude_answer_line(
                &id,
                &json!({"behavior": "deny", "message": "Use no tool."}),
            ))
            .await?;
            ctx.fact("L1 turn B", &format!("a request for {tool} got a deny"));
            continue;
        }
        if steer_4.is_none() && results_seen == 0 && is_text_delta(&value) {
            let id = ctx.claude_steer(&mut p, G, L1_STEER_4, true).await?;
            labels.insert(id.clone(), "steer 4".to_owned());
            steer_4 = Some(id);
        }
        if value["type"] == "result" {
            results_seen += 1;
            let want = if steer_4.is_some() { 2 } else { 1 };
            if results_seen >= want {
                break;
            }
            deadline = Instant::now() + HELD_WAIT;
        }
    }
    p.settle(SETTLE).await;
    p.backlog.clear();
    let log_b: Vec<Value> = p.log[from_b..].to_vec();
    ctx.trace("L1 turn B", &claude_trace(&log_b, &labels));
    match &steer_4 {
        Some(four) => {
            let results_b = result_indexes(&log_b);
            let started = lifecycle_at(&log_b, four, "started");
            let held = started.is_some_and(|at| results_b.first().is_some_and(|first| at > *first));
            let init_lists = inits(&log_b)
                .iter()
                .any(|init| strings(&init["user_message_uuids"]).contains(four));
            let result_lists = results_b
                .iter()
                .any(|at| strings(&log_b[*at]["user_message_uuids"]).contains(four));
            let first_reply = results_b
                .first()
                .map_or("", |at| text_at(&log_b[*at], "/result"));
            let second_reply = results_b
                .get(1)
                .map_or("", |at| text_at(&log_b[*at], "/result"));
            ctx.answer(
                "L1.4",
                &format!(
                    "a steer at the first text delta of a turn with no tool: steer 4 lifecycle \
                     {:?}; held until the first result ended (started after it): {}; {} result \
                     line(s), {} system/init line(s); a system/init lists steer 4 in \
                     user_message_uuids: {}; a result lists it: {}; the first reply has KIWI-41: \
                     {}; the second reply has KIWI-41: {}",
                    lifecycle(&log_b, four),
                    yes_no(held),
                    results_b.len(),
                    inits(&log_b).len(),
                    yes_no(init_lists),
                    yes_no(result_lists),
                    yes_no(first_reply.contains("KIWI-41")),
                    yes_no(second_reply.contains("KIWI-41")),
                ),
            );
        }
        None => ctx.answer(
            "L1.4",
            "not answered in this run: no text delta came before the end of turn B",
        ),
    }
    p.stop().await;
    Ok(())
}

// ---------------------------------------------------------------------------
// L2: Codex
// ---------------------------------------------------------------------------

/// What one Codex steer got: the reply and the `clientUserMessageId` that
/// the accepted request carried (`None` when the test sent it with none).
struct SteerReply {
    reply: Result<Value, Value>,
    client_id: Option<&'static str>,
    /// The error of a first try with `clientUserMessageId`, when the test
    /// then sent the steer with none.
    first_error: Option<Value>,
}

/// `turn/steer` with `clientUserMessageId`. When the CLI refuses the member
/// (an error that names it), the test sends the same steer with none, so
/// that the turn still gets a steer. The test tries nothing else again.
async fn codex_steer(
    p: &mut Proc<'_>,
    thread: &str,
    turn: &str,
    text: &str,
    client_id: &'static str,
) -> Result<SteerReply, String> {
    let mut params = codex_proto::turn_steer_params(&SessionId::from(thread), turn, text);
    params["clientUserMessageId"] = json!(client_id);
    let reply = p.call_reply("turn/steer", params, REPLY_LIMIT).await?;
    if let Err(error) = &reply
        && error.to_string().contains("clientUserMessageId")
    {
        let plain = codex_proto::turn_steer_params(&SessionId::from(thread), turn, text);
        let second = p.call_reply("turn/steer", plain, REPLY_LIMIT).await?;
        return Ok(SteerReply {
            reply: second,
            client_id: None,
            first_error: Some(error.clone()),
        });
    }
    Ok(SteerReply {
        reply,
        client_id: Some(client_id),
        first_error: None,
    })
}

fn steer_reply_text(steer: &SteerReply) -> String {
    let sent = steer.client_id.map_or_else(
        || "no clientUserMessageId".to_owned(),
        |id| format!("clientUserMessageId {id}"),
    );
    let reply = match &steer.reply {
        Ok(result) => format!("result {result} (sent with {sent})"),
        Err(error) => format!("error {error} (sent with {sent})"),
    };
    match &steer.first_error {
        Some(error) => format!(
            "{reply} (the first try with clientUserMessageId got the error {error}; the test sent \
             it again with none)"
        ),
        None => reply,
    }
}

/// The phases of a Codex steer turn.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum PhaseC {
    /// Waits for the first command item.
    WaitCommand,
    /// The command runs; the steer goes at the next wake.
    CommandRuns,
    /// The steer is written; for turn E the interrupt goes at the next wake.
    Steered,
    /// The interrupt is written.
    Interrupted,
}

/// Answers a request of the Codex server: a decline for an approval, an
/// error for each other request. Returns `true` when the line was a request.
async fn codex_refuse(
    p: &mut Proc<'_>,
    value: &Value,
    notes: &mut Vec<String>,
) -> Result<bool, String> {
    let (Some(method), Some(id)) = (value["method"].as_str(), value.get("id")) else {
        return Ok(false);
    };
    if method.ends_with("/requestApproval") {
        p.write(&codex_proto::response(id, json!({"decision": "decline"})))
            .await?;
    } else {
        p.write(&codex_proto::error_response(
            id,
            -32601,
            "the live check does not answer this request",
        ))
        .await?;
    }
    notes.push(format!("a request {method} got a refusal"));
    Ok(true)
}

async fn group_l2(ctx: &Ctx) -> Result<(), String> {
    const G: &str = "l2";
    let dir = ctx.dir("l2-repo")?;
    new_repo(&dir)?;
    let mut p = ctx.codex_proc(G).await?;
    let (thread, facts) = ctx.codex_thread_checked(&mut p, G, &dir).await?;
    ctx.fact("L2", &facts);
    let texts: [(&str, &str); 7] = [
        ("prompt D", L2_TURN_D),
        ("steer 1", L2_STEER_1),
        ("steer 2", L2_STEER_2),
        ("prompt E", L2_TURN_E),
        ("steer 3", L2_STEER_3),
        ("prompt F", L2_TURN_F),
        ("steer 4", L2_STEER_4),
    ];
    let mut notes: Vec<String> = Vec::new();

    // ----- Turn D: two steers while the first command runs.
    let turn_d = ctx.codex_turn(&mut p, G, &thread, L2_TURN_D).await?;
    let mut phase = PhaseC::WaitCommand;
    let mut wake: Option<Instant> = None;
    let mut steer_replies: Vec<SteerReply> = Vec::new();
    let mut status_d: Option<String> = None;
    let deadline = Instant::now() + TURN_LIMIT;
    loop {
        let until = wake.map_or(deadline, |at| at.min(deadline));
        let Some(value) = p.next_until(until).await else {
            if Instant::now() >= deadline {
                break;
            }
            wake = None;
            if phase == PhaseC::CommandRuns {
                steer_replies.push(
                    codex_steer(&mut p, &thread, &turn_d, L2_STEER_1, L2_CLIENT_IDS[0]).await?,
                );
                steer_replies.push(
                    codex_steer(&mut p, &thread, &turn_d, L2_STEER_2, L2_CLIENT_IDS[1]).await?,
                );
                phase = PhaseC::Steered;
            }
            continue;
        };
        if is_eof(&value) {
            break;
        }
        if codex_refuse(&mut p, &value, &mut notes).await? {
            continue;
        }
        let params = &value["params"];
        if phase == PhaseC::WaitCommand
            && value["method"] == "item/started"
            && text_at(params, "/turnId") == turn_d
            && text_at(params, "/item/type") == "commandExecution"
        {
            phase = PhaseC::CommandRuns;
            wake = Some(Instant::now() + STEER_DELAY);
        }
        if value["method"] == "turn/completed" && text_at(params, "/turn/id") == turn_d {
            status_d = Some(text_at(params, "/turn/status").to_owned());
            break;
        }
    }
    if status_d.is_none() {
        end_codex_turn(&mut p, &thread, &turn_d).await?;
    }
    p.settle(Duration::from_secs(1)).await;
    p.backlog.clear();
    ctx.trace("L2 turn D", &codex_trace(&p.log, &turn_d, &texts));
    let items_d = user_items(&p.log, &turn_d);
    let reply_d = agent_text(&p.log, &turn_d);
    let steer_items: Vec<&(Value, String)> = items_d
        .iter()
        .filter(|(_, text)| *text == L2_STEER_1 || *text == L2_STEER_2)
        .collect();
    match steer_replies.as_slice() {
        [one, two] => {
            let carried: Vec<String> = steer_items
                .iter()
                .map(|(client, text)| format!("{}: clientId {client}", text_label(&texts, text)))
                .collect();
            let echoed = steer_items.iter().any(|(client, _)| {
                L2_CLIENT_IDS[..2]
                    .iter()
                    .any(|id| client.as_str() == Some(id))
            });
            ctx.answer(
                "L2.1",
                &format!(
                    "turn/steer with clientUserMessageId: steer 1 got {}; the userMessage items \
                     of the steers: {carried:?}; an item carries the clientUserMessageId of its \
                     steer: {}",
                    steer_reply_text(one),
                    yes_no(echoed),
                ),
            );
            ctx.answer(
                "L2.2",
                &format!(
                    "two steers one after the other while command 1 ran: steer 1 got {}; steer \
                     2 got {}; {} userMessage item(s) in the turn ({} for the steers, in the \
                     order {:?}); one turn/completed with status {}; the reply has PINEAPPLE-12: \
                     {}, MANGO-34: {}",
                    steer_reply_text(one),
                    steer_reply_text(two),
                    items_d.len(),
                    steer_items.len(),
                    steer_items
                        .iter()
                        .map(|(_, text)| text_label(&texts, text))
                        .collect::<Vec<_>>(),
                    status_d.as_deref().unwrap_or("none"),
                    yes_no(reply_d.contains("PINEAPPLE-12")),
                    yes_no(reply_d.contains("MANGO-34")),
                ),
            );
        }
        _ => {
            ctx.answer(
                "L2.1",
                "not answered in this run: no command ran in turn D, so no steer was written",
            );
            ctx.answer("L2.2", "not answered in this run: no steer was written");
        }
    }

    // ----- Turn E: a steer, then `turn/interrupt` before the command ends.
    let turn_e = ctx.codex_turn(&mut p, G, &thread, L2_TURN_E).await?;
    let mut phase = PhaseC::WaitCommand;
    let mut wake: Option<Instant> = None;
    let mut steer_3: Option<SteerReply> = None;
    let mut interrupt: Option<Result<Value, Value>> = None;
    let mut status_e: Option<String> = None;
    let mut item_before_end = false;
    let deadline = Instant::now() + TURN_LIMIT;
    loop {
        let until = wake.map_or(deadline, |at| at.min(deadline));
        let Some(value) = p.next_until(until).await else {
            if Instant::now() >= deadline {
                break;
            }
            wake = None;
            match phase {
                PhaseC::CommandRuns => {
                    steer_3 = Some(
                        codex_steer(&mut p, &thread, &turn_e, L2_STEER_3, L2_CLIENT_IDS[2]).await?,
                    );
                    phase = PhaseC::Steered;
                    wake = Some(Instant::now() + INTERRUPT_DELAY);
                }
                PhaseC::Steered => {
                    interrupt = Some(
                        p.call_reply(
                            "turn/interrupt",
                            codex_proto::turn_interrupt_params(
                                &SessionId::from(thread.as_str()),
                                &turn_e,
                            ),
                            REPLY_LIMIT,
                        )
                        .await?,
                    );
                    phase = PhaseC::Interrupted;
                }
                _ => {}
            }
            continue;
        };
        if is_eof(&value) {
            break;
        }
        if codex_refuse(&mut p, &value, &mut notes).await? {
            continue;
        }
        let params = &value["params"];
        if value["method"] == "item/started"
            && text_at(params, "/turnId") == turn_e
            && text_at(params, "/item/type") == "userMessage"
            && user_text(&params["item"]) == L2_STEER_3
        {
            item_before_end = true;
        }
        if phase == PhaseC::WaitCommand
            && value["method"] == "item/started"
            && text_at(params, "/turnId") == turn_e
            && text_at(params, "/item/type") == "commandExecution"
        {
            phase = PhaseC::CommandRuns;
            wake = Some(Instant::now() + STEER_DELAY);
        }
        if value["method"] == "turn/completed" && text_at(params, "/turn/id") == turn_e {
            status_e = Some(text_at(params, "/turn/status").to_owned());
            break;
        }
    }
    if status_e.is_none() {
        end_codex_turn(&mut p, &thread, &turn_e).await?;
    }
    p.settle(SETTLE).await;
    p.backlog.clear();
    ctx.trace("L2 turn E", &codex_trace(&p.log, &turn_e, &texts));
    let read_e = p
        .call_reply(
            "thread/read",
            json!({"threadId": thread, "includeTurns": true}),
            REPLY_LIMIT,
        )
        .await?;
    let in_read = |read: &Result<Value, Value>| -> String {
        match read {
            Ok(result) => {
                let turns = thread_user_texts(result);
                let of_e = turns.iter().find(|(id, ..)| *id == turn_e);
                let anywhere = turns
                    .iter()
                    .any(|(_, _, texts)| texts.iter().any(|text| text == L2_STEER_3));
                format!(
                    "{} turn(s); turn E has status {} and the userMessage items {:?}; steer 3 is \
                     in a turn of the thread: {}",
                    turns.len(),
                    of_e.map_or("(not found)", |(_, status, _)| status.as_str()),
                    of_e.map(|(_, _, items)| items
                        .iter()
                        .map(|text| text_label(&texts, text))
                        .collect::<Vec<_>>())
                        .unwrap_or_default(),
                    yes_no(anywhere)
                )
            }
            Err(error) => format!("thread/read error {error}"),
        }
    };
    let read_e_text = in_read(&read_e);
    let kept_in_read = read_e.as_ref().is_ok_and(|result| {
        thread_user_texts(result)
            .iter()
            .any(|(_, _, texts)| texts.iter().any(|text| text == L2_STEER_3))
    });

    // ----- Turn F: does the next turn see the text of steer 3?
    let turn_f = ctx.codex_turn(&mut p, G, &thread, L2_TURN_F).await?;
    let mut status_f: Option<String> = None;
    let deadline = Instant::now() + TURN_LIMIT;
    while let Some(value) = p.next_until(deadline).await {
        if is_eof(&value) {
            break;
        }
        if codex_refuse(&mut p, &value, &mut notes).await? {
            continue;
        }
        if value["method"] == "turn/completed" && text_at(&value["params"], "/turn/id") == turn_f {
            status_f = Some(text_at(&value["params"], "/turn/status").to_owned());
            break;
        }
    }
    if status_f.is_none() {
        end_codex_turn(&mut p, &thread, &turn_f).await?;
    }
    p.backlog.clear();
    ctx.trace("L2 turn F", &codex_trace(&p.log, &turn_f, &texts));
    let reply_f = agent_text(&p.log, &turn_f);
    let seen_f = reply_f.contains("KIWI-31");
    let read_f = p
        .call_reply(
            "thread/read",
            json!({"threadId": thread, "includeTurns": true}),
            REPLY_LIMIT,
        )
        .await?;
    match (&steer_3, &interrupt) {
        (Some(steer), Some(stop)) => {
            let accepted = steer.reply.is_ok();
            let kept = kept_in_read || seen_f;
            ctx.answer(
                "L2.3",
                &format!(
                    "a steer while `sleep 12` ran, then turn/interrupt {} ms later: the steer got \
                     {}; the interrupt got {}; turn E ended with status {}; a userMessage item \
                     of steer 3 came before turn/completed: {}; thread/read after turn E: {}; \
                     thread/read after turn F: {}; turn F ({}) names KIWI-31: {}. Branch of \
                     design-m4 7.3: {}",
                    INTERRUPT_DELAY.as_millis(),
                    steer_reply_text(steer),
                    match stop {
                        Ok(result) => format!("result {result}"),
                        Err(error) => format!("error {error}"),
                    },
                    status_e.as_deref().unwrap_or("none"),
                    yes_no(item_before_end),
                    read_e_text,
                    in_read(&read_f),
                    status_f.as_deref().unwrap_or("none"),
                    yes_no(seen_f),
                    // The rule of design-m4 7.3 goes by the item: an item
                    // before `turn/completed` puts the steer in the inputs
                    // of the stopped turn; with no item, the case of the
                    // row. codex-cli 0.177.4 sends the item milliseconds
                    // after the accept (#315), so the second case is rare.
                    match (accepted, item_before_end, kept) {
                        (false, ..) => "not decided (the steer was refused)",
                        (true, true, true) => {
                            "item before turn/completed: kept (the inputs of the stopped turn)"
                        }
                        (true, true, false) => {
                            "item before turn/completed, but the text is not kept (a contradiction \
                             of #315: check the rule)"
                        }
                        (true, false, true) => {
                            "no item before turn/completed: kept (the case of the row, seen)"
                        }
                        (true, false, false) => {
                            "no item before turn/completed: not kept (the case of the row, seen)"
                        }
                    }
                ),
            );
        }
        _ => ctx.answer(
            "L2.3",
            &format!(
                "not answered in this run: the turn reached the phase {phase:?} (no command ran \
                 or no interrupt was sent)"
            ),
        ),
    }

    // ----- The compaction step and a steer into it.
    ctx.meter.take_compaction(G)?;
    p.ready_for_turn()?;
    p.sent_turns += 1;
    let compact = p
        .call_reply(
            "thread/compact/start",
            codex_proto::thread_compact_start_params(&SessionId::from(thread.as_str())),
            REPLY_LIMIT,
        )
        .await?;
    let started = p
        .wait_for(REPLY_LIMIT, |value| value["method"] == "turn/started")
        .await;
    match started {
        Some(started) => {
            let turn_c = text_at(&started["params"], "/turn/id").to_owned();
            let steer = codex_steer(&mut p, &thread, &turn_c, L2_STEER_4, L2_CLIENT_IDS[3]).await?;
            let ended = p
                .wait_for(STOP_WAIT, |value| {
                    value["method"] == "turn/completed"
                        && text_at(&value["params"], "/turn/id") == turn_c
                })
                .await;
            p.settle(SETTLE).await;
            p.backlog.clear();
            ctx.trace("L2 compaction", &codex_trace(&p.log, &turn_c, &texts));
            let after: Vec<String> = p
                .log
                .iter()
                .filter(|value| value["method"] == "turn/started")
                .map(|value| text_at(&value["params"], "/turn/id").to_owned())
                .collect();
            ctx.answer(
                "L2.4",
                &format!(
                    "thread/compact/start got {}; a steer with expectedTurnId of the compaction \
                     turn, sent at its turn/started, got {}; the compaction turn ended with \
                     status {}; a turn started after the compaction: {}",
                    match &compact {
                        Ok(result) => format!("result {result}"),
                        Err(error) => format!("error {error}"),
                    },
                    steer_reply_text(&steer),
                    ended
                        .as_ref()
                        .map_or("none (no turn/completed)", |value| text_at(
                            &value["params"],
                            "/turn/status"
                        )),
                    yes_no(after.last().is_some_and(|last| *last != turn_c)),
                ),
            );
        }
        None => ctx.answer(
            "L2.4",
            &format!(
                "not answered in this run: no turn/started came after thread/compact/start \
                 ({compact:?})"
            ),
        ),
    }
    if !notes.is_empty() {
        ctx.fact("L2", &notes.join("; "));
    }
    p.stop().await;
    Ok(())
}

/// Ends a Codex turn that did not end: `turn/interrupt`, then a wait.
async fn end_codex_turn(p: &mut Proc<'_>, thread: &str, turn: &str) -> Result<(), String> {
    let reply = p
        .call_reply(
            "turn/interrupt",
            codex_proto::turn_interrupt_params(&SessionId::from(thread), turn),
            REPLY_LIMIT,
        )
        .await?;
    let turn = turn.to_owned();
    p.wait_for(STOP_WAIT, |value| {
        value["method"] == "turn/completed" && text_at(&value["params"], "/turn/id") == turn
    })
    .await
    .map(|_| ())
    .ok_or_else(|| format!("the turn did not end, and not after turn/interrupt ({reply:?})"))
}

// ---------------------------------------------------------------------------
// The run
// ---------------------------------------------------------------------------

/// Saves the recordings, the stdin and stderr lines, the timelines and the
/// core log, filtered and scrubbed, also when the test fails.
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
                let timeline = pipe
                    .timeline
                    .lock()
                    .map(|lines| {
                        lines
                            .iter()
                            .map(Value::to_string)
                            .collect::<Vec<_>>()
                            .join("\n")
                    })
                    .unwrap_or_default();
                write_scrubbed(&format!("{base}.timeline.jsonl"), &timeline);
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

/// The model of a provider from its variable. The run needs it: a model name
/// never goes in the source.
fn model_of(provider: &str) -> String {
    let var = model_var(provider);
    std::env::var(&var)
        .ok()
        .filter(|value| !value.is_empty())
        .unwrap_or_else(|| {
            panic!("set {var} to the model of {provider} that issue #315 names (the cheapest)")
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

/// The code of a group. A group with no code (a new name in `GROUPS`) is an
/// error, so that it never spends the plan of another group. `l5` has its
/// own code: it never runs the code of `l1` or `l2`.
fn group_future<'a>(ctx: &'a Ctx, group: &str) -> GroupFuture<'a> {
    match group {
        "l1" => Box::pin(group_l1(ctx)),
        "l2" => Box::pin(group_l2(ctx)),
        // Issue 3.2: the API-key route, with its own code, keys and cap.
        "l5" => Box::pin(group_l5(ctx)),
        other => {
            let error = format!("the group {other} has no code in this test");
            Box::pin(async move { Err(error) })
        }
    }
}

/// Runs one group with its time limits. Each check of the group that has no
/// answer then gets "not answered in this run" with the reason.
async fn run_group(ctx: &Ctx, group: &'static str) {
    let checks = checks_of(group);
    let left = ctx.deadline.saturating_duration_since(Instant::now());
    let why = if left.is_zero() {
        Some(format!(
            "the run time limit of {RUN_LIMIT:?} came before this group"
        ))
    } else if ctx.meter.total() >= TURN_CAP {
        Some(format!("the run reached its cap of {TURN_CAP} real turns"))
    } else {
        println!(
            "LIVE group {group}: start ({} turns spent)",
            ctx.meter.total()
        );
        let limit = left.min(if group == "l5" {
            L5_GROUP_LIMIT
        } else {
            GROUP_LIMIT
        });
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
// L5: the API-key route (issue #325)
// ---------------------------------------------------------------------------

/// The variable of the Anthropic key of L5. The owner exports it in the
/// shell of the one run. The app keeps it for the Claude drivers only on the
/// API-key route (design-m4 6.3).
const L5_CLAUDE_KEY_VAR: &str = "ANTHROPIC_API_KEY";

/// The variable of the OpenAI key of L5. The test gives it to `codex login
/// --with-api-key` on stdin, with `CODEX_HOME` in a new empty folder. It is
/// a Codex route variable, so no agent process gets it.
const L5_CODEX_KEY_VAR: &str = "OPENAI_API_KEY";

/// The hard stop of the real turns of L5: one turn of each CLI, on the key
/// of the owner (design-m4 15.3). The plan of `l5` in [`GROUPS`] is this
/// value, and `l5` runs alone.
const L5_TURN_CAP: usize = 2;

/// The longest wait for the owner step of L5.4 (`codex login` in the
/// throwaway `CODEX_HOME`).
const L5_LOGIN_WAIT: Duration = Duration::from_secs(6 * 60);

/// The time between two checks of the Codex login during the owner step.
const L5_LOGIN_POLL: Duration = Duration::from_secs(5);

/// The longest wait for `codex login --with-api-key`.
const L5_KEY_LOGIN_LIMIT: Duration = Duration::from_secs(60);

/// The longest wait for `codex logout` at the end of `l5`.
const L5_LOGOUT_LIMIT: Duration = Duration::from_secs(15);

/// The file in which the Codex CLI stores a login when its credential store
/// is the file (`docs/drivers.md`, "Subscription route (#32)").
const L5_CODEX_LOGIN_FILE: &str = "auth.json";

/// Checks that the Codex login of `l5` is a file in the throwaway
/// `CODEX_HOME`: a regular file (not a link), not empty. Else the CLI can
/// keep the key in another place (for example the Keychain), which the
/// delete of the folder does not remove. It reads only the metadata.
fn l5_codex_login_is_a_file(codex_home: &Path) -> Result<(), String> {
    let path = codex_home.join(L5_CODEX_LOGIN_FILE);
    match std::fs::symlink_metadata(&path) {
        Ok(meta) if meta.file_type().is_file() && meta.len() > 0 => Ok(()),
        Ok(_) => Err(format!(
            "{L5_CODEX_LOGIN_FILE} in the throwaway CODEX_HOME is not a regular file with content"
        )),
        Err(_) => Err(format!(
            "the Codex CLI did not write {L5_CODEX_LOGIN_FILE} in the throwaway CODEX_HOME"
        )),
    }
}

/// The text for the owner when the Codex login is not a file: the group
/// stops before any turn, and the owner can remove the login.
fn l5_login_not_a_file_text(why: &str, codex_home: &Path) -> String {
    let home = codex_home.display();
    format!(
        "{why}. The CLI can keep the key in another place, for example the Keychain. The group \
         stops before any turn, and the test runs `codex logout` with this CODEX_HOME at its \
         end. To be sure that no copy stays, run in a terminal: mkdir -p '{home}' && \
         CODEX_HOME='{home}' codex logout; rm -rf '{home}'"
    )
}

/// Runs `<cli> logout` with `CODEX_HOME` set to the throwaway folder and the
/// given environment only (no other variable of the test, so no key). It is
/// a best-effort step: it waits at most `limit`, then stops its own child.
/// It returns a short outcome text, never an output of the CLI.
fn l5_codex_logout(
    cli: &Path,
    codex_home: &Path,
    env: impl IntoIterator<Item = (OsString, OsString)>,
    limit: Duration,
) -> String {
    // The program and the first arguments of the CLI file: on Windows the
    // CLI can be a script.
    let (program, first) = ai_chatrooms::process::platform::test_program_command(cli);
    let mut command = std::process::Command::new(program);
    command
        .args(first)
        .arg("logout")
        .env_clear()
        .envs(env)
        .env("CODEX_HOME", codex_home)
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null());
    let mut child = match command.spawn() {
        Ok(child) => child,
        Err(error) => return format!("codex logout did not start ({:?})", error.kind()),
    };
    println!("LIVE l5: codex logout runs as pid {}", child.id());
    let deadline = Instant::now() + limit;
    loop {
        match child.try_wait() {
            Ok(Some(status)) => return format!("codex logout: exit code {:?}", status.code()),
            Ok(None) if Instant::now() < deadline => {
                std::thread::sleep(Duration::from_millis(100));
            }
            Ok(None) => {
                let _ = child.kill();
                let _ = child.wait();
                return format!("codex logout did not end in {limit:?}; the test stopped it");
            }
            Err(error) => return format!("codex logout: cannot wait ({:?})", error.kind()),
        }
    }
}

/// The words that [`text_shape`] keeps: the words of the login and error
/// texts of the two CLIs, and common short words. Each other word becomes
/// `<x>`, so that a name (of a person, an account or an organization) never
/// stays (review of PR #349, P3-2).
const SHAPE_WORDS: &[&str] = &[
    "a",
    "access",
    "account",
    "again",
    "amazon",
    "an",
    "and",
    "api",
    "are",
    "at",
    "authentication",
    "aws",
    "balance",
    "bedrock",
    "billing",
    "chatgpt",
    "check",
    "checked",
    "checking",
    "configured",
    "credit",
    "details",
    "email",
    "error",
    "exceeded",
    "external",
    "fix",
    "for",
    "has",
    "identity",
    "in",
    "invalid",
    "is",
    "key",
    "keys",
    "later",
    "left",
    "limit",
    "logged",
    "login",
    "low",
    "no",
    "not",
    "of",
    "on",
    "or",
    "personal",
    "plan",
    "please",
    "quota",
    "rate",
    "reached",
    "request",
    "retrieving",
    "send",
    "status",
    "the",
    "to",
    "token",
    "too",
    "try",
    "unauthorized",
    "unexpected",
    "usage",
    "using",
    "when",
    "with",
    "workload",
    "you",
    "your",
];

/// The shape of a CLI text for a record: each word of [`SHAPE_WORDS`] (any
/// case, with an end mark `.`, `,`, `:` or `;`) and each `-` stays; each
/// other word (a name, a masked key, a number, a path, an e-mail, an ID)
/// becomes `<x>`. The lines are joined with ` | `. A key, a part of one or
/// a name never stays.
fn text_shape(text: &str) -> String {
    text.lines()
        .filter(|line| !line.trim().is_empty())
        .map(|line| {
            line.split_whitespace()
                .map(|word| {
                    let core = word.trim_end_matches(['.', ',', ':', ';']);
                    if word == "-"
                        || SHAPE_WORDS
                            .iter()
                            .any(|known| core.eq_ignore_ascii_case(known))
                    {
                        word.to_owned()
                    } else {
                        "<x>".to_owned()
                    }
                })
                .collect::<Vec<_>>()
                .join(" ")
        })
        .collect::<Vec<_>>()
        .join(" | ")
}

/// The size and the modification time of the real `~/.claude.json`, from
/// its metadata only (the file is never opened). `None` when it is not
/// there.
fn l5_claude_json_stamp() -> Option<(u64, std::time::SystemTime)> {
    let home = live_common::user_home()?;
    let meta = std::fs::metadata(Path::new(&home).join(".claude.json")).ok()?;
    Some((meta.len(), meta.modified().ok()?))
}

/// The result text of the guard of `~/.claude.json`, and whether it changed.
/// `claude_last`: the end of the last l5 step that started a Claude CLI. A
/// change after it did not come from a Claude CLI of the run (the third run
/// of 15 December 2026: the file changed about 5 minutes after the last
/// Claude process of l5 stopped, while only `codex login status` ran).
fn l5_claude_json_text(
    before: Option<(u64, std::time::SystemTime)>,
    after: Option<(u64, std::time::SystemTime)>,
    claude_last: Option<std::time::SystemTime>,
) -> (bool, String) {
    if before == after {
        return (
            false,
            "~/.claude.json has the same size and modification time (the file was not opened)"
                .to_owned(),
        );
    }
    let late = match (after, claude_last) {
        (Some((_, modified)), Some(last)) => modified
            .duration_since(last)
            .ok()
            .filter(|late| *late > L5_GUARD_MARGIN),
        _ => None,
    };
    let text = match late {
        Some(late) => format!(
            "WARNING: ~/.claude.json changed during the l5 run (size or modification time; the \
             file was not opened). The change came {} s after the last l5 step that started a \
             Claude CLI: no Claude CLI of the run ran then. Another program of the same user \
             (for example a Claude Code session) can write this file. Compare with the child \
             starts in core-{TEST_DIR}.log, and tell the orchestrator before any other run",
            late.as_secs()
        ),
        None => "WARNING: ~/.claude.json CHANGED during the l5 run (size or modification time; \
                 the file was not opened). A CLI of the run can have written to the real HOME. \
                 Tell the orchestrator before any other run"
            .to_owned(),
    };
    (true, text)
}

/// The margin of [`l5_claude_json_text`]: a change less than this after the
/// last Claude step can come from that step.
const L5_GUARD_MARGIN: Duration = Duration::from_secs(5);

/// The end of the last l5 step that started a Claude CLI (a start, a turn
/// or a credential check), for the guard of `~/.claude.json`.
static L5_CLAUDE_LAST: std::sync::Mutex<Option<std::time::SystemTime>> =
    std::sync::Mutex::new(None);

/// Records the end of an l5 step that started a Claude CLI.
fn l5_mark_claude_step() {
    if let Ok(mut last) = L5_CLAUDE_LAST.lock() {
        *last = Some(std::time::SystemTime::now());
    }
}

/// The text of the one turn of each CLI.
const L5_TURN_TEXT: &str = "Reply with only the word OK. Use no tool.";

/// The keys of the run. `Debug` shows only the count. The values are never
/// printed, logged or written by the test.
struct Keys(Vec<String>);

impl std::fmt::Debug for Keys {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "Keys({})", self.0.len())
    }
}

/// The keys of the L5 run, for the leak check of the output folder at the
/// end of the test.
static L5_KEYS: OnceLock<Keys> = OnceLock::new();

/// The size and the modification time of the real `~/.claude.json` before
/// the L5 run (metadata only).
static L5_CLAUDE_JSON: OnceLock<Option<(u64, std::time::SystemTime)>> = OnceLock::new();

/// The value of a key variable of L5. The error names the variable, never a
/// value.
fn l5_key(var: &str, value: Option<std::ffi::OsString>) -> Result<String, String> {
    let value = value
        .and_then(|value| value.into_string().ok())
        .map(|value| value.trim().to_owned())
        .filter(|value| !value.is_empty())
        .ok_or_else(|| {
            format!("L5 needs {var}: export it in the shell of this one run (never in a file)")
        })?;
    if value.len() < 20 || value.chars().any(|c| c.is_whitespace() || !c.is_ascii()) {
        return Err(format!("{var} does not look like an API key"));
    }
    Ok(value)
}

/// The parts of a key that the leak check looks for: the whole key and each
/// part of 16 characters (a log can cut a value).
fn key_parts(key: &str) -> Vec<&str> {
    const PART: usize = 16;
    let mut parts = vec![key];
    if key.is_ascii() && key.len() > PART {
        parts.extend((0..=key.len() - PART).map(|at| &key[at..at + PART]));
    }
    parts
}

/// The files below `root` that hold a part of a key: their paths, never the
/// content. A link is not followed.
fn files_with_keys(root: &Path, keys: &Keys) -> Vec<String> {
    let parts: Vec<&str> = keys.0.iter().flat_map(|key| key_parts(key)).collect();
    let mut hits = Vec::new();
    let mut dirs = vec![root.to_path_buf()];
    while let Some(dir) = dirs.pop() {
        let Ok(entries) = std::fs::read_dir(&dir) else {
            continue;
        };
        for entry in entries.flatten() {
            let path = entry.path();
            let Ok(kind) = entry.file_type() else {
                continue;
            };
            if kind.is_dir() {
                dirs.push(path);
            } else if kind.is_file() {
                let text = std::fs::read(&path)
                    .map(|bytes| String::from_utf8_lossy(&bytes).into_owned())
                    .unwrap_or_default();
                if parts.iter().any(|part| text.contains(part)) {
                    hits.push(
                        path.strip_prefix(root)
                            .unwrap_or(&path)
                            .display()
                            .to_string()
                            .replace(std::path::MAIN_SEPARATOR, "/"),
                    );
                }
            }
        }
    }
    hits.sort();
    hits
}

/// The form of a JSON value with no value: each leaf becomes its type name.
/// The results of L5 hold forms, so that no account fact goes in a file.
fn shape(value: &Value) -> Value {
    match value {
        Value::Object(map) => Value::Object(
            map.iter()
                .map(|(key, value)| (key.clone(), shape(value)))
                .collect(),
        ),
        Value::Array(items) => Value::Array(items.iter().take(1).map(shape).collect()),
        Value::String(_) => json!("string"),
        Value::Number(_) => json!("number"),
        Value::Bool(_) => json!("bool"),
        Value::Null => Value::Null,
    }
}

/// A short text of a value of a field that names a source or a state (for
/// example `apiKeySource`), never a free text: at most 40 characters of
/// letters, digits, `_`, `-` and `.`.
fn name_value(value: &Value) -> String {
    match value {
        Value::String(text)
            if text.len() <= 40
                && text
                    .chars()
                    .all(|c| c.is_ascii_alphanumeric() || matches!(c, '_' | '-' | '.')) =>
        {
            format!("{text:?}")
        }
        Value::String(_) => "a text".to_owned(),
        Value::Null => "null".to_owned(),
        Value::Bool(flag) => flag.to_string(),
        Value::Number(_) => "a number".to_owned(),
        Value::Object(_) | Value::Array(_) => "an object".to_owned(),
    }
}

/// The kind of a `codexErrorInfo`: the name of its variant (a string, or the
/// one key of an object), with its `httpStatusCode` when it has one. Never
/// a value of the vendor text.
fn codex_error_kind(info: &Value) -> String {
    let (name, status) = match info {
        Value::String(_) => (name_value(info), None),
        Value::Object(map) if map.len() == 1 => {
            let (key, inner) = map.iter().next().expect("one key");
            (
                name_value(&json!(key)),
                inner.get("httpStatusCode").and_then(Value::as_u64),
            )
        }
        other => (name_value(other), None),
    };
    match status {
        Some(code) => format!("{name} (HTTP {code})"),
        None => name,
    }
}

/// The facts of signal 1, signal 2, the `rate_limit_event` and the result of
/// a recorded Claude turn (design-m4 15.3, L5). For an API error: the error
/// kind, the HTTP status, the error type and the shape of the text (each
/// word that is not plain letters becomes `<x>`), never a key.
fn l5_claude_facts(lines: &[Value]) -> Vec<String> {
    let mut facts = Vec::new();
    for value in lines {
        let account = &value["response"]["response"]["account"];
        if value["type"] == "control_response" && account.is_object() {
            let fields: Vec<String> = ["apiProvider", "apiKeySource", "tokenSource"]
                .iter()
                .map(|key| format!("{key} {}", name_value(&account[*key])))
                .collect();
            facts.push(format!(
                "signal 1 (initialize account): {}; subscriptionType present: {}; keys {:?}",
                fields.join(", "),
                yes_no(account.get("subscriptionType").is_some()),
                account
                    .as_object()
                    .map(|map| map.keys().cloned().collect::<Vec<_>>())
                    .unwrap_or_default()
            ));
        }
        if value["type"] == "system" && value["subtype"] == "init" {
            facts.push(format!(
                "signal 2 (system/init): apiKeySource {}, served_by_anthropic {}",
                name_value(&value["apiKeySource"]),
                name_value(&value["served_by_anthropic"])
            ));
        }
        if value["type"] == "rate_limit_event" {
            facts.push(format!(
                "rate_limit_event: status {}; form {}",
                name_value(&value["rate_limit_info"]["status"]),
                shape(value)
            ));
        }
        if value["type"] == "assistant" && value["is_api_error_message"] == json!(true) {
            facts.push(format!(
                "API error message: error {}, api_error_status {}, api_error_type {}, text \"{}\"",
                name_value(&value["error"]),
                value["api_error_status"],
                name_value(&value["api_error_type"]),
                text_shape(
                    value["message"]["content"][0]["text"]
                        .as_str()
                        .unwrap_or_default()
                )
            ));
        }
        if value["type"] == "result" && value["is_error"] == json!(true) {
            facts.push(format!(
                "result error: api_error_status {}, api_error_type {}, text \"{}\"",
                value["api_error_status"],
                name_value(&value["api_error_type"]),
                text_shape(value["result"].as_str().unwrap_or_default())
            ));
        }
        if value["type"] == "result" {
            let usage: Vec<String> = value["modelUsage"]
                .as_object()
                .map(|models| {
                    models
                        .values()
                        .map(|usage| {
                            format!(
                                "provider {}, costBasis {}",
                                name_value(&usage["provider"]),
                                name_value(&usage["costBasis"])
                            )
                        })
                        .collect()
                })
                .unwrap_or_default();
            facts.push(format!(
                "result: subtype {}, is_error {}, terminal_reason {}, total_cost_usd {}, \
                 modelUsage [{}]",
                name_value(&value["subtype"]),
                name_value(&value["is_error"]),
                name_value(&value["terminal_reason"]),
                value["total_cost_usd"],
                usage.join("; ")
            ));
        }
    }
    facts
}

/// The facts of the route check, the model provider, the rate-limit
/// notifications and the result of a recorded Codex turn.
fn l5_codex_facts(lines: &[Value]) -> Vec<String> {
    let mut facts = Vec::new();
    let mut limits = 0;
    for value in lines {
        let result = &value["result"];
        if result.get("account").is_some() && result.get("requiresOpenaiAuth").is_some() {
            facts.push(format!(
                "signal 1 (account/read): {:?}; account type {}",
                codex_proto::route_from_account_read(result),
                name_value(&result["account"]["type"])
            ));
        }
        if let Some(provider) = result["thread"]["modelProvider"]
            .as_str()
            .or_else(|| result["modelProvider"].as_str())
        {
            facts.push(format!(
                "thread modelProvider {}",
                name_value(&json!(provider))
            ));
        }
        match value["method"].as_str() {
            Some("account/rateLimits/updated") => {
                limits += 1;
                if limits == 1 {
                    facts.push(format!(
                        "account/rateLimits/updated form {}",
                        shape(&value["params"])
                    ));
                }
            }
            Some("turn/completed") => facts.push(format!(
                "turn/completed: status {}, error kind {}",
                name_value(&value["params"]["turn"]["status"]),
                codex_error_kind(&value["params"]["turn"]["error"]["codexErrorInfo"])
            )),
            Some("error") => facts.push(format!(
                "error: codexErrorInfo {}, willRetry {}, text \"{}\"",
                codex_error_kind(&value["params"]["error"]["codexErrorInfo"]),
                name_value(&value["params"]["willRetry"]),
                text_shape(
                    value["params"]["error"]["message"]
                        .as_str()
                        .unwrap_or_default()
                )
            )),
            _ => {}
        }
    }
    facts.push(format!(
        "account/rateLimits/updated notifications: {limits}"
    ));
    facts
}

/// What `l5_turn` gives: the route of `SessionReady`, the stop of the turn,
/// the brief events, and the count of `TurnStarted`.
struct L5Turn {
    route: Route,
    stop: Option<ai_chatrooms::drivers::StopReason>,
    briefs: Vec<String>,
    started: usize,
}

/// The parts of the L5 run: a store, a hub with one room, the bus, the
/// provider service of the real CLIs with the login hidden, and the throwaway
/// login folders. The drop stops each process and deletes the login folders,
/// also when the group fails or its time limit ends.
struct L5 {
    login: Option<tempfile::TempDir>,
    codex_home: PathBuf,
    /// The data folder of the run (the database, its WAL files). It is below
    /// the folder of the run, so that the leak check of the main test reads
    /// it, also after a time limit.
    data: PathBuf,
    store: ai_chatrooms::store::Store,
    manager: Arc<ai_chatrooms::process::ProcessManager>,
    service: Arc<ai_chatrooms::cli_env::ProviderService>,
    hub: ai_chatrooms::hub::HubHandle,
    bus: Arc<ai_chatrooms::bus_mcp::BusServer>,
    room: ai_chatrooms::model::RoomId,
    members: BTreeMap<&'static str, ai_chatrooms::model::MemberId>,
    work: PathBuf,
    /// The real CLIs (for the commands that are not agents).
    codex_cli: PathBuf,
    /// True after `codex logout` ran with the throwaway `CODEX_HOME`.
    logged_out: bool,
}

impl Drop for L5 {
    fn drop(&mut self) {
        if !self.manager.live_children().is_empty() {
            self.manager.stop_all_blocking(Duration::from_secs(3));
        }
        // Also on a failure, a panic or a time limit: no Keychain copy of
        // the login may stay.
        if !self.logged_out && self.login.is_some() {
            let outcome = self.logout();
            eprintln!("LIVE l5: {outcome}");
        }
        if let Some(login) = self.login.take() {
            let path = login.path().to_path_buf();
            if let Err(error) = login.close() {
                eprintln!("LIVE l5: cannot delete the login folders: {error}");
            }
            if path.exists() {
                eprintln!("LIVE l5: the login folders are still on the disk; delete them");
            }
        }
    }
}

/// The settings of the opt-in of both providers.
fn l5_settings(on: bool) -> ai_chatrooms::model::ProviderSettings {
    ai_chatrooms::model::ProviderSettings {
        api_key_fallback: [CLAUDE, CODEX]
            .into_iter()
            .map(|id| (ai_chatrooms::model::ProviderId::from(id), on))
            .collect(),
    }
}

impl L5 {
    /// Makes the parts. The probe result is the environment of the test with
    /// `CLAUDE_CONFIG_DIR` and `CODEX_HOME` in new empty folders: the
    /// subscription logins of the owner are hidden (`docs/drivers.md`,
    /// "macOS: where the login is").
    async fn new(ctx: &Ctx) -> Result<Self, String> {
        use ai_chatrooms::cli_env::{Probe, ProviderOptions, ProviderService, test_catalog};
        use ai_chatrooms::model::{NewAgent, NewRoom, ProviderId};
        // The folder is private from its creation where the system has
        // permission bits. On each other system the access control list
        // makes it private directly after its creation.
        let mut builder = tempfile::Builder::new();
        builder.prefix("aichatrooms-l5-login-");
        let permissions = ai_chatrooms::process::platform::private_dir_permissions();
        let late = permissions.is_none();
        if let Some(permissions) = permissions {
            builder.permissions(permissions);
        }
        let login = builder
            .tempdir()
            .map_err(|error| format!("cannot make the login folder: {error}"))?;
        if late {
            ai_chatrooms::process::platform::restrict_own_dir(login.path());
        }
        let mode = ai_chatrooms::process::platform::mode_of(login.path())
            .map_err(|error| format!("cannot read the login folder: {error}"))?;
        if mode & 0o077 != 0 {
            return Err(format!(
                "the login folder has the mode {:o}, not 700",
                mode & 0o777
            ));
        }
        let claude_dir = login.path().join("claude-config");
        let codex_home = login.path().join("codex-home");
        for dir in [&claude_dir, &codex_home] {
            ai_chatrooms::process::platform::create_private_dir_all(dir)
                .map_err(|error| format!("cannot make a login folder: {error}"))?;
        }
        let data = ctx.dir("l5-data")?;
        let store =
            ai_chatrooms::store::Store::open(&data.join(ai_chatrooms::store::DATABASE_FILE))
                .await
                .map_err(|error| format!("cannot open the store: {error}"))?;
        let manager = ai_chatrooms::process::ProcessManager::without_watchdog(store.process_log());
        let sink = Arc::new(live_common::Sink::default());
        let catalog = test_catalog(&[]);
        let claude_factory = claude::factory::new_factory(
            ai_chatrooms::catalog::builtin_entry(CLAUDE)
                .map_err(|error| format!("the catalog: {error}"))?,
        );
        let codex_factory = codex::factory::new_factory(
            ai_chatrooms::catalog::builtin_entry(CODEX)
                .map_err(|error| format!("the catalog: {error}"))?,
        );
        let claude_cli = live_common::real_cli(&claude_factory);
        let codex_cli = live_common::real_cli(&codex_factory);
        let records = ctx.record_dir("l5");
        let probe = live_common::probe_env(&[
            ("CLAUDE_CONFIG_DIR", &claude_dir.to_string_lossy()),
            ("CODEX_HOME", &codex_home.to_string_lossy()),
        ]);
        let options = ProviderOptions {
            probe: Probe::Given(probe),
            cli_paths: BTreeMap::from([
                (
                    ProviderId::from(CLAUDE),
                    recording_cli(&records, CLAUDE, &claude_cli),
                ),
                (
                    ProviderId::from(CODEX),
                    recording_cli(&records, CODEX, &codex_cli),
                ),
            ]),
            check_cli: true,
            catalog,
        };
        let service = ProviderService::start_with(
            vec![claude_factory, codex_factory],
            store.clone(),
            Arc::clone(&sink) as Arc<dyn ai_chatrooms::events::EventSink>,
            Arc::clone(&manager) as Arc<dyn ProcessSpawner>,
            options,
        )
        .await;
        let writer = store
            .take_hub_writer()
            .map_err(|error| format!("the hub writer: {error}"))?;
        let (hub, _hub_task) = ai_chatrooms::hub::spawn_hub(
            writer,
            store.clone(),
            Arc::new(live_common::NoLink),
            sink as Arc<dyn ai_chatrooms::events::EventSink>,
        );
        let work = ctx.dir("l5-work")?;
        new_repo(&work)?;
        let agents = [CLAUDE, CODEX]
            .into_iter()
            .map(|provider| NewAgent {
                about: String::new(),
                name: format!("l5-{provider}"),
                role: "a test agent".to_owned(),
                provider: ProviderId::from(provider),
                model: None,
                effort: None,
                prompt: String::new(),
                is_moderator: false,
                worktree: false,
                permission_preset: PermissionPreset::Ask,
                context_policy: None,
                compact_threshold: None,
            })
            .collect();
        let snapshot = hub
            .create_room(NewRoom {
                full_auto: false,
                name: "l5".to_owned(),
                brief: "The live check L5.".to_owned(),
                repo_path: work.to_string_lossy().into_owned(),
                agents,
                base_branch: None,
                settings: Default::default(),
                // M5 (`docs/design-m5.md`, section 13.1; review of PR #419,
                // P1-2): a create needs a moderator. The hub of L5 has no
                // supervisor (`NoLink`), so no member of the room runs as an
                // actor, and this moderator never starts: L5 drives its
                // agents through the drivers and sends no message of an
                // agent to another agent. It is on the Claude provider, as the
                // moderator of `live_common::Rig`.
                moderator: Some(ai_chatrooms::model::NewModerator {
                    name: "l5-moderator".to_owned(),
                    settings: ai_chatrooms::model::ModeratorSettings {
                        about: String::new(),
                        provider: ProviderId::from(CLAUDE),
                        model: None,
                        effort: None,
                        prompt: String::new(),
                        context_policy: None,
                        compact_threshold: None,
                    },
                }),
            })
            .await
            .map_err(|error| format!("cannot make the room: {error}"))?;
        let members = [CLAUDE, CODEX]
            .into_iter()
            .filter_map(|provider| {
                snapshot
                    .members
                    .iter()
                    .find(|member| member.name == format!("l5-{provider}"))
                    .map(|member| (provider, member.id.clone()))
            })
            .collect();
        let bus = ai_chatrooms::bus_mcp::BusServer::start(hub.clone(), store.clone())
            .await
            .map_err(|error| format!("cannot start the bus: {error}"))?;
        Ok(Self {
            login: Some(login),
            codex_home,
            data,
            store,
            manager,
            service,
            hub,
            bus,
            room: snapshot.room.id,
            members,
            work,
            codex_cli,
            logged_out: false,
        })
    }

    /// Runs `codex logout` with the throwaway `CODEX_HOME` and the stripped
    /// environment, once (best effort), before the delete of the folder.
    fn logout(&mut self) -> String {
        self.logged_out = true;
        let env: Vec<(OsString, OsString)> = self
            .service
            .env()
            .iter()
            .map(|(name, value)| (name.to_owned(), value.to_owned()))
            .collect();
        l5_codex_logout(&self.codex_cli, &self.codex_home, env, L5_LOGOUT_LIMIT)
    }

    /// Prints the PIDs of each live process that the test started, so that
    /// the owner can check them after a run that stopped early.
    fn print_pids(&self, after: &str) {
        let pids: Vec<String> = self
            .manager
            .live_children()
            .iter()
            .map(|child| format!("{} ({})", child.leader.pid, child.owner))
            .collect();
        println!("LIVE l5 PIDs after {after}: {}", pids.join(", "));
    }

    fn status(&self, provider: &str) -> Result<ai_chatrooms::model::ProviderStatus, String> {
        self.service
            .statuses()
            .into_iter()
            .find(|status| status.id.as_str() == provider)
            .ok_or_else(|| format!("no status of {provider}"))
    }

    /// The facts of the statuses: credential, route, opt-in and usable.
    fn statuses_text(&self) -> String {
        self.service
            .statuses()
            .iter()
            .map(|status| {
                format!(
                    "{}: credential {}, route {:?}, opt-in {}, usable {}",
                    status.id,
                    status.credential,
                    status.route,
                    status.api_key_fallback,
                    status.usable
                )
            })
            .collect::<Vec<_>>()
            .join("; ")
    }

    /// `codex login --with-api-key` with `CODEX_HOME` in the throwaway
    /// folder. The key goes only on stdin. The output is never read into a
    /// result: it can show a part of the key.
    async fn codex_key_login(&self, key: &str) -> Result<(), String> {
        let spec = ChildSpec {
            owner: "live-m4-l5".to_owned(),
            program: self.codex_cli.clone(),
            args: ["login", "--with-api-key"]
                .into_iter()
                .map(OsString::from)
                .collect(),
            env: self.service.env(),
            extra_env: Vec::new(),
            cwd: self.work.clone(),
            graceful: GracefulSignal::Term,
        };
        if self.service.env().get("CODEX_HOME") != Some(self.codex_home.as_os_str()) {
            return Err("CODEX_HOME of the agent environment is not the throwaway folder".into());
        }
        let ManagedChild {
            stdin,
            stdout,
            stderr,
            mut control,
        } = self
            .manager
            .spawn(spec)
            .await
            .map_err(|error| format!("cannot start codex login: {error}"))?;
        self.print_pids("the start of codex login --with-api-key");
        let mut stdin = stdin;
        let mut line = key.as_bytes().to_vec();
        line.push(b'\n');
        stdin
            .write_all(&line)
            .await
            .map_err(|error| format!("cannot write to codex login: {error}"))?;
        drop(stdin);
        // Read and drop the output, so that the pipes do not fill.
        let wait = async {
            tokio::join!(drain(stdout), drain(stderr));
            control.wait().await
        };
        match tokio::time::timeout(L5_KEY_LOGIN_LIMIT, wait).await {
            Ok(exit) if exit.code == Some(0) => Ok(()),
            Ok(exit) => Err(format!(
                "codex login --with-api-key failed (exit code {:?})",
                exit.code
            )),
            Err(_) => {
                self.manager.stop_all(Duration::from_secs(3)).await;
                Err("codex login --with-api-key did not end in time".to_owned())
            }
        }
    }

    /// One turn of `provider` on the route of `ready`, through the real
    /// driver of the app. The meter counts the turn before it starts.
    async fn turn(&self, ctx: &Ctx, provider: &'static str, model: &str) -> Result<L5Turn, String> {
        use ai_chatrooms::drivers::{
            DriverContext, DriverEvent, EVENT_CHANNEL_CAPACITY, TurnInput,
        };
        let id = ai_chatrooms::model::ProviderId::from(provider);
        let ready = self
            .service
            .ready(&id)
            .await
            .map_err(|error| format!("{provider} is not ready: {error}"))?;
        if ready.route != Route::ApiKey {
            return Err(format!(
                "{provider} is on the route {:?}, not the API key; no turn",
                ready.route
            ));
        }
        // Only Claude gets its key variable; no agent gets the OpenAI key.
        if ready.env.get(L5_CLAUDE_KEY_VAR).is_some() != (provider == CLAUDE)
            || ready.env.get(L5_CODEX_KEY_VAR).is_some()
        {
            return Err(format!(
                "the environment of {provider} has the wrong key variables; no turn"
            ));
        }
        let member = self.members.get(provider).ok_or("no member")?.clone();
        let scratch_dir = ctx.dir(&format!("l5-{provider}-scratch"))?;
        let (events_tx, mut events) = mpsc::channel(EVENT_CHANNEL_CAPACITY);
        let mut driver = ready
            .factory
            .create(DriverContext {
                member: member.clone(),
                executable: ready.executable.clone(),
                env: Arc::clone(&ready.env),
                spawner: Arc::clone(&self.manager) as Arc<dyn ProcessSpawner>,
                scratch_dir,
                events: events_tx,
                route: ready.route,
            })
            .await
            .map_err(|error| format!("cannot make the {provider} driver: {error}"))?;
        let bus_url = self
            .bus
            .issue(&ai_chatrooms::bus_mcp::MemberRef {
                member,
                room: self.room.clone(),
            })
            .map_err(|error| format!("cannot issue a bus URL: {error}"))?;
        let cfg = LaunchConfig {
            launch_env: ai_chatrooms::model::LaunchEnv::Native,
            cwd: self.work.clone(),
            model: Some(model.to_owned()),
            effort: Some(Effort::Low),
            instructions: INSTRUCTIONS.to_owned(),
            bus_url,
            permission_preset: PermissionPreset::Ask,
            repo_trust: ai_chatrooms::model::RepoTrust::Trusted,
        };
        let run = async {
            driver
                .start(&cfg)
                .await
                .map_err(|error| format!("the start of {provider} failed: {error}"))?;
            let mut seen = Vec::new();
            let route = loop {
                let event = tokio::time::timeout(REPLY_LIMIT * 3, events.recv())
                    .await
                    .map_err(|_| "no SessionReady in time".to_owned())?
                    .ok_or("the event channel closed")?;
                if let DriverEvent::SessionReady { route, .. } = &event {
                    break *route;
                }
                seen.push(live_common::brief(&event));
            };
            if route != Route::ApiKey {
                return Err(format!(
                    "SessionReady of {provider} has the route {route:?}; no turn"
                ));
            }
            self.print_pids(&format!("the start of the {provider} agent"));
            ctx.meter.take("l5")?;
            driver
                .prompt(TurnInput {
                    id: InputId::new_v7(),
                    text: L5_TURN_TEXT.to_owned(),
                })
                .await
                .map_err(|error| format!("the prompt of {provider} failed: {error}"))?;
            let deadline = Instant::now() + TURN_LIMIT;
            let mut started = 0;
            let mut stop = None;
            loop {
                let left = deadline.saturating_duration_since(Instant::now());
                let Ok(Some(event)) = tokio::time::timeout(left, events.recv()).await else {
                    break;
                };
                if matches!(event, DriverEvent::TurnStarted { .. }) {
                    started += 1;
                }
                seen.push(live_common::brief(&event));
                if let DriverEvent::TurnCompleted { stop: reason, .. } = &event {
                    stop = Some(*reason);
                    break;
                }
                if matches!(event, DriverEvent::Exited { .. }) {
                    break;
                }
            }
            Ok(L5Turn {
                route,
                stop,
                briefs: seen,
                started,
            })
        };
        let result = run.await;
        if let Err(error) = driver.shutdown().await {
            println!("LIVE l5: the shutdown of the {provider} driver failed: {error}");
        }
        result
    }
}

/// Reads a pipe to its end and drops the bytes.
async fn drain<R: tokio::io::AsyncRead + Unpin>(mut pipe: R) {
    let _ = tokio::io::copy(&mut pipe, &mut tokio::io::sink()).await;
}

/// A raw `codex app-server` for L5.4: one process that runs across the owner
/// step, so that the test can ask it `account/read` before and after the new
/// login. It reads only the route of each answer: `account/read` holds the
/// e-mail address of the owner ("Never log").
struct RawCodex {
    stdin: ChildStdin,
    rx: mpsc::UnboundedReceiver<Value>,
    control: ChildControl,
    next: u64,
    /// The method names of the notifications that the process sent, with a
    /// count (for example `account/updated`). Names only, never a value.
    methods: BTreeMap<String, usize>,
}

impl RawCodex {
    async fn start(l5: &L5) -> Result<Self, String> {
        let spec = ChildSpec {
            owner: "live-m4-l5".to_owned(),
            program: l5.codex_cli.clone(),
            args: ["app-server", "-c", "thread_unload_delay_secs=0"]
                .into_iter()
                .map(OsString::from)
                .collect(),
            env: l5.service.env(),
            extra_env: git_env(),
            cwd: l5.work.clone(),
            graceful: GracefulSignal::Term,
        };
        let ManagedChild {
            stdin,
            stdout,
            stderr,
            control,
        } = l5
            .manager
            .spawn(spec)
            .await
            .map_err(|error| format!("cannot start codex app-server: {error}"))?;
        let (tx, rx) = mpsc::unbounded_channel();
        tokio::spawn(async move {
            let mut lines = BufReader::new(stdout).lines();
            while let Ok(Some(line)) = lines.next_line().await {
                if let Ok(value) = serde_json::from_str::<Value>(&line)
                    && tx.send(value).is_err()
                {
                    return;
                }
            }
        });
        // Read and drop stderr: it is never shown.
        tokio::spawn(async move {
            let mut lines = BufReader::new(stderr).lines();
            while let Ok(Some(_)) = lines.next_line().await {}
        });
        let mut raw = Self {
            stdin,
            rx,
            control,
            next: 0,
            methods: BTreeMap::new(),
        };
        let params =
            codex_proto::initialize_params("aichatrooms-live-m4", env!("CARGO_PKG_VERSION"));
        raw.call("initialize", params).await?;
        raw.write(&codex_proto::notification("initialized", json!({})))
            .await?;
        Ok(raw)
    }

    async fn write(&mut self, line: &str) -> Result<(), String> {
        let mut bytes = line.trim_end().as_bytes().to_vec();
        bytes.push(b'\n');
        self.stdin
            .write_all(&bytes)
            .await
            .map_err(|error| format!("cannot write to codex app-server: {error}"))
    }

    async fn call(&mut self, method: &str, params: Value) -> Result<Value, String> {
        let id = self.next;
        self.next += 1;
        self.write(&codex_proto::request(id, method, params))
            .await?;
        let deadline = Instant::now() + REPLY_LIMIT;
        loop {
            let left = deadline.saturating_duration_since(Instant::now());
            let value = tokio::time::timeout(left, self.rx.recv())
                .await
                .map_err(|_| format!("no reply to {method} in {REPLY_LIMIT:?}"))?
                .ok_or("codex app-server ended")?;
            self.note(&value);
            if value.get("method").is_none() && value["id"] == json!(id) {
                return match value.get("error") {
                    Some(error) => Err(format!("{method} error: {}", name_value(&error["code"]))),
                    None => Ok(value["result"].clone()),
                };
            }
        }
    }

    /// Counts the method name of a notification.
    fn note(&mut self, value: &Value) {
        if value.get("id").is_none()
            && let Some(method) = value.get("method").and_then(Value::as_str)
        {
            *self.methods.entry(method.to_owned()).or_default() += 1;
        }
    }

    /// Reads each line that came and counts its notification name.
    fn drain(&mut self) {
        while let Ok(value) = self.rx.try_recv() {
            self.note(&value);
        }
    }

    /// The route of `account/read` in this process.
    async fn route(&mut self) -> Result<String, String> {
        let result = self
            .call("account/read", codex_proto::account_read_params())
            .await?;
        Ok(format!(
            "{:?}",
            codex_proto::route_from_account_read(&result)
        ))
    }

    async fn stop(mut self) {
        let _ = self.stdin.shutdown().await;
        let exit = self.control.stop(Duration::from_secs(3)).await;
        println!("LIVE l5: the raw codex app-server stopped: {exit:?}");
    }
}

/// The live check L5 (design-m4 15.3): the API-key route with the key of the
/// owner. The steps:
///
/// 1. The keys come only from `ANTHROPIC_API_KEY` and `OPENAI_API_KEY` of the
///    run. The logins of the owner are hidden: `CLAUDE_CONFIG_DIR` and
///    `CODEX_HOME` are new empty folders. The test stores the OpenAI key in
///    that `CODEX_HOME` with `codex login --with-api-key` (on stdin).
/// 2. With the opt-in off (the default), no route: the start would fail.
/// 3. The opt-in on: one Claude turn (L5.1) and one Codex turn (L5.2), each
///    through the driver of the app, with its route check of each turn.
/// 4. The opt-in off: each start fails with the login error and spends
///    nothing (L5.3).
/// 5. The owner step: `codex login` (the subscription) in the throwaway
///    `CODEX_HOME` while a `codex app-server` that started on the key runs.
///    Does its `account/read` show the new login (L5.4)? No turn.
///
/// At the end the login folders are deleted, and no file of the run holds a
/// part of a key.
async fn group_l5(ctx: &Ctx) -> Result<(), String> {
    let keys = L5_KEYS.get().ok_or("the keys of L5 are not read")?;
    let claude_model = model_of(CLAUDE);
    let codex_model = model_of(CODEX);
    let mut l5 = L5::new(ctx).await?;
    println!(
        "LIVE l5: the throwaway login folder is {} (mode 700); the test deletes it at its end",
        l5.login
            .as_ref()
            .map(|login| login.path().display().to_string())
            .unwrap_or_default()
    );
    // The versions of the CLIs, for the L5 record (no rig runs with `l5`).
    let versions: BTreeMap<String, String> = l5
        .service
        .statuses()
        .into_iter()
        .filter_map(|status| match status.install {
            ProviderInstall::Installed { version, .. } => {
                Some((status.id.to_string(), version_number(&version)))
            }
            _ => None,
        })
        .collect();
    ctx.fact("l5", &format!("the CLI versions: {versions:?}"));
    ctx.shared.versions.lock().unwrap().extend(versions);
    let result = l5_steps(ctx, &l5, keys, &claude_model, &codex_model).await;
    l5.manager.stop_all(Duration::from_secs(3)).await;
    l5.bus.stop().await;
    l5.hub.shutdown().await;
    l5.store.close().await;
    // Before the delete of the login folder: no copy of a login may stay
    // in another store of the CLI (for example the Keychain).
    let logout = tokio::task::block_in_place(|| l5.logout());
    ctx.fact("l5", &logout);
    // The data folder of the run: the database and its WAL files, closed.
    let data_leaks = files_with_keys(&l5.data, keys);
    ctx.fact(
        "l5",
        &format!(
            "files of the data folder (database, WAL) with a part of a key: {}",
            if data_leaks.is_empty() {
                "none".to_owned()
            } else {
                format!("{data_leaks:?}")
            }
        ),
    );
    let login = l5.login.as_ref().map(|login| login.path().to_path_buf());
    drop(l5);
    if !data_leaks.is_empty() {
        return Err(format!(
            "the database of the run holds a part of a key: {data_leaks:?}"
        ));
    }
    if let Some(login) = login
        && login.exists()
    {
        return Err("the throwaway login folders are still on the disk".to_owned());
    }
    let leaks = files_with_keys(&ctx.temp, keys);
    ctx.fact(
        "l5",
        &format!(
            "the login folders are deleted; files of the run with a part of a key: {}",
            if leaks.is_empty() {
                "none".to_owned()
            } else {
                format!("{leaks:?}")
            }
        ),
    );
    if !leaks.is_empty() {
        return Err(format!("files of the run hold a part of a key: {leaks:?}"));
    }
    result
}

async fn l5_steps(
    ctx: &Ctx,
    l5: &L5,
    keys: &Keys,
    claude_model: &str,
    codex_model: &str,
) -> Result<(), String> {
    let claude_id = ai_chatrooms::model::ProviderId::from(CLAUDE);
    let codex_id = ai_chatrooms::model::ProviderId::from(CODEX);
    // Step 1: the logins are hidden.
    ctx.fact("l5", &format!("at the start: {}", l5.statuses_text()));
    for provider in [CLAUDE, CODEX] {
        let status = l5.status(provider)?;
        if status.credential == CredentialState::Subscription {
            return Err(format!(
                "the subscription login of {provider} is not hidden; the group stops before \
                 any turn"
            ));
        }
        if !status.missing_flags.is_empty() {
            return Err(format!(
                "{provider} lacks flags: {:?}",
                status.missing_flags
            ));
        }
    }
    let [_, openai_key] = keys.0.as_slice() else {
        return Err("L5 needs two keys".to_owned());
    };
    l5.codex_key_login(openai_key).await?;
    if let Err(why) = l5_codex_login_is_a_file(&l5.codex_home) {
        let text = l5_login_not_a_file_text(&why, &l5.codex_home);
        println!("\nLIVE l5 STOP: {text}\n");
        return Err(text);
    }
    ctx.fact(
        "l5",
        "the stored key is a file in the throwaway CODEX_HOME (auth.json)",
    );
    // The exit code and the shape of `codex login status` (no key, no
    // masked key): the next run shows what the parser of the app read.
    match ai_chatrooms::cli_env::service::run_check(
        l5.manager.as_ref() as &dyn ProcessSpawner,
        &codex_id,
        &l5.codex_cli,
        &["login", "status"],
        &l5.service.env(),
        REPLY_LIMIT,
    )
    .await
    {
        Ok(output) => {
            let mut text = String::from_utf8_lossy(&output.stdout).into_owned();
            text.push('\n');
            text.push_str(&String::from_utf8_lossy(&output.stderr));
            ctx.fact(
                "l5",
                &format!(
                    "codex login status after the key login: exit code {:?}; the shape of its \
                     output: {}",
                    output.exit.code,
                    text_shape(&text)
                ),
            );
        }
        Err(error) => ctx.fact(
            "l5",
            &format!("codex login status after the key login did not run: {error}"),
        ),
    }
    l5.service.refresh().await;
    ctx.fact(
        "l5",
        &format!("after the Codex key login: {}", l5.statuses_text()),
    );
    if l5.status(CODEX)?.credential != CredentialState::ApiKey {
        return Err("codex login status does not show the stored key".to_owned());
    }

    // Step 2: the opt-in is off.
    for id in [&claude_id, &codex_id] {
        match l5.service.ready(id).await {
            Ok(ready) => {
                return Err(format!(
                    "{id} is ready on {:?} with the opt-in off; the group stops",
                    ready.route
                ));
            }
            Err(error) => ctx.fact("l5", &format!("{id}, opt-in off: {error}")),
        }
    }

    // Step 3: the opt-in on, one turn of each CLI.
    l5.store
        .set_provider_settings(&l5_settings(true))
        .await
        .map_err(|error| format!("cannot write the settings: {error}"))?;
    l5.service.refresh().await;
    ctx.fact("l5", &format!("opt-in on: {}", l5.statuses_text()));
    for (provider, check, model) in [(CLAUDE, "L5.1", claude_model), (CODEX, "L5.2", codex_model)] {
        let before: BTreeSet<u32> = recordings(&ctx.record_dir("l5"))
            .iter()
            .map(|recording| recording.pid)
            .collect();
        let turn = l5.turn(ctx, provider, model).await;
        let lines: Vec<Value> = recordings(&ctx.record_dir("l5"))
            .into_iter()
            .filter(|recording| recording.provider == provider && !before.contains(&recording.pid))
            .flat_map(|recording| recording.lines)
            .filter_map(|line| serde_json::from_str(&line).ok())
            .collect();
        let facts = if provider == CLAUDE {
            l5_claude_facts(&lines)
        } else {
            l5_codex_facts(&lines)
        };
        ctx.trace(check, &facts);
        let turn = turn?;
        ctx.trace(&format!("{check} events"), &turn.briefs);
        if turn.started > 1 {
            return Err(format!(
                "{provider} started {} turns for one prompt; the group stops",
                turn.started
            ));
        }
        ctx.answer(
            check,
            &format!(
                "SessionReady route {:?}; the turn ended {:?}; the driver checked the route of \
                 the start and of the turn (a failed check ends the turn as Failed); facts in \
                 the trace",
                turn.route, turn.stop
            ),
        );
    }

    // Step 4: the opt-in off. Each start fails and starts no agent process.
    l5.store
        .set_provider_settings(&l5_settings(false))
        .await
        .map_err(|error| format!("cannot write the settings: {error}"))?;
    let live_before = l5.manager.live_children().len();
    let mut refused = Vec::new();
    for id in [&claude_id, &codex_id] {
        match l5.service.ready(id).await {
            Ok(ready) => {
                return Err(format!(
                    "{id} is ready on {:?} after the opt-in went off",
                    ready.route
                ));
            }
            Err(error) => refused.push(format!(
                "{id}: {:?}, the text names the setting: {}",
                error.member_error_kind(),
                yes_no(error.to_string().contains("Use my API key"))
            )),
        }
    }
    let live_after = l5.manager.live_children().len();
    l5_mark_claude_step();
    ctx.answer(
        "L5.3",
        &format!(
            "{}; agent processes before {live_before}, after {live_after}; real turns of the run \
             {} (no turn after the opt-in went off)",
            refused.join("; "),
            ctx.meter.total()
        ),
    );

    // Step 5: the owner step. No turn.
    let mut raw = RawCodex::start(l5).await?;
    l5.print_pids("the start of the raw codex app-server");
    let before = raw.route().await?;
    println!(
        "\nLIVE OWNER STEP (L5.4): in another terminal, run this command and log in with \
         ChatGPT:\n\n    CODEX_HOME='{}' codex login\n\nThe test waits up to {} minutes. It \
         spends no turn.\n",
        l5.codex_home.display(),
        L5_LOGIN_WAIT.as_secs() / 60
    );
    let deadline = Instant::now() + L5_LOGIN_WAIT;
    let factory = codex::factory::new_factory(
        ai_chatrooms::catalog::builtin_entry(CODEX)
            .map_err(|error| format!("the catalog: {error}"))?,
    );
    let mut logged_in = false;
    while Instant::now() < deadline {
        let state = factory
            .credential_state(
                &l5.codex_cli,
                &l5.service.env(),
                l5.manager.as_ref() as &dyn ProcessSpawner,
            )
            .await;
        if state == CredentialState::Subscription {
            logged_in = true;
            break;
        }
        raw.drain();
        tokio::time::sleep(L5_LOGIN_POLL).await;
    }
    if !logged_in {
        raw.stop().await;
        return Err(format!(
            "the owner step did not come in {} minutes",
            L5_LOGIN_WAIT.as_secs() / 60
        ));
    }
    // Give the process time to send a notification of the change.
    tokio::time::sleep(SETTLE).await;
    raw.drain();
    let after = raw.route().await?;
    raw.drain();
    let methods = raw.methods.clone();
    raw.stop().await;
    l5.service.refresh().await;
    l5_mark_claude_step();
    let reads_by_itself = before != after;
    ctx.answer(
        "L5.4",
        &format!(
            "account/read of the running app-server: before the login {before}, after the \
             login {after}; the running process reads a changed login by itself: {}; \
             `account/updated` came: {}; the notifications of the process: {methods:?}; a new \
             process sees the subscription ({}). The factory starts a new shared process at a \
             route change and after a login problem in either case (design-m4 6.3). When the \
             running process reads the change, the open item of design-m4 6.3 (a key stored \
             while members run) applies",
            yes_no(reads_by_itself),
            yes_no(methods.contains_key("account/updated")),
            l5.statuses_text()
        ),
    );
    Ok(())
}

// ---------------------------------------------------------------------------
// The tests
// ---------------------------------------------------------------------------

/// The recorded stdout lines of a fixture of this repository.
fn fixture_lines(path: &str) -> Vec<Value> {
    let file = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("tests")
        .join("fixtures")
        .join(path);
    std::fs::read_to_string(&file)
        .unwrap_or_else(|error| panic!("{}: {error}", file.display()))
        .lines()
        .filter(|line| !line.trim().is_empty())
        .map(|line| serde_json::from_str(line).unwrap())
        .collect()
}

/// The new guards of `l5` with a stand-in for `codex` (no real CLI, no
/// key; CI runs this test): the check that the login is a file in the
/// throwaway `CODEX_HOME`, the best-effort `codex logout`, and the guard of
/// `~/.claude.json`.
#[test]
fn m4_checks_0_the_l5_guards_with_a_fake_codex() {
    let dir = tempfile::tempdir().unwrap();
    let home = dir.path().join("codex-home");
    std::fs::create_dir_all(&home).unwrap();

    // The login is a file: no file, an empty file, a link and a folder are
    // refused; a regular file with content passes.
    let error = l5_codex_login_is_a_file(&home).unwrap_err();
    assert!(error.contains("did not write auth.json"), "{error}");
    let text = l5_login_not_a_file_text(&error, &home);
    assert!(text.contains("stops before any turn"), "{text}");
    assert!(
        text.contains(&format!("CODEX_HOME='{}' codex logout", home.display())),
        "{text}"
    );
    std::fs::write(home.join(L5_CODEX_LOGIN_FILE), "").unwrap();
    assert!(l5_codex_login_is_a_file(&home).is_err());
    std::fs::remove_file(home.join(L5_CODEX_LOGIN_FILE)).unwrap();
    std::fs::write(dir.path().join("elsewhere"), "{}").unwrap();
    // Windows makes a symbolic link only in the developer mode.
    match ai_chatrooms::process::platform::symlink(
        &dir.path().join("elsewhere"),
        &home.join(L5_CODEX_LOGIN_FILE),
    ) {
        Ok(()) => {
            assert!(l5_codex_login_is_a_file(&home).is_err());
            std::fs::remove_file(home.join(L5_CODEX_LOGIN_FILE)).unwrap();
        }
        Err(error) if !ai_chatrooms::process::platform::UNIX_PATHS => {
            eprintln!("skipped: the system cannot make a symbolic link ({error})");
        }
        Err(error) => panic!("cannot make a symbolic link: {error}"),
    }
    std::fs::create_dir(home.join(L5_CODEX_LOGIN_FILE)).unwrap();
    assert!(l5_codex_login_is_a_file(&home).is_err());
    std::fs::remove_dir(home.join(L5_CODEX_LOGIN_FILE)).unwrap();
    std::fs::write(home.join(L5_CODEX_LOGIN_FILE), "{}").unwrap();
    l5_codex_login_is_a_file(&home).unwrap();

    // `codex logout`: the stand-in records its argument, its CODEX_HOME and
    // whether a key variable reached it (it must not).
    let marker = dir.path().join("marker");
    let fake = dir.path().join("codex");
    std::fs::write(
        &fake,
        format!(
            "#!/bin/sh\nprintf '%s|%s|%s%s\\n' \"$1\" \"$CODEX_HOME\" \"${{ANTHROPIC_API_KEY:+key}}\" \
             \"${{OPENAI_API_KEY:+key}}\" > '{}'\nexit 0\n",
            marker.display()
        ),
    )
    .unwrap();
    ai_chatrooms::process::platform::set_mode(&fake, 0o700).unwrap();
    let env = [(OsString::from("PATH"), OsString::from("/usr/bin:/bin"))];
    let outcome = l5_codex_logout(&fake, &home, env.clone(), Duration::from_secs(10));
    assert_eq!(outcome, "codex logout: exit code Some(0)");
    assert_eq!(
        std::fs::read_to_string(&marker).unwrap().trim_end(),
        format!("logout|{}|", home.display())
    );
    // A stand-in that hangs is stopped at the limit.
    let hang = dir.path().join("codex-hang");
    std::fs::write(&hang, "#!/bin/sh\nexec sleep 30\n").unwrap();
    ai_chatrooms::process::platform::set_mode(&hang, 0o700).unwrap();
    let start = Instant::now();
    let outcome = l5_codex_logout(&hang, &home, env.clone(), Duration::from_millis(300));
    assert!(outcome.contains("did not end"), "{outcome}");
    assert!(start.elapsed() < Duration::from_secs(10));
    // A CLI that is not there.
    let outcome = l5_codex_logout(
        &dir.path().join("absent"),
        &home,
        env,
        Duration::from_secs(1),
    );
    assert!(outcome.contains("did not start"), "{outcome}");

    // The shape of a CLI text keeps no key and no masked key.
    let fake_key = "sk-INVALID-l5-shape-0123456789";
    let shape = text_shape(&format!(
        "API key configured - sk-INVAL***789\nAuthentication is checked when you send a request.\n\
         Account email: someone@example.invalid\nKey: {fake_key}\n"
    ));
    assert_eq!(
        shape,
        "API key configured - <x> | Authentication is checked when you send a request. | \
         Account email: <x> | Key: <x>"
    );
    assert!(!shape.contains("INVAL") && !shape.contains('@'), "{shape}");
    // A name in plain letters does not stay.
    assert_eq!(
        text_shape("Logged in using ChatGPT as Jane Example of Acme\n"),
        "Logged in using ChatGPT <x> <x> <x> of <x>"
    );

    // The error kind of Codex and of Claude: names, statuses and shapes only.
    assert_eq!(
        codex_error_kind(&json!("usageLimitExceeded")),
        "\"usageLimitExceeded\""
    );
    assert_eq!(
        codex_error_kind(&json!({"httpConnectionFailed": {"httpStatusCode": 401}})),
        "\"httpConnectionFailed\" (HTTP 401)"
    );
    let facts = l5_codex_facts(&[json!({"method": "error", "params": {
        "error": {"message": "Quota exceeded. Check your plan and billing details.",
                  "codexErrorInfo": "usageLimitExceeded"},
        "willRetry": false}})]);
    assert_eq!(
        facts[0],
        "error: codexErrorInfo \"usageLimitExceeded\", willRetry false, text \"Quota exceeded. \
         Check your plan and billing details.\""
    );
    let facts = l5_claude_facts(&[json!({"type": "assistant", "is_api_error_message": true,
        "error": "billing_error", "api_error_status": 400,
        "api_error_type": "invalid_request_error",
        "message": {"content": [{"type": "text", "text": "Credit balance is too low"}]}})]);
    assert_eq!(
        facts[0],
        "API error message: error \"billing_error\", api_error_status 400, api_error_type \
         \"invalid_request_error\", text \"Credit balance is too low\""
    );

    // The guard of ~/.claude.json compares the size and the modification
    // time only.
    let now = std::time::SystemTime::now();
    let (changed, text) = l5_claude_json_text(Some((10, now)), Some((10, now)), Some(now));
    assert!(!changed && !text.contains("WARNING"), "{text}");
    for after in [
        Some((11, now)),
        Some((10, now + Duration::from_secs(1))),
        None,
    ] {
        let (changed, text) = l5_claude_json_text(Some((10, now)), after, Some(now));
        assert!(changed && text.starts_with("WARNING"), "{text}");
        assert!(text.contains("A CLI of the run can have written"), "{text}");
    }
    // A change long after the last Claude step names the time and the other
    // writers, and is still a warning.
    let later = now + Duration::from_secs(300);
    let (changed, text) = l5_claude_json_text(Some((10, now)), Some((11, later)), Some(now));
    assert!(changed && text.starts_with("WARNING"), "{text}");
    assert!(text.contains("300 s after the last l5 step"), "{text}");
    let (_, text) = l5_claude_json_text(Some((10, now)), Some((11, later)), None);
    assert!(text.contains("A CLI of the run can have written"), "{text}");
    assert!(!l5_claude_json_text(None, None, None).0);
}

/// The helpers with no process and no CLI (CI runs this test). The trace
/// and lifecycle helpers replay recorded steer runs of #5 and #10.
#[test]
fn m4_checks_0_the_helpers_with_no_process() {
    // The plan: at most 7 real turns and 1 compaction step for each group
    // together.
    // The subscription groups (not `l5`, which runs alone on the key).
    let turns: usize = GROUPS
        .iter()
        .filter(|(group, ..)| *group != "l5")
        .map(|(_, _, turns, _)| turns)
        .sum();
    let compactions: usize = GROUPS.iter().map(|(_, _, _, c)| c).sum();
    assert!(turns <= TURN_CAP, "{turns}");
    assert!(compactions <= COMPACTION_CAP, "{compactions}");
    assert_eq!(plan_of("l5"), (L5_TURN_CAP, 0));
    assert_eq!(L5_TURN_CAP, 2);
    // The group filter.
    assert_eq!(chosen_groups(None).unwrap(), vec!["l1", "l2", "l5"]);
    assert_eq!(chosen_groups(Some("l2")).unwrap(), vec!["l2"]);
    assert_eq!(chosen_groups(Some("l2,l1")).unwrap(), vec!["l1", "l2"]);
    assert!(chosen_groups(Some("")).is_err());
    assert!(chosen_groups(Some("L1")).is_err());
    // `l5` runs only when it is named, and alone.
    let run = |value: Option<&str>| run_groups(value.map(std::ffi::OsStr::new));
    assert_eq!(run(None).unwrap(), vec!["l1", "l2"]);
    assert_eq!(run(Some("l5")).unwrap(), vec!["l5"]);
    assert_eq!(run(Some("l1,l2")).unwrap(), vec!["l1", "l2"]);
    assert!(run(Some("l1,l5")).is_err());
    assert!(run(Some("l5,l2")).is_err());
    assert!(!uses(&["l5"], CLAUDE_GROUPS) && !uses(&["l5"], CODEX_GROUPS));

    // L5: the keys come only from their variables; an error names the
    // variable and never a value.
    let fake = "sk-INVALID-l5-test-key-0123456789";
    assert_eq!(l5_key("K", Some(fake.into())).unwrap(), fake);
    assert_eq!(
        l5_key("K", Some(format!("  {fake}\n").into())).unwrap(),
        fake
    );
    for bad in [
        None,
        Some(""),
        Some("short"),
        Some("sk-INVALID with space 0123"),
    ] {
        let error = l5_key("K", bad.map(Into::into)).unwrap_err();
        assert!(error.contains('K'), "{error}");
        assert!(!error.contains("INVALID"), "{error}");
    }
    let keys = Keys(vec![fake.to_owned()]);
    assert_eq!(format!("{keys:?}"), "Keys(1)");
    assert_eq!(key_parts(fake).len(), fake.len() - 16 + 2);
    // The leak check finds a whole key and a part of one, in a sub-folder.
    let scan = tempfile::tempdir().unwrap();
    std::fs::create_dir_all(scan.path().join("a/b")).unwrap();
    std::fs::write(scan.path().join("clean.txt"), "nothing").unwrap();
    assert!(files_with_keys(scan.path(), &keys).is_empty());
    std::fs::write(scan.path().join("a/b/cut.log"), &fake[5..25]).unwrap();
    std::fs::write(scan.path().join("a/whole.json"), fake).unwrap();
    assert_eq!(
        files_with_keys(scan.path(), &keys),
        vec!["a/b/cut.log".to_owned(), "a/whole.json".to_owned()]
    );
    // The facts of L5 hold names and forms, never an account fact.
    let lines = [
        json!({"type": "control_response", "response": {"response": {"account": {
            "apiProvider": "firstParty", "apiKeySource": "ANTHROPIC_API_KEY",
            "tokenSource": "claude.ai", "email": "fake.person@example.com"}}}}),
        json!({"type": "system", "subtype": "init", "apiKeySource": "ANTHROPIC_API_KEY",
            "served_by_anthropic": true}),
        json!({"type": "rate_limit_event", "rate_limit_info": {"status": "allowed",
            "resetsAt": 1797000000, "organization": "fake-org-1234"}}),
        json!({"type": "result", "subtype": "success", "is_error": false,
            "terminal_reason": "completed", "total_cost_usd": 0.0012,
            "modelUsage": {"m": {"provider": "firstParty", "costBasis": "list"}}}),
    ];
    let facts = l5_claude_facts(&lines).join("\n");
    for fact in [
        "apiKeySource \"ANTHROPIC_API_KEY\"",
        "subscriptionType present: no",
        "served_by_anthropic true",
        "status \"allowed\"",
        "terminal_reason \"completed\"",
        "costBasis \"list\"",
    ] {
        assert!(facts.contains(fact), "{fact}: {facts}");
    }
    for secret in ["fake.person", "fake-org-1234", "1797000000"] {
        assert!(!facts.contains(secret), "{secret}: {facts}");
    }
    let lines = [
        json!({"id": 1, "result": {"account": {"type": "apiKey"}, "requiresOpenaiAuth": true}}),
        json!({"id": 2, "result": {"thread": {"id": "t", "modelProvider": "openai"}}}),
        json!({"method": "account/rateLimits/updated", "params": {"rateLimits": {
            "primary": {"usedPercent": 3, "resetsAt": 1797000000}, "planType": "PLAN"}}}),
        json!({"method": "turn/completed", "params": {"turn": {"status": "completed",
            "error": null}}}),
    ];
    let facts = l5_codex_facts(&lines).join("\n");
    for fact in [
        "Ok(ApiKey)",
        "modelProvider \"openai\"",
        "status \"completed\"",
        "notifications: 1",
    ] {
        assert!(facts.contains(fact), "{fact}: {facts}");
    }
    for secret in ["PLAN", "1797000000"] {
        assert!(!facts.contains(secret), "{secret}: {facts}");
    }
    assert!(uses(&["l1"], CLAUDE_GROUPS) && !uses(&["l1"], CODEX_GROUPS));
    assert!(uses(&["l2"], CODEX_GROUPS) && !uses(&["l2"], CLAUDE_GROUPS));
    for (group, checks, ..) in GROUPS {
        assert_eq!(checks_of(group), *checks);
    }

    // The meter: the plan of a group and the cap of the run.
    let meter = Meter::new();
    for _ in 0..3 {
        meter.take("l1").unwrap();
    }
    assert!(meter.take("l1").is_err(), "over the plan of l1");
    meter.take_compaction("l2").unwrap();
    assert!(meter.take_compaction("l2").is_err());
    assert!(meter.take_compaction("l1").is_err());
    for _ in 0..3 {
        meter.take("l2").unwrap();
    }
    assert!(!meter.add_unplanned("l2"), "7 is the cap, not over it");
    assert!(meter.add_unplanned("l2"), "8 is over the cap");
    assert!(meter.take("l2").is_err());
    assert!(meter.summary().contains("total 8 of the cap 7"));

    // The commands of L1: only the planned texts, with either quote form.
    for (n, command) in L1_COMMANDS.iter().enumerate() {
        assert_eq!(l1_command("Bash", &json!({"command": command})), Some(n));
        let doubled = command.replace('\'', "\"");
        assert_eq!(l1_command("Bash", &json!({"command": doubled})), Some(n));
        assert_eq!(
            l1_command("Bash", &json!({"command": format!("{command}; rm -rf x")})),
            None
        );
        assert_eq!(l1_command("Read", &json!({"command": command})), None);
    }
    assert!(L1_TURN_A.contains(L1_COMMANDS[0]) && L1_TURN_A.contains(L1_COMMANDS[1]));

    // Claude: the steer at a tool boundary of #5 (2.1.335, `steer-tool`).
    let log = fixture_lines("claude-2.1.335/turn-control/steer-tool/stdout.jsonl");
    let stdin = fixture_lines("claude-2.1.335/turn-control/steer-tool/stdin.jsonl");
    let prompt = stdin[0]["uuid"].as_str().unwrap().to_owned();
    let steer = stdin[1]["uuid"].as_str().unwrap().to_owned();
    let labels: BTreeMap<String, String> = [
        (prompt.clone(), "prompt".to_owned()),
        (steer.clone(), "steer".to_owned()),
    ]
    .into_iter()
    .collect();
    assert_eq!(lifecycle(&log, &steer), ["queued", "started", "completed"]);
    assert_eq!(lifecycle(&log, &prompt), ["queued", "started", "completed"]);
    let results = result_indexes(&log);
    assert_eq!(results.len(), 1);
    assert!(lifecycle_at(&log, &steer, "started").unwrap() < results[0]);
    assert!(lifecycle_at(&log, &steer, "completed").unwrap() < results[0]);
    assert!(lifecycle_at(&log, &prompt, "completed").unwrap() > results[0]);
    assert_eq!(inits(&log).len(), 1);
    let trace = claude_trace(&log, &labels);
    assert!(
        trace.contains(&"command_lifecycle started steer".to_owned()),
        "{trace:?}"
    );
    let last = trace
        .iter()
        .rposition(|line| line.starts_with("result "))
        .unwrap();
    assert_eq!(
        trace[last],
        "result success/completed/is_error=false num_turns=3 user_message_uuids=[prompt, steer]"
    );
    assert!(
        trace
            .iter()
            .any(|line| line.starts_with("tool_result is_error="))
    );
    assert_eq!(trace[2], "system/init user_message_uuids=[prompt]");
    // No body: a trace line never holds the text of a message.
    assert!(trace.iter().all(|line| !line.contains("pineapple")));

    // Claude: the held steer of #5 (`steer-text`): a second init and result.
    let log = fixture_lines("claude-2.1.335/turn-control/steer-text/stdout.jsonl");
    let stdin = fixture_lines("claude-2.1.335/turn-control/steer-text/stdin.jsonl");
    let held = stdin[1]["uuid"].as_str().unwrap();
    let results = result_indexes(&log);
    assert_eq!(results.len(), 2);
    assert!(lifecycle_at(&log, held, "started").unwrap() > results[0]);
    assert!(inits(&log).iter().any(|init| {
        strings(&init["user_message_uuids"])
            .iter()
            .any(|id| id == held)
    }));
    assert!(log.iter().any(is_text_delta));

    // Claude: the interrupt with `cancel_queued` of #5 (`interrupt-queued`).
    let log = fixture_lines("claude-2.1.335/turn-control/interrupt-queued/stdout.jsonl");
    let stdin = fixture_lines("claude-2.1.335/turn-control/interrupt-queued/stdin.jsonl");
    let waiting = stdin[1]["uuid"].as_str().unwrap().to_owned();
    assert_eq!(lifecycle(&log, &waiting), ["queued", "cancelled"]);
    let labels: BTreeMap<String, String> = [(waiting.clone(), "waiting".to_owned())]
        .into_iter()
        .collect();
    let trace = claude_trace(&log, &labels);
    assert!(
        trace
            .iter()
            .any(|line| line == "control_response success cancelled=[waiting] still_queued=[]"),
        "{trace:?}"
    );

    // Codex: the steer of #10 (0.158.0, `app-server-steer`).
    let log = fixture_lines("codex-0.158.0/app-server-steer/stdout.jsonl");
    let turn = log
        .iter()
        .find(|value| value["method"] == "turn/started")
        .map(|value| text_at(&value["params"], "/turn/id").to_owned())
        .unwrap();
    let items = user_items(&log, &turn);
    assert_eq!(items.len(), 2, "{items:?}");
    assert!(items.iter().all(|(client, _)| client.is_null()));
    let texts = [("steer", items[1].1.as_str())];
    let trace = codex_trace(&log, &turn, &texts);
    assert_eq!(trace[0], "turn/started");
    assert!(
        trace
            .iter()
            .any(|line| line == "item/completed userMessage steer clientId=null"),
        "{trace:?}"
    );
    assert!(
        trace
            .last()
            .unwrap()
            .starts_with("turn/completed status=completed")
    );
    assert!(!agent_text(&log, &turn).is_empty());

    // `thread/read` with turns.
    let read = json!({"thread": {"turns": [
        {"id": "t1", "status": "interrupted", "items": [
            {"type": "userMessage", "content": [{"type": "text", "text": "a"}]},
            {"type": "commandExecution"},
            {"type": "userMessage", "content": [{"type": "text", "text": "b"}]}
        ]},
        {"id": "t2", "status": "completed", "items": []}
    ]}});
    assert_eq!(
        thread_user_texts(&read),
        vec![
            (
                "t1".to_owned(),
                "interrupted".to_owned(),
                vec!["a".to_owned(), "b".to_owned()]
            ),
            ("t2".to_owned(), "completed".to_owned(), vec![])
        ]
    );
    assert!(thread_user_texts(&json!({})).is_empty());

    // The facts of the #315 recordings that design-m4 7.3 rests on. A new
    // scrub of a fixture must keep them.
    l1_recording_facts();
    l2_recording_facts();
}

/// L1 (`claude-2.1.341/turn-control/steer-l1`): the lifecycle of each
/// input, the interrupt reply and the `result` lines.
fn l1_recording_facts() {
    let log = fixture_lines("claude-2.1.341/turn-control/steer-l1/stdout.jsonl");
    let stdin = fixture_lines("claude-2.1.341/turn-control/steer-l1/stdin.jsonl");
    let users: Vec<String> = stdin
        .iter()
        .filter(|line| line["type"] == "user")
        .map(|line| line["uuid"].as_str().unwrap().to_owned())
        .collect();
    let [prompt_a, one, two, three, prompt_b, four] = users.as_slice() else {
        panic!("six user lines: {users:?}");
    };
    // L1.1, L1.2: both steers start at the boundary of command 1.
    for steer in [one, two] {
        let started = lifecycle_at(&log, steer, "started").unwrap();
        assert!(started > tool_use_at(&log, 0).unwrap());
        assert!(started < tool_use_at(&log, 1).unwrap());
        // L1.3: a started steer of an interrupted turn ends `cancelled`.
        assert_eq!(lifecycle(&log, steer), ["queued", "started", "cancelled"]);
    }
    assert_eq!(
        lifecycle(&log, prompt_a),
        ["queued", "started", "cancelled"]
    );
    // L1.3: the waiting steer: `cancelled` with no `started`, and only it in
    // the `cancelled` list of the reply.
    assert_eq!(lifecycle(&log, three), ["queued", "cancelled"]);
    let reply = log
        .iter()
        .find(|line| text_at(line, "/response/request_id") == "l1-interrupt")
        .unwrap();
    assert_eq!(
        strings(&reply["response"]["response"]["cancelled"]),
        std::slice::from_ref(three)
    );
    assert!(strings(&reply["response"]["response"]["still_queued"]).is_empty());
    let results = result_indexes(&log);
    assert_eq!(results.len(), 3);
    let first = &log[results[0]];
    assert_eq!(text_at(first, "/subtype"), "error_during_execution");
    assert_eq!(text_at(first, "/terminal_reason"), "aborted_tools");
    assert_eq!(
        strings(&first["user_message_uuids"]),
        [prompt_a.clone(), one.clone(), two.clone()]
    );
    // L1.4: the held steer starts after the result of turn B, with a new
    // init that lists it.
    assert_eq!(
        lifecycle(&log, prompt_b),
        ["queued", "started", "completed"]
    );
    assert_eq!(lifecycle(&log, four), ["queued", "started", "completed"]);
    assert!(lifecycle_at(&log, four, "started").unwrap() > results[1]);
    assert_eq!(
        strings(&log[results[1]]["user_message_uuids"]),
        std::slice::from_ref(prompt_b)
    );
    assert_eq!(
        strings(&log[results[2]]["user_message_uuids"]),
        std::slice::from_ref(four)
    );
    assert!(
        inits(&log)
            .iter()
            .any(|init| strings(&init["user_message_uuids"]) == std::slice::from_ref(four))
    );
}

/// L2 (`codex-0.177.4/turn-control`): `clientId`, the interrupted turn and
/// the compaction error.
fn l2_recording_facts() {
    let log = fixture_lines("codex-0.177.4/turn-control/stdout.jsonl");
    let turns: Vec<String> = log
        .iter()
        .filter(|line| line["method"] == "turn/started")
        .map(|line| text_at(&line["params"], "/turn/id").to_owned())
        .collect();
    let [turn_d, turn_e, turn_f, compaction] = turns.as_slice() else {
        panic!("four turns: {turns:?}");
    };
    let client_ids = |turn: &str| -> Vec<Value> {
        user_items(&log, turn)
            .into_iter()
            .map(|(client, _)| client)
            .collect()
    };
    // L2.1, L2.2: each steer item carries its `clientUserMessageId`.
    assert_eq!(
        client_ids(turn_d),
        [
            Value::Null,
            json!(L2_CLIENT_IDS[0]),
            json!(L2_CLIENT_IDS[1])
        ]
    );
    assert_eq!(client_ids(turn_f), [Value::Null]);
    // L2.3: the item of the steer comes before the end of the interrupted
    // turn.
    assert_eq!(client_ids(turn_e), [Value::Null, json!(L2_CLIENT_IDS[2])]);
    let end_e = log
        .iter()
        .find(|line| {
            line["method"] == "turn/completed" && text_at(&line["params"], "/turn/id") == turn_e
        })
        .unwrap();
    assert_eq!(text_at(&end_e["params"], "/turn/status"), "interrupted");
    // L2.2: the steer items come while the first command still runs.
    let at = |matches: &dyn Fn(&Value) -> bool| log.iter().position(matches).unwrap();
    let steer_item = at(&|line| {
        line["method"] == "item/started" && line["params"]["item"]["clientId"] == L2_CLIENT_IDS[0]
    });
    let command_end = at(&|line| {
        line["method"] == "item/completed"
            && text_at(&line["params"], "/turnId") == turn_d
            && text_at(&line["params"], "/item/type") == "commandExecution"
    });
    assert!(steer_item < command_end);
    // L2.4: the steer into the compaction turn gets `activeTurnNotSteerable`.
    let error = log.iter().find_map(|line| line.get("error")).unwrap();
    assert_eq!(error["code"], -32600);
    assert_eq!(
        error["data"]["codexErrorInfo"]["activeTurnNotSteerable"]["turnKind"],
        "compact"
    );
    assert!(client_ids(compaction).is_empty());
}

/// The live checks L1 and L2 (issue #315).
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn m4_checks_l1_l2() {
    const TEST: &str = "m4_checks_l1_l2";
    if !live(TEST) {
        return;
    }
    let groups = run_groups(std::env::var_os(GROUPS_VAR).as_deref())
        .unwrap_or_else(|error| panic!("{error}"));
    if groups.contains(&"l5") {
        // Before any process: the keys of the owner and the models. The
        // test never prints a key; an error names only the variable.
        let keys = [L5_CLAUDE_KEY_VAR, L5_CODEX_KEY_VAR].map(|var| {
            l5_key(var, std::env::var_os(var)).unwrap_or_else(|error| panic!("{error}"))
        });
        let _ = (model_of(CLAUDE), model_of(CODEX));
        let _ = L5_KEYS.set(Keys(keys.into()));
        let _ = L5_CLAUDE_JSON.set(l5_claude_json_stamp());
        println!(
            "LIVE {TEST}: the group l5 spends at most {L5_TURN_CAP} real turns on the API keys \
             of the owner, and needs the owner for one step"
        );
    }
    println!(
        "LIVE {TEST}: the groups {groups:?}, at most {TURN_CAP} real turns and {COMPACTION_CAP} \
         compaction step"
    );
    let claude_model = uses(&groups, CLAUDE_GROUPS).then(|| model_of(CLAUDE));
    let codex_model = uses(&groups, CODEX_GROUPS).then(|| model_of(CODEX));
    let _one = one_at_a_time(TEST);
    result_heading(TEST);
    let settings = SettingsFiles::snapshot();
    let state = SettingsFiles::snapshot_of(STATE_FILES);
    let temp = tempfile::Builder::new()
        .prefix("aichatrooms-live-m4-")
        .tempdir()
        .unwrap();
    let temp_path = ai_chatrooms::process::platform::canonicalize(temp.path()).unwrap();
    let repo_root = Path::new(env!("CARGO_MANIFEST_DIR")).parent().unwrap();
    assert!(
        !temp_path.starts_with(ai_chatrooms::process::platform::canonicalize(repo_root).unwrap()),
        "the check directories must be outside the repository"
    );
    let _ = CEILING.set(vec![temp.path().to_path_buf(), temp_path.clone()]);
    let shared = Arc::new(Shared::default());
    let out = OutGuard::new(Arc::clone(&shared), temp.path());

    let claude = match claude_model {
        Some(model) => {
            let rig = Rig::new(
                claude::factory::new_factory(
                    ai_chatrooms::catalog::builtin_entry(claude::factory::PROVIDER_ID).unwrap(),
                ),
                CLAUDE_GROUPS,
                &[],
            )
            .await;
            check_model(&rig, "l1", &model).await;
            Some((rig, model))
        }
        None => None,
    };
    let codex = match codex_model {
        Some(model) => {
            let rig = Rig::new(
                codex::factory::new_factory(
                    ai_chatrooms::catalog::builtin_entry(codex::factory::PROVIDER_ID).unwrap(),
                ),
                CODEX_GROUPS,
                &[],
            )
            .await;
            check_model(&rig, "l2", &model).await;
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
            "versions {versions:?}; models: {}; effort low; {}; the groups {groups:?}; the cap \
             {TURN_CAP} real turns and {COMPACTION_CAP} compaction step",
            models.join(", "),
            if groups.contains(&"l5") {
                "l5: the API-key route with the logins of the owner hidden, at most 2 turns"
            } else {
                "the subscription login, no route variable"
            }
        ),
    );

    let ctx = Ctx {
        claude,
        codex,
        temp: temp_path,
        meter: Meter::new(),
        answered: Mutex::new(BTreeSet::new()),
        shared: Arc::clone(&shared),
        settings: SettingsFiles::snapshot(),
        deadline: Instant::now() + RUN_LIMIT,
        count: AtomicUsize::new(0),
    };

    let mut stopped: Option<String> = None;
    for (group, checks, ..) in GROUPS {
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
        run_group(&ctx, group).await;
        if let Err(reason) = ctx.safe_to_go_on(group).await {
            println!("LIVE {TEST}: not safe to go on: {reason}");
            stopped = Some(reason);
        }
    }
    result(&format!("{TEST_DIR} turns"), &ctx.meter.summary());
    // L5: each file of the run (the data folder, the work folder, the
    // records), also after a time limit of the group. The login folder is
    // not below it: it holds the stored key by design, and the group deletes
    // it.
    let run_key_hits = L5_KEYS.get().map(|keys| files_with_keys(temp.path(), keys));

    let Ctx { claude, codex, .. } = ctx;
    if let Some((rig, _)) = claude {
        rig.finish(&format!("{TEST} (claude rig)")).await;
    }
    if let Some((rig, _)) = codex {
        rig.finish(&format!("{TEST} (codex rig)")).await;
    }
    let (summaries, log_token_lines) = out.finish();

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
    if let Some(before) = L5_CLAUDE_JSON.get() {
        let claude_last = L5_CLAUDE_LAST.lock().ok().and_then(|last| *last);
        let (changed, text) = l5_claude_json_text(*before, l5_claude_json_stamp(), claude_last);
        if changed {
            println!("\n!!!!!!!!!! LIVE {TEST}: {text} !!!!!!!!!!\n");
        }
        result(&format!("{TEST_DIR} l5 guard of ~/.claude.json"), &text);
    }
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
    if let Some(hits) = run_key_hits {
        result(
            &format!("{TEST_DIR} keys of l5 in the files of the run"),
            &if hits.is_empty() {
                "no file of the run (database, WAL, work folder, records) holds a part of a key"
                    .to_owned()
            } else {
                format!("files with a part of a key: {hits:?}")
            },
        );
        assert!(
            hits.is_empty(),
            "the files of the run hold a part of a key: {hits:?}"
        );
    }
    if let Some(keys) = L5_KEYS.get() {
        let hits = files_with_keys(live_common::record::out_dir(), keys);
        result(
            &format!("{TEST_DIR} keys of l5"),
            &if hits.is_empty() {
                "no file of the output folder holds a part of a key".to_owned()
            } else {
                format!("files with a part of a key: {hits:?}")
            },
        );
        assert!(
            hits.is_empty(),
            "the output folder holds a part of a key: {hits:?}"
        );
    }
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
