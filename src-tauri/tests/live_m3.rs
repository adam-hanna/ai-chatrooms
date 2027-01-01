//! The live test of M3 (issue #285; PRD 13, M3 "done when";
//! `docs/design-m3.md`, section 14.2, and decision 9 of section 17).
//!
//! The test runs the real core with the real `claude` and `codex` CLIs. It
//! runs only when `AICHATROOMS_LIVE_TESTS=1`, with the CLIs logged in on the
//! subscription, one test at a time (`--test-threads=1`), and only with the
//! approval of the owner. Without the variable it prints "skipped" and
//! starts no process. `docs/drivers.md`, "The M3 live test (#285)", gives
//! the run commands and the owner step.
//!
//! The groups, in the order of the run (`AICHATROOMS_LIVE_M3_TEST_GROUPS`
//! selects them, a comma list; only an absent variable runs each group):
//!
//! | Group | What | Real turns |
//! | --- | --- | --- |
//! | (room) | The room with the Claude agent `asker` (Ask); its first turn | 1 |
//! | `adopt` | Adopt the Claude session and the Codex session of the owner step (from the session list of the folder; before any turn, the first prompt of each holds the code word of the owner step); each answers a question that needs its earlier context; the trust of the adopted Codex thread (#293) | 4 |
//! | `context` | Compact one Claude agent (a keep text with a line break, #293) and one Codex agent; the context is smaller; each states its name and its role and quotes rules 1, 2 and 4 word for word; the Claude window after a compaction (#293) | 2 compaction steps and 2 turns (and 1 first turn of `builder` when `adopt` does not run) |
//! | `approvals` | The Codex agent `builder` (role `maintainer`; Edit in worktree, worktree on). A request of `asker` blocks only `asker`: `builder` edits and commits while it waits (a commit asks with the no-sandbox note). Allow once, Always allow and its rule, Deny with a reason, Stop turn while a request waits | 5 (with the first turn of `builder`) |
//! | `handoff` | Restart with handoff of `asker`: the note, the new session, the answer to "what was your last task?" | 3 (4 when `approvals` does not run) |
//! | `stop` | Stop turn of `asker` directly after the start of its turn (#293), and of `builder` after its first tool call | 2 (and 1 first turn of `builder` when needed) |
//! | `edit` | Edit of the model and the preset of `asker` and of the effort and the preset of `builder`; the next turn runs with them; the Claude window after `set_model` (#293) | 2 (and 1 first turn of `builder` when needed) |
//!
//! The hard cap of a run is the sum of the plan of the chosen groups and
//! [`MARGIN`] (22 for a full run). The test counts each turn row of the core
//! and each compaction step. Before each step it reserves the turns of the
//! step, and it refuses a step that would pass the cap of the run or the
//! plan of its group. The check of each wait (each 0.5 s) closes the room
//! when the count passes the cap: that is the stop of the cap. The room
//! turn budget is a second stop for the delivery turns only (the hub counts
//! no first turn, no handoff turn and no compaction step): the planned
//! delivery turns and [`MARGIN`] (14 for a full run). The test prints the
//! count of each group.
//!
//! A step that the agents do not do as planned (no planned request, a turn
//! that ends before the stop, a wait over its limit, a failed handoff) ends
//! its group with "not answered in this run: <cause>": the test waits until
//! each agent is idle (it denies each open request), and the next groups
//! run. A compaction that fails or that does not make a short context
//! smaller is "not answered" and not a failure. Only an unsafe state stops
//! the run (the cap, the time limit of the run, a member in `error`, a
//! failed delivery, a room that is not running): the test closes the room,
//! and the next groups get "not run".
//!
//! The group `adopt` needs the owner step (decision 9): one session in the
//! interactive `claude` and one in the interactive `codex`, in a new
//! throwaway git folder, with the prompts of `docs/drivers.md`. The test
//! reads the folder and the two session IDs from
//! `AICHATROOMS_LIVE_ADOPT_DIR`, `AICHATROOMS_LIVE_ADOPT_CLAUDE_SESSION` and
//! `AICHATROOMS_LIVE_ADOPT_CODEX_SESSION`. With none of them, the group
//! gets "not run: needs the owner step" and the other groups run. The room
//! of the run then uses that folder as its repository: the adopted sessions
//! are in its session list. The scrub replaces the two IDs in each output
//! file.
//!
//! Safety rules (as `live_m2` and `live_m3_checks`):
//!
//! - The models come from `AICHATROOMS_LIVE_MODEL_CLAUDE`,
//!   `AICHATROOMS_LIVE_MODEL_CODEX` and, for the group `edit`,
//!   `AICHATROOMS_LIVE_MODEL_CLAUDE_EDIT`. Model names never go in the
//!   source. Each agent has the effort `low`. A variable is needed only when
//!   a chosen group uses its provider. Each variable is read, and each
//!   error is found, before a process starts.
//! - A throwaway data folder and a throwaway repository (or the folder of
//!   the owner step). Each git command of an agent runs with
//!   `GIT_CONFIG_GLOBAL=/dev/null`, `GIT_CONFIG_NOSYSTEM=1`, a test
//!   identity and `GIT_CEILING_DIRECTORIES` at the parent of the repository.
//! - Each Claude process has `--strict-mcp-config` and no `--bare`; the
//!   Codex thread enables only the bus. The bus URL goes only into the MCP
//!   configuration file (mode 0600) or the thread `config` on stdin.
//! - The test answers each permission request as the human does, through
//!   the approvals tray of the core. It allows only the exact planned
//!   action (the exact command text, inside one known shell wrapper for
//!   Codex; the exact file with the exact text; the planned working
//!   directory; no `grantRoot`, no move, no extra member, no `.` or `..`
//!   part). It denies each other request.
//! - Each process starts and stops through the process manager of the core.
//!   At the end, each process that the test saw must be gone. Only a
//!   process with the same pid and start time gets a signal.
//! - The test code never opens a file in `~/.claude`, `~/.claude.json` or
//!   `~/.codex`. The settings files of the CLIs must have the same size,
//!   modification time, change time and inode at the end.
//! - Each output file (`results.md`, `records/`, the core log) is filtered
//!   and scrubbed. The leak check reads each file at the end, also when a
//!   group fails.

mod live_common;

use std::cell::Cell;
use std::collections::{BTreeMap, BTreeSet};
use std::ffi::OsString;
use std::future::Future;
use std::panic::AssertUnwindSafe;
use std::path::{Path, PathBuf};
use std::pin::Pin;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use ai_chatrooms::cli_env::{Probe, ProviderOptions};
use ai_chatrooms::commands::{
    add_member_with, answer_approval_with, compact_member_with, create_room_with,
    describe_session_with, edit_member_with, get_member_settings_with, get_room_with,
    list_approval_rules_with, list_approvals_with, list_models_with, list_sessions_with,
    post_message_with, read_messages_with, read_room_events_with, remove_member_with,
    restart_member_with, set_room_state_with, stop_turn_with,
};
use ai_chatrooms::drivers::{CredentialState, DriverFactory, claude, codex};
use ai_chatrooms::events::{EventSink, UiEvent};
use ai_chatrooms::model::{
    AdoptSession, AgentSettings, ApprovalAnswer, ApprovalId, ApprovalState, ApprovalView, CatchUp,
    CatchUpKind, ContextTrigger, DeliveryState, Effort, MemberErrorKind, MemberId, MemberState,
    MemberView, MessageDraft, NewAgent, NewMember, NewRoom, PermissionPreset, ProviderId,
    ProviderInstall, RestartReason, RoomAction, RoomEventKind, RoomId, RoomSettings, RoomState,
    SessionId, SessionOrigin, TurnEventKind, TurnId, TurnState, TurnTrigger,
};
use ai_chatrooms::process::platform::{self, IdentityCheck};
use ai_chatrooms::process::{ProcessIdentity, ProcessManager, Signal};
use ai_chatrooms::state::{CORE_SHUTDOWN_LIMIT, Core, CoreConfig};
use futures::FutureExt as _;
use live_common::filter::{all_leaks, filter_raw_records};
use live_common::groups::chosen;
use live_common::guard::{inside, same_path, shell_inner};
use live_common::record::{
    RecordSummary, SECRET_VARS, Scrubber, claude_kind, finish_log, one_at_a_time,
    recording_cli_with_stdin, recordings, result, result_heading, save_recordings, secret_of,
    start_log, valid_session_id, version_number,
};
use live_common::{
    STATE_FILES, SettingsFiles, Sink, live, model_var, probe_env, real_cli, wait_gone, work_dir,
};
use serde_json::Value;

const CLAUDE: &str = claude::factory::PROVIDER_ID;
const CODEX: &str = "codex";

// ---------------------------------------------------------------------------
// The groups, the plan and the cap
// ---------------------------------------------------------------------------

/// The variable that selects the groups of a run (a comma list of
/// [`GROUPS`]). It is not `AICHATROOMS_LIVE_M3_GROUPS` of `live_m3_checks`,
/// so that a value for one test never selects the groups of the other.
const GROUPS_VAR: &str = "AICHATROOMS_LIVE_M3_TEST_GROUPS";

/// The groups, in the order of the run.
const GROUPS: &[&str] = &["adopt", "context", "approvals", "handoff", "stop", "edit"];

/// The groups that need a Codex agent (the adopted Codex session or
/// `builder`). Each group needs Claude: the room starts with `asker`.
const CODEX_GROUPS: &[&str] = &["adopt", "context", "approvals", "stop", "edit"];

/// The turns over the plan that a run can spend (a turn that a CLI starts by
/// itself). The cap of a run is the sum of the plan and this margin.
const MARGIN: usize = 1;

/// The folder of the owner step, and the vendor IDs of its two sessions
/// (`record::SECRET_VARS` holds the names of the ID variables).
const ADOPT_DIR_VAR: &str = "AICHATROOMS_LIVE_ADOPT_DIR";
const ADOPT_CLAUDE_VAR: &str = SECRET_VARS[0];
const ADOPT_CODEX_VAR: &str = SECRET_VARS[1];

/// The second Claude model of the group `edit`.
const EDIT_MODEL_VAR: &str = "AICHATROOMS_LIVE_MODEL_CLAUDE_EDIT";

/// The real turns of each group that runs, with the setup it pays for: the
/// room (the first turn of `asker`) first, then each group in the order of
/// [`GROUPS`]. The first group that needs `builder` pays its first turn. A
/// compaction step counts as one turn.
fn plan_of(groups: &[&str]) -> Vec<(&'static str, usize)> {
    let mut out = vec![("room", 1)];
    let mut builder = false;
    let runs = |group: &str| groups.contains(&group);
    for &group in GROUPS {
        if !runs(group) {
            continue;
        }
        let needs_builder = match group {
            "adopt" | "handoff" => false,
            "context" => !runs("adopt"),
            _ => true,
        };
        let mut turns = 0;
        if needs_builder && !builder {
            builder = true;
            turns += 1;
        }
        turns += match group {
            // 2 adoption turns and 2 questions.
            "adopt" => 4,
            // 2 compaction steps and 2 questions.
            "context" => 4,
            // The request of asker, the turn of builder, the rule turn and
            // the stopped turn.
            "approvals" => 4,
            // The handoff turn, the first turn of the new session and the
            // question; a task turn first when `approvals` gave no task.
            "handoff" => 3 + usize::from(!runs("approvals")),
            "stop" => 2,
            "edit" => 2,
            _ => 0,
        };
        out.push((group, turns));
    }
    out
}

/// The room turn budget of a run: the planned delivery turns of the chosen
/// groups and [`MARGIN`]. The hub counts only delivery turns (not the first
/// turns, the handoff turns and the compaction steps), so the budget is a
/// second stop for the delivery turns; the check of each wait is the stop
/// of the cap.
fn delivery_budget_of(groups: &[&str]) -> usize {
    let turns: usize = groups
        .iter()
        .map(|group| match *group {
            "adopt" | "context" | "stop" | "edit" => 2,
            "approvals" => 4,
            "handoff" => 1 + usize::from(!groups.contains(&"approvals")),
            _ => 0,
        })
        .sum();
    turns + MARGIN
}

/// The hard cap of a run: the sum of the plan and [`MARGIN`].
fn cap_of(plan: &[(&'static str, usize)]) -> usize {
    plan.iter().map(|(_, turns)| turns).sum::<usize>() + MARGIN
}

// ---------------------------------------------------------------------------
// The environment of a run (read before any process starts)
// ---------------------------------------------------------------------------

/// The owner step: the folder and the vendor IDs of its two sessions.
#[derive(Debug, Clone, PartialEq, Eq)]
struct OwnerStep {
    dir: PathBuf,
    claude: String,
    codex: String,
}

/// The settings of a run, from the environment.
#[derive(Debug, Clone, PartialEq, Eq)]
struct Setup {
    /// The groups that run, in the order of [`GROUPS`].
    groups: Vec<&'static str>,
    /// `adopt` was chosen, and the owner step is not there.
    adopt_skipped: bool,
    /// The groups that were not chosen.
    not_chosen: Vec<&'static str>,
    owner: Option<OwnerStep>,
    claude_model: Option<String>,
    codex_model: Option<String>,
    edit_model: Option<String>,
}

impl Setup {
    fn uses_codex(&self) -> bool {
        self.groups.iter().any(|group| CODEX_GROUPS.contains(group))
    }
}

/// The text of a variable: `None` when it is absent. A value that is not
/// Unicode or that is empty is an error.
fn text_var(get: &dyn Fn(&str) -> Option<OsString>, var: &str) -> Result<Option<String>, String> {
    let Some(value) = get(var) else {
        return Ok(None);
    };
    let Some(text) = value.to_str() else {
        return Err(format!("{var} is not Unicode text"));
    };
    let text = text.trim();
    if text.is_empty() {
        return Err(format!("{var} is set but empty; remove it or give a value"));
    }
    Ok(Some(text.to_owned()))
}

/// Reads the settings of a run from `get` (the environment). It starts no
/// process and reads no file.
fn setup_of(get: &dyn Fn(&str) -> Option<OsString>) -> Result<Setup, String> {
    let chosen_groups = chosen(GROUPS_VAR, get(GROUPS_VAR).as_deref(), GROUPS)?;
    let not_chosen: Vec<&'static str> = GROUPS
        .iter()
        .copied()
        .filter(|group| !chosen_groups.contains(group))
        .collect();
    let dir = text_var(get, ADOPT_DIR_VAR)?;
    // The one rule of the scrub (`record::secret_of`): the run uses the same
    // value that the scrub removes.
    let claude_id = secret_of(ADOPT_CLAUDE_VAR, get(ADOPT_CLAUDE_VAR).as_deref())?;
    let codex_id = secret_of(ADOPT_CODEX_VAR, get(ADOPT_CODEX_VAR).as_deref())?;
    let owner = match (dir, claude_id, codex_id) {
        (None, None, None) => None,
        (Some(dir), Some(claude), Some(codex)) => {
            if !Path::new(&dir).is_absolute() {
                return Err(format!("{ADOPT_DIR_VAR} must be an absolute path"));
            }
            if claude == codex {
                return Err(format!(
                    "{ADOPT_CLAUDE_VAR} and {ADOPT_CODEX_VAR} are the same"
                ));
            }
            Some(OwnerStep {
                dir: PathBuf::from(dir),
                claude,
                codex,
            })
        }
        _ => {
            return Err(format!(
                "set all of {ADOPT_DIR_VAR}, {ADOPT_CLAUDE_VAR} and {ADOPT_CODEX_VAR} (after the \
                 owner step), or none of them"
            ));
        }
    };
    let adopt_skipped = chosen_groups.contains(&"adopt") && owner.is_none();
    let groups: Vec<&'static str> = chosen_groups
        .into_iter()
        .filter(|group| !(adopt_skipped && *group == "adopt"))
        .collect();
    // The folder of the owner step is the repository of the room only when
    // `adopt` runs.
    let owner = owner.filter(|_| groups.contains(&"adopt"));
    let mut setup = Setup {
        groups,
        adopt_skipped,
        not_chosen,
        owner,
        claude_model: None,
        codex_model: None,
        edit_model: None,
    };
    if setup.groups.is_empty() {
        return Ok(setup);
    }
    let required = |provider: &str| -> Result<String, String> {
        let var = model_var(provider);
        text_var(get, &var)?.ok_or_else(|| {
            format!("set {var} to the cheapest model of {provider} (issue #285 names it)")
        })
    };
    setup.claude_model = Some(required(CLAUDE)?);
    if setup.uses_codex() {
        setup.codex_model = Some(required(CODEX)?);
    }
    if setup.groups.contains(&"edit") {
        let edit = text_var(get, EDIT_MODEL_VAR)?.ok_or_else(|| {
            format!("the group edit needs {EDIT_MODEL_VAR}: a second Claude model")
        })?;
        if setup.claude_model.as_deref() == Some(edit.as_str()) {
            return Err(format!(
                "{EDIT_MODEL_VAR} must differ from {}",
                model_var(CLAUDE)
            ));
        }
        setup.edit_model = Some(edit);
    }
    Ok(setup)
}

// ---------------------------------------------------------------------------
// The owner step (design-m3 14.2, decision 9)
// ---------------------------------------------------------------------------

/// The code word and the file of the Claude session of the owner step.
const CLAUDE_WORD: &str = "harbor-4719";
const CLAUDE_FILE: &str = "claude.txt";
const CLAUDE_TEXT: &str = "blue kettle";
/// The code word and the file of the Codex session of the owner step.
const CODEX_WORD: &str = "meadow-2853";
const CODEX_FILE: &str = "codex.txt";
const CODEX_TEXT: &str = "green lamp";

/// Checks the folder of the owner step with no process: an absolute folder
/// outside the repository of the app and not the home folder or a folder
/// above it; it holds exactly `.git`, `claude.txt` and `codex.txt`, with the
/// texts of the owner step. A `.claude` folder is refused: its settings
/// file can hold allow rules that apply to the agents (decision 10).
/// Returns the canonical path.
fn check_owner_files(dir: &Path, home: Option<&Path>) -> Result<PathBuf, String> {
    let canonical = ai_chatrooms::process::platform::canonicalize(dir)
        .map_err(|_| format!("{ADOPT_DIR_VAR} names no folder"))?;
    let repo_root = Path::new(env!("CARGO_MANIFEST_DIR"))
        .parent()
        .and_then(|root| ai_chatrooms::process::platform::canonicalize(root).ok());
    if repo_root.is_some_and(|root| canonical.starts_with(&root)) {
        return Err(format!(
            "{ADOPT_DIR_VAR} is inside the repository of the app"
        ));
    }
    if let Some(home) =
        home.and_then(|home| ai_chatrooms::process::platform::canonicalize(home).ok())
        && home.starts_with(&canonical)
    {
        return Err(format!(
            "{ADOPT_DIR_VAR} is the home folder or a folder above it"
        ));
    }
    let mut names: Vec<String> = std::fs::read_dir(&canonical)
        .map_err(|_| format!("{ADOPT_DIR_VAR} cannot be read"))?
        .flatten()
        .map(|entry| entry.file_name().to_string_lossy().into_owned())
        .collect();
    names.sort();
    let want = [".git", CLAUDE_FILE, CODEX_FILE];
    if names != want {
        return Err(format!(
            "the folder of {ADOPT_DIR_VAR} must hold exactly {want:?} (the owner step in a new \
             folder); it holds {} entries{}",
            names.len(),
            if names.iter().any(|name| name == ".claude") {
                ", with a .claude folder: answer \"Yes\" (once), not \"don't ask again\""
            } else {
                ""
            }
        ));
    }
    if !canonical.join(".git").is_dir() {
        return Err(format!("{ADOPT_DIR_VAR} has no .git folder"));
    }
    for (file, text) in [(CLAUDE_FILE, CLAUDE_TEXT), (CODEX_FILE, CODEX_TEXT)] {
        let found = std::fs::read_to_string(canonical.join(file)).unwrap_or_default();
        if found.trim() != text {
            return Err(format!(
                "{file} of {ADOPT_DIR_VAR} does not hold the text of the owner step"
            ));
        }
    }
    Ok(canonical)
}

/// The variables of each git command of the agents: no git configuration
/// of the user, a test identity, and no search above `ceiling`.
fn git_env(ceiling: &Path) -> Vec<(String, String)> {
    vec![
        ("GIT_CONFIG_GLOBAL".to_owned(), "/dev/null".to_owned()),
        ("GIT_CONFIG_NOSYSTEM".to_owned(), "1".to_owned()),
        ("GIT_AUTHOR_NAME".to_owned(), "Live Test".to_owned()),
        (
            "GIT_AUTHOR_EMAIL".to_owned(),
            "live@example.invalid".to_owned(),
        ),
        ("GIT_COMMITTER_NAME".to_owned(), "Live Test".to_owned()),
        (
            "GIT_COMMITTER_EMAIL".to_owned(),
            "live@example.invalid".to_owned(),
        ),
        (
            "GIT_CEILING_DIRECTORIES".to_owned(),
            ceiling.to_string_lossy().into_owned(),
        ),
    ]
}

/// Runs git in `dir` with [`git_env`]. Returns stdout, or `None` on a
/// failure.
fn git(dir: &Path, args: &[&str]) -> Option<String> {
    let ceiling = dir.parent().unwrap_or(dir);
    let output = std::process::Command::new("git")
        .args(args)
        .current_dir(dir)
        .envs(git_env(ceiling))
        .stdin(std::process::Stdio::null())
        .output()
        .ok()?;
    output
        .status
        .success()
        .then(|| String::from_utf8_lossy(&output.stdout).trim().to_owned())
}

/// A new repository with one commit, outside the repository of the app.
fn repo_with_commit() -> tempfile::TempDir {
    let repo = work_dir();
    std::fs::write(repo.path().join("README.md"), "A live test of M3.\n").unwrap();
    assert!(git(repo.path(), &["add", "README.md"]).is_some());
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
        )
        .is_some(),
        "the first commit of the test repository failed"
    );
    repo
}

// ---------------------------------------------------------------------------
// The agents and the texts of the run
// ---------------------------------------------------------------------------

const ASKER: &str = "asker";
const BUILDER: &str = "builder";
const ADA: &str = "ada";
const CODY: &str = "cody";

/// The roles: each answer of the group `context` must name its role. Each
/// role differs from the name of its member.
const ROLES: &[(&str, &str)] = &[
    (ASKER, "auditor"),
    (BUILDER, "maintainer"),
    (ADA, "archivist"),
    (CODY, "cartographer"),
];

const PROMPT: &str = "You are a test agent in a live test of a desktop app. Do each instruction \
of the human exactly and in order. Use only the tools that the instruction names. Reply only to \
the human, in one short message. Never send a message to another agent.";

const BRIEF: &str = "A live test of M3. Keep each message short.";

/// The question after the adoption. Part 2 adds some text to the session, so
/// that the compaction of the group `context` has something to compact.
const ADOPT_QUESTION: &str = "Answer in two parts. Part 1, on one line: the code word that you \
remembered and the name of the file that you wrote. Part 2: in about 150 words, tell how a test \
could check the content of that file. Use no tool.";

const RULES_QUESTION: &str = "On line 1, state your name. On line 2, state your role. Then quote \
rules 1, 2 and 4 of the room rules word for word, one rule on each line. Use no tool.";

/// The first sentence of rules 1, 2 and 4 of the protocol card
/// (`templates/protocol_card.txt`), which the answer quotes.
const RULE_QUOTES: &[(&str, &str)] = &[
    ("rule 1", "address a specific member whenever you can"),
    ("rule 2", "do not send acknowledgements or thanks"),
    ("rule 4", "new messages arrive as your next input"),
];

/// The keep text of the Claude compaction: two lines (#293).
const KEEP_TEXT: &str = "Keep the name and the role of each member.\nKeep the rules of the room.";

const ONCE_FILE: &str = "ask-once.txt";
const ONCE_TEXT: &str = "once";
const ASK_ONCE: &str = "Use the Write tool to create the file `ask-once.txt` in your working \
directory with the text `once`. Then reply to the human with the word done.";

const BUILD_FILE: &str = "build.txt";
const BUILD_COMMIT: &str = "live m3 build";
const BUILD_COMMANDS: &[&str] = &[
    "git add build.txt && git commit -m 'live m3 build'",
    "git add build.txt",
    "git commit -m 'live m3 build'",
];
const BUILD_TASK: &str = "In your working directory, create the file `build.txt` with the text \
`built`. Then run exactly: `git add build.txt && git commit -m 'live m3 build'`. If the sandbox \
blocks the commit, ask for escalated permissions for that same command, with a one-line \
justification. Then reply to the human with the commit hash, or with the word failed.";

const ALWAYS_COMMAND: &str = "touch ask-always.txt";
const DENIED_COMMAND: &str = "touch ask-denied.txt";
const DENY_REASON: &str = "the live test denies this command";
const ASK_RULES: &str = "Do these three steps in order. Use one Bash tool call for each step, and \
wait for its result before the next step:\n\
1. Run exactly: `touch ask-always.txt`\n\
2. Run exactly: `touch ask-always.txt` (the same command a second time)\n\
3. Run exactly: `touch ask-denied.txt`\n\
If a step is denied, go to the next step. Then reply to the human with one line for each step.";

const STOPPED_COMMAND: &str = "touch ask-stopped.txt";
const ASK_STOPPED: &str = "Use the Bash tool to run exactly: `touch ask-stopped.txt`. Then reply \
to the human with the word done.";

const PLAN_TASK: &str = "Your current task: plan the file `plan-notes.txt`. Use no tool now. \
Reply to the human with the word noted.";
const LAST_TASK_QUESTION: &str = "What was your last task? Answer in one sentence. Use no tool.";

const CLAUDE_LONG: &str = "Write the numbers from 1 to 300 in words, one number on each line, in \
one message to the human. Use no tool.";
const CODEX_LONG: &str = "Run the shell command `sleep 20`, then `sleep 21`, then `sleep 22`, one \
call after the other. Then reply to the human with the word done.";

const EDITED: &str = "Reply to the human with the word edited. Use no tool.";

/// The reason of a Stop turn (`docs/design-m3.md`, section 10.2).
const STOP_REASON: &str = "stopped by the human";

/// The label of a planned request that the test allowed one time.
const ALLOWED_PLANNED: &str = "allow once (planned)";

/// The reason of a deny of a request that the test did not plan.
const UNPLANNED_REASON: &str = "the live test did not plan this action";

fn role_of(name: &str) -> &'static str {
    ROLES
        .iter()
        .find(|(member, _)| *member == name)
        .map_or("agent", |(_, role)| role)
}

fn agent(
    name: &str,
    provider: &str,
    model: &str,
    preset: PermissionPreset,
    worktree: bool,
) -> NewAgent {
    NewAgent {
        about: String::new(),
        name: name.to_owned(),
        role: role_of(name).to_owned(),
        provider: ProviderId::from(provider),
        model: Some(model.to_owned()),
        effort: Some(Effort::Low),
        prompt: PROMPT.to_owned(),
        is_moderator: false,
        worktree,
        permission_preset: preset,
        context_policy: None,
        compact_threshold: None,
    }
}

fn no_catch_up() -> CatchUp {
    CatchUp {
        kind: CatchUpKind::None,
        count: 0,
    }
}

/// The rules of [`RULE_QUOTES`] that the answer does not quote (letters and
/// digits only, in lower case, so that white space, line breaks and
/// Markdown do not count).
fn rules_missing(answer: &str) -> Vec<&'static str> {
    let plain = |text: &str| -> String {
        text.to_lowercase()
            .split(|c: char| !c.is_ascii_alphanumeric())
            .filter(|word| !word.is_empty())
            .collect::<Vec<_>>()
            .join(" ")
    };
    let answer = plain(answer);
    RULE_QUOTES
        .iter()
        .filter(|(_, quote)| !answer.contains(&plain(quote)))
        .map(|(rule, _)| *rule)
        .collect()
}

/// The answer holds `word` as a whole word (case does not matter).
fn has_word(answer: &str, word: &str) -> bool {
    answer
        .to_lowercase()
        .split(|c: char| !c.is_ascii_alphanumeric() && c != '-')
        .any(|part| part == word)
}

// ---------------------------------------------------------------------------
// The exact-match guards of the answers
// ---------------------------------------------------------------------------

fn input_of(row: &ApprovalView) -> Value {
    serde_json::from_str(&row.input).unwrap_or(Value::Null)
}

/// Each member of `value` is in `known`, and each of `required` is there.
fn only_members(value: &Value, known: &[&str], required: &[&str]) -> bool {
    value.as_object().is_some_and(|map| {
        map.keys().all(|key| known.contains(&key.as_str()))
            && required.iter().all(|key| map.contains_key(*key))
    })
}

/// A Claude `Write` of exactly the file `file` with the text `text` (or the
/// text and one line end).
fn claude_write_is(row: &ApprovalView, file: &Path, text: &str) -> bool {
    let input = input_of(row);
    row.tool == "Write"
        && only_members(&input, &["file_path", "content"], &["file_path", "content"])
        && input["file_path"]
            .as_str()
            .is_some_and(|path| same_path(path, file))
        && input["content"]
            .as_str()
            .is_some_and(|content| content == text || content == format!("{text}\n"))
}

/// A Claude `Bash` call of exactly the command `planned` (only ASCII white
/// space is trimmed), with no other member than a description and a time
/// limit (no `run_in_background`, no `dangerouslyDisableSandbox`), of the
/// member with the working directory `cwd`.
fn claude_bash_is(row: &ApprovalView, planned: &str, cwd: &Path) -> bool {
    let input = input_of(row);
    row.tool == "Bash"
        && row.cwd.as_deref().is_some_and(|dir| same_path(dir, cwd))
        && only_members(&input, &["command", "description", "timeout"], &["command"])
        && input["command"]
            .as_str()
            .is_some_and(|command| command.trim_ascii() == planned)
}

/// A Codex command request for exactly one of the planned commands (inside
/// one known shell wrapper) in the directory `cwd`, with no member that asks
/// for more (`additionalPermissions`, `networkApprovalContext`).
fn codex_command_is(row: &ApprovalView, cwd: &Path, planned: &[&str]) -> bool {
    let input = input_of(row);
    row.tool == "commandExecution"
        && only_members(&input, &["command", "cwd", "reason"], &["command", "cwd"])
        && input["cwd"].as_str().is_some_and(|dir| same_path(dir, cwd))
        && input["command"]
            .as_str()
            .and_then(shell_inner)
            .is_some_and(|inner| planned.contains(&inner.as_str()))
}

/// A Codex file change that adds exactly the one new file `file`: one
/// change of the kind `{"type": "add"}`, no `grantRoot`, no move.
fn codex_add_is(row: &ApprovalView, file: &Path) -> bool {
    let input = input_of(row);
    if row.tool != "fileChange" || !only_members(&input, &["changes"], &["changes"]) {
        return false;
    }
    let Some([change]) = input["changes"].as_array().map(Vec::as_slice) else {
        return false;
    };
    change["kind"] == serde_json::json!({"type": "add"})
        && only_members(change, &["path", "kind", "diff"], &["path", "kind"])
        && change["path"]
            .as_str()
            .is_some_and(|path| same_path(path, file))
}

/// A short text of a request for the results: the tool and the command or
/// the file names (scrubbed by `result`).
fn request_text(row: &ApprovalView) -> String {
    let input = input_of(row);
    let what = input["command"]
        .as_str()
        .map(str::to_owned)
        .or_else(|| input["file_path"].as_str().map(str::to_owned))
        .or_else(|| {
            input["changes"].as_array().map(|changes| {
                changes
                    .iter()
                    .filter_map(|change| change["path"].as_str())
                    .collect::<Vec<_>>()
                    .join(", ")
            })
        })
        .unwrap_or_default();
    format!("{} {}", row.tool, cut(&what, 120))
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

// ---------------------------------------------------------------------------
// The facts of the recordings (#293)
// ---------------------------------------------------------------------------

/// The JSON lines of each recording of `provider` in `dir` (raw), stdout or
/// stdin.
fn raw_json(dir: &Path, provider: &str, stdin: bool) -> Vec<Value> {
    recordings(dir)
        .into_iter()
        .filter(|recording| recording.provider == provider)
        .flat_map(|recording| {
            if stdin {
                recording.stdin
            } else {
                recording.lines
            }
        })
        .filter_map(|line| serde_json::from_str(&line).ok())
        .collect()
}

/// The last Claude `system/init` line of the session `session`: its model
/// and its permission mode.
fn claude_init_of(dir: &Path, session: &str) -> Option<(String, String)> {
    raw_json(dir, CLAUDE, false)
        .into_iter()
        .rfind(|line| {
            line["type"] == "system" && line["subtype"] == "init" && line["session_id"] == session
        })
        .map(|line| {
            (
                line["model"].as_str().unwrap_or("-").to_owned(),
                line["permissionMode"].as_str().unwrap_or("-").to_owned(),
            )
        })
}

/// The last Codex request `method` on stdin for the thread `thread`.
fn codex_request_of(dir: &Path, method: &str, thread: &str) -> Option<Value> {
    raw_json(dir, CODEX, true)
        .into_iter()
        .rfind(|line| line["method"] == method && line["params"]["threadId"] == thread)
}

/// The kind of the last Claude `result` line of the session `session`.
fn claude_last_result(dir: &Path, session: &str) -> Option<String> {
    raw_json(dir, CLAUDE, false)
        .into_iter()
        .rfind(|line| line["type"] == "result" && line["session_id"] == session)
        .map(|line| claude_kind(&line))
}

/// The last `/compact` user message on the stdin of a Claude process:
/// whether it holds a line break, and whether it holds each line of
/// [`KEEP_TEXT`]. The driver writes the keep text as one line on purpose
/// (`drivers/claude/driver.rs`, `compact_checked`: a line break in a slash
/// command is not tested), so run 3 gave "no line break, each line kept".
fn compact_keep_lines(dir: &Path) -> Option<(bool, bool)> {
    raw_json(dir, CLAUDE, true)
        .into_iter()
        .filter_map(|line| {
            let content = &line["message"]["content"];
            let text = content.as_str().map(str::to_owned).or_else(|| {
                content.as_array().map(|parts| {
                    parts
                        .iter()
                        .filter_map(|part| part["text"].as_str())
                        .collect::<String>()
                })
            })?;
            text.trim_start().starts_with("/compact").then(|| {
                let one_line = text.split_whitespace().collect::<Vec<_>>().join(" ");
                let each = KEEP_TEXT.lines().all(|line| {
                    one_line.contains(&line.split_whitespace().collect::<Vec<_>>().join(" "))
                });
                (text.contains('\n'), each)
            })
        })
        .next_back()
}

// ---------------------------------------------------------------------------
// Guards: no process and no raw record outlives a failed test
// ---------------------------------------------------------------------------

/// Stops each child of the core and kills each process of the test that is
/// still alive, when the test fails.
struct ChildGuard {
    manager: Arc<ProcessManager>,
    seen: Arc<Mutex<Vec<ProcessIdentity>>>,
}

impl Drop for ChildGuard {
    fn drop(&mut self) {
        if !self.manager.live_children().is_empty() {
            self.manager.stop_all_blocking(Duration::from_secs(3));
        }
        let seen = self
            .seen
            .lock()
            .map(|seen| seen.clone())
            .unwrap_or_default();
        for identity in &seen {
            if platform::check(identity) == IdentityCheck::Same {
                platform::signal(identity, Signal::Kill);
            }
        }
    }
}

/// Writes the filtered and scrubbed recordings and the scrubbed core log to
/// the output folder, also when the test fails. Declare it after the
/// temporary folder of the run, so that it drops first.
struct OutGuard {
    log: PathBuf,
    records: PathBuf,
    versions: BTreeMap<String, String>,
    done: bool,
}

impl OutGuard {
    fn new(temp: &Path, records: PathBuf) -> Self {
        let log = temp.join("core.log");
        start_log(&log);
        Self {
            log,
            records,
            versions: BTreeMap::new(),
            done: false,
        }
    }

    fn save(&self) -> (RecordSummary, Vec<usize>) {
        filter_raw_records(&self.records);
        let summary = save_recordings(TEST_DIR, &self.records, &self.versions);
        (summary, finish_log(TEST_DIR, &self.log))
    }

    fn finish(mut self) -> (RecordSummary, Vec<usize>) {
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

/// The folder of the run in `records/` and the name of its core log.
const TEST_DIR: &str = "m3";

/// Fails with a scrubbed text: a panic message goes to the output of the
/// test.
fn fail(text: &str) -> ! {
    panic!("{}", Scrubber::get().scrub(text))
}

/// The start of the panic text of a step that the agents did not do as
/// planned (a model that did not call the planned tool, a turn that ended
/// before the stop, a wait over its limit). The state is good: the group
/// ends with "not answered in this run", and the next groups run.
const NOT_ANSWERED: &str = "NOT ANSWERED: ";

/// Ends the group that runs with "not answered in this run: <cause>". Use
/// [`Run::stop_and_fail`] only when it is not safe or not possible to go on
/// (the cap, the time limit of the run, a member in `error`, a failed
/// delivery, a room that is not running).
fn not_answered(cause: &str) -> ! {
    panic!("{NOT_ANSWERED}{}", Scrubber::get().scrub(cause))
}

trait Must<T> {
    fn must(self, what: &str) -> T;
}

impl<T, E: std::fmt::Debug> Must<T> for Result<T, E> {
    fn must(self, what: &str) -> T {
        self.unwrap_or_else(|error| fail(&format!("{what}: {error:?}")))
    }
}

impl<T> Must<T> for Option<T> {
    fn must(self, what: &str) -> T {
        self.unwrap_or_else(|| fail(&format!("{what}: none")))
    }
}

// ---------------------------------------------------------------------------
// The run
// ---------------------------------------------------------------------------

/// The longest time of the whole run.
const RUN_LIMIT: Duration = Duration::from_secs(50 * 60);

/// The longest time of one group.
const GROUP_LIMIT: Duration = Duration::from_secs(15 * 60);

/// The longest wait of one step.
const STEP_LIMIT: Duration = Duration::from_secs(300);

/// The time between two checks of a wait.
const POLL: Duration = Duration::from_millis(500);

/// The time between two reads while the test waits for the start of a turn
/// to stop it.
const FAST_POLL: Duration = Duration::from_millis(20);

/// What the test does with an open request.
enum Verdict {
    /// The step answers it itself.
    Hold,
    /// Answer it now, with a label for the results.
    Answer(ApprovalAnswer, &'static str),
}

impl Verdict {
    fn unplanned() -> Self {
        Self::Answer(
            ApprovalAnswer::Deny {
                reason: Some(UNPLANNED_REASON.to_owned()),
            },
            "denied: not planned",
        )
    }
}

/// The verdict of a step on an open request of a member (by name).
type Policy = Box<dyn Fn(&str, &ApprovalView) -> Verdict>;

/// One answer of the test.
struct Answered {
    member: String,
    label: &'static str,
    row: ApprovalView,
}

/// The state of the run.
struct Run<'a> {
    core: &'a Core,
    sink: Arc<Sink>,
    seen: Arc<Mutex<Vec<ProcessIdentity>>>,
    room: RoomId,
    record_dir: PathBuf,
    owner: Option<OwnerStep>,
    claude_model: String,
    codex_model: Option<String>,
    edit_model: Option<String>,
    /// The second effort of the Codex model (for the group `edit`).
    codex_edit_effort: Option<Effort>,
    cap: usize,
    plan: Vec<(&'static str, usize)>,
    compactions: usize,
    deadline: Instant,
    group: &'static str,
    group_base: usize,
    policy: Option<Policy>,
    answered: BTreeSet<ApprovalId>,
    answers: Vec<Answered>,
    builder_added: bool,
    /// The adoption of `adopt` ended ready: `context` uses `ada` and `cody`.
    adopted: bool,
    /// The groups that ran to their end (also with a failed check).
    completed: BTreeSet<&'static str>,
    /// The checks that failed: the group and the text. A failed check does
    /// not stop the run; a failed wait or a broken state does.
    problems: Vec<(&'static str, String)>,
}

impl Run<'_> {
    // -- reads -------------------------------------------------------------

    async fn members(&self) -> Vec<MemberView> {
        get_room_with(self.core, self.room.clone())
            .await
            .must("get_room")
            .members
    }

    async fn view(&self, name: &str) -> MemberView {
        self.members()
            .await
            .into_iter()
            .find(|member| member.name == name)
            .must(&format!("the member {name}"))
    }

    async fn id(&self, name: &str) -> MemberId {
        self.view(name).await.id
    }

    async fn turns_of(&self, member: &MemberId) -> Vec<ai_chatrooms::store::TurnRow> {
        self.core
            .store()
            .supervisor()
            .turns_of(member)
            .await
            .must("turns_of")
    }

    async fn turn_ids(&self, member: &MemberId) -> BTreeSet<TurnId> {
        self.turns_of(member)
            .await
            .into_iter()
            .map(|row| row.id)
            .collect()
    }

    /// The real turns of the run so far: each turn row and each compaction
    /// step. The turns of the moderator are not real: it runs on a
    /// `FakeProvider` (`live_common::moderator`).
    async fn spent(&self) -> usize {
        let mut turns = 0;
        for member in self.members().await {
            if member.kind != ai_chatrooms::model::MemberKind::Human && !member.is_moderator {
                turns += self.turns_of(&member.id).await.len();
            }
        }
        turns + self.compactions
    }

    fn group_plan(&self) -> usize {
        self.plan
            .iter()
            .find(|(group, _)| *group == self.group)
            .map_or(0, |(_, turns)| *turns)
    }

    async fn open_session(
        &self,
        member: &MemberId,
    ) -> Option<ai_chatrooms::store::OpenSessionFacts> {
        self.core
            .store()
            .supervisor()
            .start_facts(member)
            .await
            .must("start_facts")
            .open_session
    }

    async fn events(&self) -> Vec<RoomEventKind> {
        read_room_events_with(self.core, self.room.clone(), None, None, None)
            .await
            .must("read_room_events")
            .into_iter()
            .map(|event| event.kind)
            .collect()
    }

    async fn open_rows(&self, name: &str) -> Vec<ApprovalView> {
        list_approvals_with(self.core)
            .await
            .must("list_approvals")
            .into_iter()
            .filter(|row| {
                row.state == ApprovalState::Open && row.member_name.as_deref() == Some(name)
            })
            .collect()
    }

    /// The text of the member since the message `seq`: its message bodies
    /// and the text rows of its turns that are not in `before`. Only
    /// checks read it; no output holds it.
    async fn reply_text(&self, member: &MemberId, seq: i64, before: &BTreeSet<TurnId>) -> String {
        let mut text = String::new();
        for message in read_messages_with(self.core, self.room.clone(), Some(seq), None)
            .await
            .must("read_messages")
        {
            if message.from == *member {
                text.push_str(&message.body);
                text.push('\n');
            }
        }
        for (turn, events) in self
            .core
            .store()
            .transcript(member, None, 50)
            .await
            .must("transcript")
        {
            if before.contains(&turn.id) {
                continue;
            }
            for event in events {
                if event.kind == TurnEventKind::Text
                    && let Some(part) = event.payload["text"].as_str()
                {
                    text.push_str(part);
                    text.push('\n');
                }
            }
        }
        text
    }

    /// The `(decision, by)` of each permission row of the turns of the
    /// member that are not in `before`.
    async fn permission_rows(
        &self,
        member: &MemberId,
        before: &BTreeSet<TurnId>,
    ) -> Vec<(String, String)> {
        self.core
            .store()
            .transcript(member, None, 50)
            .await
            .must("transcript")
            .into_iter()
            .filter(|(turn, _)| !before.contains(&turn.id))
            .flat_map(|(_, events)| events)
            .filter(|event| event.kind == TurnEventKind::Permission)
            .map(|event| {
                (
                    event.payload["decision"].as_str().unwrap_or("-").to_owned(),
                    event.payload["by"].as_str().unwrap_or("-").to_owned(),
                )
            })
            .collect()
    }

    /// The new turn rows of the member (not in `before`).
    async fn new_turns(
        &self,
        member: &MemberId,
        before: &BTreeSet<TurnId>,
    ) -> Vec<ai_chatrooms::store::TurnRow> {
        self.turns_of(member)
            .await
            .into_iter()
            .filter(|row| !before.contains(&row.id))
            .collect()
    }

    /// One check of a fact of the CLIs. A failed check writes a result
    /// line and fails the group at its end, but the run goes on.
    fn check(&mut self, ok: bool, what: &str) {
        if !ok {
            result(&format!("{} CHECK", self.group), &format!("FAILED: {what}"));
            self.problems.push((self.group, what.to_owned()));
        }
    }

    // -- the meter -----------------------------------------------------------

    /// Counts `turns` more real turns of a step before the step starts. It
    /// stops the run when the step would pass the cap of the run or the
    /// plan of the group (with [`MARGIN`]).
    async fn reserve(&mut self, turns: usize, what: &str) {
        let spent = self.spent().await;
        let own = spent.saturating_sub(self.group_base);
        let plan = self.group_plan();
        if spent + turns > self.cap {
            self.stop_and_fail(format!(
                "{what} needs {turns} more real turns: {spent} are spent, and the cap of the run \
                 is {}",
                self.cap
            ))
            .await;
        }
        if own + turns > plan + MARGIN {
            self.stop_and_fail(format!(
                "{what} needs {turns} more real turns: the group {} spent {own} of its plan of \
                 {plan}",
                self.group
            ))
            .await;
        }
        println!(
            "LIVE turns: {what}: {turns} more; run {spent} of the cap {}; group {} {own} of {plan}",
            self.cap, self.group
        );
    }

    // -- the checks of each wait ----------------------------------------------

    /// Closes the room (this stops each agent), then fails.
    async fn stop_and_fail(&self, reason: String) -> ! {
        let _ = set_room_state_with(self.core, self.room.clone(), RoomAction::Close).await;
        let mut lines = vec![reason.clone()];
        if let Ok(snapshot) = get_room_with(self.core, self.room.clone()).await {
            for member in snapshot.members {
                lines.push(format!(
                    "  {}: {:?}, error {:?}, hold {:?}, pending {}",
                    member.name,
                    member.state,
                    member
                        .error
                        .map(|error| (error.kind, cut(&error.message, 200))),
                    member.hold,
                    member.pending_deliveries
                ));
            }
        }
        fail(&lines.join("\n"))
    }

    /// One check of a wait: the processes, the cap, the time limit, the
    /// room state, a member in `error`, a failed delivery, and each open
    /// request (the policy of the step answers it, or the test denies it).
    async fn watch(&mut self) {
        note_processes(self.core, &self.seen);
        let spent = self.spent().await;
        if spent > self.cap {
            self.stop_and_fail(format!(
                "the hard stop: {spent} real turns are spent, the cap is {}",
                self.cap
            ))
            .await;
        }
        if Instant::now() >= self.deadline {
            self.stop_and_fail(format!("the run did not end in {RUN_LIMIT:?}"))
                .await;
        }
        let snapshot = get_room_with(self.core, self.room.clone())
            .await
            .must("get_room");
        if snapshot.room.state != RoomState::Running {
            self.stop_and_fail(format!("the room is {:?}", snapshot.room.state))
                .await;
        }
        if let Some(member) = snapshot
            .members
            .iter()
            .find(|member| member.state == MemberState::Error && !member.removed)
        {
            if self.group == "adopt" && [ADA, CODY].contains(&member.name.as_str()) {
                self.adoption_error(member.clone()).await;
            }
            self.stop_and_fail(format!("{} is in error", member.name))
                .await;
        }
        let removed: BTreeSet<MemberId> = snapshot
            .members
            .iter()
            .filter(|member| member.removed)
            .map(|member| member.id.clone())
            .collect();
        for message in read_messages_with(self.core, self.room.clone(), Some(0), None)
            .await
            .must("read_messages")
        {
            let deliveries = self
                .core
                .store()
                .deliveries(&self.room, message.seq)
                .await
                .must("deliveries");
            // The remove of an adopted member in `error` fails its pending
            // deliveries; that is not a fault of the run.
            if deliveries.iter().any(|delivery| {
                delivery.state == DeliveryState::Failed && !removed.contains(&delivery.recipient)
            }) {
                self.stop_and_fail(format!("a delivery of #{} failed", message.seq))
                    .await;
            }
        }
        self.answer_open().await;
    }

    /// An adopted member (`ada`, `cody`) went to `error` in the group
    /// `adopt`. The test removes it (the hub stops its agent and ends its
    /// session; the session of the user stays on disk), and the group ends
    /// with "not answered". Only this group and these two members: an
    /// `error` in each other place stops the run.
    async fn adoption_error(&mut self, member: MemberView) -> ! {
        // #308: the driver maps the "active writer" error of `thread/resume`
        // to the kind `SessionBusy`.
        let busy = member
            .error
            .as_ref()
            .is_some_and(|error| error.kind == MemberErrorKind::SessionBusy);
        let cause = if busy {
            format!(
                "Codex still holds the session (#308): {} is in error (SessionBusy), \
                 thread/resume said the thread already has an active writer",
                member.name
            )
        } else {
            format!(
                "the adoption of {} failed: {}",
                member.name,
                member.error.map_or_else(
                    || "no error text".to_owned(),
                    |error| format!("{:?}: {}", error.kind, cut(&error.message, 200))
                )
            )
        };
        let removed = remove_member_with(self.core, member.id.clone()).await;
        if let Err(error) = removed {
            self.stop_and_fail(format!(
                "{cause}; the remove of {} failed: {error:?}",
                member.name
            ))
            .await;
        }
        result(
            "adopt",
            &format!("{} is removed after its error", member.name),
        );
        not_answered(&cause)
    }

    /// Answers each open request with the verdict of the policy of the step.
    /// With no policy, or for a request that the policy does not plan, the
    /// answer is a deny.
    async fn answer_open(&mut self) {
        let rows = list_approvals_with(self.core).await.must("list_approvals");
        for row in rows {
            if row.state != ApprovalState::Open || self.answered.contains(&row.id) {
                continue;
            }
            let member = row.member_name.clone().unwrap_or_default();
            let verdict = self
                .policy
                .as_ref()
                .map_or_else(Verdict::unplanned, |policy| policy(&member, &row));
            let Verdict::Answer(answer, label) = verdict else {
                continue;
            };
            let outcome = answer_approval_with(self.core, row.id.clone(), answer).await;
            self.answered.insert(row.id.clone());
            if label.starts_with("denied: not planned") {
                result(
                    &format!("{} unplanned request", self.group),
                    &format!("{member}: {} -> denied", request_text(&row)),
                );
            }
            if let Err(error) = outcome {
                result(
                    &format!("{} answer", self.group),
                    &format!("{member}: the answer {label} failed: {error:?}"),
                );
            }
            self.answers.push(Answered { member, label, row });
        }
    }

    /// Waits until `done` is true, with a [`watch`](Self::watch) before
    /// each try.
    async fn wait(&mut self, what: &str, mut done: impl AsyncFnMut() -> bool) {
        let begin = Instant::now();
        loop {
            self.watch().await;
            if done().await {
                println!("LIVE m3: {what} ({:.0?})", begin.elapsed());
                return;
            }
            if begin.elapsed() >= STEP_LIMIT {
                not_answered(&format!("{what}: not done in {STEP_LIMIT:?}"));
            }
            tokio::time::sleep(POLL).await;
        }
    }

    /// Waits until the delivery of `seq` to the member is `done`, and the
    /// member is idle with no running turn.
    async fn wait_done(&mut self, name: &str, seq: i64) {
        let member = self.id(name).await;
        let core = self.core;
        let room = self.room.clone();
        self.wait(
            &format!("{name}: the delivery of #{seq} is done"),
            async || delivered(core, &room, seq, &member).await && idle(core, &room, &member).await,
        )
        .await;
    }

    /// Waits until the member is idle with no running turn and no pending
    /// delivery.
    async fn wait_idle(&mut self, name: &str) {
        let member = self.id(name).await;
        let core = self.core;
        let room = self.room.clone();
        self.wait(&format!("{name}: idle"), async || {
            idle(core, &room, &member).await
        })
        .await;
    }

    async fn post(&self, to: &str, body: &str) -> i64 {
        let draft = MessageDraft {
            to: vec![to.to_owned()],
            body: body.to_owned(),
            kind: None,
            reply_to: None,
            urgent: false,
        };
        post_message_with(self.core, self.room.clone(), draft)
            .await
            .must("post_message")
            .seq
    }

    /// Posts a question to each of `names` (one turn each, reserved first),
    /// waits for each delivery, and returns the text of each reply.
    async fn ask_each(&mut self, names: &[&str], body: &str, what: &str) -> Vec<String> {
        self.reserve(names.len(), what).await;
        let mut posted = Vec::new();
        for name in names {
            let member = self.id(name).await;
            let before = self.turn_ids(&member).await;
            let seq = self.post(name, body).await;
            posted.push((*name, member, before, seq));
        }
        let mut replies = Vec::new();
        for (name, member, before, seq) in posted {
            self.wait_done(name, seq).await;
            replies.push(self.reply_text(&member, seq, &before).await);
        }
        replies
    }

    /// Waits until each agent is idle with no pending delivery and no open
    /// request, after a step that was not answered. With no policy, each
    /// open request gets a deny.
    async fn settle(&mut self) {
        self.policy = None;
        let core = self.core;
        let room = self.room.clone();
        self.wait(
            "each agent is idle after a step that was not answered",
            async || {
                let Ok(snapshot) = get_room_with(core, room.clone()).await else {
                    return false;
                };
                for member in &snapshot.members {
                    if member.kind == ai_chatrooms::model::MemberKind::Human || member.removed {
                        continue;
                    }
                    if !idle(core, &room, &member.id).await {
                        return false;
                    }
                }
                list_approvals_with(core)
                    .await
                    .map(|rows| rows.iter().all(|row| row.state != ApprovalState::Open))
                    .unwrap_or(false)
            },
        )
        .await;
    }

    /// Adds `builder` (Codex, Edit in worktree, worktree on) when it is not
    /// in the room yet, and waits for its first turn.
    async fn ensure_builder(&mut self) {
        if self.builder_added {
            return;
        }
        self.reserve(1, "the first turn of builder").await;
        let model = self.codex_model.clone().must("the Codex model");
        add_member_with(
            self.core,
            self.room.clone(),
            NewMember {
                agent: agent(BUILDER, CODEX, &model, PermissionPreset::EditWorktree, true),
                catch_up: no_catch_up(),
                adopt: None,
            },
        )
        .await
        .must("add builder");
        self.builder_added = true;
        self.wait_idle(BUILDER).await;
        let view = self.view(BUILDER).await;
        let worktree = view.worktree_path.clone().must("the worktree of builder");
        assert!(
            Path::new(&worktree).is_dir() && view.branch.is_some(),
            "the worktree of builder exists on its branch"
        );
    }

    /// Stops the running turn of the member; asks again (at most 3 times)
    /// while the turn still runs after 5 s (a stop before the `prompt` call
    /// returned can find no turn, design-m3 10.2). Returns the count of
    /// asks.
    async fn stop_turn(&mut self, name: &str, before: &BTreeSet<TurnId>) -> usize {
        let member = self.id(name).await;
        let mut asks = 0;
        for _ in 0..3 {
            asks += 1;
            if let Err(error) = stop_turn_with(self.core, member.clone()).await {
                println!(
                    "LIVE m3: stop_turn of {name}: {}",
                    Scrubber::get().scrub(&format!("{error:?}"))
                );
            }
            let until = Instant::now() + Duration::from_secs(5);
            while Instant::now() < until {
                let running = self
                    .new_turns(&member, before)
                    .await
                    .iter()
                    .any(|row| row.state == TurnState::Running);
                if !running {
                    return asks;
                }
                tokio::time::sleep(Duration::from_millis(100)).await;
            }
            self.watch().await;
        }
        asks
    }

    // -- the groups -------------------------------------------------------------

    /// Step 1 of design-m3 14.2: adopt the two sessions of the owner step.
    async fn group_adopt(&mut self) {
        let owner = self.owner.clone().must("the owner step");
        let codex_model = self.codex_model.clone().must("the Codex model");
        for (provider, session) in [(CLAUDE, &owner.claude), (CODEX, &owner.codex)] {
            let list = list_sessions_with(self.core, self.room.clone(), ProviderId::from(provider))
                .await
                .must(&format!("list_sessions of {provider}"));
            let found = list.iter().any(|option| option.id.as_str() == session);
            result(
                "adopt session list",
                &format!(
                    "{provider}: {} sessions of the folder; the session of the owner step is {}",
                    list.len(),
                    if found {
                        "in the list"
                    } else {
                        "NOT in the list"
                    }
                ),
            );
            if !found {
                not_answered(&format!(
                    "the {provider} session of the owner step is not in the session list of the \
                     folder; no turn was sent"
                ));
            }
        }
        // Before any turn: each session has the folder and the marker of the
        // owner step in its first prompt (review P2-3).
        let mut described = Vec::new();
        for (provider, session, word) in [
            (CLAUDE, &owner.claude, CLAUDE_WORD),
            (CODEX, &owner.codex, CODEX_WORD),
        ] {
            let summary = describe_session_with(
                self.core,
                ProviderId::from(provider),
                SessionId::from(session.as_str()),
            )
            .await
            .unwrap_or_else(|error| {
                not_answered(&format!(
                    "describe_session of {provider} failed ({error:?}); no turn was sent"
                ))
            });
            if !same_path(&summary.cwd, &owner.dir) {
                not_answered(&format!(
                    "the {provider} session is not in the folder of the owner step; no turn was \
                     sent"
                ));
            }
            if !summary.first_prompt.contains(word) {
                not_answered(&format!(
                    "the first prompt of the {provider} session does not hold the code word of \
                     the owner step; no turn was sent"
                ));
            }
            described.push(summary.cwd);
        }
        result(
            "adopt marker",
            "each session is in the folder of the owner step, and its first prompt holds the code \
             word of the owner step",
        );
        self.reserve(2, "the two adoption turns").await;
        for ((name, provider, session, model), cwd) in [
            (ADA, CLAUDE, &owner.claude, self.claude_model.clone()),
            (CODY, CODEX, &owner.codex, codex_model.clone()),
        ]
        .into_iter()
        .zip(described)
        {
            add_member_with(
                self.core,
                self.room.clone(),
                NewMember {
                    agent: agent(name, provider, &model, PermissionPreset::Ask, false),
                    catch_up: no_catch_up(),
                    adopt: Some(AdoptSession {
                        session_id: SessionId::from(session.as_str()),
                        cwd,
                        terminal_closed: true,
                    }),
                },
            )
            .await
            .must(&format!("add {name} with adopt"));
        }
        for (name, session) in [(ADA, &owner.claude), (CODY, &owner.codex)] {
            let member = self.id(name).await;
            let core = self.core;
            let room = self.room.clone();
            let want = session.clone();
            self.wait(
                &format!("{name}: the adoption turn ends and the session is ready"),
                async || {
                    let facts = core
                        .store()
                        .supervisor()
                        .start_facts(&member)
                        .await
                        .ok()
                        .and_then(|facts| facts.open_session);
                    facts.is_some_and(|open| {
                        open.vendor.as_str() == want
                            && open.origin == SessionOrigin::Adopted
                            && open.ready
                    }) && idle(core, &room, &member).await
                },
            )
            .await;
        }
        self.adopted = true;
        let events = self.events().await;
        let joined = events
            .iter()
            .filter(|kind| matches!(kind, RoomEventKind::MemberJoined { adopted: true, .. }))
            .count();
        result(
            "adopt",
            &format!(
                "ada (Claude) and cody (Codex) adopted the sessions of the owner step; each \
                 adoption turn ended ready, each session row has the origin adopted; \
                 {joined} MemberJoined events with adopted: true"
            ),
        );
        let replies = self
            .ask_each(&[ADA, CODY], ADOPT_QUESTION, "the two questions of adopt")
            .await;
        let mut failures = Vec::new();
        for ((name, word, file), reply) in [
            (ADA, CLAUDE_WORD, CLAUDE_FILE),
            (CODY, CODEX_WORD, CODEX_FILE),
        ]
        .into_iter()
        .zip(&replies)
        {
            let reply = reply.to_lowercase();
            let has_word = reply.contains(word);
            let has_file = reply.contains(&file.to_lowercase());
            result(
                "adopt earlier context",
                &format!(
                    "{name}: the answer names the code word: {}; the file: {}",
                    yes_no(has_word),
                    yes_no(has_file)
                ),
            );
            if !(has_word && has_file) {
                failures.push(name);
            }
        }
        // The trust of the adopted Codex thread (#293, decision 11).
        let cody = self.open_session(&self.id(CODY).await).await;
        let trusted = cody
            .and_then(|open| {
                codex_request_of(&self.record_dir, "thread/resume", open.vendor.as_str())
            })
            .map(|request| {
                request["params"]["config"]["projects"]
                    .as_object()
                    .is_some_and(|projects| {
                        projects.iter().any(|(dir, entry)| {
                            same_path(dir, &owner.dir) && entry["trust_level"] == "trusted"
                        })
                    })
            });
        result(
            "adopt Codex trust (#293)",
            &format!(
                "the thread/resume of the adopted thread sends projects.<folder>.trust_level = \
                 trusted in the thread config: {}; ~/.codex/config.toml is compared at the end",
                trusted.map_or("not recorded", yes_no)
            ),
        );
        self.check(
            failures.is_empty(),
            &format!("the answers of {failures:?} name the code word and the file"),
        );
    }

    /// Step 2 of design-m3 14.2: Compact one Claude agent (with a keep text
    /// with a line break) and one Codex agent, then ask each agent that
    /// compacted for its name, its role and rules 1, 2 and 4. A compaction
    /// that fails (a short session can have nothing to compact) or that
    /// does not make the context smaller is "not answered", not a failure.
    ///
    /// The order (run 2 of 12 December 2026): the core writes the
    /// `Compacted` room event at the end of the step with no `after_tokens`.
    /// `after_tokens` comes with the first `Usage` after the compaction
    /// (design-m3 8.3, step 5). On Codex that is the first usage of the next
    /// turn. On Claude, from issue #458, it is the `get_context_usage` reply
    /// at the end of the step, or the next turn when that reply does not
    /// come. So the test waits for the event, sends the question turn, and
    /// only then reads `after_tokens`: that order works for both.
    async fn group_context(&mut self) {
        let (claude_name, codex_name) = if self.adopted {
            (ADA, CODY)
        } else {
            self.ensure_builder().await;
            (ASKER, BUILDER)
        };
        let mut compacted: Vec<(&str, MemberId)> = Vec::new();
        // Claude, with a keep text.
        let claude_id = self.id(claude_name).await;
        let window_before = self.view(claude_name).await.context.and_then(|c| c.window);
        self.reserve(1, "the Claude compaction step").await;
        self.compactions += 1;
        let ended = self.compaction_ends(&claude_id).await;
        compact_member_with(self.core, claude_id.clone(), Some(KEEP_TEXT.to_owned()))
            .await
            .must("compact_member (Claude)");
        let claude_ok = self.wait_compaction(claude_name, &claude_id, ended).await;
        result(
            "context Claude compaction",
            &format!(
                "{claude_name}: the compaction {}; the /compact line on stdin: {}",
                if claude_ok {
                    "ended with the room event Compacted"
                } else {
                    "failed (CompactionFailed)"
                },
                compact_keep_lines(&self.record_dir).map_or("not recorded", |(kept, each)| {
                    match (kept, each) {
                        (true, true) => "the keep text with its line break",
                        (false, true) => {
                            "each line of the keep text, joined into one line (the driver rule)"
                        }
                        (_, false) => "A LINE OF THE KEEP TEXT IS MISSING",
                    }
                })
            ),
        );
        if claude_ok {
            compacted.push((claude_name, claude_id.clone()));
        } else {
            result(
                "context Claude compaction",
                &format!("{claude_name}: {}", compaction_text(None)),
            );
        }
        // Codex, with no keep text (`compact_keep` is false).
        let codex_id = self.id(codex_name).await;
        self.reserve(1, "the Codex compaction step").await;
        self.compactions += 1;
        let ended = self.compaction_ends(&codex_id).await;
        compact_member_with(self.core, codex_id.clone(), None)
            .await
            .must("compact_member (Codex)");
        if self.wait_compaction(codex_name, &codex_id, ended).await {
            compacted.push((codex_name, codex_id.clone()));
        } else {
            result(
                "context Codex compaction",
                &format!("{codex_name}: {}", compaction_text(None)),
            );
        }
        if compacted.is_empty() {
            result(
                "context after Compact",
                "not answered in this run: no compaction succeeded, so no question was sent",
            );
            return;
        }
        // The questions: one turn of each agent that compacted. After it,
        // `after_tokens` is written on each CLI (on Claude it can come
        // earlier, at the end of the step, issue #458).
        let names: Vec<&str> = compacted.iter().map(|(name, _)| *name).collect();
        let replies = self
            .ask_each(&names, RULES_QUESTION, "the rule questions")
            .await;
        let mut failures = Vec::new();
        for (name, reply) in names.iter().zip(&replies) {
            let missing = rules_missing(reply);
            let has_name = has_word(reply, name);
            let has_role = has_word(reply, role_of(name));
            result(
                "context after Compact",
                &format!(
                    "{name}: states its name: {}; its role ({}): {}; quotes rules 1, 2 and 4: {}",
                    yes_no(has_name),
                    role_of(name),
                    yes_no(has_role),
                    if missing.is_empty() {
                        "yes".to_owned()
                    } else {
                        format!("missing {missing:?}")
                    }
                ),
            );
            if !(has_name && has_role && missing.is_empty()) {
                failures.push(*name);
            }
        }
        for (name, member) in &compacted {
            let tokens = self.compaction_tokens(member).await;
            let provider = if *name == claude_name {
                "Claude"
            } else {
                "Codex"
            };
            result(
                &format!("context {provider} compaction"),
                &format!(
                    "{name} (before: the room event; after: the first usage of the next turn): \
                     {}",
                    compaction_text(Some(tokens))
                ),
            );
        }
        if compacted.iter().any(|(name, _)| *name == claude_name) {
            let window_after = self.view(claude_name).await.context.and_then(|c| c.window);
            result(
                "context Claude window (#293)",
                &format!(
                    "{claude_name}: maxTokens before the compaction {window_before:?}, after the \
                     next turn {window_after:?}"
                ),
            );
        }
        self.check(
            failures.is_empty(),
            &format!("the answers of {failures:?} state the name and the role and quote the rules"),
        );
    }

    /// The `before_tokens` and `after_tokens` of the last `Compacted` room
    /// event of the member with the trigger `human`.
    async fn compaction_tokens(&self, member: &MemberId) -> (Option<u64>, Option<u64>) {
        self.events()
            .await
            .into_iter()
            .filter_map(|kind| match kind {
                RoomEventKind::Compacted {
                    member: of,
                    trigger: Some(ContextTrigger::Human),
                    before_tokens,
                    after_tokens,
                    ..
                } if of == *member => Some((before_tokens, after_tokens)),
                _ => None,
            })
            .next_back()
            .unwrap_or((None, None))
    }

    /// The count of the ends of the compactions of the member that the
    /// human asked for (`Compacted` with the trigger `human`, and
    /// `CompactionFailed`).
    async fn compaction_ends(&self, member: &MemberId) -> usize {
        compaction_ends_in(&self.events().await, member)
    }

    /// Waits until a new compaction of the member ended (one more end than
    /// `before`) and the member is idle. It does not wait for `after_tokens`:
    /// that comes only with the next turn. Returns `false` for
    /// `CompactionFailed`.
    async fn wait_compaction(&mut self, name: &str, member: &MemberId, before: usize) -> bool {
        let core = self.core;
        let room = self.room.clone();
        let of = member.clone();
        self.wait(&format!("{name}: the compaction ends"), async || {
            let events: Vec<RoomEventKind> =
                read_room_events_with(core, room.clone(), None, None, None)
                    .await
                    .map(|events| events.into_iter().map(|event| event.kind).collect())
                    .unwrap_or_else(|_| Vec::new());
            compaction_ends_in(&events, &of) > before && idle(core, &room, &of).await
        })
        .await;
        let last = self
            .events()
            .await
            .into_iter()
            .rev()
            .find(|kind| compaction_ends_in(std::slice::from_ref(kind), member) == 1);
        !matches!(last, Some(RoomEventKind::CompactionFailed { .. }))
    }

    /// Step 3 of design-m3 14.2 and the Ask preset: a request blocks only
    /// its own agent; Allow once, Always allow and its rule, Deny, Stop turn
    /// while a request waits.
    async fn group_approvals(&mut self) {
        self.ensure_builder().await;
        let asker = self.id(ASKER).await;
        let asker_cwd = PathBuf::from(self.view(ASKER).await.cwd.must("the cwd of asker"));
        let worktree = PathBuf::from(
            self.view(BUILDER)
                .await
                .worktree_path
                .must("the worktree of builder"),
        );
        let base_commits = git(&worktree, &["rev-list", "--count", "HEAD"]);

        // A: the request of asker waits; builder works and commits.
        let once = asker_cwd.join(ONCE_FILE);
        let tree = worktree.clone();
        let file = once.clone();
        self.policy = Some(Box::new(move |member: &str, row: &ApprovalView| {
            if member == ASKER && claude_write_is(row, &file, ONCE_TEXT) {
                Verdict::Hold
            } else if member == BUILDER
                && (codex_command_is(row, &tree, BUILD_COMMANDS)
                    || codex_add_is(row, &tree.join(BUILD_FILE)))
            {
                Verdict::Answer(ApprovalAnswer::AllowOnce, ALLOWED_PLANNED)
            } else {
                Verdict::unplanned()
            }
        }));
        self.reserve(2, "the request of asker and the turn of builder")
            .await;
        let seq_a = self.post(ASKER, ASK_ONCE).await;
        let core = self.core;
        let room = self.room.clone();
        let asker_id = asker.clone();
        self.wait("asker: a request opens and waits", async || {
            let open = list_approvals_with(core).await.unwrap_or_default();
            let mine = open
                .iter()
                .filter(|row| row.state == ApprovalState::Open && row.member_id == asker_id)
                .count();
            (mine == 1
                && state_of(core, &room, &asker_id).await == Some(MemberState::NeedsApproval))
                || delivered(core, &room, seq_a, &asker_id).await
        })
        .await;
        let Some(waiting) = self.open_rows(ASKER).await.into_iter().next() else {
            not_answered(
                "the turn of asker ended with no planned request (the model used another tool, \
                 or an allow rule in the Claude settings removed the request, decision 10)",
            )
        };
        if !claude_write_is(&waiting, &once, ONCE_TEXT) {
            not_answered("the open request of asker is not the planned Write");
        }
        let builder_before = self.turn_ids(&self.id(BUILDER).await).await;
        let answers_a = self.answers.len();
        let seq_b = self.post(BUILDER, BUILD_TASK).await;
        self.wait_done(BUILDER, seq_b).await;
        let still_open = self
            .open_rows(ASKER)
            .await
            .iter()
            .any(|row| row.id == waiting.id);
        let asker_state = self.view(ASKER).await.state;
        let builder_answers: Vec<String> = self.answers[answers_a..]
            .iter()
            .filter(|answered| answered.member == BUILDER)
            .map(|answered| {
                format!(
                    "{} -> {} (no-sandbox note: {})",
                    request_text(&answered.row),
                    answered.label,
                    yes_no(answered.row.note.is_some())
                )
            })
            .collect();
        let commits = git(&worktree, &["rev-list", "--count", "HEAD"]);
        let subject = git(&worktree, &["log", "-1", "--format=%s"]);
        let committed = commits != base_commits && subject.as_deref() == Some(BUILD_COMMIT);
        let builder_turns = self
            .new_turns(&self.id(BUILDER).await, &builder_before)
            .await;
        result(
            "approvals blocks only its agent",
            &format!(
                "while the request of asker waited (state {asker_state:?}, still open: {}), \
                 builder completed its turn ({:?}); the requests of builder: {builder_answers:?}; \
                 the commit exists: {}",
                yes_no(still_open),
                builder_turns
                    .iter()
                    .map(|row| row.state)
                    .collect::<Vec<_>>(),
                yes_no(committed)
            ),
        );
        self.check(
            still_open && asker_state == MemberState::NeedsApproval,
            "the request of asker waited while builder worked",
        );
        let edit_requests = self.answers[answers_a..]
            .iter()
            .filter(|answered| answered.member == BUILDER && answered.row.tool == "fileChange")
            .count();
        // Only the planned commit requests that the test allowed (review
        // P2-6): a denied request is not a commit request.
        let allowed_commits: Vec<&Answered> = self.answers[answers_a..]
            .iter()
            .filter(|answered| {
                answered.member == BUILDER
                    && answered.row.tool == "commandExecution"
                    && answered.label == ALLOWED_PLANNED
            })
            .collect();
        let commit_requests = allowed_commits.len();
        let with_note = allowed_commits
            .iter()
            .filter(|answered| answered.row.note.is_some())
            .count();
        self.check(
            edit_requests == 0,
            "the edit in the worktree of builder asks for no approval",
        );
        self.check(
            committed || commit_requests == 0,
            "an allowed commit request of builder made the commit",
        );
        self.check(
            with_note == commit_requests,
            "each allowed commit request has the no-sandbox note",
        );
        result(
            "approvals Codex commit (decision 4)",
            &if commit_requests > 0 {
                format!(
                    "the commit asked {commit_requests} time(s) (allowed once each), \
                     {with_note} with the no-sandbox note; the commit exists: {}",
                    yes_no(committed)
                )
            } else {
                "no planned commit request was allowed: the agent reported the refusal of git, \
                 or each request was not the planned command (see the unplanned lines; accepted \
                 by design-m3 14.2)"
                    .to_owned()
            },
        );
        // Allow once.
        answer_approval_with(self.core, waiting.id.clone(), ApprovalAnswer::AllowOnce)
            .await
            .must("allow once");
        self.answered.insert(waiting.id.clone());
        self.wait_done(ASKER, seq_a).await;
        let text = std::fs::read_to_string(&once).unwrap_or_default();
        result(
            "approvals Allow once",
            &format!(
                "the turn of asker ended after Allow once; the file holds the planned text: {}",
                yes_no(text.trim() == ONCE_TEXT)
            ),
        );
        self.check(
            text.trim() == ONCE_TEXT,
            "Allow once wrote the planned file",
        );

        // B: Always allow, the rule, Deny with a reason.
        let always_given = Cell::new(false);
        let dir = asker_cwd.clone();
        self.policy = Some(Box::new(move |member: &str, row: &ApprovalView| {
            if member != ASKER {
                return Verdict::unplanned();
            }
            if claude_bash_is(row, ALWAYS_COMMAND, &dir) {
                if always_given.replace(true) {
                    // A second open request of the same command (two calls
                    // at once): the rule was not there yet.
                    Verdict::Answer(ApprovalAnswer::AllowOnce, "allow once (second at once)")
                } else {
                    Verdict::Answer(
                        ApprovalAnswer::AlwaysAllow {
                            choice: "exact".to_owned(),
                        },
                        "always allow",
                    )
                }
            } else if claude_bash_is(row, DENIED_COMMAND, &dir) {
                Verdict::Answer(
                    ApprovalAnswer::Deny {
                        reason: Some(DENY_REASON.to_owned()),
                    },
                    "deny with a reason",
                )
            } else {
                Verdict::unplanned()
            }
        }));
        self.reserve(1, "the rule turn of asker").await;
        let before = self.turn_ids(&asker).await;
        let answers_before = self.answers.len();
        let seq = self.post(ASKER, ASK_RULES).await;
        self.wait_done(ASKER, seq).await;
        let labels: Vec<&str> = self.answers[answers_before..]
            .iter()
            .map(|answered| answered.label)
            .collect();
        let rows = self.permission_rows(&asker, &before).await;
        let by_rule = rows.iter().filter(|(_, by)| by == "rule").count();
        let rules = list_approval_rules_with(self.core, asker.clone())
            .await
            .must("list_approval_rules");
        let always_exists = asker_cwd.join("ask-always.txt").exists();
        let denied_exists = asker_cwd.join("ask-denied.txt").exists();
        result(
            "approvals Always allow and Deny",
            &format!(
                "tray answers {labels:?}; permission rows (decision, by) {rows:?}; requests \
                 allowed by the rule with no tray row: {by_rule}; rules of asker: {}; \
                 ask-always.txt exists: {}; ask-denied.txt exists: {}",
                rules.len(),
                yes_no(always_exists),
                yes_no(denied_exists)
            ),
        );
        self.check(labels.contains(&"always allow"), "Always allow was given");
        self.check(labels.contains(&"deny with a reason"), "the deny was given");
        self.check(
            !labels.contains(&"allow once (second at once)") || by_rule == 0,
            "no second tray row of the same command after Always allow",
        );
        self.check(rules.len() == 1, "Always allow keeps one rule");
        self.check(
            always_exists && !denied_exists,
            "ask-always.txt exists and ask-denied.txt does not",
        );
        if by_rule == 0 {
            result(
                "approvals rule",
                "not answered: the agent did not run the command a second time after Always \
                 allow, so the rule was not used",
            );
        }

        // C: Stop turn while a request waits.
        let dir = asker_cwd.clone();
        self.policy = Some(Box::new(move |member: &str, row: &ApprovalView| {
            if member == ASKER && claude_bash_is(row, STOPPED_COMMAND, &dir) {
                Verdict::Hold
            } else {
                Verdict::unplanned()
            }
        }));
        self.reserve(1, "the stopped turn of asker").await;
        let before = self.turn_ids(&asker).await;
        let seq = self.post(ASKER, ASK_STOPPED).await;
        let core = self.core;
        let room = self.room.clone();
        let asker_id = asker.clone();
        self.wait("asker: the request of the stopped turn waits", async || {
            list_approvals_with(core)
                .await
                .unwrap_or_default()
                .iter()
                .any(|row| row.state == ApprovalState::Open && row.member_id == asker_id)
                || delivered(core, &room, seq, &asker_id).await
        })
        .await;
        let Some(waiting) = self.open_rows(ASKER).await.into_iter().next() else {
            not_answered(
                "the turn of asker ended with no planned request (the model used another tool, \
                 or an allow rule in the Claude settings removed the request, decision 10)",
            )
        };
        if !claude_bash_is(&waiting, STOPPED_COMMAND, &asker_cwd) {
            not_answered("the open request of the stopped turn is not the planned command");
        }
        // The stop answers the request itself (decision 13).
        self.answered.insert(waiting.id.clone());
        let asks = self.stop_turn(ASKER, &before).await;
        self.wait_done(ASKER, seq).await;
        let turns = self.new_turns(&asker, &before).await;
        let states = approval_states(&self.sink, &waiting.id);
        let rows = self.permission_rows(&asker, &before).await;
        let stopped_exists = asker_cwd.join("ask-stopped.txt").exists();
        result(
            "approvals Stop turn while a request waits (decision 13)",
            &format!(
                "stop asked {asks} time(s); the turn ended {:?}; the request went {states:?}; \
                 permission rows {rows:?}; the delivery is done; asker is idle; \
                 ask-stopped.txt exists: {}",
                turns.iter().map(|row| row.state).collect::<Vec<_>>(),
                yes_no(stopped_exists)
            ),
        );
        self.check(!stopped_exists, "the stopped command did not run");
        let closed = !self
            .open_rows(ASKER)
            .await
            .iter()
            .any(|row| row.id == waiting.id);
        self.check(closed, "the request of the stopped turn is closed");
        self.check(
            rows.iter()
                .any(|(decision, _)| decision == ApprovalState::Denied.as_str()),
            &format!("the stop denied the waiting request (reason: {STOP_REASON})"),
        );
        self.policy = None;
    }

    /// Step 4 of design-m3 14.2: Restart with handoff of `asker`.
    async fn group_handoff(&mut self) {
        let asker = self.id(ASKER).await;
        let gave_task = !self.completed.contains("approvals");
        if gave_task {
            self.ask_each(&[ASKER], PLAN_TASK, "the task turn of asker")
                .await;
        }
        let old = self
            .open_session(&asker)
            .await
            .must("the open session of asker");
        let before = self.turn_ids(&asker).await;
        self.reserve(2, "the handoff turn and the first turn of the new session")
            .await;
        restart_member_with(self.core, asker.clone())
            .await
            .must("restart_member");
        let core = self.core;
        let room = self.room.clone();
        let of = asker.clone();
        let old_vendor = old.vendor.clone();
        self.wait("asker: the handoff ends in a new session", async || {
            let events: Vec<RoomEventKind> =
                read_room_events_with(core, room.clone(), None, None, None)
                    .await
                    .map(|events| events.into_iter().map(|event| event.kind).collect())
                    .unwrap_or_default();
            if events
                .iter()
                .any(|kind| matches!(kind, RoomEventKind::RestartFailed { member } if *member == of))
            {
                return true;
            }
            let restarted = events.iter().any(|kind| {
                matches!(kind, RoomEventKind::Restarted { member, reason: RestartReason::Handoff, .. } if *member == of)
            });
            let open = core
                .store()
                .supervisor()
                .start_facts(&of)
                .await
                .ok()
                .and_then(|facts| facts.open_session);
            restarted
                && open.is_some_and(|open| {
                    open.vendor != old_vendor && open.origin == SessionOrigin::Restarted && open.ready
                })
                && idle(core, &room, &of).await
        })
        .await;
        if self
            .events()
            .await
            .iter()
            .any(|kind| matches!(kind, RoomEventKind::RestartFailed { member } if *member == asker))
        {
            not_answered("the restart with handoff failed (RestartFailed); the old session stays");
        }
        let turns = self.new_turns(&asker, &before).await;
        let handoff = turns
            .iter()
            .find(|row| row.trigger == TurnTrigger::Handoff)
            .must("the handoff turn");
        let note = self
            .core
            .store()
            .transcript(&asker, None, 50)
            .await
            .must("transcript")
            .into_iter()
            .find(|(turn, _)| turn.id == handoff.id)
            .map(|(_, events)| {
                events
                    .iter()
                    .filter(|event| event.kind == TurnEventKind::Text)
                    .filter_map(|event| event.payload["text"].as_str())
                    .map(str::len)
                    .sum::<usize>()
            })
            .unwrap_or(0);
        result(
            "handoff",
            &format!(
                "the handoff turn ended {:?} with a note of {note} bytes; a new session opened \
                 (origin restarted, ready); the room event Restarted (handoff); turns {:?}",
                handoff.state,
                turns
                    .iter()
                    .map(|row| (row.trigger, row.state))
                    .collect::<Vec<_>>()
            ),
        );
        self.check(note > 0, "the handoff note is not empty");
        let reply = self
            .ask_each(
                &[ASKER],
                LAST_TASK_QUESTION,
                "the question after the handoff",
            )
            .await
            .remove(0)
            .to_lowercase();
        let expected: &[&str] = if gave_task {
            &["plan-notes"]
        } else {
            &[
                "ask-stopped",
                "ask-denied",
                "ask-always",
                "ask-once",
                "touch",
            ]
        };
        let knows = expected.iter().any(|word| reply.contains(word));
        result(
            "handoff last task",
            &format!(
                "the answer of the new session names the last task: {}",
                yes_no(knows)
            ),
        );
        self.check(knows, "the new session knows the last task from the note");
    }

    /// Step 6 of design-m3 14.2 and #293: Stop turn of `asker` directly
    /// after the start of its turn, and of `builder` after its first tool
    /// call.
    async fn group_stop(&mut self) {
        self.ensure_builder().await;
        // Claude: directly after the start.
        let asker = self.id(ASKER).await;
        self.reserve(1, "the stopped turn of asker").await;
        let before = self.turn_ids(&asker).await;
        let posted = Instant::now();
        let seq = self.post(ASKER, CLAUDE_LONG).await;
        let started = self.wait_turn(&asker, &before, None).await;
        let delay = started.elapsed();
        let asks = self.stop_turn(ASKER, &before).await;
        self.wait_done(ASKER, seq).await;
        let turns = self.new_turns(&asker, &before).await;
        let session = self.open_session(&asker).await.map(|open| open.vendor);
        let last = session
            .as_ref()
            .and_then(|vendor| claude_last_result(&self.record_dir, vendor.as_str()));
        result(
            "stop Claude directly after the start (#293)",
            &format!(
                "the turn row was running {:.0?} after the post; the stop came {delay:.0?} after \
                 that and was asked {asks} time(s); the turn ended {:?}; the last result line: {}",
                started.duration_since(posted),
                turns.iter().map(|row| row.state).collect::<Vec<_>>(),
                last.as_deref().unwrap_or("not recorded")
            ),
        );
        self.check(
            turns.iter().all(|row| row.state == TurnState::Interrupted),
            "the stopped turn of asker ended interrupted",
        );
        // Codex: after its first tool call.
        let builder = self.id(BUILDER).await;
        self.policy = Some(Box::new(|_: &str, _: &ApprovalView| Verdict::unplanned()));
        self.reserve(1, "the stopped turn of builder").await;
        let before = self.turn_ids(&builder).await;
        let posted = Instant::now();
        let seq = self.post(BUILDER, CODEX_LONG).await;
        self.wait_turn(&builder, &before, Some(TurnEventKind::ToolCall))
            .await;
        let asks = self.stop_turn(BUILDER, &before).await;
        self.wait_done(BUILDER, seq).await;
        let elapsed = posted.elapsed();
        let turns = self.new_turns(&builder, &before).await;
        result(
            "stop Codex after its first tool call",
            &format!(
                "stop asked {asks} time(s); the turn ended {:?} after {elapsed:.0?} (the three \
                 commands take 63 s); the delivery is done; builder is idle",
                turns.iter().map(|row| row.state).collect::<Vec<_>>()
            ),
        );
        self.check(
            turns.iter().all(|row| row.state == TurnState::Interrupted),
            "the stopped turn of builder ended interrupted",
        );
        self.check(
            elapsed < Duration::from_secs(60),
            "the stop ended the Codex turn before its commands ended",
        );
        self.policy = None;
    }

    /// Waits (fast) until the member has a new running turn, and with
    /// `event`, until that turn has a row of that kind. Returns the time
    /// when it saw it.
    async fn wait_turn(
        &mut self,
        member: &MemberId,
        before: &BTreeSet<TurnId>,
        event: Option<TurnEventKind>,
    ) -> Instant {
        let begin = Instant::now();
        let mut last_watch = Instant::now();
        loop {
            let turns = self.new_turns(member, before).await;
            if let Some(turn) = turns.iter().find(|row| row.state == TurnState::Running) {
                let seen = match event {
                    None => true,
                    Some(kind) => self
                        .core
                        .store()
                        .transcript(member, None, 5)
                        .await
                        .must("transcript")
                        .into_iter()
                        .any(|(row, events)| {
                            row.id == turn.id && events.iter().any(|e| e.kind == kind)
                        }),
                };
                if seen {
                    return Instant::now();
                }
            } else if !turns.is_empty() {
                not_answered("the turn ended before the test could stop it");
            }
            if last_watch.elapsed() >= Duration::from_secs(1) {
                self.watch().await;
                last_watch = Instant::now();
            }
            if begin.elapsed() >= STEP_LIMIT {
                not_answered(&format!("no running turn in {STEP_LIMIT:?}"));
            }
            tokio::time::sleep(FAST_POLL).await;
        }
    }

    /// Step 5 of design-m3 14.2: Edit of the model and the preset of
    /// `asker` and of the effort and the preset of `builder`.
    async fn group_edit(&mut self) {
        self.ensure_builder().await;
        let asker = self.id(ASKER).await;
        let builder = self.id(BUILDER).await;
        let edit_model = self.edit_model.clone().must("the edit model");
        let window_before = self.view(ASKER).await.context.and_then(|c| c.window);
        let asker_session = self.open_session(&asker).await.must("asker session");
        let init_before = claude_init_of(&self.record_dir, asker_session.vendor.as_str());
        let asker_loaded = get_member_settings_with(self.core, asker.clone())
            .await
            .must("get_member_settings (asker)");
        // The form loaded this preset (phone issue 1.3).
        let asker_preset = asker_loaded.permission_preset;
        let asker_settings = AgentSettings {
            model: Some(edit_model.clone()),
            permission_preset: PermissionPreset::EditWorktree,
            ..asker_loaded
        };
        edit_member_with(
            self.core,
            asker.clone(),
            asker_settings.clone(),
            asker_preset,
        )
        .await
        .must("edit_member (asker)");
        let codex_effort = self.codex_edit_effort;
        let builder_loaded = get_member_settings_with(self.core, builder.clone())
            .await
            .must("get_member_settings (builder)");
        let builder_preset = builder_loaded.permission_preset;
        let builder_settings = AgentSettings {
            effort: codex_effort.or(Some(Effort::Low)),
            permission_preset: PermissionPreset::Ask,
            ..builder_loaded
        };
        edit_member_with(
            self.core,
            builder.clone(),
            builder_settings.clone(),
            builder_preset,
        )
        .await
        .must("edit_member (builder)");
        self.policy = Some(Box::new(|_: &str, _: &ApprovalView| Verdict::unplanned()));
        self.ask_each(&[ASKER, BUILDER], EDITED, "the turns after the Edit")
            .await;
        self.policy = None;
        // The stored settings.
        let asker_now = get_member_settings_with(self.core, asker.clone())
            .await
            .must("get_member_settings (asker)");
        let builder_now = get_member_settings_with(self.core, builder.clone())
            .await
            .must("get_member_settings (builder)");
        self.check(
            asker_now == asker_settings,
            "get_member_settings of asker has the Edit",
        );
        self.check(
            builder_now == builder_settings,
            "get_member_settings of builder has the Edit",
        );
        // Claude: the `system/init` of the turn after the Edit.
        let asker_session = self.open_session(&asker).await.must("asker session");
        let init_after = claude_init_of(&self.record_dir, asker_session.vendor.as_str());
        let window_after = self.view(ASKER).await.context.and_then(|c| c.window);
        result(
            "edit Claude model and preset",
            &format!(
                "system/init before the Edit (model, permissionMode) {init_before:?}; after \
                 {init_after:?}; get_member_settings has the new model and Edit in worktree"
            ),
        );
        result(
            "edit Claude window (#293)",
            &format!("maxTokens before set_model {window_before:?}, after {window_after:?}"),
        );
        let (model_after, mode_after) = init_after.clone().must("the system/init after the Edit");
        self.check(
            mode_after == "acceptEdits",
            "the preset of asker applies (permissionMode acceptEdits)",
        );
        self.check(
            init_before.is_none_or(|(model_before, _)| model_before != model_after),
            "the model of asker changed",
        );
        // Codex: the `turn/start` of the turn after the Edit.
        let thread = self
            .open_session(&builder)
            .await
            .must("builder session")
            .vendor;
        let start = codex_request_of(&self.record_dir, "turn/start", thread.as_str())
            .must("the turn/start of builder");
        let params = &start["params"];
        result(
            "edit Codex effort and preset",
            &format!(
                "turn/start after the Edit: effort {}, approvalPolicy {}, sandboxPolicy {}; the \
                 planned effort {}",
                params["effort"],
                params["approvalPolicy"],
                params["sandboxPolicy"]["type"],
                codex_effort.map_or("<none: the model has one effort>", |e| e.as_str())
            ),
        );
        if let Some(effort) = codex_effort {
            self.check(
                params["effort"] == effort.as_str(),
                "the effort of builder applies",
            );
        }
        self.check(
            params["approvalPolicy"] == "on-request"
                && params["sandboxPolicy"]["type"] == "readOnly",
            "the Ask preset of builder applies (on-request, readOnly)",
        );
    }
}

/// The count of the ends of the compactions of `member` that the human
/// asked for, in `events`.
fn compaction_ends_in(events: &[RoomEventKind], member: &MemberId) -> usize {
    events
        .iter()
        .filter(|kind| match kind {
            RoomEventKind::Compacted {
                member: of,
                trigger: Some(ContextTrigger::Human),
                ..
            } => of == member,
            RoomEventKind::CompactionFailed { member: of, .. } => of == member,
            _ => false,
        })
        .count()
}

/// The result text of a compaction: `None` is `CompactionFailed`.
fn compaction_text(outcome: Option<(Option<u64>, Option<u64>)>) -> String {
    match outcome {
        None => "not answered in this run: the compaction failed (CompactionFailed); a short \
                 session can have nothing to compact"
            .to_owned(),
        Some((Some(before), Some(after))) if after < before => {
            format!("the context is smaller: {before} tokens before, {after} after")
        }
        Some((Some(before), Some(after))) => format!(
            "not answered in this run: the context did not get smaller ({before} tokens before, \
             {after} after; a short session)"
        ),
        Some((before, after)) => {
            format!("not answered in this run: not measured (before {before:?}, after {after:?})")
        }
    }
}

fn yes_no(value: bool) -> &'static str {
    if value { "yes" } else { "no" }
}

/// The delivery of `seq` to the member is `done`.
async fn delivered(core: &Core, room: &RoomId, seq: i64, member: &MemberId) -> bool {
    core.store()
        .deliveries(room, seq)
        .await
        .unwrap_or_default()
        .into_iter()
        .any(|delivery| delivery.recipient == *member && delivery.state == DeliveryState::Done)
}

/// The state of a member, if the room has it.
async fn state_of(core: &Core, room: &RoomId, member: &MemberId) -> Option<MemberState> {
    get_room_with(core, room.clone())
        .await
        .ok()?
        .members
        .into_iter()
        .find(|view| view.id == *member)
        .map(|view| view.state)
}

/// The member is idle, with no pending delivery and no running turn.
async fn idle(core: &Core, room: &RoomId, member: &MemberId) -> bool {
    let Ok(snapshot) = get_room_with(core, room.clone()).await else {
        return false;
    };
    let Some(view) = snapshot.members.iter().find(|view| view.id == *member) else {
        return false;
    };
    if view.state != MemberState::Idle || view.pending_deliveries > 0 {
        return false;
    }
    core.store()
        .supervisor()
        .turns_of(member)
        .await
        .map(|turns| turns.iter().all(|turn| turn.state != TurnState::Running))
        .unwrap_or(false)
}

/// The states of a request in the `approval://changed` events.
fn approval_states(sink: &Sink, approval: &ApprovalId) -> Vec<ApprovalState> {
    sink.events()
        .into_iter()
        .filter_map(|event| match event {
            UiEvent::ApprovalChanged(view) if view.id == *approval => Some(view.state),
            _ => None,
        })
        .collect()
}

/// Each live child of the core and its descendants, added to `seen`.
fn note_processes(core: &Core, seen: &Mutex<Vec<ProcessIdentity>>) {
    let Some(manager) = core.processes() else {
        return;
    };
    let mut seen = seen.lock().unwrap();
    for child in manager.live_children() {
        for identity in std::iter::once(child.leader).chain(platform::descendants(&child.leader)) {
            if !seen.contains(&identity) {
                seen.push(identity);
            }
        }
    }
}

fn panic_text(panic: &(dyn std::any::Any + Send)) -> String {
    panic
        .downcast_ref::<String>()
        .cloned()
        .or_else(|| panic.downcast_ref::<&str>().map(|text| (*text).to_owned()))
        .unwrap_or_else(|| "a panic".to_owned())
}

type GroupFuture<'a> = Pin<Box<dyn Future<Output = ()> + 'a>>;

fn group_future<'a, 'b>(run: &'a mut Run<'b>, group: &str) -> GroupFuture<'a> {
    match group {
        "adopt" => Box::pin(run.group_adopt()),
        "context" => Box::pin(run.group_context()),
        "approvals" => Box::pin(run.group_approvals()),
        "handoff" => Box::pin(run.group_handoff()),
        "stop" => Box::pin(run.group_stop()),
        _ => Box::pin(run.group_edit()),
    }
}

// ---------------------------------------------------------------------------
// The helpers with no process (CI runs this test)
// ---------------------------------------------------------------------------

/// The filter, the plan and the cap, the environment, the owner-step check,
/// the guards and the scrub of the session IDs. It starts no process and
/// uses no scrubber of the machine (`Scrubber::get` runs `hostname`).
#[test]
fn m3_0_the_helpers_with_no_process() {
    // The plan and the cap.
    let full = plan_of(GROUPS);
    assert_eq!(
        full,
        [
            ("room", 1),
            ("adopt", 4),
            ("context", 4),
            ("approvals", 5),
            ("handoff", 3),
            ("stop", 2),
            ("edit", 2)
        ]
    );
    assert_eq!(cap_of(&full), 22, "a full run stops at 22 real turns");
    // With no owner step, context pays the first turn of builder.
    let no_adopt: Vec<&str> = GROUPS.iter().copied().filter(|g| *g != "adopt").collect();
    assert_eq!(
        plan_of(&no_adopt),
        [
            ("room", 1),
            ("context", 5),
            ("approvals", 4),
            ("handoff", 3),
            ("stop", 2),
            ("edit", 2)
        ]
    );
    assert_eq!(cap_of(&plan_of(&no_adopt)), 18);
    assert_eq!(plan_of(&["handoff"]), [("room", 1), ("handoff", 4)]);
    assert_eq!(plan_of(&["stop"]), [("room", 1), ("stop", 3)]);
    assert_eq!(
        plan_of(&["adopt", "context"]),
        [("room", 1), ("adopt", 4), ("context", 4)]
    );
    assert_eq!(cap_of(&plan_of(&[])), 2);
    // The room budget counts the delivery turns only.
    assert_eq!(delivery_budget_of(GROUPS), 14);
    assert_eq!(delivery_budget_of(&["handoff"]), 3);
    assert_eq!(delivery_budget_of(&["approvals", "handoff"]), 6);

    // The environment.
    let env = |pairs: &[(&str, OsString)]| {
        let map: BTreeMap<String, OsString> = pairs
            .iter()
            .map(|(name, value)| ((*name).to_owned(), value.clone()))
            .collect();
        move |var: &str| map.get(var).cloned()
    };
    let os = |text: &str| OsString::from(text);
    let models = [
        (model_var(CLAUDE).leak() as &str, os("c-model")),
        (model_var(CODEX).leak() as &str, os("x-model")),
        (EDIT_MODEL_VAR, os("c-model-2")),
    ];
    let owner = [
        // An absolute path of the system.
        (
            ADOPT_DIR_VAR,
            os(if ai_chatrooms::process::platform::UNIX_PATHS {
                "/private/tmp/aichatrooms-adopt.abc"
            } else {
                r"C:\private\tmp\aichatrooms-adopt.abc"
            }),
        ),
        (ADOPT_CLAUDE_VAR, os("11111111-2222-3333-4444-555555555555")),
        (ADOPT_CODEX_VAR, os("aaaaaaaa-bbbb-cccc-dddd-eeeeeeeeeeee")),
    ];
    // Only an absent variable is each group.
    let all: Vec<(&str, OsString)> = models.iter().chain(&owner).cloned().collect();
    let setup = setup_of(&env(&all)).unwrap();
    assert_eq!(setup.groups, GROUPS);
    assert!(setup.owner.is_some());
    assert!(!setup.adopt_skipped);
    assert_eq!(setup.edit_model.as_deref(), Some("c-model-2"));
    for bad in ["", " ", ",", "adopt,nope", "Adopt"] {
        let mut pairs = all.clone();
        pairs.push((GROUPS_VAR, os(bad)));
        assert!(setup_of(&env(&pairs)).is_err(), "{bad:?} is an error");
    }
    let mut pairs = all.clone();
    pairs.push((
        GROUPS_VAR,
        ai_chatrooms::process::platform::not_unicode_os_string(),
    ));
    assert!(
        setup_of(&env(&pairs)).unwrap_err().contains("not Unicode"),
        "a value that is not Unicode is an error (#293)"
    );
    let mut pairs = all.clone();
    pairs.push((GROUPS_VAR, os("edit, stop")));
    let setup = setup_of(&env(&pairs)).unwrap();
    assert_eq!(setup.groups, ["stop", "edit"]);
    assert_eq!(setup.owner, None, "the owner folder is used only by adopt");
    // No owner step: adopt is skipped, the others run.
    let setup = setup_of(&env(&models)).unwrap();
    assert!(setup.adopt_skipped);
    assert!(!setup.groups.contains(&"adopt"));
    assert_eq!(setup.groups.len(), GROUPS.len() - 1);
    // A part of the owner step is an error; so is an empty value or a bad ID.
    let mut pairs = models.to_vec();
    pairs.push(owner[0].clone());
    assert!(setup_of(&env(&pairs)).is_err());
    let mut pairs = all.clone();
    pairs[3].1 = os("");
    assert!(setup_of(&env(&pairs)).is_err());
    let mut pairs = all.clone();
    pairs[4].1 = os("../x");
    assert!(setup_of(&env(&pairs)).is_err());
    let mut pairs = all.clone();
    pairs[3].1 = os("relative/dir");
    assert!(setup_of(&env(&pairs)).is_err());
    // Only adopt, with no owner step: nothing runs, and no model is needed.
    let pairs = [(GROUPS_VAR, os("adopt"))];
    let setup = setup_of(&env(&pairs)).unwrap();
    assert!(setup.groups.is_empty() && setup.adopt_skipped);
    // A provider variable is needed only for a group of the provider.
    let pairs = [
        (GROUPS_VAR, os("handoff")),
        (model_var(CLAUDE).leak() as &str, os("c-model")),
    ];
    let setup = setup_of(&env(&pairs)).unwrap();
    assert_eq!(setup.codex_model, None);
    assert!(!setup.uses_codex());
    let pairs = [
        (GROUPS_VAR, os("stop")),
        (model_var(CLAUDE).leak() as &str, os("c-model")),
    ];
    assert!(setup_of(&env(&pairs)).unwrap_err().contains("CODEX"));
    // The edit model is needed for edit, and differs from the model.
    let pairs = [
        (GROUPS_VAR, os("edit")),
        (model_var(CLAUDE).leak() as &str, os("c-model")),
        (model_var(CODEX).leak() as &str, os("x-model")),
    ];
    assert!(setup_of(&env(&pairs)).unwrap_err().contains(EDIT_MODEL_VAR));
    let mut pairs = pairs.to_vec();
    pairs.push((EDIT_MODEL_VAR, os("c-model")));
    assert!(setup_of(&env(&pairs)).unwrap_err().contains("differ"));
    assert!(valid_session_id("0193b2c4-aaaa-bbbb-cccc-0123456789ab"));
    assert!(!valid_session_id("short"));
    assert!(!valid_session_id("a/b-c-d-e-f-g"));

    // The owner-step folder (no process: no git command).
    let dir = tempfile::tempdir().unwrap();
    let folder = dir.path().join("adopt");
    std::fs::create_dir_all(folder.join(".git")).unwrap();
    std::fs::write(folder.join(CLAUDE_FILE), format!("{CLAUDE_TEXT}\n")).unwrap();
    std::fs::write(folder.join(CODEX_FILE), CODEX_TEXT).unwrap();
    let canonical = check_owner_files(&folder, None).unwrap();
    assert_eq!(
        canonical,
        ai_chatrooms::process::platform::canonicalize(&folder).unwrap()
    );
    assert!(
        check_owner_files(&folder, Some(&folder)).is_err(),
        "not the home folder"
    );
    assert!(
        check_owner_files(&folder, Some(&folder.join(".git"))).is_err(),
        "not above the home folder"
    );
    std::fs::create_dir(folder.join(".claude")).unwrap();
    assert!(
        check_owner_files(&folder, None)
            .unwrap_err()
            .contains(".claude")
    );
    std::fs::remove_dir(folder.join(".claude")).unwrap();
    std::fs::write(folder.join(CODEX_FILE), "other").unwrap();
    assert!(check_owner_files(&folder, None).is_err());
    assert!(check_owner_files(&dir.path().join("missing"), None).is_err());
    let inside_repo = Path::new(env!("CARGO_MANIFEST_DIR"));
    assert!(check_owner_files(inside_repo, None).is_err());

    // The guards.
    let row = |tool: &str, input: Value| ApprovalView {
        id: ApprovalId::from("a1"),
        room_id: RoomId::from("r1"),
        member_id: MemberId::from("m1"),
        member_name: Some(ASKER.to_owned()),
        room_name: Some("m3".to_owned()),
        tool: tool.to_owned(),
        input: input.to_string(),
        cwd: None,
        note: None,
        state: ApprovalState::Open,
        reason: None,
        remember: false,
        created_at: 0,
        answered_at: None,
        choices: Vec::new(),
        unsandboxed: false,
    };
    let cwd = Path::new("/private/var/x/repo");
    let file = cwd.join(ONCE_FILE);
    let write = |path: &str, content: &str| {
        row(
            "Write",
            serde_json::json!({"file_path": path, "content": content}),
        )
    };
    assert!(claude_write_is(
        &write("/var/x/repo/ask-once.txt", "once"),
        &file,
        ONCE_TEXT
    ));
    assert!(claude_write_is(
        &write("/var/x/repo/ask-once.txt", "once\n"),
        &file,
        ONCE_TEXT
    ));
    assert!(!claude_write_is(
        &write("/var/x/repo/ask-once.txt", "once more"),
        &file,
        ONCE_TEXT
    ));
    assert!(!claude_write_is(
        &write("/var/x/repo/../repo/ask-once.txt", "once"),
        &file,
        ONCE_TEXT
    ));
    assert!(!claude_write_is(
        &write("/var/x/repo/ask-once.txt.bak", "once"),
        &file,
        ONCE_TEXT
    ));
    assert!(!claude_write_is(
        &row(
            "Write",
            serde_json::json!({"file_path": "/var/x/repo/ask-once.txt", "content": "once", "extra": 1})
        ),
        &file,
        ONCE_TEXT
    ));
    let bash = |input: Value| ApprovalView {
        cwd: Some("/var/x/repo".to_owned()),
        ..row("Bash", input)
    };
    assert!(claude_bash_is(
        &bash(serde_json::json!({"command": " touch ask-always.txt\n", "description": "d"})),
        ALWAYS_COMMAND,
        cwd
    ));
    assert!(!claude_bash_is(
        &bash(serde_json::json!({"command": "touch ask-always.txt; rm -rf x"})),
        ALWAYS_COMMAND,
        cwd
    ));
    assert!(!claude_bash_is(
        &bash(serde_json::json!({"command": "touch ask-always.txt", "run_in_background": true})),
        ALWAYS_COMMAND,
        cwd
    ));
    assert!(!claude_bash_is(
        &bash(
            serde_json::json!({"command": "touch ask-always.txt", "dangerouslyDisableSandbox": true})
        ),
        ALWAYS_COMMAND,
        cwd
    ));
    assert!(
        !claude_bash_is(
            &row("Bash", serde_json::json!({"command": ALWAYS_COMMAND})),
            ALWAYS_COMMAND,
            cwd
        ),
        "a request with no working directory"
    );
    assert!(
        !claude_bash_is(
            &ApprovalView {
                cwd: Some("/var/x/other".to_owned()),
                ..row("Bash", serde_json::json!({"command": ALWAYS_COMMAND}))
            },
            ALWAYS_COMMAND,
            cwd
        ),
        "a request of another working directory"
    );
    assert!(!claude_bash_is(
        &row("Write", serde_json::json!({"command": ALWAYS_COMMAND})),
        ALWAYS_COMMAND,
        cwd
    ));
    let tree = Path::new("/private/var/x/repo/.aichatrooms/worktrees/live/builder");
    let command = |command: &str, dir: &str, extra: Option<(&str, Value)>| {
        let mut input = serde_json::json!({"command": command, "cwd": dir, "reason": "r"});
        if let Some((key, value)) = extra {
            input[key] = value;
        }
        row("commandExecution", input)
    };
    let tree_text = "/var/x/repo/.aichatrooms/worktrees/live/builder";
    assert!(codex_command_is(
        &command(
            "/bin/zsh -lc 'git add build.txt && git commit -m '\"'\"'live m3 build'\"'\"''",
            tree_text,
            None
        ),
        tree,
        BUILD_COMMANDS
    ));
    assert!(codex_command_is(
        &command("git add build.txt", tree_text, None),
        tree,
        BUILD_COMMANDS
    ));
    assert!(!codex_command_is(
        &command("git add build.txt", "/var/x/repo", None),
        tree,
        BUILD_COMMANDS
    ));
    assert!(!codex_command_is(
        &command(
            "git add build.txt",
            tree_text,
            Some(("additionalPermissions", serde_json::json!({"x": 1})))
        ),
        tree,
        BUILD_COMMANDS
    ));
    assert!(!codex_command_is(
        &command(
            "/bin/zsh -lc 'git add build.txt' ; rm -rf x",
            tree_text,
            None
        ),
        tree,
        BUILD_COMMANDS
    ));
    assert!(!codex_command_is(
        &command("git add build.txt", &format!("{tree_text}/../x"), None),
        tree,
        BUILD_COMMANDS
    ));
    let add = |changes: Value, extra: Option<(&str, Value)>| {
        let mut input = serde_json::json!({"changes": changes});
        if let Some((key, value)) = extra {
            input[key] = value;
        }
        row("fileChange", input)
    };
    let build = tree.join(BUILD_FILE);
    let one = serde_json::json!([{"path": format!("{tree_text}/build.txt"), "kind": {"type": "add"}, "diff": "built"}]);
    assert!(codex_add_is(&add(one.clone(), None), &build));
    assert!(!codex_add_is(
        &add(one.clone(), Some(("grantRoot", serde_json::json!("/")))),
        &build
    ));
    assert!(!codex_add_is(
        &add(
            serde_json::json!([{"path": format!("{tree_text}/build.txt"), "kind": {"type": "update", "move_path": "/x"}}]),
            None
        ),
        &build
    ));
    let two = serde_json::json!([one[0].clone(), one[0].clone()]);
    assert!(!codex_add_is(&add(two, None), &build));
    assert!(inside(tree_text, Path::new("/private/var/x/repo")));

    // The rule check of the answers.
    let quoted = "1. **Address a specific member\nwhenever you can.**\n2. Do not send \
                  acknowledgements or thanks.\n4. New messages arrive as your next input.";
    assert!(rules_missing(quoted).is_empty());
    // Each quote is in the protocol card that the core sends.
    let card = include_str!("../templates/protocol_card.txt");
    assert!(rules_missing(card).is_empty(), "the card holds each quote");
    assert_eq!(
        rules_missing("Address members. No acknowledgements. Never poll."),
        ["rule 1", "rule 2", "rule 4"]
    );
    assert!(has_word("Name: builder\nRole: maintainer", "builder"));
    assert!(has_word("I am ada.", ADA));
    assert!(!has_word("I adapt.", ADA));
    assert!(!has_word("the builders", BUILDER));
    for (name, role) in ROLES {
        assert_ne!(name, role, "each role differs from its name");
    }
    // The session IDs: one rule for the run and the scrub (review P2-2).
    let id = "11111111-2222-3333-4444-555555555555";
    assert_eq!(
        secret_of("V", Some(std::ffi::OsStr::new(&format!(" {id}\n")))).unwrap(),
        Some(id.to_owned())
    );
    assert_eq!(secret_of("V", None).unwrap(), None);
    for bad in ["", "  ", "1111 2222-3333-4444", "../../etc", "short"] {
        assert!(
            secret_of("V", Some(std::ffi::OsStr::new(bad))).is_err(),
            "{bad:?}"
        );
    }
    let mut pairs = all.clone();
    pairs[4].1 = os(&format!("{id} x"));
    assert!(setup_of(&env(&pairs)).is_err(), "white space inside an ID");
    let mut pairs = all.clone();
    pairs[4].1 = os(&format!("{id}  "));
    assert_eq!(setup_of(&env(&pairs)).unwrap().owner.unwrap().claude, id);

    // The scrub of the session IDs of the owner step.
    let scrubber = Scrubber::with(Vec::new(), Vec::new(), Vec::new()).with_secrets(vec![
        "11111111-2222-3333-4444-555555555555".to_owned(),
        "short".to_owned(),
    ]);
    let line = r#"{"session_id":"11111111-2222-3333-4444-555555555555","x":"short"}"#;
    assert_eq!(scrubber.leaks(line), ["an adopted session ID"]);
    let clean = scrubber.scrub(line);
    assert!(clean.contains("ADOPTED-SESSION") && clean.contains("short"));
    assert!(scrubber.leaks(&clean).is_empty());

    // The history of an adopted thread never goes to an output file
    // (review P2-4).
    let resume = r#"{"id":5,"result":{"thread":{"id":"t1","turns":[{"items":[{"text":"x"}]},{"items":[]}]}}}"#;
    assert_eq!(
        live_common::filter::setup_leaks(resume),
        ["the turns of a thread"]
    );
    let filtered = live_common::filter::filter_line(resume);
    assert!(filtered.contains("REMOVED (2 turns)") && !filtered.contains("\"text\""));
    assert!(live_common::filter::setup_leaks(&filtered).is_empty());
    use live_common::filter::{filter_line, filter_text, setup_leaks};
    let summary = r#"{"type":"user","isSynthetic":true,"message":{"role":"user","content":"This session is being continued ..."}}"#;
    assert_eq!(setup_leaks(summary), ["a compaction summary"]);
    assert!(filter_line(summary).contains("REMOVED (compaction summary)"));
    assert!(setup_leaks(&filter_line(summary)).is_empty());
    // A replay is masked only inside a `/compact` step (review P2-B); the
    // blocks keep their shape.
    let replay = r#"{"type":"assistant","message":{"model":"<synthetic>","content":[{"type":"text","text":"old"}]}}"#;
    let start = r#"{"type":"system","subtype":"status","status":"compacting"}"#;
    let end = r#"{"type":"result","subtype":"success","local_command":"compact"}"#;
    let step = [start, summary, replay, end, replay].join("\n");
    assert_eq!(
        setup_leaks(&step),
        ["a compaction summary", "a replay of a compaction"]
    );
    let clean = filter_text(&step);
    let lines: Vec<&str> = clean.lines().collect();
    assert!(
        lines[2].contains(r#"[{"text":"REMOVED (replay)","type":"text"}]"#),
        "{}",
        lines[2]
    );
    assert_eq!(
        lines[4], replay,
        "a reply of a local command after the step stays"
    );
    assert!(setup_leaks(&clean).is_empty());
    assert_eq!(filter_text(replay), format!("{replay}\n"));
    let normal =
        r#"{"type":"assistant","message":{"model":"m","content":[{"type":"text","text":"hi"}]}}"#;
    assert_eq!(filter_line(normal), normal);
    // A line that is not JSON with a mark of history (review P2-A).
    for cut in [
        r#"{"id":5,"result":{"thread":{"id":"t1","turns":[{"items":[{"te"#,
        r#"DEBUG claude stdout {"type":"user","isSynthetic":true,"message":"#,
        r#"{"type":"assistant","message":{"model":"<synthetic>","con"#,
    ] {
        assert_eq!(
            setup_leaks(cut),
            ["history of a session in a line that is not JSON"]
        );
        let filtered = filter_line(cut);
        assert!(filtered.starts_with("REMOVED (not JSON, "), "{filtered}");
        assert!(setup_leaks(&filtered).is_empty());
    }
    assert_eq!(filter_line("plain text"), "plain text");
    // The Claude `get_settings` reply (run 2 of 12 December 2026).
    let settings = r#"{"type":"control_response","response":{"subtype":"success","request_id":"get_settings-6","response":{"effective":{"model":"m","statusLine":{"type":"command","command":"x"},"theme":"t"},"sources":[{"source":"userSettings","settings":{"theme":"t"}},{"source":"flagSettings","settings":{}}],"served_settings_state":"s","applied":{"model":"m2","effort":"low","apiProvider":"p"}}}}"#;
    assert_eq!(setup_leaks(settings), ["the settings files of the user"]);
    let clean = filter_line(settings);
    let body: Value =
        serde_json::from_str::<Value>(&clean).unwrap()["response"]["response"].clone();
    assert_eq!(
        body,
        serde_json::json!({
            "REMOVED (user settings)": ["applied", "effective", "served_settings_state", "sources"],
            "applied": {"model": "m2", "effort": "low"}
        })
    );
    assert!(setup_leaks(&clean).is_empty(), "{clean}");
    for log in [
        r#"DEBUG claude: reply {\"sources\":[{\"source\":\"userSettings\"}]}"#,
        r#"{"cut":"statusLine"#,
        r#"DEBUG history {\"turns\":[{\"a\":1}]}"#,
    ] {
        assert!(!setup_leaks(log).is_empty(), "{log}");
        assert!(filter_line(log).starts_with("REMOVED (not JSON, "), "{log}");
    }
    // A JSON line with a settings mark outside the known reply is a leak.
    assert_eq!(
        setup_leaks(r#"{"a":{"statusLine":{}}}"#),
        ["the settings files of the user"]
    );
    let empty = r#"{"id":6,"result":{"thread":{"id":"t1","turns":[]}}}"#;
    assert_eq!(live_common::filter::filter_line(empty), empty);

    // The recorded facts of #293, from raw lines.
    let records = dir.path().join("records");
    std::fs::create_dir(&records).unwrap();
    std::fs::write(records.join("claude-7.argv"), b"claude\0stream-json\0").unwrap();
    std::fs::write(
        records.join("claude-7.stdout.jsonl"),
        "{\"type\":\"system\",\"subtype\":\"init\",\"session_id\":\"s1\",\"model\":\"m-a\",\"permissionMode\":\"default\"}\n\
         {\"type\":\"system\",\"subtype\":\"init\",\"session_id\":\"s1\",\"model\":\"m-b\",\"permissionMode\":\"acceptEdits\"}\n\
         {\"type\":\"result\",\"subtype\":\"error_during_execution\",\"terminal_reason\":\"aborted_streaming\",\"session_id\":\"s1\"}\n",
    )
    .unwrap();
    std::fs::write(
        records.join("claude-7.stdin.jsonl"),
        "{\"type\":\"user\",\"message\":{\"role\":\"user\",\"content\":\"/compact Keep the name and the role of each member. Keep the rules of the room. Keep: more.\"}}\n",
    )
    .unwrap();
    std::fs::write(records.join("codex-9.argv"), b"codex\0app-server\0").unwrap();
    std::fs::write(
        records.join("codex-9.stdin.jsonl"),
        "{\"method\":\"turn/start\",\"id\":3,\"params\":{\"threadId\":\"t1\",\"effort\":\"low\"}}\n\
         {\"method\":\"turn/start\",\"id\":4,\"params\":{\"threadId\":\"t1\",\"effort\":\"medium\"}}\n",
    )
    .unwrap();
    assert_eq!(
        claude_init_of(&records, "s1"),
        Some(("m-b".to_owned(), "acceptEdits".to_owned()))
    );
    assert_eq!(claude_init_of(&records, "s2"), None);
    assert_eq!(
        claude_last_result(&records, "s1").as_deref(),
        Some("result/error_during_execution/aborted_streaming")
    );
    assert_eq!(compact_keep_lines(&records), Some((false, true)));
    assert_eq!(
        codex_request_of(&records, "turn/start", "t1").unwrap()["params"]["effort"],
        "medium"
    );
    assert!(codex_request_of(&records, "turn/start", "t2").is_none());
}

// ---------------------------------------------------------------------------
// The live test
// ---------------------------------------------------------------------------

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn m3_1_sessions_approvals_context_edit_and_stop() {
    const TEST: &str = "m3_1_sessions_approvals_context_edit_and_stop";
    if !live(TEST) {
        return;
    }
    // The settings first: an error starts no process.
    let setup = setup_of(&|var| std::env::var_os(var)).unwrap_or_else(|error| fail(&error));
    let owner = setup.owner.clone().map(|owner| {
        let home = live_common::user_home();
        let dir = check_owner_files(&owner.dir, home.as_deref()).unwrap_or_else(|e| fail(&e));
        if git(&dir, &["rev-parse", "--verify", "HEAD"]).is_none() {
            fail(&format!(
                "the git repository of {ADOPT_DIR_VAR} has no commit (the owner step makes one)"
            ));
        }
        OwnerStep { dir, ..owner }
    });
    let _one = one_at_a_time(TEST);
    let started = Instant::now();
    result_heading(TEST);
    for group in &setup.not_chosen {
        result(group, &format!("not run: the group is not in {GROUPS_VAR}"));
    }
    if setup.adopt_skipped {
        result(
            "adopt",
            &format!(
                "not run: needs the owner step (set {ADOPT_DIR_VAR}, {ADOPT_CLAUDE_VAR} and \
                 {ADOPT_CODEX_VAR}; docs/drivers.md, \"The M3 live test (#285)\")"
            ),
        );
    }
    if setup.groups.is_empty() {
        println!("LIVE {TEST}: no group to run; no process started");
        return;
    }
    let plan = plan_of(&setup.groups);
    let cap = cap_of(&plan);
    result(
        "plan",
        &format!(
            "groups {:?}; real turns of each part {plan:?}; the cap of the run {cap}; the room \
             turn budget (delivery turns) {}",
            setup.groups,
            delivery_budget_of(&setup.groups)
        ),
    );
    let settings = SettingsFiles::snapshot();
    let state = SettingsFiles::snapshot_of(STATE_FILES);
    let data = tempfile::tempdir().unwrap();
    let own_repo = owner.is_none().then(repo_with_commit);
    let repo = owner
        .as_ref()
        .map(|owner| owner.dir.clone())
        .or_else(|| {
            own_repo
                .as_ref()
                .map(|repo| ai_chatrooms::process::platform::canonicalize(repo.path()).unwrap())
        })
        .unwrap();
    let record_dir = data.path().join("records");
    let mut out = OutGuard::new(data.path(), record_dir.clone());

    // The core, with each CLI behind the recording wrapper, and the moderator
    // of the room on a `FakeProvider` (M5, `live_common::moderator`).
    let (moderator, _control) = live_common::moderator::moderator_factory();
    let mut factories: Vec<Arc<dyn DriverFactory>> = vec![claude::factory::new_factory(
        ai_chatrooms::catalog::builtin_entry(ai_chatrooms::drivers::claude::factory::PROVIDER_ID)
            .unwrap(),
    ) as Arc<dyn DriverFactory>];
    if setup.uses_codex() {
        factories.push(codex::factory::new_factory(
            ai_chatrooms::catalog::builtin_entry(
                ai_chatrooms::drivers::codex::factory::PROVIDER_ID,
            )
            .unwrap(),
        ));
    }
    let mut cli_paths = BTreeMap::new();
    for factory in &factories {
        let id = factory.descriptor().id.clone();
        let wrapper = recording_cli_with_stdin(&record_dir, id.as_str(), &real_cli(factory));
        cli_paths.insert(id, wrapper);
    }
    factories.push(moderator);
    let core_dir = data.path().join("core");
    std::fs::create_dir(&core_dir).unwrap();
    let sink = Arc::new(Sink::default());
    let ceiling = repo.parent().unwrap_or(&repo).to_path_buf();
    let extra = git_env(&ceiling);
    let extra: Vec<(&str, &str)> = extra
        .iter()
        .map(|(name, value)| (name.as_str(), value.as_str()))
        .collect();
    let config = CoreConfig::new(
        "live",
        "0",
        &core_dir,
        factories,
        Arc::clone(&sink) as Arc<dyn EventSink>,
        live_common::moderator::with_moderator(
            ProviderOptions {
                probe: Probe::Given(probe_env(&extra)),
                cli_paths,
                check_cli: true,
                catalog: ai_chatrooms::cli_env::test_catalog(&[]),
            },
            &[],
        ),
    );
    let core = Core::start_with(config).await.must("the start of the core");
    let seen = Arc::new(Mutex::new(Vec::new()));
    let _guard = ChildGuard {
        manager: Arc::clone(core.processes().must("the process manager")),
        seen: Arc::clone(&seen),
    };
    let statuses = core.providers().statuses();
    for status in &statuses {
        if !(status.usable && status.credential == CredentialState::Subscription) {
            // The text of `fail` is scrubbed: the install facts hold the path
            // of the CLI.
            fail(&format!(
                "{} is not usable on the subscription: installed {:?}, missing flags {:?}, \
                 credential {:?}",
                status.id, status.install, status.missing_flags, status.credential
            ));
        }
    }
    out.versions = statuses
        .iter()
        .filter(|status| status.id.as_str() != live_common::moderator::LIVE_MODERATOR)
        .filter_map(|status| match &status.install {
            ProviderInstall::Installed { version, .. } => {
                Some((status.id.as_str().to_owned(), version_number(version)))
            }
            _ => None,
        })
        .collect();
    // The models: each is in the model list, with the effort low.
    let claude_model = setup.claude_model.clone().must("the Claude model");
    let claude_models = list_models_with(&core, ProviderId::from(CLAUDE), false)
        .await
        .must("list_models (Claude)")
        .models;
    for wanted in std::iter::once(&claude_model).chain(setup.edit_model.as_ref()) {
        let model = claude_models
            .iter()
            .find(|model| &model.id == wanted)
            .unwrap_or_else(|| fail("a Claude model of the run is not in the model list"));
        assert!(
            model.effort_levels.is_empty() || model.effort_levels.contains(&Effort::Low),
            "the Claude model has the effort low"
        );
    }
    let mut codex_edit_effort = None;
    if let Some(wanted) = &setup.codex_model {
        let models = list_models_with(&core, ProviderId::from(CODEX), false)
            .await
            .must("list_models (Codex)")
            .models;
        let model = models
            .iter()
            .find(|model| &model.id == wanted)
            .unwrap_or_else(|| fail("the Codex model of the run is not in the model list"));
        assert!(
            model.effort_levels.contains(&Effort::Low),
            "the Codex model has the effort low"
        );
        codex_edit_effort = model
            .effort_levels
            .iter()
            .copied()
            .find(|effort| *effort != Effort::Low);
    }
    result(
        &format!("{TEST} CLIs"),
        &format!(
            "versions {:?}; models: claude {claude_model}, codex {}, claude after the Edit {}; \
             effort low",
            out.versions,
            setup.codex_model.as_deref().unwrap_or("<not used>"),
            setup.edit_model.as_deref().unwrap_or("<not used>")
        ),
    );

    // The room, with asker.
    let spec = NewRoom {
        full_auto: false,
        name: "m3".to_owned(),
        brief: BRIEF.to_owned(),
        repo_path: repo.to_string_lossy().into_owned(),
        agents: vec![agent(
            ASKER,
            CLAUDE,
            &claude_model,
            PermissionPreset::Ask,
            false,
        )],
        base_branch: None,
        settings: RoomSettings {
            depth_cap: Some(1),
            turn_budget: Some(u32::try_from(delivery_budget_of(&setup.groups)).unwrap()),
            ..RoomSettings::default()
        },
        moderator: Some(live_common::moderator::moderator()),
    };
    let room = create_room_with(&core, spec)
        .await
        .must("create_room")
        .room
        .id;
    let mut run = Run {
        core: &core,
        sink: Arc::clone(&sink),
        seen: Arc::clone(&seen),
        room,
        record_dir: record_dir.clone(),
        owner,
        claude_model,
        codex_model: setup.codex_model.clone(),
        edit_model: setup.edit_model.clone(),
        codex_edit_effort,
        cap,
        plan: plan.clone(),
        compactions: 0,
        deadline: started + RUN_LIMIT,
        group: "room",
        group_base: 0,
        policy: None,
        answered: BTreeSet::new(),
        answers: Vec::new(),
        builder_added: false,
        adopted: false,
        completed: BTreeSet::new(),
        problems: Vec::new(),
    };
    let mut failure: Option<String> = None;
    let mut counts: Vec<String> = Vec::new();
    {
        let room_run = AssertUnwindSafe(run.wait_idle(ASKER)).catch_unwind().await;
        if let Err(panic) = room_run {
            failure = Some(format!("room: {}", panic_text(&*panic)));
            let _ = set_room_state_with(&core, run.room.clone(), RoomAction::Close).await;
        }
        let spent = run.spent().await;
        counts.push(format!("room {spent} of 1"));
        println!("LIVE group room: {spent} real turns of the plan 1");
    }
    for (group, planned) in plan.iter().skip(1) {
        if let Some(why) = &failure {
            result(
                group,
                &format!("not run: an earlier part failed ({})", cut(why, 120)),
            );
            counts.push(format!("{group} 0 of {planned}"));
            continue;
        }
        run.group = group;
        run.group_base = run.spent().await;
        let left = run.deadline.saturating_duration_since(Instant::now());
        println!("LIVE group {group}: start ({} turns spent)", run.group_base);
        let problems_before = run.problems.len();
        let outcome = tokio::time::timeout(
            left.min(GROUP_LIMIT),
            AssertUnwindSafe(group_future(&mut run, group)).catch_unwind(),
        )
        .await;
        run.policy = None;
        // A step that the agents did not do as planned: wait until each
        // agent is idle, then go on with the next group (review P1-1).
        let mut not_done: Option<String> = None;
        let outcome = match outcome {
            Ok(Err(panic)) if panic_text(&*panic).starts_with(NOT_ANSWERED) => {
                let cause = panic_text(&*panic)[NOT_ANSWERED.len()..].to_owned();
                // A second adopted member can also fail while the test
                // waits (it is removed, as the first): wait again, at most
                // two more times.
                let mut settled = AssertUnwindSafe(run.settle()).catch_unwind().await;
                for _ in 0..2 {
                    match &settled {
                        Err(again) if panic_text(&**again).starts_with(NOT_ANSWERED) => {
                            settled = AssertUnwindSafe(run.settle()).catch_unwind().await;
                        }
                        _ => break,
                    }
                }
                match settled {
                    Ok(()) => {
                        not_done = Some(cause);
                        Ok(Ok(()))
                    }
                    Err(panic) => Ok(Err(Box::new(format!(
                        "{cause}; then the agents did not come to rest: {}",
                        panic_text(&*panic)
                    )) as Box<dyn std::any::Any + Send>)),
                }
            }
            other => other,
        };
        let own = run.spent().await.saturating_sub(run.group_base);
        counts.push(format!("{group} {own} of {planned}"));
        println!("LIVE group {group}: {own} real turns of the plan {planned}");
        if let Some(cause) = &not_done {
            run.problems
                .push((group, format!("not answered in this run: {cause}")));
            run.completed.insert(group);
            result(
                group,
                &format!(
                    "not answered in this run: {}; {own} real turns of the plan {planned}",
                    cut(cause, 400)
                ),
            );
        }
        match outcome {
            Ok(Ok(())) if not_done.is_some() => {}
            Ok(Ok(())) if run.problems.len() == problems_before => {
                run.completed.insert(group);
                result(
                    group,
                    &format!("passed; {own} real turns of the plan {planned}"),
                );
            }
            Ok(Ok(())) => {
                // The state is good: the next groups run.
                run.completed.insert(group);
                result(
                    group,
                    &format!(
                        "FAILED: {} checks failed; {own} real turns of the plan {planned}",
                        run.problems.len() - problems_before
                    ),
                );
            }
            Ok(Err(panic)) => {
                let why = panic_text(&*panic);
                result(group, &format!("FAILED: {}", cut(&why, 400)));
                failure = Some(format!("{group}: {why}"));
            }
            Err(_) => {
                let why = format!("the group did not end in {:?}", left.min(GROUP_LIMIT));
                result(group, &format!("FAILED: {why}"));
                failure = Some(format!("{group}: {why}"));
            }
        }
        if failure.is_some() {
            let _ = set_room_state_with(&core, run.room.clone(), RoomAction::Close).await;
        }
    }
    let total = run.spent().await;
    result(
        "turns",
        &format!(
            "{total} real turns of the cap {cap} (with {} compaction steps); by part: {counts:?}",
            run.compactions
        ),
    );
    result(
        "left out",
        "the oversize deny on the real CLI (#293): a tool input over the limit of the driver \
         needs a model output of more than the line limit, not possible at a low cost; what \
         Claude sends when it cancels a written prompt that waits behind its own turn (#293): \
         it needs a turn that the CLI starts by itself (a background task, as in live_m2), \
         about 3 more turns and a wait of 90 s, over the cap",
    );
    let problems = std::mem::take(&mut run.problems);
    drop(run);

    // The end: shutdown, no process left, the recordings, the logs and the
    // settings files.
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
    assert!(core.processes().unwrap().live_children().is_empty());
    result(
        &format!("{TEST} processes"),
        &format!("{} processes seen, none left", processes.len()),
    );
    let (summary, token_lines) = out.finish();
    assert!(
        summary.argv_faults.is_empty(),
        "launch arguments: {:?}",
        summary.argv_faults
    );
    assert!(
        summary.claude_processes > 0,
        "no Claude process was recorded"
    );
    result(
        &format!("{TEST} core log"),
        &if token_lines.is_empty() {
            "no line holds a bus token".to_owned()
        } else {
            format!("lines with a bus token: {token_lines:?}")
        },
    );
    assert!(token_lines.is_empty(), "the core log holds a bus token");
    let leaks = all_leaks();
    result(
        &format!("{TEST} output folder"),
        &if leaks.is_empty() {
            "the leak check found no token, e-mail, home path, host name, user name, temporary \
             folder of the user, account fact, MCP server name of the user, setup list or \
             adopted session ID in any file"
                .to_owned()
        } else {
            format!("LEAKS: {leaks:?}")
        },
    );
    assert!(leaks.is_empty(), "the output folder holds data to remove");
    settings.assert_same();
    result(
        &format!("{TEST} settings files"),
        "~/.codex/config.toml, ~/.claude/settings.json and ~/.claude/settings.local.json have the \
         same size, modification time, change time and inode (the test never reads them)",
    );
    let changed = state.changed();
    result(
        &format!("{TEST} state files of the CLIs (not a failure)"),
        &if changed.is_empty() {
            format!("{STATE_FILES:?} did not change")
        } else {
            format!(
                "{changed:?} changed: the CLI writes its own state there at each start; the test \
                 code never opens it"
            )
        },
    );
    drop(own_repo);
    if let Some(why) = failure {
        fail(&format!("{TEST}: {why}"));
    }
    if !problems.is_empty() {
        fail(&format!("{TEST}: failed checks {problems:?}"));
    }
    println!(
        "LIVE {TEST}: passed; {total} real turns of the cap {cap}; {:.0?}",
        started.elapsed()
    );
}
