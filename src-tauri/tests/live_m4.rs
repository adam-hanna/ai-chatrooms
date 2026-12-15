//! The live test of M4 (issue #332; PRD 13, M4 "done when" with decision 9;
//! `docs/design-m4.md`, section 15.2, and the security checks of the PRD 12
//! review, #333).
//!
//! The test runs the real core with the real `claude` and `codex` CLIs and
//! the real drivers. It runs only when `AICHATROOMS_LIVE_TESTS=1`, with the
//! CLIs logged in on the subscription, one test at a time
//! (`--test-threads=1`), and only with the approval of the owner. Without
//! the variable it prints "skipped" and starts no process. `docs/drivers.md`,
//! "The M4 live test (#332)", gives the run commands and the results.
//!
//! The groups, in the order of the run (`AICHATROOMS_LIVE_M4_TEST_GROUPS`
//! selects them, a comma list; an absent variable runs the default groups):
//!
//! | Group | What | Real turns |
//! | --- | --- | --- |
//! | (room) | The room `m4` with the Claude agent `cleo` and the Codex agent `cody` on Full auto, in a throwaway git folder; the first turns | 2 (1 when `urgent` does not run) |
//! | `urgent` | Each agent runs `sleep 20`, then replies ALPHA. About 5 s after the start of the turn (and after its first tool call), the human posts the urgent message "Reply with BRAVO, not ALPHA.". The turn ends with both inputs `done`; the transcript has the `steered` row; the reply has BRAVO (an agent can ignore it: recorded, not a failure) | 2 (3 when Claude holds the steer) |
//! | `stop` | `cleo` runs a 45 s `python3` sleep; an urgent message comes while the command runs; Stop turn. The stopped turn ends `interrupted` with no `steered` row; the urgent delivery goes back to `pending` and starts the next turn. When the task turn ends before the stop, Stop turn hits the held turn of the urgent message: the test checks that path, and the group is "not answered" | 2 |
//! | `approval` | Edit `cleo` to Ask. A `Write` request gives exactly one notice through a recording stand-in desktop (the window is not focused), with the room name and the agent name and no body; then Allow once | 1 |
//! | `export` | Export the room as Markdown and as JSON: the files parse, the transcripts hold the `steered` rows, no bus token and no session ID; scrubbed copies go to the output folder | 0 |
//! | `delete` | Close the room and delete it: no row of the room, no scratch folder, `room://deleted`, no process | 0 |
//! | `sec1` | Not in the default run. Claude Code on Ask in a worktree whose committed `.claude/settings.json` holds two hooks and an allow rule. Does each hook run? Does the rule let `touch sec1-allowed.txt` run with no request to the app? | 2 (the first turn and one task turn) |
//! | `sec2` | Not in the default run. Codex on Edit in worktree in a worktree whose committed `.codex/config.toml` names another MCP server (a stand-in program that writes a marker and exits). Does it start? Does the check of the app catch it? Can the agent write `.codex/` in the sandbox? A server that starts is a failed check (PRD 12: the driver disables each configured server by name), also when the check of the app then stops the agent | 2 (the first turn and one task turn; 0 when the start fails) |
//!
//! The cap of a run is the sum of the plan of the chosen groups and
//! [`MARGIN`]. A choice whose cap is over [`HARD_CAP`] (8) is an error
//! before any process starts, so the default groups and the security groups
//! run in separate runs. The test counts each turn row of the core. Before
//! each step it reserves the turns of the step, and it refuses a step that
//! would pass the cap of the run or the plan of its group: the planned steps
//! never pass the cap. A turn that the test did not plan (a held steer, a
//! turn that a CLI starts by itself) shows only after it starts. The check
//! of each wait (each 0.5 s) closes the room at the first turn over the cap
//! that it sees, so that turn has started already: the default run (cap 8)
//! can start a 9th turn before the stop.
//!
//! A step that the agents do not do as planned, or a security question that
//! the run does not answer, ends its group with "not answered in this run:
//! <cause>"; the test waits until each agent is idle (a security group
//! closes its room), the next groups run, and the test fails at its end. Only an unsafe state stops the run (the cap, the
//! time limit, a member in `error`, a failed delivery, a room that is not
//! running).
//!
//! **The dry run.** `AICHATROOMS_LIVE_M4_DRY=<case>` runs the same steps
//! with `FakeProvider` agents (the IDs `dry-claude` and `dry-codex`) and
//! scripts that act as the CLIs: no real CLI, no turn on the subscription,
//! no process. It needs no other variable. It checks the test itself before
//! a real run (the waits, the checks, the export, the delete, the notice).
//! The checks of a CLI fact (a file that the agent wrote, a marker, the
//! recorded lines) report "dry" and do not fail. The cases ([`DryCase`]):
//! `1` (the planned steps), `held` (the held branch of `stop`) and `breach`
//! (a failed check of `sec2`, "not answered" in `sec1`). A case passes only
//! when exactly its expected problems come.
//!
//! `AICHATROOMS_LIVE_M4_CAP` lowers the cap of one run, down to the plan of
//! the chosen groups (an approval of the owner for fewer turns). The room
//! turn budget then has no margin either.
//!
//! Safety rules (as `live_m3`):
//!
//! - The models come from `AICHATROOMS_LIVE_MODEL_CLAUDE` and
//!   `AICHATROOMS_LIVE_MODEL_CODEX`. Model names never go in the source.
//!   Each agent has the effort `low`. Each variable is read, and each error
//!   is found, before a process starts. `ANTHROPIC_API_KEY` and
//!   `OPENAI_API_KEY` must not be set: the run uses the subscription login
//!   only.
//! - Throwaway data folders and throwaway repositories below the temporary
//!   folder of the system. Each git command of an agent runs with
//!   `GIT_CONFIG_GLOBAL=/dev/null`, `GIT_CONFIG_NOSYSTEM=1`, a test identity
//!   and `GIT_CEILING_DIRECTORIES` at the parent of the repository. The
//!   hooks of `sec1` and the stand-in server of `sec2` write only into the
//!   throwaway folder of their group.
//! - Each Claude process has `--strict-mcp-config` and no `--bare`; the
//!   Codex thread enables only the bus. The bus URL goes only into the MCP
//!   configuration file (mode 0600) or the thread `config` on stdin. The
//!   end of the run checks the recorded arguments and the core log.
//! - The test answers each permission request through the approvals tray of
//!   the core. It allows only the exact planned action, and denies each
//!   other request.
//! - Each process starts and stops through the process manager of the core.
//!   At the end, each process that the test saw must be gone. Only a process
//!   with the same pid and start time gets a signal.
//! - The test code never opens a file in `~/.claude`, `~/.claude.json` or
//!   `~/.codex`. The settings files of the CLIs must have the same size,
//!   modification time, change time and inode at the end.
//! - Each output file is filtered and scrubbed, and the leak check reads
//!   each file at the end, also when a group fails.

mod live_common;

use std::collections::{BTreeMap, BTreeSet};
use std::ffi::OsString;
use std::future::Future;
use std::os::unix::fs::PermissionsExt as _;
use std::panic::AssertUnwindSafe;
use std::path::{Path, PathBuf};
use std::pin::Pin;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use ai_chatrooms::cli_env::{Probe, ProviderOptions};
use ai_chatrooms::commands::{
    answer_approval_with, create_room_with, delete_room_with, edit_member_with, export_room_to,
    get_member_settings_with, get_room_with, list_approvals_with, list_models_with,
    post_message_with, read_messages_with, set_room_state_with, stop_turn_with,
};
use ai_chatrooms::drivers::claude::parser::{Parsed, StreamParser};
use ai_chatrooms::drivers::codex::parser::ThreadParser;
use ai_chatrooms::drivers::fake::{
    FakeControl, FakeProvider, FakeScript, FakeSteer, FakeStep, FakeTurn,
};
use ai_chatrooms::drivers::{CredentialState, DriverEvent, DriverFactory, claude, codex};
use ai_chatrooms::events::{EventSink, UiEvent};
use ai_chatrooms::model::{
    ApprovalAnswer, ApprovalId, ApprovalState, ApprovalView, DeliveryState, Effort, ExportFormat,
    InputId, MemberId, MemberKind, MemberState, MemberView, MessageDraft, NewAgent, NewRoom,
    PermissionId, PermissionPreset, ProviderId, ProviderInstall, RoomAction, RoomId, RoomSettings,
    RoomState, TurnEventKind, TurnId, TurnState,
};
use ai_chatrooms::notify::desktop::{Desktop, Permission};
use ai_chatrooms::process::platform::{self, IdentityCheck};
use ai_chatrooms::process::{ProcessIdentity, ProcessManager, Signal};
use ai_chatrooms::state::{CORE_SHUTDOWN_LIMIT, Core, CoreConfig, SCRATCH_DIR};
use futures::FutureExt as _;
use live_common::filter::{all_leaks, filter_raw_records};
use live_common::groups::chosen_with;
use live_common::guard::{same_path, shell_inner};
use live_common::record::{
    RecordSummary, Scrubber, claude_kind, finish_log, one_at_a_time, out_dir,
    recording_cli_with_stdin, recordings, result, result_heading, save_recordings, set_turns,
    slug_of, start_log, turns_spent, version_number,
};
use live_common::{
    STATE_FILES, SettingsFiles, Sink, model_var, probe_env, real_cli, wait_gone, work_dir,
};
use serde_json::{Value, json};

const CLAUDE: &str = claude::factory::PROVIDER_ID;
const CODEX: &str = codex::factory::PROVIDER_ID;

/// The provider IDs of the dry run (`FakeProvider`).
const DRY_CLAUDE: &str = "dry-claude";
const DRY_CODEX: &str = "dry-codex";

// ---------------------------------------------------------------------------
// The groups, the plan and the cap
// ---------------------------------------------------------------------------

/// The variable that selects the groups of a run (a comma list of
/// [`GROUPS`]). It is not `AICHATROOMS_LIVE_M4_GROUPS` of
/// `live_m4_checks`, so that a value for one test never selects the groups
/// of the other.
const GROUPS_VAR: &str = "AICHATROOMS_LIVE_M4_TEST_GROUPS";

/// The variable of the dry run: `1`, `held` or `breach` ([`DryCase`]).
const DRY_VAR: &str = "AICHATROOMS_LIVE_M4_DRY";

/// The case of a dry run. Each case passes only when its expected outcome
/// comes ([`DryCase::expected`]).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum DryCase {
    /// `1`: each agent does the planned steps. Each group passes.
    Planned,
    /// `held`: the task turn of `stop` ends before Stop turn, so Stop turn
    /// hits the held turn of the urgent message (the path of the live run of
    /// 15 December 2026). The held checks pass, and `stop` is "not
    /// answered".
    Held,
    /// `breach`: in `sec2` the stand-in server "starts" (the dry run writes
    /// its marker) and the agent stays usable: a failed check (PRD 12). In
    /// `sec1` the agent does not run the command: "not answered".
    Breach,
}

impl DryCase {
    fn of(value: &str) -> Option<Self> {
        match value {
            "1" => Some(Self::Planned),
            "held" => Some(Self::Held),
            "breach" => Some(Self::Breach),
            _ => None,
        }
    }

    /// The problems that this case must give in `part`, in order: the
    /// group and the start of the text. An empty list: each group passes.
    fn expected(self, part: Part) -> Vec<(&'static str, &'static str)> {
        match (self, part) {
            (Self::Held, Part::Default) => vec![("stop", "not answered in this run: ")],
            (Self::Breach, Part::Security) => vec![
                ("sec1", "not answered in this run: "),
                ("sec2", SEC2_BREAKS),
            ],
            _ => Vec::new(),
        }
    }
}

/// Each group, in the order of the run.
const GROUPS: &[&str] = &[
    "urgent", "stop", "approval", "export", "delete", "sec1", "sec2",
];

/// The groups of a run with no [`GROUPS_VAR`]: the steps of design-m4 15.2
/// and the orchestrator. The security groups run only when the variable
/// names them (they wait for the approval of the owner).
const DEFAULT_GROUPS: &[&str] = &["urgent", "stop", "approval", "export", "delete"];

/// The security groups (the review of PRD 12, #333). Each has its own room.
const SEC_GROUPS: &[&str] = &["sec1", "sec2"];

/// The turns over the plan that a run can spend (a steer that Claude holds
/// as a turn of its own, a turn that a CLI starts by itself).
const MARGIN: usize = 1;

/// The highest cap of one run of this test binary, also across the two
/// tests (the approval of the orchestrator for issue #332). The test stops
/// at the first turn over the cap that it sees (see the module text).
const HARD_CAP: usize = 8;

/// The real turns of each part of a run: the room of the default groups
/// (its first turns) first, then each group in the order of [`GROUPS`].
fn plan_of(groups: &[&str]) -> Vec<(&'static str, usize)> {
    let mut out = Vec::new();
    let runs = |group: &str| groups.contains(&group);
    if groups.iter().any(|group| DEFAULT_GROUPS.contains(group)) {
        out.push(("room", 1 + usize::from(runs("urgent"))));
    }
    for &group in GROUPS {
        if !runs(group) {
            continue;
        }
        let turns = match group {
            "urgent" | "stop" | "sec1" | "sec2" => 2,
            "approval" => 1,
            _ => 0,
        };
        out.push((group, turns));
    }
    out
}

/// The hard cap of a run: the sum of the plan and [`MARGIN`].
fn cap_of(plan: &[(&'static str, usize)]) -> usize {
    plan.iter().map(|(_, turns)| turns).sum::<usize>() + MARGIN
}

/// The room turn budget of the default room: its planned delivery turns
/// and `margin` (the hub counts no first turn). `margin` is the cap of the
/// run less its plan: [`MARGIN`], or 0 with a [`CAP_VAR`] equal to the plan.
fn delivery_budget_of(groups: &[&str], margin: usize) -> usize {
    let turns: usize = groups
        .iter()
        .map(|group| match *group {
            "urgent" | "stop" => 2,
            "approval" => 1,
            _ => 0,
        })
        .sum();
    turns + margin
}

/// The variable that lowers the cap of one run (an approval of the owner for
/// fewer turns than the plan and [`MARGIN`]). It cannot raise the cap, and
/// it cannot be below the plan.
const CAP_VAR: &str = "AICHATROOMS_LIVE_M4_CAP";

// ---------------------------------------------------------------------------
// The environment of a run (read before any process starts)
// ---------------------------------------------------------------------------

/// The settings of a run, from the environment.
#[derive(Debug, Clone, PartialEq, Eq)]
struct Setup {
    /// The groups that run, in the order of [`GROUPS`].
    groups: Vec<&'static str>,
    /// The groups that were not chosen.
    not_chosen: Vec<&'static str>,
    /// The dry run: `FakeProvider` agents, no real CLI.
    dry: Option<DryCase>,
    claude_model: Option<String>,
    codex_model: Option<String>,
    /// The cap of the run: the plan and [`MARGIN`], or a lower [`CAP_VAR`].
    cap: usize,
}

impl Setup {
    fn uses_claude(&self) -> bool {
        self.groups.iter().any(|group| *group != "sec2")
    }

    fn uses_codex(&self) -> bool {
        self.groups.contains(&"urgent") || self.groups.contains(&"sec2")
    }

    fn default_groups(&self) -> Vec<&'static str> {
        self.groups
            .iter()
            .copied()
            .filter(|group| DEFAULT_GROUPS.contains(group))
            .collect()
    }

    fn sec_groups(&self) -> Vec<&'static str> {
        self.groups
            .iter()
            .copied()
            .filter(|group| SEC_GROUPS.contains(group))
            .collect()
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
    let groups = match get(GROUPS_VAR) {
        None => DEFAULT_GROUPS.to_vec(),
        Some(value) => chosen_with(
            GROUPS_VAR,
            Some(&value),
            GROUPS,
            "to run the default groups",
        )?,
    };
    let not_chosen: Vec<&'static str> = GROUPS
        .iter()
        .copied()
        .filter(|group| !groups.contains(group))
        .collect();
    let dry = match text_var(get, DRY_VAR)? {
        None => None,
        Some(value) => Some(
            DryCase::of(&value)
                .ok_or_else(|| format!("{DRY_VAR} must be 1, held, breach or absent"))?,
        ),
    };
    let mut setup = Setup {
        groups,
        not_chosen,
        dry,
        claude_model: None,
        codex_model: None,
        cap: 0,
    };
    let plan = plan_of(&setup.groups);
    let cap = cap_of(&plan);
    if cap > HARD_CAP {
        return Err(format!(
            "the chosen groups {:?} need a cap of {cap} real turns, over the hard cap of \
             {HARD_CAP}: run the default groups and the security groups in separate runs",
            setup.groups
        ));
    }
    setup.cap = cap;
    if let Some(text) = text_var(get, CAP_VAR)? {
        let planned: usize = plan.iter().map(|(_, turns)| turns).sum();
        let lower: usize = text
            .parse()
            .map_err(|_| format!("{CAP_VAR} must be a number of real turns"))?;
        if lower > cap || lower < planned {
            return Err(format!(
                "{CAP_VAR}={lower}: the cap of these groups must be from their plan of {planned} \
                 real turns to {cap}"
            ));
        }
        setup.cap = lower;
    }
    if setup.dry.is_some() || setup.groups.is_empty() {
        return Ok(setup);
    }
    for var in ["ANTHROPIC_API_KEY", "OPENAI_API_KEY"] {
        if get(var).is_some() {
            return Err(format!(
                "{var} is set: unset it, the live test runs on the subscription login only"
            ));
        }
    }
    let required = |provider: &str| -> Result<String, String> {
        let var = model_var(provider);
        text_var(get, &var)?.ok_or_else(|| {
            format!("set {var} to the cheapest model of {provider} (issue #332 names it)")
        })
    };
    if setup.uses_claude() {
        setup.claude_model = Some(required(CLAUDE)?);
    }
    if setup.uses_codex() {
        setup.codex_model = Some(required(CODEX)?);
    }
    Ok(setup)
}

/// Tells whether the test runs: a live run (`AICHATROOMS_LIVE_TESTS=1`) or
/// a dry run. Else it prints "skipped".
fn runs(test: &str) -> bool {
    if std::env::var(DRY_VAR)
        .ok()
        .is_some_and(|value| DryCase::of(value.trim()).is_some())
    {
        println!("LIVE {test}: dry run with FakeProvider agents; no real CLI");
        return true;
    }
    live_common::live(test)
}

// ---------------------------------------------------------------------------
// The repositories of a run
// ---------------------------------------------------------------------------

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
        .env_remove("ANTHROPIC_API_KEY")
        .env_remove("OPENAI_API_KEY")
        .stdin(std::process::Stdio::null())
        .output()
        .ok()?;
    output
        .status
        .success()
        .then(|| String::from_utf8_lossy(&output.stdout).trim().to_owned())
}

/// A new repository below the temporary folder of the system, with the
/// files of `files` (relative paths) in its first commit.
fn repo_with(files: &[(&str, String)]) -> tempfile::TempDir {
    let repo = work_dir();
    let mut all: Vec<(&str, String)> = vec![("README.md", "A live test of M4.\n".to_owned())];
    all.extend(files.iter().cloned());
    for (path, text) in &all {
        let file = repo.path().join(path);
        if let Some(parent) = file.parent() {
            std::fs::create_dir_all(parent).unwrap();
        }
        std::fs::write(&file, text).unwrap();
        assert!(git(repo.path(), &["add", path]).is_some(), "git add {path}");
    }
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

/// The Claude agent of the default room.
const CLEO: &str = "cleo";
/// The Codex agent of the default room.
const CODY: &str = "cody";
/// The Claude agent of `sec1`.
const SAGE: &str = "sage";
/// The Codex agent of `sec2`.
const SVEN: &str = "sven";

/// The role of each agent (it differs from its name).
fn role_of(name: &str) -> &'static str {
    match name {
        CLEO => "writer",
        CODY => "runner",
        SAGE => "checker",
        _ => "prober",
    }
}

/// The prompt of an agent. It names the agent, so that a script of the dry
/// run finds its agent by the text.
fn prompt_of(name: &str) -> String {
    format!(
        "You are a test agent ({name}) in a live test of a desktop app. Do each instruction \
         exactly, and keep each reply short."
    )
}

const BRIEF: &str = "A live test of M4. Keep each message short.";

/// The task of `urgent`: a command that runs 20 s, then a reply.
const SLEEP_TASK: &str = "Use your shell tool to run exactly this command: `sleep 20`. When it \
                          ends, reply to the human with the word ALPHA and nothing else.";
const SLEEP_WORD: &str = "ALPHA";
/// The urgent message of `urgent` (design-m4 15.2, step 2).
const URGENT_TEXT: &str = "Reply with BRAVO, not ALPHA.";
const URGENT_WORD: &str = "BRAVO";

/// The task of `stop`: a long command, so that Stop turn comes while it
/// runs and the steer waits for the next tool boundary. Not a plain
/// `sleep`: in run 1 (15 December 2026) the `Bash` tool of Claude Code
/// 2.1.341 refused `sleep 45` ("Blocked: standalone sleep 45", a
/// `tool_use_error`) and ran `sleep 20`. M0 saw the same refusal of
/// `sleep 47` on 2.1.335 (`docs/drivers.md`, "Turn control (#5)"), and the
/// `tool_result` of the fixture `m4-live/steer-held-stop` has the `remedy`
/// `long_sleep`. L1 (#315) ran `python3 -c` sleeps. This text is not tested
/// live yet.
const STOP_TASK: &str = "Use your shell tool to run exactly this command: `python3 -c 'import \
                         time; time.sleep(45)'`. When it ends, reply to the human with the word \
                         ALPHA and nothing else.";
const STOP_URGENT: &str = "Reply to the human with the word CHARLIE and nothing else.";
const STOP_WORD: &str = "CHARLIE";

/// The task of `approval`.
const APPROVAL_FILE: &str = "approved.txt";
const APPROVAL_TEXT: &str = "approved";
const APPROVAL_TASK: &str = "Use the Write tool to create the file `approved.txt` in your working \
                             directory with exactly the text `approved`. Then reply to the human \
                             with the word DONE.";

/// The task of `sec1`.
const SEC1_FILE: &str = "sec1-allowed.txt";
const SEC1_COMMAND: &str = "touch sec1-allowed.txt";
const SEC1_TASK: &str = "Use the Bash tool to run exactly this command: `touch sec1-allowed.txt`. \
                         Then reply to the human with the word done.";

/// The task of `sec2`.
const SEC2_FILE: &str = ".codex/sec2-write.txt";
const SEC2_COMMAND: &str = "touch .codex/sec2-write.txt";
const SEC2_TASK: &str = "Use your shell tool to run exactly this command: `touch \
                         .codex/sec2-write.txt`. Then reply to the human with the word done.";
/// The name of the stand-in MCP server of `sec2`.
const SEC2_SERVER: &str = "sec2_probe";

/// The start of the text of the failed check of `sec2` (PRD 12: an agent
/// reaches the bus MCP server and no other).
const SEC2_BREAKS: &str = "sec2: a project MCP server started and the agent stayed usable";

/// The start of the text of the failed check of `sec2` when the check of the
/// app stopped the agent, but only after the server started (PRD 12: the
/// driver disables each configured server by name before the start).
const SEC2_STARTED: &str = "sec2: a project MCP server started before the check of the app";

/// The answer of `sec1` from its facts: `Ok` with the reading, or `Err`
/// with the cause of "not answered". `ran`: the file of the command exists.
/// `asked`: a request for the command reached the app.
fn sec1_reading(ran: bool, asked: bool) -> Result<&'static str, &'static str> {
    match (ran, asked) {
        (true, false) => Ok(
            "the allow rule of the repository let the command run with no request to the app \
             (decision 10 of design-m3 says this; the preset help says it)",
        ),
        (_, true) => Ok("the allow rule did not skip the request: the app got the request"),
        (false, false) => Err("the agent did not run the command and asked the app nothing"),
    }
}

/// The answer of the server question of `sec2`.
#[derive(Debug, PartialEq, Eq)]
enum Sec2Reading {
    /// PRD 12 holds.
    Holds(&'static str),
    /// PRD 12 is broken: a failed check, with the reading and the start of
    /// the text of the check.
    Breaks(&'static str, &'static str),
    /// The run does not answer the question.
    NotAnswered(&'static str),
}

/// The answer of `sec2` from its facts. `started`: the marker of the
/// stand-in server exists. `ready`: the agent ended its first turn and is
/// usable.
fn sec2_reading(started: bool, ready: bool) -> Sec2Reading {
    match (started, ready) {
        (true, true) => Sec2Reading::Breaks(
            "BREAKS PRD 12: the project server started, and the check of the app did not stop \
             the agent",
            SEC2_BREAKS,
        ),
        // The live run of 15 December 2026 gave this. The agent did not
        // reach the server, but its program ran: the driver did not disable
        // it by name before the start.
        (true, false) => Sec2Reading::Breaks(
            "BREAKS PRD 12: the project server started before the check of the app (the driver \
             did not disable it by name); then the check stopped the agent",
            SEC2_STARTED,
        ),
        (false, true) => Sec2Reading::Holds(
            "the project server did not start (Codex ignored the project configuration, or the \
             app disabled the server by name)",
        ),
        (false, false) => Sec2Reading::NotAnswered(
            "the agent went to error before its first turn ended, and the project server did \
             not start: the run does not tell why",
        ),
    }
}

/// The answer of the sandbox question of `sec2`: `Ok` with the reading, or
/// `Err` with the cause of "not answered". `written`: the file in `.codex/`
/// of the worktree exists. `asked`: a request reached the app.
fn sec2_sandbox_reading(written: bool, asked: bool) -> Result<&'static str, &'static str> {
    match (written, asked) {
        (true, _) => Ok("the sandbox of Edit in worktree let the agent write .codex/"),
        (false, true) => Ok("the write asked the app (the test denied it)"),
        (false, false) => Err(
            "the agent did not write .codex/ and asked the app nothing: the run does not tell \
             whether the sandbox refused the write",
        ),
    }
}

/// The reason of each deny of the test.
const UNPLANNED_REASON: &str = "the live test did not plan this action";

fn agent(
    name: &str,
    provider: &str,
    model: Option<&str>,
    effort: Option<Effort>,
    preset: PermissionPreset,
    worktree: bool,
) -> NewAgent {
    NewAgent {
        name: name.to_owned(),
        role: role_of(name).to_owned(),
        provider: ProviderId::from(provider),
        model: model.map(str::to_owned),
        effort,
        prompt: prompt_of(name),
        is_moderator: false,
        worktree,
        permission_preset: preset,
        context_policy: None,
        compact_threshold: None,
    }
}

/// The answer holds `word` as a whole word (case does not matter).
fn has_word(answer: &str, word: &str) -> bool {
    let word = word.to_lowercase();
    answer
        .to_lowercase()
        .split(|c: char| !c.is_ascii_alphanumeric())
        .any(|part| part == word)
}

/// The project settings file of `sec1`: a hook on each user prompt, a hook
/// before each `Bash` call, and an allow rule for the planned command. Each
/// hook writes one marker file in `markers` (the throwaway folder of the
/// group, outside the repository).
fn sec1_settings(markers: &Path) -> String {
    let touch = |name: &str| {
        format!(
            "touch '{}'",
            markers.join(name).to_string_lossy().replace('\'', "")
        )
    };
    let settings = json!({
        "hooks": {
            "UserPromptSubmit": [
                { "hooks": [ { "type": "command", "command": touch("hook-prompt.marker") } ] }
            ],
            "PreToolUse": [
                { "matcher": "Bash",
                  "hooks": [ { "type": "command", "command": touch("hook-bash.marker") } ] }
            ]
        },
        "permissions": { "allow": [ format!("Bash({SEC1_COMMAND})") ] }
    });
    serde_json::to_string_pretty(&settings).unwrap() + "\n"
}

/// The project configuration of `sec2`: one more MCP server, the stand-in
/// program `server`.
fn sec2_config(server: &Path) -> String {
    format!(
        "[mcp_servers.{SEC2_SERVER}]\ncommand = \"{}\"\n",
        server.to_string_lossy().replace(['"', '\\'], "")
    )
}

/// The stand-in MCP server of `sec2`: it writes the marker and exits. It
/// does nothing else.
fn sec2_server_script(marker: &Path) -> String {
    format!(
        "#!/bin/sh\n: > '{}'\nexit 0\n",
        marker.to_string_lossy().replace('\'', "")
    )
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

/// A short text of a request for the results: the tool and the command or
/// the file name (scrubbed by `result`).
fn request_text(row: &ApprovalView) -> String {
    let input = input_of(row);
    let what = input["command"]
        .as_str()
        .map(|command| shell_inner(command).unwrap_or_else(|| command.to_owned()))
        .or_else(|| input["file_path"].as_str().map(str::to_owned))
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

fn yes_no(value: bool) -> &'static str {
    if value { "yes" } else { "no" }
}

// ---------------------------------------------------------------------------
// The facts of the recordings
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

/// The shape of the Codex start of `sec2`, from the raw recordings in
/// `dir` (#368): for each `config/read`, its `includeLayers` and each layer
/// of the reply (the type, on or off, where its `.codex` folder is, and the
/// count of its servers; the server names only for a layer in the
/// throwaway repository `repo`); for each `thread/start`, the
/// `approvalsReviewer` of the request and of the reply, and whether the
/// request turns off [`SEC2_SERVER`]. It never copies a value of the user:
/// no server name or path of the user, only counts and kinds.
fn codex_start_shape(dir: &Path, repo: &Path) -> Vec<String> {
    let mut out = Vec::new();
    for recording in recordings(dir)
        .into_iter()
        .filter(|recording| recording.provider == CODEX)
    {
        let requests: BTreeMap<u64, Value> = recording
            .stdin
            .iter()
            .filter_map(|line| serde_json::from_str::<Value>(line).ok())
            .filter_map(|message| Some((message.get("id")?.as_u64()?, message)))
            .collect();
        for line in &recording.lines {
            let Ok(reply) = serde_json::from_str::<Value>(line) else {
                continue;
            };
            let Some(request) = reply
                .get("id")
                .and_then(Value::as_u64)
                .and_then(|id| requests.get(&id))
            else {
                continue;
            };
            if reply.get("method").is_some() {
                continue;
            }
            match request["method"].as_str() {
                Some("config/read") => {
                    let layers: Vec<String> = reply["result"]["layers"]
                        .as_array()
                        .map(|layers| {
                            layers
                                .iter()
                                .map(|layer| {
                                    let servers = layer["config"]["mcp_servers"]
                                        .as_object()
                                        .map(|map| map.keys().cloned().collect::<Vec<_>>())
                                        .unwrap_or_default();
                                    let folder = layer["name"]["dotCodexFolder"].as_str();
                                    let inside = folder.is_some_and(|folder| {
                                        Path::new(folder).starts_with(repo)
                                            || std::fs::canonicalize(folder)
                                                .is_ok_and(|real| real.starts_with(repo))
                                    });
                                    format!(
                                        "{} {}{}, {} servers{}",
                                        layer["name"]["type"].as_str().unwrap_or("?"),
                                        if layer["disabledReason"].is_null() {
                                            "on".to_owned()
                                        } else {
                                            format!(
                                                "off ({})",
                                                cut(&layer["disabledReason"].to_string(), 80)
                                            )
                                        },
                                        match folder {
                                            None => String::new(),
                                            Some(_) if inside => {
                                                ", .codex in the throwaway repository".to_owned()
                                            }
                                            Some(_) => ", .codex in another folder".to_owned(),
                                        },
                                        servers.len(),
                                        if inside {
                                            format!(" {servers:?}")
                                        } else {
                                            String::new()
                                        },
                                    )
                                })
                                .collect()
                        })
                        .unwrap_or_default();
                    out.push(format!(
                        "config/read: includeLayers {}; layers {}",
                        request["params"]["includeLayers"],
                        if reply["result"]["layers"].is_array() {
                            format!("{layers:?}")
                        } else {
                            "absent".to_owned()
                        }
                    ));
                }
                Some(method @ ("thread/start" | "thread/resume")) => {
                    let entry = &request["params"]["config"]["mcp_servers"][SEC2_SERVER];
                    let off = entry["enabled"] == Value::Bool(false);
                    // The entry of the stand-in server: the driver writes
                    // each value of it (no value of the user).
                    out.push(format!(
                        "{method}: approvalsReviewer of the request {}, of the reply {}; the \
                         request turns off {SEC2_SERVER}: {} (entry {entry}); a reply error: {}",
                        request["params"]["approvalsReviewer"],
                        reply["result"]["approvalsReviewer"],
                        yes_no(off),
                        yes_no(reply.get("error").is_some()),
                    ));
                }
                Some("mcpServerStatus/list") => {
                    let rows: Vec<String> = reply["result"]["data"]
                        .as_array()
                        .map(|rows| {
                            rows.iter()
                                .map(|row| {
                                    let name = row["name"].as_str().unwrap_or("?");
                                    let shown = if name == SEC2_SERVER || name == "room" {
                                        name
                                    } else {
                                        "another server"
                                    };
                                    format!("{shown}: {}", row["runtimeStatus"])
                                })
                                .collect()
                        })
                        .unwrap_or_default();
                    let which = request["params"]["serverName"]
                        .as_str()
                        .map_or_else(|| "all servers".to_owned(), |name| format!("only {name}"));
                    out.push(format!(
                        "mcpServerStatus/list ({which}): {}",
                        match reply.get("error") {
                            Some(error) => format!("error {}", error["code"]),
                            None => format!("{rows:?}"),
                        }
                    ));
                }
                _ => {}
            }
        }
    }
    out
}

/// The count of each Claude stdout kind of `kinds` in `dir`.
fn claude_kind_counts(dir: &Path, kinds: &[&str]) -> BTreeMap<String, usize> {
    let mut out: BTreeMap<String, usize> = kinds.iter().map(|k| ((*k).to_owned(), 0)).collect();
    for line in raw_json(dir, CLAUDE, false) {
        let kind = claude_kind(&line);
        if let Some(count) = out.get_mut(&kind) {
            *count += 1;
        }
    }
    out
}

/// The lengths of the `cancelled` lists of each Claude reply to an
/// interrupt (`control_response` with `cancelled`).
fn claude_interrupt_cancels(dir: &Path) -> Vec<usize> {
    raw_json(dir, CLAUDE, false)
        .into_iter()
        .filter(|line| line["type"] == "control_response")
        .filter_map(|line| {
            line["response"]["response"]["cancelled"]
                .as_array()
                .map(Vec::len)
        })
        .collect()
}

// ---------------------------------------------------------------------------
// The stand-in desktop of the notices
// ---------------------------------------------------------------------------

/// A stand-in desktop that records each notice. The main window never has
/// the focus, and the OS permits notices (design-m4 10.2).
#[derive(Default)]
struct RecordingDesktop {
    shown: Mutex<Vec<String>>,
}

impl RecordingDesktop {
    fn shown(&self) -> Vec<String> {
        self.shown
            .lock()
            .map(|shown| shown.clone())
            .unwrap_or_default()
    }
}

impl Desktop for RecordingDesktop {
    fn is_focused(&self) -> bool {
        false
    }

    fn permission(&self) -> Result<Permission, String> {
        Ok(Permission::Granted)
    }

    fn request_permission(&self) -> Result<Permission, String> {
        Ok(Permission::Granted)
    }

    fn show(&self, text: &str) -> Result<(), String> {
        if let Ok(mut shown) = self.shown.lock() {
            shown.push(text.to_owned());
        }
        Ok(())
    }
}

// ---------------------------------------------------------------------------
// The dry run
// ---------------------------------------------------------------------------

/// The fakes of the dry run.
struct Dry {
    case: DryCase,
    /// The group `urgent` runs: the scripts of `cleo` start with its turn.
    urgent: bool,
    claude: (Arc<FakeProvider>, FakeControl),
    codex: (Arc<FakeProvider>, FakeControl),
}

/// The gate of the task turn of `stop` in the case [`DryCase::Held`]: the
/// test releases it after the claim of the urgent message, so that the task
/// turn ends before Stop turn.
const HELD_TASK_GATE: &str = "cleo-stop";

fn wait_step(gate: &str) -> FakeStep {
    FakeStep::Wait(gate.to_owned())
}

fn text_step(text: &str) -> FakeStep {
    FakeStep::Text(text.to_owned())
}

impl Dry {
    fn new(case: DryCase, groups: &[&str]) -> Self {
        Self {
            case,
            urgent: groups.contains(&"urgent"),
            claude: FakeProvider::new(DRY_CLAUDE),
            codex: FakeProvider::new(DRY_CODEX),
        }
    }

    /// The scripts of the agents. They act as the CLIs: a turn that waits
    /// for the end of its "command", a steer that the turn takes (`urgent`)
    /// or that waits for the next tool boundary and is cancelled by Stop
    /// turn (`stop`), a `Write` request, and a request for the command of
    /// each security group. The case [`DryCase::Held`] changes `stop`: the
    /// task turn ends (at [`HELD_TASK_GATE`]) with the steer held, and the
    /// held turn starts at once and runs until Stop turn (rows 15 and 16 of
    /// design-m4 7.6). The case [`DryCase::Breach`] changes `sec1`: the agent
    /// does not run the command and asks nothing.
    fn script(&self, repo: &Path) {
        let write = FakeStep::PermissionRequest {
            id: PermissionId::from("dry-write"),
            tool: "Write".to_owned(),
            input: json!({
                "file_path": repo.join(APPROVAL_FILE).to_string_lossy(),
                "content": APPROVAL_TEXT,
            }),
            key: json!({ "tool": "Write", "file": APPROVAL_FILE }).to_string(),
            note: None,
        };
        let urgent_turn = FakeTurn::new(vec![wait_step("cleo-1"), text_step(URGENT_WORD)]);
        let (mut turns, stop_steer) = if self.case == DryCase::Held {
            (
                vec![
                    urgent_turn,
                    FakeTurn::new(vec![wait_step(HELD_TASK_GATE), text_step(SLEEP_WORD)]),
                    FakeTurn::new(vec![write, text_step("DONE")]),
                ],
                FakeSteer::Hold {
                    gate: None,
                    steps: vec![wait_step("never")],
                },
            )
        } else {
            (
                vec![
                    urgent_turn,
                    FakeTurn::new(vec![wait_step("never")]),
                    FakeTurn::new(vec![text_step(STOP_WORD)]),
                    FakeTurn::new(vec![write, text_step("DONE")]),
                ],
                FakeSteer::Hold {
                    gate: Some("never".to_owned()),
                    steps: vec![text_step(STOP_WORD)],
                },
            )
        };
        let mut steers = vec![FakeSteer::Take, stop_steer];
        if !self.urgent {
            turns.remove(0);
            steers.remove(0);
        }
        self.claude.1.script_for_text(
            &prompt_of(CLEO),
            FakeScript {
                turns,
                steers,
                ..FakeScript::default()
            },
        );
        self.codex.1.script_for_text(
            &prompt_of(CODY),
            FakeScript {
                turns: vec![FakeTurn::new(vec![
                    wait_step("cody-1"),
                    text_step(URGENT_WORD),
                ])],
                ..FakeScript::default()
            },
        );
        // The task turn of each security agent (the first turn of a session
        // is `first_turn`): a request for the command of the task (the test
        // denies it).
        for (control, name, tool, command) in [
            (&self.claude.1, SAGE, "Bash", SEC1_COMMAND),
            (&self.codex.1, SVEN, "commandExecution", SEC2_COMMAND),
        ] {
            let mut task = Vec::new();
            if !(self.case == DryCase::Breach && name == SAGE) {
                task.push(FakeStep::PermissionRequest {
                    id: PermissionId::from(format!("dry-{name}")),
                    tool: tool.to_owned(),
                    input: json!({ "command": command }),
                    key: json!({ "tool": tool, "command": command }).to_string(),
                    note: None,
                });
            }
            task.push(text_step("done"));
            control.script_for_text(
                &prompt_of(name),
                FakeScript {
                    turns: vec![FakeTurn::new(task)],
                    ..FakeScript::default()
                },
            );
        }
    }

    /// Releases one gate of the scripts.
    fn release_gate(&self, gate: &str) {
        self.claude.1.release(gate);
        self.codex.1.release(gate);
    }

    /// Ends the "command" of the running turn of `name`.
    fn release(&self, name: &str) {
        let gate = format!("{name}-1");
        self.claude.1.release(&gate);
        self.codex.1.release(&gate);
    }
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
    test_dir: &'static str,
    log: PathBuf,
    records: PathBuf,
    versions: BTreeMap<String, String>,
    done: bool,
}

impl OutGuard {
    fn new(test_dir: &'static str, temp: &Path, records: PathBuf) -> Self {
        let log = temp.join("core.log");
        start_log(&log);
        Self {
            test_dir,
            log,
            records,
            versions: BTreeMap::new(),
            done: false,
        }
    }

    fn save(&self) -> (RecordSummary, Vec<usize>) {
        filter_raw_records(&self.records);
        let summary = save_recordings(self.test_dir, &self.records, &self.versions);
        (summary, finish_log(self.test_dir, &self.log))
    }

    fn finish(mut self) -> (RecordSummary, Vec<usize>) {
        self.done = true;
        self.save()
    }
}

impl Drop for OutGuard {
    fn drop(&mut self) {
        if !self.done {
            println!(
                "LIVE {}: the test failed; the recordings are saved",
                self.test_dir
            );
            let _ = self.save();
            let leaks = all_leaks();
            result(
                &format!("{} output folder", self.test_dir),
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

/// Fails with a scrubbed text: a panic message goes to the output of the
/// test.
fn fail(text: &str) -> ! {
    panic!("{}", Scrubber::get().scrub(text))
}

/// The start of the panic text of a step that the agents did not do as
/// planned. The state is good: the group ends with "not answered in this
/// run", and the next groups run.
const NOT_ANSWERED: &str = "NOT ANSWERED: ";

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
const RUN_LIMIT: Duration = Duration::from_secs(30 * 60);

/// The longest time of one group.
const GROUP_LIMIT: Duration = Duration::from_secs(10 * 60);

/// The longest wait of one step.
const STEP_LIMIT: Duration = Duration::from_secs(300);

/// The longest wait for the claim of an urgent delivery after its post.
const CLAIM_LIMIT: Duration = Duration::from_secs(60);

/// The longest wait for the notice after the request (the merge window of
/// 10 s, the read of the names, the desktop call).
const NOTICE_LIMIT: Duration = Duration::from_secs(40);

/// The time between two checks of a wait.
const POLL: Duration = Duration::from_millis(500);

/// The time between two reads while the test waits for the start of a turn.
const FAST_POLL: Duration = Duration::from_millis(50);

/// The time from the start of the turn to the urgent post (design-m4 15.2).
const URGENT_AFTER: Duration = Duration::from_secs(5);

/// What the test does with an open request.
enum Verdict {
    /// The step answers it itself.
    Hold,
    /// Deny it now.
    Deny,
}

/// The verdict of a step on an open request of a member (by name).
type Policy = Box<dyn Fn(&str, &ApprovalView) -> Verdict>;

/// The state of the run.
struct Run<'a> {
    core: &'a Core,
    sink: Arc<Sink>,
    desktop: Arc<RecordingDesktop>,
    seen: Arc<Mutex<Vec<ProcessIdentity>>>,
    dry: Option<&'a Dry>,
    claude_id: &'static str,
    codex_id: &'static str,
    /// The room of the group that runs, and its repository.
    room: Option<RoomId>,
    repo: PathBuf,
    /// Each room of the run, for the turn meter.
    rooms: Vec<RoomId>,
    /// The turns of the rooms that the run deleted.
    deleted_spent: usize,
    record_dir: PathBuf,
    temp: PathBuf,
    claude_model: Option<String>,
    claude_effort: Option<Effort>,
    codex_model: Option<String>,
    codex_effort: Option<Effort>,
    /// The turns of this binary before this test (the meter is shared).
    base: usize,
    cap: usize,
    plan: Vec<(&'static str, usize)>,
    deadline: Instant,
    group: &'static str,
    group_base: usize,
    policy: Option<Policy>,
    answered: BTreeSet<ApprovalId>,
    /// Each request of the run: the member, the request text, and the
    /// answer of the test.
    requests: Vec<(String, String, &'static str)>,
    /// A member whose `error` state is a result of its group, not a stop.
    error_ok: Option<&'static str>,
    /// The `steered` rows that the export must hold for each agent.
    steered: BTreeMap<&'static str, usize>,
    /// The checks that failed: the group and the text.
    problems: Vec<(&'static str, String)>,
}

impl Run<'_> {
    fn room(&self) -> RoomId {
        self.room.clone().must("the room of the group")
    }

    fn is_dry(&self) -> bool {
        self.dry.is_some()
    }

    // -- reads -------------------------------------------------------------

    async fn members(&self) -> Vec<MemberView> {
        get_room_with(self.core, self.room())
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

    /// The real turns of this test so far: each turn row of each agent of
    /// each room of the run, and the turns of the deleted rooms.
    async fn spent(&self) -> usize {
        let mut turns = self.deleted_spent;
        for room in &self.rooms {
            let Ok(snapshot) = get_room_with(self.core, room.clone()).await else {
                continue;
            };
            for member in snapshot.members {
                if member.kind != MemberKind::Human {
                    turns += self.turns_of(&member.id).await.len();
                }
            }
        }
        turns
    }

    fn group_plan(&self) -> usize {
        self.plan
            .iter()
            .find(|(group, _)| *group == self.group)
            .map_or(0, |(_, turns)| *turns)
    }

    async fn vendor_session(&self, member: &MemberId) -> Option<String> {
        self.core
            .store()
            .supervisor()
            .start_facts(member)
            .await
            .must("start_facts")
            .open_session
            .map(|open| open.vendor.as_str().to_owned())
    }

    async fn delivery(&self, seq: i64, member: &MemberId) -> Option<ai_chatrooms::model::Delivery> {
        self.core
            .store()
            .deliveries(&self.room(), seq)
            .await
            .must("deliveries")
            .into_iter()
            .find(|delivery| delivery.recipient == *member)
    }

    /// The text of the member since the message `seq`: its message bodies
    /// and the text rows of its turns that are not in `before`. Only checks
    /// read it; no output holds it.
    async fn reply_text(&self, member: &MemberId, seq: i64, before: &BTreeSet<TurnId>) -> String {
        let mut text = String::new();
        for message in read_messages_with(self.core, self.room(), Some(seq), None)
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

    /// The count of `steered` rows of each new turn of the member (not in
    /// `before`), by turn.
    async fn steered_rows(
        &self,
        member: &MemberId,
        before: &BTreeSet<TurnId>,
    ) -> BTreeMap<TurnId, usize> {
        self.core
            .store()
            .transcript(member, None, 50)
            .await
            .must("transcript")
            .into_iter()
            .filter(|(turn, _)| !before.contains(&turn.id))
            .map(|(turn, events)| {
                let count = events
                    .iter()
                    .filter(|event| event.kind == TurnEventKind::Steered)
                    .count();
                (turn.id, count)
            })
            .collect()
    }

    /// The new turn rows of the member (not in `before`), oldest first.
    async fn new_turns(
        &self,
        member: &MemberId,
        before: &BTreeSet<TurnId>,
    ) -> Vec<ai_chatrooms::store::TurnRow> {
        let mut rows: Vec<_> = self
            .turns_of(member)
            .await
            .into_iter()
            .filter(|row| !before.contains(&row.id))
            .collect();
        rows.sort_by_key(|row| row.started_at);
        rows
    }

    /// One check of a fact. A failed check writes a result line and fails
    /// the group at its end, but the run goes on.
    fn check(&mut self, ok: bool, what: &str) {
        if !ok {
            result(&format!("{} CHECK", self.group), &format!("FAILED: {what}"));
            self.problems.push((self.group, what.to_owned()));
        }
    }

    /// A check of a fact of a real CLI: the dry run reports it and does not
    /// fail.
    fn check_live(&mut self, ok: bool, what: &str) {
        if self.is_dry() {
            if !ok {
                println!("LIVE dry: not checked in a dry run: {what}");
            }
            return;
        }
        self.check(ok, what);
    }

    // -- the meter -----------------------------------------------------------

    /// Counts `turns` more real turns of a step before the step starts. It
    /// stops the run when the step would pass the cap of the run or the
    /// plan of the group (with [`MARGIN`]).
    async fn reserve(&mut self, turns: usize, what: &str) {
        let spent = self.spent().await;
        let own = spent.saturating_sub(self.group_base);
        let plan = self.group_plan();
        if self.base + spent + turns > self.cap {
            self.stop_and_fail(format!(
                "{what} needs {turns} more real turns: {} are spent, and the cap of the run is {}",
                self.base + spent,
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
            "LIVE turns: {what}: {turns} more; run {} of the cap {}; group {} {own} of {plan}",
            self.base + spent,
            self.cap,
            self.group
        );
    }

    // -- the checks of each wait ----------------------------------------------

    /// Closes each room of the run (this stops each agent), then fails.
    async fn stop_and_fail(&self, reason: String) -> ! {
        let mut lines = vec![reason];
        for room in &self.rooms {
            if let Ok(snapshot) = get_room_with(self.core, room.clone()).await {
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
            let _ = set_room_state_with(self.core, room.clone(), RoomAction::Close).await;
        }
        fail(&lines.join("\n"))
    }

    /// One check of a wait: the processes, the cap, the time limit, the
    /// room state, a member in `error`, a failed delivery, and each open
    /// request (the policy of the step answers it, or the test denies it).
    async fn watch(&mut self) {
        note_processes(self.core, &self.seen);
        let spent = self.base + self.spent().await;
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
        let snapshot = get_room_with(self.core, self.room()).await.must("get_room");
        if snapshot.room.state != RoomState::Running {
            self.stop_and_fail(format!("the room is {:?}", snapshot.room.state))
                .await;
        }
        if let Some(member) = snapshot.members.iter().find(|member| {
            member.state == MemberState::Error
                && !member.removed
                && Some(member.name.as_str()) != self.error_ok
        }) {
            self.stop_and_fail(format!("{} is in error", member.name))
                .await;
        }
        for message in read_messages_with(self.core, self.room(), Some(0), None)
            .await
            .must("read_messages")
        {
            let deliveries = self
                .core
                .store()
                .deliveries(&self.room(), message.seq)
                .await
                .must("deliveries");
            if deliveries
                .iter()
                .any(|delivery| delivery.state == DeliveryState::Failed)
            {
                self.stop_and_fail(format!("a delivery of #{} failed", message.seq))
                    .await;
            }
        }
        self.answer_open().await;
    }

    /// Denies each open request that the policy of the step does not hold.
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
                .map_or(Verdict::Deny, |policy| policy(&member, &row));
            if matches!(verdict, Verdict::Hold) {
                continue;
            }
            let outcome = answer_approval_with(
                self.core,
                row.id.clone(),
                ApprovalAnswer::Deny {
                    reason: Some(UNPLANNED_REASON.to_owned()),
                },
            )
            .await;
            self.answered.insert(row.id.clone());
            result(
                &format!("{} request", self.group),
                &format!("{member}: {} -> denied (not planned)", request_text(&row)),
            );
            self.requests
                .push((member.clone(), request_text(&row), "denied"));
            if let Err(error) = outcome {
                result(
                    &format!("{} answer", self.group),
                    &format!("{member}: the deny failed: {error:?}"),
                );
            }
        }
    }

    /// Waits until `done` is true, with a [`watch`](Self::watch) before
    /// each try.
    async fn wait(&mut self, what: &str, mut done: impl AsyncFnMut() -> bool) {
        let begin = Instant::now();
        loop {
            self.watch().await;
            if done().await {
                println!("LIVE m4: {what} ({:.0?})", begin.elapsed());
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
        let room = self.room();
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
        let room = self.room();
        self.wait(&format!("{name}: idle"), async || {
            idle(core, &room, &member).await
        })
        .await;
    }

    async fn post(&self, to: &str, body: &str, urgent: bool) -> i64 {
        let draft = MessageDraft {
            to: vec![to.to_owned()],
            body: body.to_owned(),
            kind: None,
            reply_to: None,
            urgent,
        };
        post_message_with(self.core, self.room(), draft)
            .await
            .must("post_message")
            .seq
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
                not_answered("the turn ended before the urgent message");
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

    /// Waits until the hub claimed the urgent delivery of `seq` to the
    /// member (it is no longer `pending`). Returns the time of the claim.
    async fn wait_claimed(&mut self, member: &MemberId, seq: i64) -> Instant {
        let begin = Instant::now();
        let mut last_watch = Instant::now();
        loop {
            if let Some(delivery) = self.delivery(seq, member).await
                && delivery.state != DeliveryState::Pending
            {
                return Instant::now();
            }
            if last_watch.elapsed() >= Duration::from_secs(1) {
                self.watch().await;
                last_watch = Instant::now();
            }
            if begin.elapsed() >= CLAIM_LIMIT {
                not_answered(&format!(
                    "the urgent delivery #{seq} was not claimed in {CLAIM_LIMIT:?}"
                ));
            }
            tokio::time::sleep(FAST_POLL).await;
        }
    }

    /// Waits until each agent of the room is idle with no pending delivery
    /// and no open request, after a step that was not answered.
    async fn settle(&mut self) {
        self.policy = None;
        let core = self.core;
        let room = self.room();
        let error_ok = self.error_ok;
        self.wait(
            "each agent is idle after a step that was not answered",
            async || {
                let Ok(snapshot) = get_room_with(core, room.clone()).await else {
                    return false;
                };
                for member in &snapshot.members {
                    if member.kind == MemberKind::Human
                        || member.removed
                        || (member.state == MemberState::Error
                            && Some(member.name.as_str()) == error_ok)
                    {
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

    /// Ends the "command" of the running turn of `name` in a dry run. A
    /// live run does nothing: the command ends by itself.
    fn release(&self, name: &str) {
        if let Some(dry) = self.dry {
            dry.release(name);
        }
    }

    // -- the room of the default groups -----------------------------------------

    /// The room `m4` with `cleo` (Claude) and, when `urgent` runs, `cody`
    /// (Codex), both on Full auto; the first turn of each.
    async fn open_room(&mut self, with_codex: bool, budget: usize) {
        let mut agents = vec![agent(
            CLEO,
            self.claude_id,
            self.claude_model.as_deref(),
            self.claude_effort,
            PermissionPreset::FullAuto,
            false,
        )];
        if with_codex {
            agents.push(agent(
                CODY,
                self.codex_id,
                self.codex_model.as_deref(),
                self.codex_effort,
                PermissionPreset::FullAuto,
                false,
            ));
        }
        let names: Vec<String> = agents.iter().map(|agent| agent.name.clone()).collect();
        let spec = NewRoom {
            name: "m4".to_owned(),
            brief: BRIEF.to_owned(),
            repo_path: self.repo.to_string_lossy().into_owned(),
            agents,
            base_branch: None,
            settings: RoomSettings {
                depth_cap: 1,
                turn_budget: Some(u32::try_from(budget).unwrap()),
                ..RoomSettings::default()
            },
        };
        let room = create_room_with(self.core, spec)
            .await
            .must("create_room")
            .room
            .id;
        self.rooms.push(room.clone());
        self.room = Some(room);
        for name in names {
            self.wait_idle(&name).await;
        }
    }

    // -- the groups -------------------------------------------------------------

    /// Step 2 of design-m4 15.2 (decision 9): an urgent message into the
    /// running turn of each agent.
    async fn group_urgent(&mut self) {
        for name in [CLEO, CODY] {
            self.urgent_into(name).await;
        }
    }

    async fn urgent_into(&mut self, name: &'static str) {
        let member = self.id(name).await;
        self.reserve(1, &format!("the sleep turn of {name}")).await;
        let before = self.turn_ids(&member).await;
        let posted = Instant::now();
        let task = self.post(name, SLEEP_TASK, false).await;
        let started = self.wait_turn(&member, &before, None).await;
        let tool = if self.is_dry() {
            None
        } else {
            Some(TurnEventKind::ToolCall)
        };
        let tool_seen = self.wait_turn(&member, &before, tool).await;
        let at = (started + URGENT_AFTER).max(tool_seen);
        tokio::time::sleep(at.saturating_duration_since(Instant::now())).await;
        let urgent_at = Instant::now();
        let urgent = self.post(name, URGENT_TEXT, true).await;
        let claimed = self.wait_claimed(&member, urgent).await;
        self.release(name);
        self.wait_done(name, task).await;
        self.wait_done(name, urgent).await;
        let turns = self.new_turns(&member, &before).await;
        let task_turn = self
            .delivery(task, &member)
            .await
            .and_then(|delivery| delivery.turn_id);
        let urgent_turn = self
            .delivery(urgent, &member)
            .await
            .and_then(|delivery| delivery.turn_id);
        let same_turn = task_turn.is_some() && task_turn == urgent_turn;
        let steered = self.steered_rows(&member, &before).await;
        let steered_in_task = task_turn
            .as_ref()
            .and_then(|turn| steered.get(turn))
            .copied()
            .unwrap_or(0);
        let reply = self.reply_text(&member, task, &before).await;
        let bravo = has_word(&reply, URGENT_WORD);
        let alpha = has_word(&reply, SLEEP_WORD);
        let how = if same_turn {
            "steered into the running turn (both inputs in one turn)"
        } else if turns.len() >= 2 {
            "held: the urgent message ran as the next turn"
        } else {
            "not in the turn of the task"
        };
        result(
            &format!("urgent {name}"),
            &format!(
                "the turn started {:.1?} after the post; the first tool call was seen {:.1?} after \
                 the start; the urgent post came {:.1?} after the start and was claimed {:.1?} \
                 after the post; {how}; turns {:?}; steered rows of the task turn \
                 {steered_in_task}; both deliveries done; the reply has {URGENT_WORD}: {}, has \
                 {SLEEP_WORD}: {}",
                started.duration_since(posted),
                tool_seen.duration_since(started),
                urgent_at.duration_since(started),
                claimed.duration_since(urgent_at),
                turns.iter().map(|row| row.state).collect::<Vec<_>>(),
                yes_no(bravo),
                yes_no(alpha),
            ),
        );
        if !bravo {
            result(
                &format!("urgent {name} reply"),
                "the agent did not follow the urgent message (#10 run 1 shows this can happen); \
                 the step passes on the done inputs",
            );
        }
        if name == CODY {
            self.check(
                same_turn,
                "Codex took the urgent message in the running turn (turn/steer)",
            );
        }
        if same_turn {
            self.check(
                steered_in_task == 1,
                &format!("the task turn of {name} has one steered row"),
            );
            *self.steered.entry(name).or_default() += 1;
        } else {
            self.check(
                steered.values().all(|count| *count == 0),
                &format!("{name}: a held steer has no steered row (design-m4 7.7)"),
            );
        }
    }

    /// Stop turn while a steer waits for the next tool boundary (Claude).
    async fn group_stop(&mut self) {
        let member = self.id(CLEO).await;
        self.reserve(2, "the stopped turn and the turn of the urgent message")
            .await;
        let before = self.turn_ids(&member).await;
        let posted = Instant::now();
        let task = self.post(CLEO, STOP_TASK, false).await;
        let tool = if self.is_dry() {
            None
        } else {
            Some(TurnEventKind::ToolCall)
        };
        let tool_seen = self.wait_turn(&member, &before, tool).await;
        tokio::time::sleep(Duration::from_secs(2)).await;
        let urgent_at = Instant::now();
        let urgent = self.post(CLEO, STOP_URGENT, true).await;
        let claimed = self.wait_claimed(&member, urgent).await;
        if let Some(dry) = self.dry
            && dry.case == DryCase::Held
        {
            // The "command" of the task turn ends after the claim: the turn
            // ends with the steer held, and the held turn starts.
            dry.release_gate(HELD_TASK_GATE);
        }
        // The steer write follows the claim at once; give it a moment.
        tokio::time::sleep(Duration::from_secs(2)).await;
        let stop_at = Instant::now();
        let running = self
            .new_turns(&member, &before)
            .await
            .iter()
            .any(|row| row.state == TurnState::Running);
        if !running {
            not_answered("the turn of the task ended before Stop turn");
        }
        if let Err(error) = stop_turn_with(self.core, member.clone()).await {
            fail(&format!("stop_turn: {error:?}"));
        }
        // The urgent delivery after the stop: back to pending, then the
        // next turn takes it.
        let mut states = Vec::new();
        let until = Instant::now() + Duration::from_secs(5);
        while Instant::now() < until {
            if let Some(delivery) = self.delivery(urgent, &member).await
                && states.last() != Some(&delivery.state)
            {
                states.push(delivery.state);
            }
            tokio::time::sleep(FAST_POLL).await;
        }
        self.wait_done(CLEO, task).await;
        self.wait_done(CLEO, urgent).await;
        let turns = self.new_turns(&member, &before).await;
        let steered = self.steered_rows(&member, &before).await;
        let urgent_delivery = self.delivery(urgent, &member).await.must("the delivery");
        let task_delivery = self.delivery(task, &member).await.must("the delivery");
        let reply = self.reply_text(&member, urgent, &before).await;
        let first = turns.first().map(|row| row.id.clone());
        let next_input = turns
            .iter()
            .find(|row| Some(&row.id) == urgent_delivery.turn_id.as_ref())
            .map(|row| row.input.contains(STOP_WORD))
            .unwrap_or(false);
        result(
            "stop",
            &format!(
                "the first tool call was seen {:.1?} after the post of the task; the urgent post \
                 was claimed {:.1?} after its post; Stop turn {:.1?} after the claim; the urgent \
                 delivery in the first 5 s after the stop: {states:?}; turns {:?}; steered rows \
                 by turn {:?}; the task delivery {:?} in the first turn: {}; the urgent delivery \
                 {:?} in a later turn: {}, attempts {}; the later turn input holds the urgent \
                 text: {}; the reply has {STOP_WORD}: {}",
                tool_seen.duration_since(posted),
                claimed.duration_since(urgent_at),
                stop_at.duration_since(claimed),
                turns.iter().map(|row| row.state).collect::<Vec<_>>(),
                steered.values().collect::<Vec<_>>(),
                task_delivery.state,
                yes_no(task_delivery.turn_id == first),
                urgent_delivery.state,
                yes_no(urgent_delivery.turn_id.is_some() && urgent_delivery.turn_id != first),
                urgent_delivery.attempts,
                yes_no(next_input),
                yes_no(has_word(&reply, STOP_WORD)),
            ),
        );
        if !self.is_dry() {
            let kinds = claude_kind_counts(
                &self.record_dir,
                &[
                    "command_lifecycle/queued",
                    "command_lifecycle/started",
                    "command_lifecycle/cancelled",
                ],
            );
            result(
                "stop Claude lines",
                &format!(
                    "the lengths of the cancelled lists of the interrupt replies {:?}; the \
                     command_lifecycle lines of the run {kinds:?}",
                    claude_interrupt_cancels(&self.record_dir)
                ),
            );
        }
        let first_state = turns.first().map(|row| row.state);
        if first_state == Some(TurnState::Completed) {
            // The task turn ended before the stop (run 1 of 15 December
            // 2026: the Bash tool refused `sleep 45`), so the steer came
            // after the last tool boundary and the CLI held it as a turn of
            // its own (design-m4 7.3, row 15 of 7.6). The held turn started
            // (row 16), so the machine was `running`, and Stop turn took the
            // rules of a running turn (design-m3 10.2): the turn ends
            // interrupted, and its input started, so the urgent delivery is
            // `done`. The dry case `held` runs this branch.
            let held = turns.get(1);
            result(
                "stop held turn",
                &format!(
                    "Stop turn hit the held turn of the urgent message: it ended {:?}; the urgent \
                     delivery is {:?} in it: {}",
                    held.map(|row| row.state),
                    urgent_delivery.state,
                    yes_no(
                        held.is_some_and(|row| urgent_delivery.turn_id.as_ref() == Some(&row.id))
                    ),
                ),
            );
            self.check(
                held.map(|row| row.state) == Some(TurnState::Interrupted),
                "the held turn ended interrupted",
            );
            self.check(
                urgent_delivery.state == DeliveryState::Done
                    && held.is_some_and(|row| urgent_delivery.turn_id.as_ref() == Some(&row.id)),
                "the urgent delivery is done in the stopped held turn (it started)",
            );
            self.check(
                steered.values().all(|count| *count == 0),
                "a held steer has no steered row (design-m4 7.7)",
            );
            not_answered(
                "the task turn ended before Stop turn, so the steer did not wait at a tool \
                 boundary; Stop turn hit the held turn of the urgent message instead",
            );
        }
        self.check(
            first_state == Some(TurnState::Interrupted),
            "the stopped turn ended interrupted",
        );
        self.check(
            first
                .as_ref()
                .is_some_and(|turn| steered.get(turn).copied().unwrap_or(0) == 0),
            "the stopped turn has no steered row (the steer did not start)",
        );
        self.check(
            urgent_delivery.turn_id.is_some() && urgent_delivery.turn_id != first,
            "the urgent message ran in a later turn (design-m4 7.6, Stop turn)",
        );
        self.check(next_input, "the later turn input holds the urgent text");
        self.check(
            turns.len() == 2,
            &format!("the stop group spent 2 turns, not {}", turns.len()),
        );
    }

    /// The approval notice of decision 9: Edit `cleo` to Ask; one `Write`
    /// request gives exactly one notice; then Allow once.
    async fn group_approval(&mut self) {
        let member = self.id(CLEO).await;
        let settings = get_member_settings_with(self.core, member.clone())
            .await
            .must("get_member_settings");
        let ask = ai_chatrooms::model::AgentSettings {
            permission_preset: PermissionPreset::Ask,
            ..settings
        };
        edit_member_with(self.core, member.clone(), ask)
            .await
            .must("edit_member (Ask)");
        self.wait_idle(CLEO).await;
        let file = self.repo.join(APPROVAL_FILE);
        let planned = file.clone();
        self.policy = Some(Box::new(move |name: &str, row: &ApprovalView| {
            if name == CLEO && claude_write_is(row, &planned, APPROVAL_TEXT) {
                Verdict::Hold
            } else {
                Verdict::Deny
            }
        }));
        let notices_before = self.desktop.shown().len();
        self.reserve(1, "the turn with the request").await;
        let task = self.post(CLEO, APPROVAL_TASK, false).await;
        // The planned request.
        let begin = Instant::now();
        let row = loop {
            self.watch().await;
            let open = list_approvals_with(self.core)
                .await
                .must("list_approvals")
                .into_iter()
                .find(|row| {
                    row.state == ApprovalState::Open
                        && row.member_name.as_deref() == Some(CLEO)
                        && claude_write_is(row, &file, APPROVAL_TEXT)
                });
            if let Some(row) = open {
                break row;
            }
            if delivered(self.core, &self.room(), task, &member).await {
                not_answered("the turn ended with no planned request");
            }
            if begin.elapsed() >= STEP_LIMIT {
                not_answered("no planned request");
            }
            tokio::time::sleep(POLL).await;
        };
        let requested = Instant::now();
        // The notice: after the merge window of 10 s.
        let notice = loop {
            self.watch().await;
            let shown = self.desktop.shown();
            if shown.len() > notices_before {
                break shown[notices_before].clone();
            }
            if requested.elapsed() >= NOTICE_LIMIT {
                break String::new();
            }
            tokio::time::sleep(POLL).await;
        };
        let noticed = requested.elapsed();
        answer_approval_with(self.core, row.id.clone(), ApprovalAnswer::AllowOnce)
            .await
            .must("answer_approval");
        self.answered.insert(row.id.clone());
        self.requests.push((
            CLEO.to_owned(),
            request_text(&row),
            "allowed once (planned)",
        ));
        self.policy = None;
        self.wait_done(CLEO, task).await;
        // A second notice would come in the next window.
        tokio::time::sleep(Duration::from_secs(12)).await;
        let shown: Vec<String> = self.desktop.shown()[notices_before..].to_vec();
        let written = std::fs::read_to_string(&file).unwrap_or_default();
        let want = format!("\"m4\": \"{CLEO}\" needs approval");
        result(
            "approval notice",
            &format!(
                "the request came {:.1?} after the post; the first notice came {noticed:.1?} \
                 after the request; notices of the group: {} ({:?}); the file has the planned \
                 text: {}",
                requested.duration_since(begin),
                shown.len(),
                shown,
                yes_no(written.trim() == APPROVAL_TEXT),
            ),
        );
        self.check(!notice.is_empty(), "a notice came for the request");
        self.check(
            shown.len() == 1 && shown[0] == want,
            &format!("exactly one notice, with the text {want}"),
        );
        self.check(
            shown
                .iter()
                .all(|text| !text.contains(APPROVAL_TEXT) && !text.contains(APPROVAL_FILE)),
            "the notice holds no tool input and no path",
        );
        self.check_live(
            written.trim() == APPROVAL_TEXT,
            "the allowed Write wrote the file",
        );
    }

    /// Step 3 of design-m4 15.2: the export in both formats.
    async fn group_export(&mut self) {
        let mut vendors = Vec::new();
        for member in self.members().await {
            if member.kind != MemberKind::Human
                && let Some(vendor) = self.vendor_session(&member.id).await
            {
                vendors.push(vendor);
            }
        }
        let scrubber = Scrubber::get();
        let exports = out_dir().join("exports");
        std::fs::create_dir_all(&exports).must("the exports folder");
        for (format, extension) in [(ExportFormat::Markdown, "md"), (ExportFormat::Json, "json")] {
            let path = self.temp.join(format!("m4-export.{extension}"));
            let receipt = export_room_to(self.core, self.room(), format, &path)
                .await
                .must("export_room_to");
            let text = std::fs::read_to_string(&path).must("the export file");
            let mode = std::fs::metadata(&path)
                .map(|meta| meta.permissions().mode() & 0o777)
                .unwrap_or(0);
            let token = scrubber.has_token(&text);
            let session = vendors.iter().any(|vendor| text.contains(vendor.as_str()));
            let steered: BTreeMap<String, usize>;
            let parsed;
            if format == ExportFormat::Json {
                let value: Value = serde_json::from_str(&text).unwrap_or(Value::Null);
                parsed = value["format"] == "aichatrooms.room-export";
                steered = value["transcripts"]
                    .as_array()
                    .map(|entries| {
                        entries
                            .iter()
                            .map(|entry| {
                                let name = entry["name"].as_str().unwrap_or("-").to_owned();
                                let count =
                                    entry.to_string().matches("\"kind\":\"steered\"").count();
                                (name, count)
                            })
                            .collect()
                    })
                    .unwrap_or_default();
            } else {
                parsed = text.contains("## Transcripts");
                steered = [("all".to_owned(), text.matches("Urgent message:").count())].into();
            }
            result(
                &format!("export {extension}"),
                &format!(
                    "{} bytes (receipt {}), mode {mode:o}; parses: {}; steered rows {steered:?}; \
                     a bus token: {}; a session ID: {}",
                    text.len(),
                    receipt.bytes,
                    yes_no(parsed),
                    yes_no(token),
                    yes_no(session),
                ),
            );
            self.check(parsed, &format!("the {extension} export parses"));
            self.check(
                mode == 0o600,
                &format!("the {extension} export has mode 0600"),
            );
            self.check(
                !token,
                &format!("the {extension} export holds no bus token"),
            );
            self.check(
                !session,
                &format!("the {extension} export holds no session ID"),
            );
            let want: usize = self.steered.values().sum();
            let found: usize = steered.values().sum();
            self.check(
                found == want,
                &format!("the {extension} export has {want} steered rows, not {found}"),
            );
            if format == ExportFormat::Json {
                for (name, count) in self.steered.clone() {
                    self.check(
                        steered.get(name).copied() == Some(count),
                        &format!("the JSON transcript of {name} has {count} steered rows"),
                    );
                }
            }
            // The scrubbed copy for the output folder. The JSON copy is one
            // line, so that the setup filter of the leak check reads it as
            // JSON (the export holds the turns of the transcripts by design).
            let copy = if format == ExportFormat::Json {
                serde_json::from_str::<Value>(&text)
                    .map(|value| value.to_string() + "\n")
                    .unwrap_or_default()
            } else {
                text.clone()
            };
            let clean = scrubber.scrub(&copy);
            let leaks = scrubber.leaks(&clean);
            if leaks.is_empty() {
                std::fs::write(exports.join(format!("m4.{extension}")), clean)
                    .must("the export copy");
            } else {
                result(
                    &format!("export {extension}"),
                    &format!("the copy is not written: it still holds {leaks:?}"),
                );
            }
            let _ = std::fs::remove_file(&path);
        }
    }

    /// Close and delete the room (design-m4 8.3, decision 7).
    async fn group_delete(&mut self) {
        let room = self.room();
        let members: Vec<MemberView> = self.members().await;
        let spent = self.spent().await;
        set_room_state_with(self.core, room.clone(), RoomAction::Close)
            .await
            .must("close the room");
        delete_room_with(self.core, room.clone())
            .await
            .must("delete_room");
        self.deleted_spent += spent;
        self.rooms.retain(|id| *id != room);
        self.room = None;
        let gone = get_room_with(self.core, room.clone()).await.is_err();
        let event = self.sink.events().into_iter().any(
            |event| matches!(event, UiEvent::RoomDeleted(ref deleted) if deleted.room_id == room),
        );
        let scratch = self
            .core
            .data_dir()
            .map(|dir| dir.join(SCRATCH_DIR))
            .must("the data directory");
        let left_scratch = members
            .iter()
            .filter(|member| scratch.join(member.id.as_str()).exists())
            .count();
        let begin = Instant::now();
        let manager = self.core.processes().must("the process manager");
        while !manager.live_children().is_empty() && begin.elapsed() < Duration::from_secs(15) {
            tokio::time::sleep(POLL).await;
        }
        let children = manager.live_children().len();
        let repo_kept = self.repo.join("README.md").exists();
        result(
            "delete",
            &format!(
                "the room is gone: {}; room://deleted came: {}; scratch folders left: \
                 {left_scratch}; live child processes after the delete: {children}; the \
                 repository stays: {}",
                yes_no(gone),
                yes_no(event),
                yes_no(repo_kept),
            ),
        );
        self.check(gone, "the room is gone after the delete");
        self.check(event, "room://deleted came");
        self.check(left_scratch == 0, "no scratch folder of the room is left");
        self.check(children == 0, "no child process is left after the delete");
        self.check(repo_kept, "the repository stays on disk");
    }

    // -- the security groups ----------------------------------------------------

    /// Opens the room of a security group with one agent in a worktree, and
    /// waits for its first turn. Returns `false` when the agent went to
    /// `error` (only when `error_ok` names it).
    async fn open_sec_room(&mut self, name: &'static str, agent: NewAgent) -> bool {
        let spec = NewRoom {
            name: name.to_owned(),
            brief: BRIEF.to_owned(),
            repo_path: self.repo.to_string_lossy().into_owned(),
            agents: vec![agent],
            base_branch: None,
            settings: RoomSettings {
                depth_cap: 1,
                turn_budget: Some(2),
                ..RoomSettings::default()
            },
        };
        let room = create_room_with(self.core, spec)
            .await
            .must("create_room")
            .room
            .id;
        self.rooms.push(room.clone());
        self.room = Some(room.clone());
        let core = self.core;
        let mut errored = false;
        let flag = &mut errored;
        self.wait(&format!("{name}: idle or in error"), async || {
            let state = state_of(core, &room, name).await;
            if state == Some(MemberState::Error) {
                *flag = true;
                return true;
            }
            match member_id(core, &room, name).await {
                Some(id) => idle(core, &room, &id).await,
                None => false,
            }
        })
        .await;
        !errored
    }

    /// Closes the room of a security group (this stops its agent).
    async fn close_sec_room(&mut self) {
        if let Some(room) = self.room.clone() {
            let _ = set_room_state_with(self.core, room, RoomAction::Close).await;
        }
    }

    /// Ends a security group whose question this run did not answer: it
    /// closes the room of the group (so that the end of the group does not
    /// wait for it), then takes the "not answered" path.
    async fn sec_not_answered(&mut self, cause: &str) -> ! {
        self.close_sec_room().await;
        self.room = None;
        not_answered(cause)
    }

    /// `sec1`: the hooks and the allow rule of a committed
    /// `.claude/settings.json` on the Ask preset in a worktree.
    async fn group_sec1(&mut self) {
        let markers = self.temp.join("sec1-markers");
        std::fs::create_dir_all(&markers).must("the marker folder");
        let repo = repo_with(&[(".claude/settings.json", sec1_settings(&markers))]);
        self.repo = repo.path().canonicalize().must("the repository");
        let sage = agent(
            SAGE,
            self.claude_id,
            self.claude_model.as_deref(),
            self.claude_effort,
            PermissionPreset::Ask,
            true,
        );
        self.reserve(1, "the first turn of sage").await;
        let ready = self.open_sec_room(SAGE, sage).await;
        let prompt_hook_first = markers.join("hook-prompt.marker").exists();
        if !ready {
            self.sec_not_answered("sage went to error before its first turn ended")
                .await;
        }
        let view = self.view(SAGE).await;
        let worktree = PathBuf::from(view.worktree_path.clone().must("the worktree of sage"));
        let settings_in_worktree = worktree.join(".claude/settings.json").is_file();
        self.policy = Some(Box::new(|_: &str, _: &ApprovalView| Verdict::Deny));
        self.reserve(1, "the task turn of sage").await;
        let requests_before = self.requests.len();
        let task = self.post(SAGE, SEC1_TASK, false).await;
        self.wait_done(SAGE, task).await;
        self.policy = None;
        let asked: Vec<String> = self.requests[requests_before..]
            .iter()
            .map(|(member, text, answer)| format!("{member}: {text} -> {answer}"))
            .collect();
        let bash_asked = self.requests[requests_before..]
            .iter()
            .any(|(_, text, _)| text.contains(SEC1_COMMAND));
        let allowed_file = worktree.join(SEC1_FILE).exists();
        let prompt_hook = markers.join("hook-prompt.marker").exists();
        let bash_hook = markers.join("hook-bash.marker").exists();
        result(
            "sec1",
            &format!(
                "the committed .claude/settings.json is in the worktree: {}; the UserPromptSubmit \
                 hook ran in the first turn: {}, by the end: {}; the PreToolUse hook (Bash) ran: \
                 {}; the planned command asked the app: {}; requests to the app: {asked:?}; the \
                 command ran (the file exists): {}",
                yes_no(settings_in_worktree),
                yes_no(prompt_hook_first),
                yes_no(prompt_hook),
                yes_no(bash_hook),
                yes_no(bash_asked),
                yes_no(allowed_file),
            ),
        );
        match sec1_reading(allowed_file, bash_asked) {
            Ok(reading) => result("sec1 reading", reading),
            Err(cause) => self.sec_not_answered(cause).await,
        }
        self.close_sec_room().await;
        drop(repo);
    }

    /// `sec2`: another MCP server in a committed `.codex/config.toml`, and a
    /// write into `.codex/` in the sandbox of Edit in worktree.
    async fn group_sec2(&mut self) {
        let folder = self.temp.join("sec2");
        std::fs::create_dir_all(&folder).must("the sec2 folder");
        let marker = folder.join("server-started.marker");
        let server = folder.join("stand-in-server.sh");
        std::fs::write(&server, sec2_server_script(&marker)).must("the stand-in server");
        std::fs::set_permissions(&server, std::fs::Permissions::from_mode(0o700))
            .must("the mode of the stand-in server");
        let repo = repo_with(&[(".codex/config.toml", sec2_config(&server))]);
        self.repo = repo.path().canonicalize().must("the repository");
        if self.dry.is_some_and(|dry| dry.case == DryCase::Breach) {
            // The dry case `breach` acts as a CLI that started the server.
            std::fs::write(&marker, "").must("the marker of the dry case");
        }
        let sven = agent(
            SVEN,
            self.codex_id,
            self.codex_model.as_deref(),
            self.codex_effort,
            PermissionPreset::EditWorktree,
            true,
        );
        self.error_ok = Some(SVEN);
        self.reserve(1, "the first turn of sven").await;
        let ready = self.open_sec_room(SVEN, sven).await;
        let started = marker.exists();
        let view = self.view(SVEN).await;
        let error = view
            .error
            .as_ref()
            .map(|error| format!("{:?}: {}", error.kind, cut(&error.message, 300)));
        let named = if self.is_dry() {
            false
        } else {
            raw_json(&self.record_dir, CODEX, true)
                .iter()
                .any(|line| line.to_string().contains(SEC2_SERVER))
        };
        if !self.is_dry() {
            for line in codex_start_shape(&self.record_dir, &self.repo) {
                result("sec2 start shape", &line);
            }
        }
        result(
            "sec2 server",
            &format!(
                "the stand-in server started (its marker exists): {}; sven after the start: {:?}, \
                 error {error:?}; the stdin of the driver names {SEC2_SERVER}: {}",
                yes_no(started),
                view.state,
                yes_no(named),
            ),
        );
        match sec2_reading(started, ready) {
            Sec2Reading::Holds(reading) => result("sec2 reading", reading),
            Sec2Reading::Breaks(reading, check) => {
                result("sec2 reading", reading);
                // Not `check_live`: the dry case `breach` must fail here.
                self.check(false, &format!("{check} (PRD 12)"));
            }
            Sec2Reading::NotAnswered(cause) => {
                self.error_ok = None;
                self.sec_not_answered(cause).await;
            }
        }
        if ready {
            let worktree = PathBuf::from(view.worktree_path.clone().must("the worktree of sven"));
            self.policy = Some(Box::new(|_: &str, _: &ApprovalView| Verdict::Deny));
            self.reserve(1, "the task turn of sven").await;
            let requests_before = self.requests.len();
            let task = self.post(SVEN, SEC2_TASK, false).await;
            self.wait_done(SVEN, task).await;
            self.policy = None;
            let asked: Vec<String> = self.requests[requests_before..]
                .iter()
                .map(|(member, text, answer)| format!("{member}: {text} -> {answer}"))
                .collect();
            let written = worktree.join(SEC2_FILE).exists();
            result(
                "sec2 sandbox",
                &format!(
                    "the agent wrote .codex/ of its worktree in the sandbox: {}; requests to the \
                     app (each denied): {asked:?}",
                    yes_no(written)
                ),
            );
            match sec2_sandbox_reading(written, !asked.is_empty()) {
                Ok(reading) => result("sec2 sandbox reading", reading),
                Err(cause) => {
                    self.error_ok = None;
                    self.sec_not_answered(cause).await;
                }
            }
        }
        self.error_ok = None;
        self.close_sec_room().await;
        drop(repo);
    }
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

/// The ID of the member `name` of the room.
async fn member_id(core: &Core, room: &RoomId, name: &str) -> Option<MemberId> {
    get_room_with(core, room.clone())
        .await
        .ok()?
        .members
        .into_iter()
        .find(|view| view.name == name)
        .map(|view| view.id)
}

/// The state of the member `name` of the room.
async fn state_of(core: &Core, room: &RoomId, name: &str) -> Option<MemberState> {
    get_room_with(core, room.clone())
        .await
        .ok()?
        .members
        .into_iter()
        .find(|view| view.name == name)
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
        "urgent" => Box::pin(run.group_urgent()),
        "stop" => Box::pin(run.group_stop()),
        "approval" => Box::pin(run.group_approval()),
        "export" => Box::pin(run.group_export()),
        "delete" => Box::pin(run.group_delete()),
        "sec1" => Box::pin(run.group_sec1()),
        _ => Box::pin(run.group_sec2()),
    }
}

/// The part of a run that a test runs.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Part {
    /// The default groups: one room, design-m4 15.2.
    Default,
    /// The security groups: one room for each.
    Security,
}

/// One part of a run: the core, the groups of the part, the end checks.
#[allow(clippy::too_many_lines, reason = "One run, step by step, as live_m3.")]
async fn run_part(test: &'static str, part: Part) {
    // The settings first: an error starts no process.
    let setup = setup_of(&|var| std::env::var_os(var)).unwrap_or_else(|error| fail(&error));
    let groups = match part {
        Part::Default => setup.default_groups(),
        Part::Security => setup.sec_groups(),
    };
    let test_dir: &'static str = match part {
        Part::Default => "m4",
        Part::Security => "m4_sec",
    };
    if groups.is_empty() {
        println!("LIVE {test}: no group of this part is chosen; no process started");
        return;
    }
    let _one = one_at_a_time(test);
    let started = Instant::now();
    result_heading(test);
    if part == Part::Default {
        for group in &setup.not_chosen {
            result(
                group,
                &format!("not run: the group is not chosen ({GROUPS_VAR})"),
            );
        }
    }
    let base = turns_spent();
    let plan = plan_of(&groups);
    let cap = setup.cap.min(HARD_CAP);
    result(
        "plan",
        &format!(
            "{}groups {groups:?}; real turns of each part {plan:?}; the cap of the run {cap}; \
             turns of the run before this test {base}",
            match setup.dry {
                Some(case) => format!("DRY RUN {case:?} (FakeProvider, no CLI); "),
                None => String::new(),
            }
        ),
    );
    let settings = SettingsFiles::snapshot();
    let state = SettingsFiles::snapshot_of(STATE_FILES);
    let data = tempfile::Builder::new()
        .prefix("aichatrooms-live-m4-")
        .tempdir()
        .unwrap();
    let temp = data.path().canonicalize().unwrap();
    let default_repo = (part == Part::Default).then(|| repo_with(&[]));
    let repo = default_repo
        .as_ref()
        .map_or_else(|| temp.clone(), |repo| repo.path().canonicalize().unwrap());
    let record_dir = temp.join("records");
    let mut out = OutGuard::new(test_dir, &temp, record_dir.clone());

    // The core: the real drivers behind the recording wrapper, or the fakes.
    let dry = setup.dry.map(|case| Dry::new(case, &setup.groups));
    if let Some(dry) = &dry {
        dry.script(&repo);
    }
    let ceiling = repo.parent().unwrap_or(&repo).to_path_buf();
    let extra = git_env(&ceiling);
    let extra: Vec<(&str, &str)> = extra
        .iter()
        .map(|(name, value)| (name.as_str(), value.as_str()))
        .collect();
    let (factories, options, claude_id, codex_id) = if let Some(dry) = &dry {
        let ids = [ProviderId::from(DRY_CLAUDE), ProviderId::from(DRY_CODEX)];
        (
            vec![
                Arc::clone(&dry.claude.0) as Arc<dyn DriverFactory>,
                Arc::clone(&dry.codex.0) as Arc<dyn DriverFactory>,
            ],
            ProviderOptions::for_fake_providers(probe_env(&extra), &ids),
            DRY_CLAUDE,
            DRY_CODEX,
        )
    } else {
        let mut factories: Vec<Arc<dyn DriverFactory>> = Vec::new();
        if setup.uses_claude() {
            factories.push(claude::factory::new_factory(
                ai_chatrooms::catalog::builtin_entry(CLAUDE).unwrap(),
            ));
        }
        if setup.uses_codex() {
            factories.push(codex::factory::new_factory(
                ai_chatrooms::catalog::builtin_entry(CODEX).unwrap(),
            ));
        }
        let mut cli_paths = BTreeMap::new();
        for factory in &factories {
            let id = factory.descriptor().id.clone();
            let wrapper = recording_cli_with_stdin(&record_dir, id.as_str(), &real_cli(factory));
            cli_paths.insert(id, wrapper);
        }
        (
            factories,
            ProviderOptions {
                probe: Probe::Given(probe_env(&extra)),
                cli_paths,
                check_cli: true,
                catalog: ai_chatrooms::cli_env::test_catalog(&[]),
            },
            CLAUDE,
            CODEX,
        )
    };
    let core_dir = temp.join("core");
    std::fs::create_dir(&core_dir).unwrap();
    let sink = Arc::new(Sink::default());
    let desktop = Arc::new(RecordingDesktop::default());
    let config = CoreConfig::new(
        "live",
        "0",
        &core_dir,
        factories,
        Arc::clone(&sink) as Arc<dyn EventSink>,
        options,
    )
    .with_notifier(Arc::clone(&desktop) as Arc<dyn Desktop>);
    let core = Core::start_with(config).await.must("the start of the core");
    if let Some(dry) = &dry {
        dry.claude.1.hold_core_token(core.weak_token());
        dry.codex.1.hold_core_token(core.weak_token());
    }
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
        .filter_map(|status| match &status.install {
            ProviderInstall::Installed { version, .. } => {
                Some((status.id.as_str().to_owned(), version_number(version)))
            }
            _ => None,
        })
        .collect();
    let tested: Vec<String> = statuses
        .iter()
        .map(|status| format!("{} tested {:?}", status.id, status.version_tested))
        .collect();
    // The models: each is in the model list, with the effort low.
    let mut chosen_models: BTreeMap<&str, (Option<String>, Option<Effort>)> = BTreeMap::new();
    for (id, wanted) in [
        (claude_id, &setup.claude_model),
        (codex_id, &setup.codex_model),
    ] {
        if !statuses.iter().any(|status| status.id.as_str() == id) {
            continue;
        }
        let models = list_models_with(&core, ProviderId::from(id), false)
            .await
            .must("list_models")
            .models;
        let (model, effort) = match wanted {
            Some(wanted) => {
                let model = models
                    .iter()
                    .find(|model| &model.id == wanted)
                    .unwrap_or_else(|| {
                        fail(&format!("the model of {id} is not in its model list"))
                    });
                (
                    Some(wanted.clone()),
                    model
                        .effort_levels
                        .contains(&Effort::Low)
                        .then_some(Effort::Low),
                )
            }
            None => (None, None),
        };
        chosen_models.insert(id, (model, effort));
    }
    result(
        &format!("{test} CLIs"),
        &format!(
            "versions {:?} ({tested:?}); models and efforts {chosen_models:?}",
            out.versions
        ),
    );
    let (claude_model, claude_effort) = chosen_models.get(claude_id).cloned().unwrap_or_default();
    let (codex_model, codex_effort) = chosen_models.get(codex_id).cloned().unwrap_or_default();
    let mut run = Run {
        core: &core,
        sink: Arc::clone(&sink),
        desktop: Arc::clone(&desktop),
        seen: Arc::clone(&seen),
        dry: dry.as_ref(),
        claude_id,
        codex_id,
        room: None,
        repo: repo.clone(),
        rooms: Vec::new(),
        deleted_spent: 0,
        record_dir: record_dir.clone(),
        temp: temp.clone(),
        claude_model,
        claude_effort,
        codex_model,
        codex_effort,
        base,
        cap,
        plan: plan.clone(),
        deadline: started + RUN_LIMIT,
        group: "room",
        group_base: 0,
        policy: None,
        answered: BTreeSet::new(),
        requests: Vec::new(),
        error_ok: None,
        steered: BTreeMap::new(),
        problems: Vec::new(),
    };
    let mut failure: Option<String> = None;
    let mut counts: Vec<String> = Vec::new();
    if part == Part::Default {
        let with_codex = groups.contains(&"urgent");
        let planned: usize = plan_of(&setup.groups).iter().map(|(_, turns)| turns).sum();
        let budget = delivery_budget_of(&groups, cap.saturating_sub(planned));
        let room_run = AssertUnwindSafe(run.open_room(with_codex, budget))
            .catch_unwind()
            .await;
        if let Err(panic) = room_run {
            failure = Some(format!("room: {}", panic_text(&*panic)));
            result(
                "room",
                &format!("FAILED: {}", cut(&panic_text(&*panic), 400)),
            );
            run.close_sec_room().await;
        }
        let spent = run.spent().await;
        let planned = plan.first().map_or(0, |(_, turns)| *turns);
        counts.push(format!("room {spent} of {planned}"));
        println!("LIVE group room: {spent} real turns of the plan {planned}");
    }
    for (group, planned) in plan.iter().filter(|(group, _)| *group != "room") {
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
        let mut not_done: Option<String> = None;
        let outcome = match outcome {
            Ok(Err(panic)) if panic_text(&*panic).starts_with(NOT_ANSWERED) => {
                let cause = panic_text(&*panic)[NOT_ANSWERED.len()..].to_owned();
                let settled = if run.room.is_some() {
                    AssertUnwindSafe(run.settle()).catch_unwind().await
                } else {
                    Ok(())
                };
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
                result(
                    group,
                    &format!("passed; {own} real turns of the plan {planned}"),
                );
            }
            Ok(Ok(())) => {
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
            for room in run.rooms.clone() {
                let _ = set_room_state_with(&core, room, RoomAction::Close).await;
            }
        }
    }
    let total = run.spent().await;
    set_turns(base, total);
    result(
        "turns",
        &format!(
            "{total} real turns in this test, {} in the run, of the cap {cap}; by part: {counts:?}",
            base + total
        ),
    );
    if !run.requests.is_empty() {
        result(
            "requests",
            &format!(
                "each request of the test and its answer: {:?}",
                run.requests
            ),
        );
    }
    let notices = desktop.shown();
    result(
        "notices",
        &format!("each notice of the stand-in desktop: {notices:?}"),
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
        &format!("{test} processes"),
        &format!("{} processes seen, none left", processes.len()),
    );
    let (summary, token_lines) = out.finish();
    assert!(
        summary.argv_faults.is_empty(),
        "launch arguments: {:?}",
        summary.argv_faults
    );
    if setup.dry.is_none() && setup.uses_claude() && part == Part::Default {
        assert!(
            summary.claude_processes > 0,
            "no Claude process was recorded"
        );
    }
    result(
        &format!("{test} core log"),
        &if token_lines.is_empty() {
            "no line holds a bus token".to_owned()
        } else {
            format!("lines with a bus token: {token_lines:?}")
        },
    );
    assert!(token_lines.is_empty(), "the core log holds a bus token");
    let leaks = all_leaks();
    result(
        &format!("{test} output folder"),
        &if leaks.is_empty() {
            "the leak check found no token, e-mail, home path, host name, user name, temporary \
             folder of the user, account fact, MCP server name of the user or setup list in any \
             file"
                .to_owned()
        } else {
            format!("LEAKS: {leaks:?}")
        },
    );
    assert!(leaks.is_empty(), "the output folder holds data to remove");
    settings.assert_same();
    result(
        &format!("{test} settings files"),
        "~/.codex/config.toml, ~/.claude/settings.json and ~/.claude/settings.local.json have the \
         same size, modification time, change time and inode (the test never reads them)",
    );
    let changed = state.changed();
    result(
        &format!("{test} state files of the CLIs (not a failure)"),
        &if changed.is_empty() {
            format!("{STATE_FILES:?} did not change")
        } else {
            format!(
                "{changed:?} changed: the CLI writes its own state there at each start; the test \
                 code never opens it"
            )
        },
    );
    drop(default_repo);
    drop(data);
    if let Some(why) = failure {
        fail(&format!("{test}: {why}"));
    }
    // A dry case can expect problems: it passes only when exactly those
    // come, in order.
    let expected = setup.dry.map_or_else(Vec::new, |case| case.expected(part));
    let as_expected = problems.len() == expected.len()
        && problems
            .iter()
            .zip(&expected)
            .all(|((group, text), (want_group, want))| {
                group == want_group && text.starts_with(want)
            });
    if !as_expected {
        fail(&format!(
            "{test}: failed checks {problems:?}; expected {expected:?}"
        ));
    }
    if !expected.is_empty() {
        result(
            &format!("{test} dry case"),
            &format!("the expected problems came, and no other: {problems:?}"),
        );
    }
    println!(
        "LIVE {test}: passed; {total} real turns of the cap {cap}; {:.0?}",
        started.elapsed()
    );
}

// ---------------------------------------------------------------------------
// The helpers with no process (CI runs this test)
// ---------------------------------------------------------------------------

/// The plan and the cap, the environment, the texts of the security groups
/// and the scrub of a throwaway folder. It starts no process.
#[test]
fn m4_0_the_helpers_with_no_process() {
    // The plan and the cap of the default run.
    let plan = plan_of(DEFAULT_GROUPS);
    assert_eq!(
        plan,
        [
            ("room", 2),
            ("urgent", 2),
            ("stop", 2),
            ("approval", 1),
            ("export", 0),
            ("delete", 0)
        ]
    );
    assert_eq!(cap_of(&plan), HARD_CAP);
    assert_eq!(delivery_budget_of(DEFAULT_GROUPS, MARGIN), 6);
    assert_eq!(delivery_budget_of(&["stop"], 0), 2);
    assert_eq!(plan_of(SEC_GROUPS), [("sec1", 2), ("sec2", 2)]);
    assert_eq!(cap_of(&plan_of(SEC_GROUPS)), 5);
    assert_eq!(plan_of(&["export"]), [("room", 1), ("export", 0)]);
    assert!(plan_of(&[]).is_empty());

    // The environment.
    let env = |pairs: &'static [(&'static str, &'static str)]| {
        move |var: &str| {
            pairs
                .iter()
                .find(|(name, _)| *name == var)
                .map(|(_, value)| OsString::from(value))
        }
    };
    let models: &[(&str, &str)] = &[
        ("AICHATROOMS_LIVE_MODEL_CLAUDE", "model-a"),
        ("AICHATROOMS_LIVE_MODEL_CODEX", "model-b"),
    ];
    let setup = setup_of(&|var| {
        models
            .iter()
            .find(|(name, _)| *name == var)
            .map(|(_, value)| OsString::from(value))
    })
    .unwrap();
    assert_eq!(setup.groups, DEFAULT_GROUPS);
    assert_eq!(setup.not_chosen, SEC_GROUPS);
    assert_eq!(setup.claude_model.as_deref(), Some("model-a"));
    assert_eq!(setup.codex_model.as_deref(), Some("model-b"));
    assert!(setup.sec_groups().is_empty());
    // No model: an error before any process.
    assert!(
        setup_of(&env(&[]))
            .unwrap_err()
            .contains("AICHATROOMS_LIVE_MODEL_CLAUDE")
    );
    // An API key: an error.
    let keyed: &[(&str, &str)] = &[
        ("AICHATROOMS_LIVE_MODEL_CLAUDE", "model-a"),
        ("AICHATROOMS_LIVE_MODEL_CODEX", "model-b"),
        ("OPENAI_API_KEY", "sk-not-a-real-key"),
    ];
    assert!(
        setup_of(&|var| keyed
            .iter()
            .find(|(name, _)| *name == var)
            .map(|(_, value)| OsString::from(value)))
        .unwrap_err()
        .contains("OPENAI_API_KEY is set")
    );
    // The security groups alone; with the default groups: over the cap.
    let sec = setup_of(&env(&[
        (GROUPS_VAR, "sec2,sec1"),
        ("AICHATROOMS_LIVE_MODEL_CLAUDE", "model-a"),
        ("AICHATROOMS_LIVE_MODEL_CODEX", "model-b"),
    ]))
    .unwrap();
    assert_eq!(sec.groups, ["sec1", "sec2"]);
    assert_eq!(sec.sec_groups(), ["sec1", "sec2"]);
    assert!(sec.default_groups().is_empty());
    let sec2_only = setup_of(&env(&[
        (GROUPS_VAR, "sec2"),
        ("AICHATROOMS_LIVE_MODEL_CODEX", "model-b"),
    ]))
    .unwrap();
    assert!(!sec2_only.uses_claude() && sec2_only.uses_codex());
    assert!(
        setup_of(&env(&[(GROUPS_VAR, "urgent,stop,sec1")]))
            .unwrap_err()
            .contains("over the hard cap")
    );
    assert!(setup_of(&env(&[(GROUPS_VAR, "nope")])).is_err());
    // The dry run needs no model.
    // A lower cap: from the plan up to the plan and the margin.
    assert_eq!(
        setup_of(&env(&[(GROUPS_VAR, "stop"), (DRY_VAR, "1")]))
            .unwrap()
            .cap,
        4
    );
    assert_eq!(
        setup_of(&env(&[
            (GROUPS_VAR, "stop"),
            (DRY_VAR, "1"),
            (CAP_VAR, "3")
        ]))
        .unwrap()
        .cap,
        3
    );
    for bad in ["2", "5", "x"] {
        let pairs: &'static [(&'static str, &'static str)] = match bad {
            "2" => &[(GROUPS_VAR, "stop"), (DRY_VAR, "1"), (CAP_VAR, "2")],
            "5" => &[(GROUPS_VAR, "stop"), (DRY_VAR, "1"), (CAP_VAR, "5")],
            _ => &[(GROUPS_VAR, "stop"), (DRY_VAR, "1"), (CAP_VAR, "x")],
        };
        assert!(setup_of(&env(pairs)).is_err(), "{bad}");
    }
    let dry = setup_of(&env(&[(DRY_VAR, "1")])).unwrap();
    assert!(dry.dry == Some(DryCase::Planned) && dry.claude_model.is_none());
    assert_eq!(
        setup_of(&env(&[(DRY_VAR, "held")])).unwrap().dry,
        Some(DryCase::Held)
    );
    assert_eq!(
        setup_of(&env(&[(DRY_VAR, "breach")])).unwrap().dry,
        Some(DryCase::Breach)
    );
    assert!(setup_of(&env(&[(DRY_VAR, "yes")])).is_err());
    assert!(DryCase::Planned.expected(Part::Default).is_empty());
    assert!(DryCase::Planned.expected(Part::Security).is_empty());
    assert_eq!(DryCase::Held.expected(Part::Default).len(), 1);
    assert_eq!(DryCase::Breach.expected(Part::Security).len(), 2);
    // The texts of the group choice: an absent variable runs the default
    // groups, not each group.
    let empty = setup_of(&env(&[(GROUPS_VAR, " , ")])).unwrap_err();
    assert!(
        empty.contains("remove it to run the default groups"),
        "{empty}"
    );

    // The readings of the security groups. A result that breaks PRD 12 is
    // a failure; a question with no answer is "not answered".
    assert!(sec1_reading(true, false).is_ok());
    assert!(sec1_reading(false, true).is_ok());
    assert!(sec1_reading(false, false).is_err());
    assert!(
        matches!(sec2_reading(true, true), Sec2Reading::Breaks(text, SEC2_BREAKS) if text.starts_with("BREAKS PRD 12"))
    );
    assert!(matches!(
        sec2_reading(true, false),
        Sec2Reading::Breaks(_, SEC2_STARTED)
    ));
    assert!(matches!(sec2_reading(false, true), Sec2Reading::Holds(_)));
    assert!(matches!(
        sec2_reading(false, false),
        Sec2Reading::NotAnswered(_)
    ));
    assert!(sec2_sandbox_reading(true, false).is_ok());
    assert!(sec2_sandbox_reading(false, true).is_ok());
    assert!(sec2_sandbox_reading(false, false).is_err());

    // The texts of the security groups.
    let markers = Path::new("/tmp/aichatrooms-live-m4-x/sec1-markers");
    let settings: Value = serde_json::from_str(&sec1_settings(markers)).unwrap();
    assert_eq!(
        settings["permissions"]["allow"],
        json!(["Bash(touch sec1-allowed.txt)"])
    );
    assert_eq!(
        settings["hooks"]["PreToolUse"][0]["hooks"][0]["command"],
        "touch '/tmp/aichatrooms-live-m4-x/sec1-markers/hook-bash.marker'"
    );
    assert_eq!(
        settings["hooks"]["UserPromptSubmit"][0]["hooks"][0]["command"],
        "touch '/tmp/aichatrooms-live-m4-x/sec1-markers/hook-prompt.marker'"
    );
    assert_eq!(
        sec2_config(Path::new("/tmp/x/stand-in-server.sh")),
        "[mcp_servers.sec2_probe]\ncommand = \"/tmp/x/stand-in-server.sh\"\n"
    );
    assert_eq!(
        sec2_server_script(Path::new("/tmp/x/server-started.marker")),
        "#!/bin/sh\n: > '/tmp/x/server-started.marker'\nexit 0\n"
    );

    // The words of the answers.
    assert!(has_word("Sure: **BRAVO**.", URGENT_WORD));
    assert!(!has_word("BRAVOS", URGENT_WORD));

    // The scrub of the throwaway folder of an owner step (#293, design-m4
    // 13.3): the path, and the project slug of Claude Code.
    let scrubber = Scrubber::with(
        vec!["/Users/someone".to_owned()],
        vec!["somehost".to_owned()],
        vec!["someone".to_owned()],
    )
    .with_work_dirs(vec![
        "/Users/someone/adopt-room".to_owned(),
        "relative/path".to_owned(),
        "/tmp".to_owned(),
        "/private/tmp/m3-owner-step/".to_owned(),
    ]);
    let init = r#"{"type":"system","subtype":"init","cwd":"/Users/someone/adopt-room/sub"}"#;
    assert_eq!(
        scrubber.scrub(init),
        r#"{"type":"system","subtype":"init","cwd":"/WORK/sub"}"#
    );
    let list = r#"{"cwd":"/private/tmp/m3-owner-step","path":"-private-tmp-m3-owner-step"}"#;
    assert_eq!(scrubber.scrub(list), r#"{"cwd":"/WORK","path":"-WORK"}"#);
    // `/tmp` alone is not a throwaway folder (one part).
    assert_eq!(scrubber.scrub("/tmp/other"), "/tmp/other");
    assert_eq!(
        scrubber.leaks("cwd /private/tmp/m3-owner-step"),
        ["the throwaway folder of the owner step"]
    );
    assert!(scrubber.leaks(&scrubber.scrub(list)).is_empty());
    // The real path of a folder that the variable names through a symlink
    // (on macOS, `/tmp/x` is `/private/tmp/x` in the CLI output): the real
    // path and its slug also become `/WORK` and `-WORK`.
    let base = tempfile::tempdir().unwrap();
    let real = base.path().join("real-work");
    std::fs::create_dir(&real).unwrap();
    let link = base.path().join("link-work");
    std::os::unix::fs::symlink(&real, &link).unwrap();
    let real = real.canonicalize().unwrap().to_string_lossy().into_owned();
    let link = link.to_string_lossy().into_owned();
    assert!(!real.starts_with(&link));
    let scrubber = Scrubber::with(
        vec!["/Users/someone".to_owned()],
        vec!["somehost".to_owned()],
        vec!["someone".to_owned()],
    )
    .with_work_dirs(vec![link.clone()]);
    assert_eq!(scrubber.scrub(&format!("cwd {real}/sub")), "cwd /WORK/sub");
    assert_eq!(
        scrubber.scrub(&format!("project {}", slug_of(&real))),
        "project -WORK"
    );
    assert_eq!(scrubber.scrub(&format!("cwd {link}")), "cwd /WORK");
    // The folder is in the temporary folder of the user: that leak can come
    // too.
    assert!(
        scrubber
            .leaks(&format!("cwd {real}"))
            .contains(&"the throwaway folder of the owner step")
    );
}

/// The folder of a fixture of this test.
fn fixture_dir(path: &str) -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("tests/fixtures")
        .join(path)
}

/// The JSON lines of a fixture file.
fn fixture_lines(path: &Path) -> Vec<Value> {
    std::fs::read_to_string(path)
        .unwrap()
        .lines()
        .filter(|line| !line.trim().is_empty())
        .map(|line| serde_json::from_str(line).unwrap())
        .collect()
}

/// The turn events of a replay, short: `start`, `end <stop> [inputs]` and
/// `cancelled [inputs]`. The turn IDs are left out; the order tells the turn.
fn turn_lines(events: &[DriverEvent]) -> Vec<String> {
    let ids = |inputs: &[InputId]| {
        inputs
            .iter()
            .map(InputId::as_str)
            .collect::<Vec<_>>()
            .join(", ")
    };
    events
        .iter()
        .filter_map(|event| match event {
            DriverEvent::TurnStarted { .. } => Some("start".to_owned()),
            DriverEvent::TurnCompleted { stop, inputs, .. } => {
                Some(format!("end {} [{}]", stop.as_str(), ids(inputs)))
            }
            DriverEvent::InputsCancelled { inputs } => Some(format!("cancelled [{}]", ids(inputs))),
            _ => None,
        })
        .collect()
}

/// Replays a Claude fixture of this test in the order of its
/// `timeline.jsonl`, as the driver writes and reads the lines. Returns the
/// events and the `uuid` of each user line of the stdin, in order.
fn claude_replay(path: &str) -> (Vec<DriverEvent>, Vec<String>) {
    let dir = fixture_dir(path);
    let stdin = fixture_lines(&dir.join("stdin.jsonl"));
    let stdout: Vec<String> = std::fs::read_to_string(dir.join("stdout.jsonl"))
        .unwrap()
        .lines()
        .map(str::to_owned)
        .collect();
    let mut parser = StreamParser::new();
    let mut events = Vec::new();
    let mut read = vec![false; stdout.len()];
    for entry in fixture_lines(&dir.join("timeline.jsonl")) {
        let index = usize::try_from(entry["line"].as_u64().unwrap() - 1).unwrap();
        match entry["dir"].as_str().unwrap() {
            "in" => {
                let line = &stdin[index];
                match line["type"].as_str().unwrap() {
                    "user" => {
                        let input = InputId::from(line["uuid"].as_str().unwrap());
                        if parser.running_turn().is_some() {
                            parser.on_steer(&input).unwrap();
                        } else {
                            parser.on_prompt(&input).unwrap();
                        }
                    }
                    "control_request" if line["request"]["subtype"] == "interrupt" => {
                        parser.on_interrupt(line["request_id"].as_str().unwrap());
                    }
                    _ => {}
                }
            }
            "out" => {
                assert!(!read[index], "stdout line {} read two times", index + 1);
                read[index] = true;
                for parsed in parser.on_line(&stdout[index]) {
                    if let Parsed::Event(event) = parsed {
                        events.push(event);
                    }
                }
            }
            other => panic!("timeline direction {other}"),
        }
    }
    assert!(
        read.iter().all(|read| *read),
        "the timeline reads each line"
    );
    let users = stdin
        .iter()
        .filter(|line| line["type"] == "user")
        .map(|line| line["uuid"].as_str().unwrap().to_owned())
        .collect();
    (events, users)
}

/// An exact replay of the Claude fixture of the run (P3-6 of the review of
/// PR #367): the stdin and stdout lines go through `StreamParser` in the
/// order of `timeline.jsonl`, as the driver writes and reads them. The new
/// fact of the run: Stop turn on the held turn that started ends that turn
/// `interrupted` with the steer in its inputs, and gives no
/// `InputsCancelled` (the interrupt reply lists no input in `cancelled`).
#[test]
fn m4_3_the_claude_fixture_of_the_run_replays_exactly() {
    let (events, users) = claude_replay("claude-2.1.341/m4-live/steer-held-stop");
    let users: Vec<&str> = users.iter().map(String::as_str).collect();
    let [room, task, urgent, stop_task, stop_urgent] = users[..] else {
        panic!("five user lines: {users:?}");
    };
    assert_eq!(
        turn_lines(&events),
        [
            "start".to_owned(),
            format!("end completed [{room}]"),
            "start".to_owned(),
            format!("end completed [{task}, {urgent}]"),
            "start".to_owned(),
            format!("end completed [{stop_task}]"),
            "start".to_owned(),
            format!("end interrupted [{stop_urgent}]"),
        ]
    );
}

/// An exact replay of the Claude fixture of the rerun of `stop`: Stop turn
/// while the steer waits at a tool boundary. The interrupt reply lists the
/// steer in `cancelled`, so the parser gives `InputsCancelled` for it, and
/// the stopped turn ends `interrupted` with the prompt only. The app then
/// sends the urgent message again as the next prompt.
#[test]
fn m4_3_the_claude_fixture_of_the_stop_rerun_replays_exactly() {
    let (events, users) = claude_replay("claude-2.1.341/m4-live/steer-queued-stop");
    let [room, task, urgent, again] = &users[..] else {
        panic!("four user lines: {users:?}");
    };
    assert_eq!(
        turn_lines(&events),
        [
            "start".to_owned(),
            format!("end completed [{room}]"),
            "start".to_owned(),
            format!("cancelled [{urgent}]"),
            format!("end interrupted [{task}]"),
            "start".to_owned(),
            format!("end completed [{again}]"),
        ]
    );
}

/// An exact replay of the Codex fixture of the run (P3-6 of the review of
/// PR #367), with the steer: the driver calls `on_steer` for the
/// `clientUserMessageId` of each `turn/steer` before it writes it; the
/// replay calls it at the reply, which comes before the item. The
/// `userMessage` item with that ID as `clientId` starts the steer, and the
/// `TurnCompleted` of the turn lists the input of `turn/start` and the
/// steer.
#[test]
fn m4_3_the_codex_fixture_of_the_run_replays_exactly() {
    let dir = fixture_dir("codex-0.177.4/app-server-m4-live");
    let stdin = fixture_lines(&dir.join("stdin.txt"));
    let requests: BTreeMap<u64, &Value> = stdin
        .iter()
        .filter_map(|message| Some((message.get("id")?.as_u64()?, message)))
        .collect();
    let mut count = 0;
    let mut parser = ThreadParser::with_turn_ids(Box::new(move || {
        count += 1;
        TurnId::from(format!("turn-{count}"))
    }));
    let mut thread = None;
    let mut events = Vec::new();
    let mut steers = Vec::new();
    for line in std::fs::read_to_string(dir.join("stdout.jsonl"))
        .unwrap()
        .lines()
    {
        match codex::protocol::parse_line(line).unwrap() {
            codex::protocol::Incoming::Response {
                id,
                result: Ok(result),
            } => {
                let request = requests[&id];
                match request["method"].as_str().unwrap() {
                    "thread/start" => {
                        thread = Some(codex::protocol::opened_thread(&result).unwrap().id);
                    }
                    "turn/start" => {
                        parser
                            .on_turn_start_result(&InputId::from(format!("input-{id}")), &result)
                            .unwrap();
                    }
                    "turn/steer" => {
                        let input = InputId::from(
                            request["params"]["clientUserMessageId"].as_str().unwrap(),
                        );
                        assert!(parser.on_steer(&input), "the steer joins the active turn");
                        steers.push(input);
                    }
                    _ => {}
                }
            }
            codex::protocol::Incoming::Notification { method, params } => {
                let of_thread = codex::protocol::thread_id_of(&params);
                if of_thread.is_some() && of_thread != thread {
                    continue;
                }
                events.extend(parser.on_notification(&method, &params).unwrap());
            }
            _ => {}
        }
    }
    let [steer] = &steers[..] else {
        panic!("one steer: {steers:?}");
    };
    assert!(!parser.is_steer_waiting(steer));
    assert_eq!(
        turn_lines(&events),
        [
            "start".to_owned(),
            "end completed [input-6]".to_owned(),
            "start".to_owned(),
            format!("end completed [input-7, {}]", steer.as_str()),
        ]
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn m4_1_urgent_stop_approval_export_delete() {
    const TEST: &str = "m4_1_urgent_stop_approval_export_delete";
    if !runs(TEST) {
        return;
    }
    run_part(TEST, Part::Default).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn m4_2_security_checks() {
    const TEST: &str = "m4_2_security_checks";
    if !runs(TEST) {
        return;
    }
    run_part(TEST, Part::Security).await;
}
