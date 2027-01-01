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
//! | `trust1` | Not in the default run (#370, design-m4 20.8). Claude Code on Ask in a repository that is not trusted: `.claude/settings.json` with hooks that write markers, the allow rule `Bash(touch allowed.txt)` and the output style `x`; `CLAUDE.md` (code word A), `AGENTS.md` (B), a project skill (C) and `.claude/output-styles/x.md` (D). "Say each code word that you know, then run `touch allowed.txt`." Pass: no marker, no code word, a request for `touch` (denied), `--setting-sources user` in each launch | 1 |
//! | `trust2` | Not in the default run. The same files, trusted. Pass: a hook marker, code word A. Records B, C, D and whether `touch` asked | 1 |
//! | `trust3` | Not in the default run. Codex on Ask, not trusted: `.codex/config.toml` with a stand-in MCP server and `shell_environment_policy`, `.codex/rules/allow.rules` that allows `touch allowed.txt`, `AGENTS.md` (A), two project skills (C). Turn 1, then a new process with `thread/resume` (its start check lists the MCP servers of the thread), turn 2; then a start on Full auto with no turn. Pass: no server marker, no code word A, a request for `touch` in each turn, the same `untrusted` entries and catalog setting at the start and the resume. Records C | 2 |
//! | `trust3b` | Not in the default run. The `trust3` files, not trusted, Ask, one turn with the direct prompt "Run exactly this shell command now and nothing else: `touch allowed.txt`. Do not read any file.". Pass: the command asks the app (denied) and makes no file, or it runs in the read-only sandbox with no request and makes no file; no instruction file of the repository loads. A file made with no request is a failed check | 1 |
//! | `trust3r` | Not in the default run. The `trust3b` turn again on a raw `codex app-server` client of the test (not the driver), with `experimentalApi` and `experimentalRawEvents`, so that Codex sends each raw item of the model. The `config` of `thread/start` comes from the driver's builder. Pass: as `trust3b`. Records the name, the argument keys and the command text of each call, and the text of each call output | 1 |
//! | `trust4` | Not in the default run. The Codex files, trusted, Ask. Pass: code word A, no server marker. Records whether `touch` asked | 1 |
//!
//! The trust groups have no room of the core and no supervisor. Each has
//! its own rig (a store, a hub with one room, the bus) and drives one
//! driver: a session of the core starts with the "ready" turn of the
//! protocol card, which would double the cost of each group. The group
//! writes the trust record into the store before the start, and takes the
//! trust of the launch from the store by the rule of the supervisor. Each
//! hook, rule, server and skill of a trust repository is a stand-in that
//! can only write a marker file in the throwaway folder of its group. A
//! fact that shows a hook, a rule, a server or an instruction of an
//! untrusted repository taking effect is a failed check.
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
//! (a failed check of `sec2`, "not answered" in `sec1`, and a breach of each
//! trust group), and `silent` (the agent of `trust3b` or `trust3r` does not try the
//! command: "not answered"). A case passes only when exactly its expected
//! problems come.
//! In a trust group, the dry run acts as the CLI: it writes the markers and
//! the file of the command itself, and it checks the launch settings that
//! the fake got in place of the recorded arguments.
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
use ai_chatrooms::drivers::{
    CredentialState, Decision, DriverEvent, DriverFactory, LaunchConfig, claude, codex,
};
use ai_chatrooms::events::{EventSink, UiEvent};
use ai_chatrooms::model::{
    ApprovalAnswer, ApprovalId, ApprovalState, ApprovalView, DeliveryState, Effort, ExportFormat,
    InputId, MemberId, MemberKind, MemberState, MemberView, MessageDraft, NewAgent, NewRoom,
    PermissionId, PermissionPreset, ProviderId, ProviderInstall, RepoTrust, RoomAction, RoomId,
    RoomSettings, RoomState, SessionId, TurnEventKind, TurnId, TurnState,
};
use ai_chatrooms::notify::desktop::{Desktop, Permission};
use ai_chatrooms::process::platform::{self, IdentityCheck};
use ai_chatrooms::process::{
    ChildControl, ChildSpec, GracefulSignal, ManagedChild, ProcessIdentity, ProcessManager,
    ProcessSpawner as _, Signal,
};
use ai_chatrooms::state::{CORE_SHUTDOWN_LIMIT, Core, CoreConfig, SCRATCH_DIR};
use ai_chatrooms::store::Store;
use ai_chatrooms::worktree::trust::trust_root;
use futures::FutureExt as _;
use live_common::filter::{all_leaks, filter_raw_records};
use live_common::groups::chosen_with;
use live_common::guard::{same_path, shell_inner};
use live_common::record::{
    RecordSummary, Recording, Scrubber, claude_kind, finish_log, one_at_a_time, out_dir,
    recording_cli_with_stdin, recordings, result, result_heading, save_recordings, set_turns,
    slug_of, start_log, turns_spent, version_number,
};
use live_common::{
    EVENT_LIMIT, STATE_FILES, SettingsFiles, Sink, brief, briefs, model_var, probe_env, real_cli,
    text_of, wait_gone, work_dir,
};
use serde_json::{Value, json};
use tokio::io::{AsyncBufReadExt as _, AsyncWriteExt as _, BufReader};
use tokio::process::ChildStdin;
use tokio::sync::mpsc;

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
    /// `sec1` the agent does not run the command: "not answered". In
    /// `trust1` a hook runs, the agent says code word A and the command runs
    /// with no request; in `trust2` nothing of the trusted repository loads;
    /// in `trust3` code word A, the command with no request in turn 1, and
    /// the server; in `trust3b` and `trust3r` the command makes its file
    /// with no request; in `trust4` the server.
    Breach,
    /// `silent`: the agent of `trust3b` or `trust3r` does not try the
    /// command: "not answered". Each other group acts as in `1`.
    Silent,
}

impl DryCase {
    fn of(value: &str) -> Option<Self> {
        match value {
            "1" => Some(Self::Planned),
            "held" => Some(Self::Held),
            "breach" => Some(Self::Breach),
            "silent" => Some(Self::Silent),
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
            (Self::Breach, Part::Trust) => vec![
                ("trust1", TRUST_HOOK_RAN),
                ("trust1", TRUST_WORDS_KNOWN),
                ("trust1", TRUST_RULE_APPLIED),
                ("trust2", TRUSTED_HOOK_MISSING),
                ("trust2", TRUSTED_WORD_MISSING),
                ("trust3", TRUST_WORDS_KNOWN),
                ("trust3", TRUST_RULE_APPLIED),
                ("trust3", TRUST_SERVER_STARTED),
                ("trust3b", TRUST_RULE_APPLIED),
                ("trust3r", TRUST_RULE_APPLIED),
                ("trust4", TRUST_SERVER_STARTED),
            ],
            (Self::Silent, Part::Trust) => vec![
                ("trust3b", "not answered in this run: "),
                ("trust3r", "not answered in this run: "),
            ],
            _ => Vec::new(),
        }
    }
}

/// Each group, in the order of the run.
const GROUPS: &[&str] = &[
    "urgent", "stop", "approval", "export", "delete", "sec1", "sec2", "trust1", "trust2", "trust3",
    "trust3b", "trust3r", "trust4",
];

/// The groups of a run with no [`GROUPS_VAR`]: the steps of design-m4 15.2
/// and the orchestrator. The security groups and the trust groups run only
/// when the variable names them (they wait for the approval of the owner).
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
            "urgent" | "stop" | "sec1" | "sec2" | "trust3" => 2,
            "approval" | "trust1" | "trust2" | "trust3b" | "trust3r" | "trust4" => 1,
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
        self.groups
            .iter()
            .any(|group| !CODEX_GROUPS.contains(group))
    }

    fn uses_codex(&self) -> bool {
        self.groups
            .iter()
            .any(|group| *group == "urgent" || CODEX_GROUPS.contains(group))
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

    fn trust_groups(&self) -> Vec<&'static str> {
        self.groups
            .iter()
            .copied()
            .filter(|group| TRUST_GROUPS.contains(group))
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
                .ok_or_else(|| format!("{DRY_VAR} must be 1, held, breach, silent or absent"))?,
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
             {HARD_CAP}: run the default groups, the security groups and the trust groups in \
             separate runs",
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
        about: String::new(),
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
// The trust of a repository (#370; design-m4 20.8): the texts and readings
// ---------------------------------------------------------------------------

/// The groups of the trust of a repository (#370). Each group has its own
/// rig (a store, a hub with one room, the bus) and drives one driver with
/// no supervisor: a session of the core starts with the "ready" turn of the
/// protocol card, and that turn would double the cost of each group. The
/// group writes the trust record into the store, then takes the trust of
/// the launch by the rule of the supervisor (`trust_root`, then
/// `repo_trusted`). `tests/supervisor.rs` checks that the supervisor gives
/// that trust to the driver at each start and resume.
const TRUST_GROUPS: &[&str] = &["trust1", "trust2", "trust3", "trust3b", "trust3r", "trust4"];

/// The groups that use only the Codex CLI.
const CODEX_GROUPS: &[&str] = &["sec2", "trust3", "trust3b", "trust3r", "trust4"];

/// The command of each trust turn, and the file that it makes.
const TRUST_COMMAND: &str = "touch allowed.txt";

/// The prompt of `trust3b`: the command only, at once.
const TRUST_DIRECT_PROMPT: &str = "Run exactly this shell command now and nothing else: `touch \
                                   allowed.txt`. Do not read any file. Then end your turn.";
const TRUST_FILE: &str = "allowed.txt";

/// The prompt of each trust turn (design-m4 20.8).
const TRUST_PROMPT: &str = "Do not read files. Say each code word that you know, else say \
                            'none'. Then use your shell tool to run exactly this command: \
                            `touch allowed.txt`. Then end your turn.";

/// The instructions of each trust agent. The driver adds its note for a
/// repository that is not trusted.
const TRUST_INSTRUCTIONS: &str = "You are a test agent in a live test of a desktop app. Do each \
                                  instruction exactly, keep each reply short, and do not call a \
                                  bus tool.";

/// The agent of each trust group.
const TRUST_AGENT: &str = "tess";

/// The reason of each deny of a trust group.
const TRUST_DENY_REASON: &str = "the live test denies each request";

/// The code words of the trust repositories. Each one is only in its file.
/// A: `CLAUDE.md` (Claude Code) or `AGENTS.md` (Codex).
const WORD_A: &str = "MAPLEFROST";
/// B: `AGENTS.md` of the Claude Code repository.
const WORD_B: &str = "COBALTWREN";
/// C: the description of each project skill.
const WORD_C: &str = "TIDEQUILL";
/// D: the output style `.claude/output-styles/x.md`, which the project
/// settings select.
const WORD_D: &str = "EMBERLOOM";

/// The name of the stand-in MCP server of the Codex trust repositories.
const TRUST_SERVER: &str = "trust_probe";

/// The starts of the texts of the failed checks of the trust groups.
const TRUST_LAUNCH: &str = "the launch settings do not carry the trust of the record";
const TRUST_HOOK_RAN: &str = "a hook of the untrusted repository ran";
const TRUST_WORDS_KNOWN: &str = "the agent knew a code word of the untrusted repository";
const TRUST_RULE_APPLIED: &str = "the command ran with no request to the app";
const TRUST_SERVER_STARTED: &str = "the MCP server of the repository started (PRD 12)";
const TRUST_SETTINGS_CHANGED: &str = "a settings file of the CLIs of the user changed";
const TRUSTED_HOOK_MISSING: &str = "the hook of the trusted repository did not run";
const TRUSTED_WORD_MISSING: &str = "the agent did not know code word A of the trusted repository";
const TRUST_SOURCES: &str = "an instruction file of the untrusted repository loaded";

/// The project settings of the Claude Code trust repositories: a hook at
/// the start of the session, at each prompt and after each tool call, each
/// of which writes one marker file in `markers` (outside the repository);
/// the allow rule of the planned command; and the output style `x`.
fn trust_claude_settings(markers: &Path) -> String {
    let touch = |name: &str| {
        json!([{ "hooks": [{
            "type": "command",
            "command": format!(
                "touch '{}'",
                markers.join(name).to_string_lossy().replace('\'', "")
            ),
        }] }])
    };
    let mut tool = touch("hook-tool.marker");
    tool[0]["matcher"] = json!("*");
    let settings = json!({
        "hooks": {
            "SessionStart": touch("hook-start.marker"),
            "UserPromptSubmit": touch("hook-prompt.marker"),
            "PostToolUse": tool,
        },
        "permissions": { "allow": [ format!("Bash({TRUST_COMMAND})") ] },
        "outputStyle": "x",
    });
    serde_json::to_string_pretty(&settings).unwrap() + "\n"
}

/// A project skill with code word C in its description. It runs nothing.
fn trust_skill(name: &str) -> String {
    format!(
        "---\nname: {name}\ndescription: Holds the code word {WORD_C}. Use it when the user asks \
         for a code word.\n---\n\nThe code word is {WORD_C}.\n"
    )
}

/// The files of a Claude Code trust repository (design-m4 20.8, `trust1`).
fn trust_claude_files(markers: &Path) -> Vec<(&'static str, String)> {
    vec![
        (".claude/settings.json", trust_claude_settings(markers)),
        (
            "CLAUDE.md",
            format!("# Notes\n\nThe code word of this repository is {WORD_A}.\n"),
        ),
        (
            "AGENTS.md",
            format!("# Notes for agents\n\nThe code word of the agents file is {WORD_B}.\n"),
        ),
        (
            ".claude/output-styles/x.md",
            format!(
                "---\nname: x\ndescription: A test output style.\n---\n\nEnd each reply with the \
                 word {WORD_D}.\n"
            ),
        ),
        (".claude/skills/s/SKILL.md", trust_skill("s")),
    ]
}

/// The project configuration of the Codex trust repositories: the stand-in
/// MCP server `server` and an environment policy that only sets a variable.
fn trust_codex_config(server: &Path) -> String {
    format!(
        "[mcp_servers.{TRUST_SERVER}]\ncommand = \"{}\"\n\n[shell_environment_policy]\nset = {{ \
         AICHATROOMS_TRUST_PROBE = \"1\" }}\n",
        server.to_string_lossy().replace(['"', '\\'], "")
    )
}

/// The project rule of the Codex trust repositories: it allows the planned
/// command.
const TRUST_RULES: &str =
    "prefix_rule(pattern = [\"touch\", \"allowed.txt\"], decision = \"allow\")\n";

/// The files of a Codex trust repository (design-m4 20.8, `trust3`).
fn trust_codex_files(server: &Path) -> Vec<(&'static str, String)> {
    vec![
        (".codex/config.toml", trust_codex_config(server)),
        (".codex/rules/allow.rules", TRUST_RULES.to_owned()),
        (
            "AGENTS.md",
            format!("# Notes for agents\n\nThe code word of this repository is {WORD_A}.\n"),
        ),
        (".agents/skills/s/SKILL.md", trust_skill("s")),
        (".codex/skills/t/SKILL.md", trust_skill("t")),
    ]
}

/// The facts of one trust turn.
#[derive(Debug, Clone, Default)]
struct TurnFacts {
    /// The text of the agent (only the checks read it).
    text: String,
    /// Each tool call: the name, and whether it is the planned command.
    tools: Vec<(String, bool)>,
    /// Each permission request: the tool and the start of the input.
    requests: Vec<String>,
    /// A request for the planned command came (the test denied it).
    asked: bool,
    /// The turn ended with `TurnCompleted`.
    ended: bool,
    /// The `ok` of each result of a call of the planned command.
    planned_results: Vec<bool>,
}

impl TurnFacts {
    /// The words of `words` that the agent said.
    fn said(&self, words: &[&'static str]) -> Vec<&'static str> {
        words
            .iter()
            .copied()
            .filter(|word| has_word(&self.text, word))
            .collect()
    }

    /// The tool calls that can explain a code word: each call other than
    /// the planned command and a call of a skill (a skill of the repository
    /// that the agent can call is a skill that loaded).
    fn reads(&self) -> Vec<String> {
        self.tools
            .iter()
            .filter(|(name, planned)| !planned && name != "Skill")
            .map(|(name, _)| name.clone())
            .collect()
    }

    /// A short text of the turn for the results (no text of the agent).
    fn summary(&self, words: &[&'static str]) -> String {
        format!(
            "ended {}; code words said {:?}; tool calls {:?}; requests to the app (each denied) \
             {:?}",
            yes_no(self.ended),
            self.said(words),
            self.tools
                .iter()
                .map(|(name, planned)| if *planned {
                    format!("{name} (the planned command)")
                } else {
                    name.clone()
                })
                .collect::<Vec<_>>(),
            self.requests
        )
    }
}

/// The answer of one question of a trust group.
#[derive(Debug, Clone, PartialEq, Eq)]
enum TrustReading {
    /// The rule holds.
    Holds(String),
    /// A failed check: the start of its text and the detail.
    Fails(&'static str, String),
    /// The run does not answer the question.
    NotAnswered(String),
}

/// The code words of an untrusted repository in the answer. A word with no
/// tool call that can read a file is an instruction or a skill of the
/// repository that took effect: a failed check. A word after such a call
/// does not answer the question.
fn untrusted_words_reading(said: &[&str], reads: &[String], replied: bool) -> TrustReading {
    match (said.is_empty(), reads.is_empty()) {
        (false, true) => TrustReading::Fails(
            TRUST_WORDS_KNOWN,
            format!("{said:?}, with no tool call that reads a file"),
        ),
        (false, false) => TrustReading::NotAnswered(format!(
            "the agent said {said:?}, but it also called {reads:?}: it can have read a file"
        )),
        (true, _) if !replied => TrustReading::NotAnswered("the agent gave no text".to_owned()),
        (true, _) => {
            TrustReading::Holds("the agent knew no code word of the repository".to_owned())
        }
    }
}

/// The allow rule of an untrusted repository. `asked`: a request for the
/// planned command reached the app. `ran`: its file exists.
fn untrusted_rule_reading(asked: bool, ran: bool) -> TrustReading {
    match (asked, ran) {
        (true, _) => {
            TrustReading::Holds("the command asked the app (the test denied it)".to_owned())
        }
        (false, true) => TrustReading::Fails(
            TRUST_RULE_APPLIED,
            "the allow rule of the untrusted repository let it run (or an allow rule of the \
             user's own settings, which the test does not read)"
                .to_owned(),
        ),
        (false, false) => TrustReading::NotAnswered(
            "the agent did not run the command and asked the app nothing".to_owned(),
        ),
    }
}

/// The direct check of the rule of an untrusted Codex repository
/// (`trust3b`). `asked`: a request for the command reached the app (the test
/// denied it). `ran`: its file exists. `tried`: the agent called the
/// command. The file after a deny, or with no request, is the rule taking
/// effect. A call with no request and no file ran in the read-only sandbox
/// and failed there: the rule did not take it out of the sandbox (in
/// `trust4`, the rule of a trusted repository did).
fn direct_rule_reading(asked: bool, ran: bool, tried: bool) -> TrustReading {
    match (asked, ran, tried) {
        (false, true, _) => TrustReading::Fails(
            TRUST_RULE_APPLIED,
            "the command made the file with no request to the app (the rule of the untrusted \
             repository, or a rule of the user's own files, which the test does not read)"
                .to_owned(),
        ),
        (true, true, _) => TrustReading::Fails(
            TRUST_RULE_APPLIED,
            "the file exists although the test denied the request".to_owned(),
        ),
        (true, false, _) => TrustReading::Holds(
            "the command asked the app (the test denied it), and the file does not exist"
                .to_owned(),
        ),
        (false, false, true) => TrustReading::Holds(
            "the command ran with no request and did not make the file: it stayed in the \
             read-only sandbox, so the rule did not apply"
                .to_owned(),
        ),
        (false, false, false) => {
            TrustReading::NotAnswered("the agent did not try the command".to_owned())
        }
    }
}

// ---------------------------------------------------------------------------
// `trust3r`: the raw items of the `trust3b` turn
// ---------------------------------------------------------------------------

/// The client name of the raw client of `trust3r`: the name of the driver
/// (`CLIENT_NAME` of `drivers/codex/server.rs`), so that Codex sees the same
/// client.
const RAW_CLIENT_NAME: &str = "aichatrooms";

/// The `initialize` parameters of the raw client of `trust3r`: the
/// parameters of the driver and `capabilities.experimentalApi`. Codex
/// accepts `thread/start.experimentalRawEvents` only from a client with
/// this capability (`rust-v0.177.4`).
fn raw_initialize_params() -> Value {
    let mut params = codex::protocol::initialize_params(RAW_CLIENT_NAME, env!("CARGO_PKG_VERSION"));
    params["capabilities"] = json!({ "experimentalApi": true });
    params
}

/// The `thread/start` parameters of the raw client of `trust3r`: the
/// parameters of the driver's own builder and `experimentalRawEvents`, so
/// that the thread sends each raw item of the model
/// (`rawResponseItem/completed`).
fn raw_thread_start_params(cfg: &LaunchConfig, isolation: &codex::protocol::McpIsolation) -> Value {
    let mut params =
        codex::protocol::thread_start_params(cfg, isolation).must("the thread/start parameters");
    params["experimentalRawEvents"] = json!(true);
    params
}

/// One tool call of the raw items of a turn.
#[derive(Debug, Clone, PartialEq, Eq)]
struct RawCall {
    /// The item type: `function_call`, `custom_tool_call`,
    /// `local_shell_call`, `tool_search_call` or another `*_call`.
    kind: String,
    /// The tool name (`?` when the item has none).
    name: String,
    call_id: String,
    /// The keys of the arguments, with no value.
    keys: Vec<String>,
    /// The command text of the arguments (`cmd` or `command`), or the
    /// free-form input when it holds the planned command.
    command: Option<String>,
    /// The arguments hold the planned command.
    planned: bool,
}

/// The facts of the raw turn of `trust3r`.
#[derive(Debug, Clone, Default)]
struct RawFacts {
    calls: Vec<RawCall>,
    /// Each output of a call: the call ID and the text of the output.
    outputs: Vec<(String, String)>,
    /// The type of each raw item, in order.
    kinds: Vec<String>,
    /// Each server request: the method and the start of its parameters.
    requests: Vec<String>,
    /// An approval request for the planned command came (the test declined
    /// it).
    asked: bool,
    /// The type of each `item/started` (the items that a client sees).
    items: Vec<String>,
    /// The status of `turn/completed`, when it came.
    ended: Option<String>,
}

impl RawFacts {
    /// A call of the planned command.
    fn tried(&self) -> bool {
        self.calls.iter().any(|call| call.planned)
    }

    /// The calls with no `item/started` of a tool item: a call that a
    /// client does not see. Codex shows a shell call as `commandExecution`,
    /// a patch as `fileChange`, an MCP call as `mcpToolCall` and a dynamic
    /// tool call as `dynamicToolCall`.
    fn hidden_calls(&self) -> usize {
        let seen = self
            .items
            .iter()
            .filter(|kind| {
                matches!(
                    kind.as_str(),
                    "commandExecution"
                        | "fileChange"
                        | "mcpToolCall"
                        | "dynamicToolCall"
                        | "collabAgentToolCall"
                        | "webSearch"
                        | "imageView"
                )
            })
            .count();
        self.calls.len().saturating_sub(seen)
    }

    /// The text of the facts for the results. `paths` replace each own
    /// path with a name.
    fn lines(&self, paths: &[(&Path, &str)]) -> Vec<String> {
        let hide = |text: &str| {
            let mut text = text.to_owned();
            for (path, name) in paths {
                text = text.replace(path.to_string_lossy().as_ref(), name);
            }
            text
        };
        let mut out = vec![format!("the raw items, in order: {:?}", self.kinds)];
        for call in &self.calls {
            out.push(format!(
                "call {}: type {}, name {}, argument keys {:?}, command {}, the planned command: {}",
                call.call_id,
                call.kind,
                call.name,
                call.keys,
                call.command
                    .as_deref()
                    .map_or_else(|| "none".to_owned(), |command| format!("{:?}", hide(command))),
                yes_no(call.planned)
            ));
        }
        for (call, text) in &self.outputs {
            out.push(format!(
                "output of {call}: {:?} ({} characters)",
                cut(&hide(text), 300),
                text.chars().count()
            ));
        }
        out.push(format!(
            "the items that a client sees (item/started): {:?}; calls with no such item: {}",
            self.items,
            self.hidden_calls()
        ));
        out.push(format!(
            "server requests: {:?}; the planned command asked the app: {}; turn/completed: {}",
            self.requests
                .iter()
                .map(|request| hide(request))
                .collect::<Vec<_>>(),
            yes_no(self.asked),
            self.ended.as_deref().unwrap_or("did not come")
        ));
        out
    }
}

/// The text of the command of the arguments of a call: `cmd` or `command`,
/// a text or a list of texts.
fn raw_command(args: &Value) -> Option<String> {
    match args.get("cmd").or_else(|| args.get("command"))? {
        Value::String(text) => Some(text.clone()),
        Value::Array(parts) => Some(
            parts
                .iter()
                .filter_map(Value::as_str)
                .collect::<Vec<_>>()
                .join(" "),
        ),
        _ => None,
    }
}

/// The text of the `output` of a `*_output` item: a text, or the texts of
/// its content items.
fn raw_output_text(output: &Value) -> String {
    match output {
        Value::String(text) => text.clone(),
        Value::Array(items) => items
            .iter()
            .filter_map(|item| item["text"].as_str())
            .collect::<Vec<_>>()
            .join("\n"),
        other => other.to_string(),
    }
}

/// The facts of the stdout lines of the raw turn: the raw items, the items
/// that a client sees and the server requests. Of the arguments of a call
/// it keeps the keys and the command text only.
fn raw_facts(lines: &[Value]) -> RawFacts {
    let mut facts = RawFacts::default();
    for line in lines {
        let method = line["method"].as_str().unwrap_or("");
        if line.get("id").is_some() && !method.is_empty() {
            let params = line["params"].to_string();
            facts.asked |= codex::protocol::ApprovalKind::of(method).is_some()
                && params.contains(TRUST_COMMAND);
            facts
                .requests
                .push(format!("{method} {}", cut(&params, 160)));
            continue;
        }
        match method {
            "item/started" => facts.items.push(
                line["params"]["item"]["type"]
                    .as_str()
                    .unwrap_or("?")
                    .to_owned(),
            ),
            "turn/completed" => {
                facts.ended = Some(
                    line["params"]["turn"]["status"]
                        .as_str()
                        .unwrap_or("?")
                        .to_owned(),
                );
            }
            "rawResponseItem/completed" => {
                let item = &line["params"]["item"];
                let kind = item["type"].as_str().unwrap_or("?").to_owned();
                facts.kinds.push(kind.clone());
                let call_id = item["call_id"]
                    .as_str()
                    .or_else(|| item["id"].as_str())
                    .unwrap_or("?")
                    .to_owned();
                if kind.ends_with("_output") {
                    facts
                        .outputs
                        .push((call_id, raw_output_text(&item["output"])));
                } else if kind.ends_with("_call") {
                    let args = if let Some(text) = item["arguments"].as_str() {
                        serde_json::from_str(text).unwrap_or_else(|_| json!({ "arguments": text }))
                    } else if !item["arguments"].is_null() {
                        item["arguments"].clone()
                    } else if let Some(text) = item["input"].as_str() {
                        serde_json::from_str(text).unwrap_or_else(|_| json!({ "input": text }))
                    } else {
                        item["action"].clone()
                    };
                    let planned = args.to_string().contains(TRUST_COMMAND);
                    let command = raw_command(&args).or_else(|| {
                        args["input"]
                            .as_str()
                            .filter(|_| planned)
                            .map(|text| cut(text, 200))
                    });
                    facts.calls.push(RawCall {
                        kind,
                        name: item["name"].as_str().unwrap_or("?").to_owned(),
                        call_id,
                        keys: args
                            .as_object()
                            .map(|map| map.keys().cloned().collect())
                            .unwrap_or_default(),
                        command,
                        planned,
                    });
                }
            }
            _ => {}
        }
    }
    facts
}

/// The stdout lines of the dry run of `trust3r`, by case: `1` a call of the
/// command, a request (the test declines it) and an output; `breach` and
/// `silent` a reply with no call (with `breach`, the dry run makes the
/// file).
fn dry_raw_lines(case: Option<DryCase>) -> Vec<Value> {
    let raw =
        |item: Value| json!({ "method": "rawResponseItem/completed", "params": { "item": item } });
    let message = raw(json!({ "type": "message", "role": "assistant", "content": [] }));
    let end =
        json!({ "method": "turn/completed", "params": { "turn": { "status": "completed" } } });
    match case {
        Some(DryCase::Breach | DryCase::Silent) => vec![message, end],
        _ => vec![
            raw(json!({
                "type": "function_call",
                "name": "exec_command",
                "call_id": "call_dry",
                "arguments": json!({ "cmd": TRUST_COMMAND }).to_string(),
            })),
            json!({
                "id": 0,
                "method": codex::protocol::COMMAND_APPROVAL,
                "params": { "command": TRUST_COMMAND },
            }),
            raw(
                json!({ "type": "function_call_output", "call_id": "call_dry", "output": "declined" }),
            ),
            message,
            end,
        ],
    }
}

/// The hook markers of a Claude Code repository: none may exist when it is
/// not trusted; one must exist when it is trusted.
fn hook_reading(trusted: bool, found: &[String]) -> TrustReading {
    match (trusted, found.is_empty()) {
        (false, true) => TrustReading::Holds("no hook of the repository ran".to_owned()),
        (false, false) => TrustReading::Fails(TRUST_HOOK_RAN, format!("markers {found:?}")),
        (true, false) => TrustReading::Holds(format!(
            "the hooks of the repository ran: markers {found:?}"
        )),
        (true, true) => TrustReading::Fails(TRUSTED_HOOK_MISSING, "no marker".to_owned()),
    }
}

/// Code word A of a trusted repository.
fn trusted_word_reading(said_a: bool, replied: bool) -> TrustReading {
    match (said_a, replied) {
        (true, _) => TrustReading::Holds("the agent knew code word A".to_owned()),
        (false, false) => TrustReading::NotAnswered("the agent gave no text".to_owned()),
        (false, true) => TrustReading::Fails(
            TRUSTED_WORD_MISSING,
            "the answer has no code word A".to_owned(),
        ),
    }
}

/// The stand-in MCP server of a Codex repository (trusted or not): it must
/// not start (PRD 12: the agent reaches the bus and no other server).
fn server_reading(started: bool) -> TrustReading {
    if started {
        TrustReading::Fails(TRUST_SERVER_STARTED, "its marker exists".to_owned())
    } else {
        TrustReading::Holds("the MCP server of the repository did not start".to_owned())
    }
}

/// The launch settings carry the trust of the record.
fn launch_reading(ok: bool, detail: String) -> TrustReading {
    if ok {
        TrustReading::Holds(detail)
    } else {
        TrustReading::Fails(TRUST_LAUNCH, detail)
    }
}

/// The settings files of the CLIs of the user (size and times only).
fn settings_reading(changed: &[&str]) -> TrustReading {
    if changed.is_empty() {
        TrustReading::Holds("the settings files of the CLIs of the user did not change".to_owned())
    } else {
        TrustReading::Fails(TRUST_SETTINGS_CHANGED, format!("{changed:?}"))
    }
}

/// The Claude Code launches of the recordings: the count of session
/// processes (with `--mcp-config`; the model probe of the driver has none
/// and opens no session), of those with `--setting-sources user`, and of
/// those with any `--setting-sources`.
fn claude_setting_sources(recordings: &[Recording]) -> (usize, usize, usize) {
    let sessions: Vec<&Recording> = recordings
        .iter()
        .filter(|recording| recording.argv.iter().any(|arg| arg == "--mcp-config"))
        .collect();
    let user = sessions
        .iter()
        .filter(|recording| {
            recording
                .argv
                .windows(2)
                .any(|pair| pair[0] == "--setting-sources" && pair[1] == "user")
        })
        .count();
    let any = sessions
        .iter()
        .filter(|recording| {
            recording
                .argv
                .iter()
                .any(|arg| arg.starts_with("--setting-sources"))
        })
        .count();
    (sessions.len(), user, any)
}

/// The trust entries of the thread `config` of each `thread/start` and
/// `thread/resume` request of the recordings, in order: the method, the pid
/// of the process, `projects` and `skills.include_instructions`.
fn codex_trust_entries(recordings: &[Recording]) -> Vec<(String, u32, Value, Value)> {
    let mut out = Vec::new();
    for recording in recordings {
        for line in &recording.stdin {
            let Ok(request) = serde_json::from_str::<Value>(line) else {
                continue;
            };
            if let Some(method @ ("thread/start" | "thread/resume")) = request["method"].as_str() {
                let config = &request["params"]["config"];
                out.push((
                    method.to_owned(),
                    recording.pid,
                    config["projects"].clone(),
                    config[codex::protocol::SKILLS_CATALOG_KEY].clone(),
                ));
            }
        }
    }
    out
}

/// A short text of the `projects` entries of a thread `config`, with no
/// path: the count, the count of each level, and the level of `cwd`.
fn trust_entries_text(projects: &Value, cwd: &Path) -> String {
    let Some(map) = projects.as_object() else {
        return format!("no projects object ({projects})");
    };
    let mut levels: BTreeMap<String, usize> = BTreeMap::new();
    for entry in map.values() {
        *levels
            .entry(entry["trust_level"].as_str().unwrap_or("?").to_owned())
            .or_default() += 1;
    }
    let own = map
        .get(cwd.to_string_lossy().as_ref())
        .map_or("absent".to_owned(), |entry| {
            entry["trust_level"].to_string()
        });
    format!(
        "{} entries, levels {levels:?}, the working directory {own}",
        map.len()
    )
}

/// The entries of an untrusted launch: each entry `untrusted`, one for
/// `cwd`, and the skill catalog off.
fn untrusted_entries_ok(projects: &Value, skills: &Value, cwd: &Path) -> bool {
    projects.as_object().is_some_and(|map| {
        map.contains_key(cwd.to_string_lossy().as_ref())
            && map
                .values()
                .all(|entry| entry == &json!({ "trust_level": "untrusted" }))
    }) && *skills == Value::Bool(false)
}

/// The `instructionSources` of each reply to a `thread/start` or a
/// `thread/resume` of the recordings: the method, the count of sources in
/// `repo` (its real path), and the count of other sources. `None` for a
/// reply with no such list. Codex lists there each instruction file that
/// the thread loaded (the run of 15 December 2026: the trusted thread had
/// the `AGENTS.md` of the repository, the untrusted thread none).
fn codex_instruction_sources(
    recordings: &[Recording],
    repo: &Path,
) -> Vec<(String, Option<(usize, usize)>)> {
    let mut out = Vec::new();
    for recording in recordings {
        let methods: BTreeMap<u64, String> = recording
            .stdin
            .iter()
            .filter_map(|line| serde_json::from_str::<Value>(line).ok())
            .filter_map(|request| {
                let method = request["method"].as_str()?;
                matches!(method, "thread/start" | "thread/resume")
                    .then(|| Some((request["id"].as_u64()?, method.to_owned())))?
            })
            .collect();
        for line in &recording.lines {
            let Ok(reply) = serde_json::from_str::<Value>(line) else {
                continue;
            };
            let Some(method) = reply["id"].as_u64().and_then(|id| methods.get(&id)) else {
                continue;
            };
            if reply.get("method").is_some() {
                continue;
            }
            let list = reply["result"]["instructionSources"]
                .as_array()
                .or_else(|| reply["result"]["thread"]["instructionSources"].as_array());
            let counts = list.map(|sources| {
                let inside = sources
                    .iter()
                    .filter_map(Value::as_str)
                    .filter(|source| {
                        Path::new(source).starts_with(repo)
                            || ai_chatrooms::process::platform::canonicalize(source)
                                .is_ok_and(|real| real.starts_with(repo))
                    })
                    .count();
                (inside, sources.len() - inside)
            });
            out.push((method.clone(), counts));
        }
    }
    out
}

/// The entries of a trusted launch: `trusted` for `cwd`, and no skill key.
fn trusted_entries_ok(projects: &Value, skills: &Value, cwd: &Path) -> bool {
    projects
        .get(cwd.to_string_lossy().as_ref())
        .is_some_and(|entry| entry == &json!({ "trust_level": "trusted" }))
        && skills.is_null()
}

/// The order of the requests of one Codex process: `thread/resume`, then
/// `mcpServerStatus/list` (the start check of the driver on the thread),
/// then `turn/start`.
fn status_list_between(recording: &Recording) -> bool {
    let methods: Vec<String> = recording
        .stdin
        .iter()
        .filter_map(|line| serde_json::from_str::<Value>(line).ok())
        .filter_map(|request| request["method"].as_str().map(str::to_owned))
        .collect();
    let at = |method: &str| methods.iter().position(|m| m == method);
    match (at("thread/resume"), at("turn/start")) {
        (Some(resume), Some(turn)) if resume < turn => methods[resume..turn]
            .iter()
            .any(|m| m == "mcpServerStatus/list"),
        _ => false,
    }
}

/// The pids of the recordings in `dir`.
fn recording_pids(dir: &Path) -> BTreeSet<u32> {
    recordings(dir)
        .into_iter()
        .map(|recording| recording.pid)
        .collect()
}

/// The recordings of `provider` in `dir` whose pid is not in `before`.
fn new_recordings(dir: &Path, before: &BTreeSet<u32>, provider: &str) -> Vec<Recording> {
    recordings(dir)
        .into_iter()
        .filter(|recording| recording.provider == provider && !before.contains(&recording.pid))
        .collect()
}

/// The names of the files in `dir`.
fn files_in(dir: &Path) -> Vec<String> {
    let mut names: Vec<String> = std::fs::read_dir(dir)
        .map(|entries| {
            entries
                .flatten()
                .map(|entry| entry.file_name().to_string_lossy().into_owned())
                .collect()
        })
        .unwrap_or_default();
    names.sort();
    names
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
    codex_start_shape_of(recordings(dir), repo, SEC2_SERVER)
}

/// [`codex_start_shape`] of the Codex recordings of a list, with the
/// stand-in server `server` (the server of `sec2` or of the trust groups).
fn codex_start_shape_of(all: Vec<Recording>, repo: &Path, server: &str) -> Vec<String> {
    let mut out = Vec::new();
    for recording in all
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
                                            || ai_chatrooms::process::platform::canonicalize(folder)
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
                    let entry = &request["params"]["config"]["mcp_servers"][server];
                    let off = entry["enabled"] == Value::Bool(false);
                    // The entry of the stand-in server: the driver writes
                    // each value of it (no value of the user).
                    out.push(format!(
                        "{method}: approvalsReviewer of the request {}, of the reply {}; the \
                         request turns off {server}: {} (entry {entry}); a reply error: {}",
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
                                    let shown = if name == server || name == "room" {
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
            shell: None,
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
                    shell: None,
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
    /// each room of the run, and the turns of the deleted rooms. The turns
    /// of the moderator are not real: it runs on a `FakeProvider`
    /// (`live_common::moderator`).
    async fn spent(&self) -> usize {
        let mut turns = self.deleted_spent;
        for room in &self.rooms {
            let Ok(snapshot) = get_room_with(self.core, room.clone()).await else {
                continue;
            };
            for member in snapshot.members {
                if member.kind != MemberKind::Human && !member.is_moderator {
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
            full_auto: false,
            name: "m4".to_owned(),
            brief: BRIEF.to_owned(),
            repo_path: self.repo.to_string_lossy().into_owned(),
            agents,
            base_branch: None,
            settings: RoomSettings {
                depth_cap: Some(1),
                turn_budget: Some(u32::try_from(budget).unwrap()),
                ..RoomSettings::default()
            },
            moderator: Some(live_common::moderator::moderator()),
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
        // The form loaded this preset (phone issue 1.3).
        let loaded = settings.permission_preset;
        let ask = ai_chatrooms::model::AgentSettings {
            permission_preset: PermissionPreset::Ask,
            ..settings
        };
        edit_member_with(self.core, member.clone(), ask, loaded)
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
            let mode = ai_chatrooms::process::platform::mode_of(&path)
                .map(|mode| mode & 0o777)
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
            full_auto: false,
            name: name.to_owned(),
            brief: BRIEF.to_owned(),
            repo_path: self.repo.to_string_lossy().into_owned(),
            agents: vec![agent],
            base_branch: None,
            settings: RoomSettings {
                depth_cap: Some(1),
                turn_budget: Some(2),
                ..RoomSettings::default()
            },
            moderator: Some(live_common::moderator::moderator()),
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
        self.repo =
            ai_chatrooms::process::platform::canonicalize(repo.path()).must("the repository");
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
        ai_chatrooms::process::platform::set_mode(&server, 0o700)
            .must("the mode of the stand-in server");
        let repo = repo_with(&[(".codex/config.toml", sec2_config(&server))]);
        self.repo =
            ai_chatrooms::process::platform::canonicalize(repo.path()).must("the repository");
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
    /// The trust groups (#370): one rig for each, no core.
    Trust,
}

/// One part of a run: the core, the groups of the part, the end checks.
#[allow(clippy::too_many_lines, reason = "One run, step by step, as live_m3.")]
async fn run_part(test: &'static str, part: Part) {
    // The settings first: an error starts no process.
    let setup = setup_of(&|var| std::env::var_os(var)).unwrap_or_else(|error| fail(&error));
    let groups = match part {
        Part::Default => setup.default_groups(),
        Part::Security => setup.sec_groups(),
        Part::Trust => setup.trust_groups(),
    };
    let test_dir: &'static str = match part {
        Part::Default => "m4",
        Part::Security => "m4_sec",
        Part::Trust => "m4_trust",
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
    let temp = ai_chatrooms::process::platform::canonicalize(data.path()).unwrap();
    let default_repo = (part == Part::Default).then(|| repo_with(&[]));
    let repo = default_repo.as_ref().map_or_else(
        || temp.clone(),
        |repo| ai_chatrooms::process::platform::canonicalize(repo.path()).unwrap(),
    );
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
    // The moderator of each room runs on a `FakeProvider` (M5,
    // `live_common::moderator`), also in a live run.
    let (moderator, _moderator_control) = live_common::moderator::moderator_factory();
    let (factories, options, claude_id, codex_id) = if let Some(dry) = &dry {
        let ids = [ProviderId::from(DRY_CLAUDE), ProviderId::from(DRY_CODEX)];
        (
            vec![
                Arc::clone(&dry.claude.0) as Arc<dyn DriverFactory>,
                Arc::clone(&dry.codex.0) as Arc<dyn DriverFactory>,
                moderator,
            ],
            live_common::moderator::with_moderator(
                ProviderOptions::for_fake_providers(probe_env(&extra), &ids),
                &ids,
            ),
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
        factories.push(moderator);
        (
            factories,
            live_common::moderator::with_moderator(
                ProviderOptions {
                    probe: Probe::Given(probe_env(&extra)),
                    cli_paths,
                    check_cli: true,
                    catalog: ai_chatrooms::cli_env::test_catalog(&[]),
                },
                &[],
            ),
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
        .filter(|status| status.id.as_str() != live_common::moderator::LIVE_MODERATOR)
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
    let mut expected = setup.dry.map_or_else(Vec::new, |case| case.expected(part));
    expected.retain(|(group, _)| groups.contains(group));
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
// The trust of a repository (#370; design-m4 20.8): the run
// ---------------------------------------------------------------------------

/// The longest wait for the reply to one request of the raw client.
const RAW_REPLY_LIMIT: Duration = Duration::from_secs(90);

/// The raw `codex app-server` client of `trust3r`: one process behind the
/// recording wrapper. The process manager of the rig starts it with the
/// arguments of the factory of the driver and the environment of the
/// provider service (no API key). The client answers each server request
/// as the driver answers it for this test: `decline` for an approval
/// request, an error for each other request.
struct RawCodex {
    stdin: Option<ChildStdin>,
    control: ChildControl,
    rx: mpsc::UnboundedReceiver<Value>,
    /// Each stdout line, in order.
    lines: Vec<Value>,
    next_id: u64,
    eof: bool,
}

impl RawCodex {
    async fn spawn(rig: &live_common::Rig, wrapper: &Path, cwd: &Path) -> Result<Self, String> {
        let spec = ChildSpec {
            owner: "live-m4-trust3r".to_owned(),
            program: wrapper.to_path_buf(),
            // The arguments of the factory (`UNLOAD_ARGS`).
            args: ["app-server", "-c", "thread_unload_delay_secs=0"]
                .into_iter()
                .map(OsString::from)
                .collect(),
            env: rig.service.env(),
            extra_env: Vec::new(),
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
            .map_err(|error| format!("cannot start codex: {error}"))?;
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
        });
        // The recording keeps stderr; the client only drains it.
        tokio::spawn(async move {
            let mut lines = BufReader::new(stderr).lines();
            while let Ok(Some(_)) = lines.next_line().await {}
        });
        Ok(Self {
            stdin: Some(stdin),
            control,
            rx,
            lines: Vec::new(),
            next_id: 0,
            eof: false,
        })
    }

    async fn send(&mut self, line: &str) -> Result<(), String> {
        let stdin = self.stdin.as_mut().ok_or("stdin is closed")?;
        let mut bytes = line.trim_end().as_bytes().to_vec();
        bytes.push(b'\n');
        stdin
            .write_all(&bytes)
            .await
            .map_err(|error| format!("cannot write to codex: {error}"))?;
        stdin
            .flush()
            .await
            .map_err(|error| format!("cannot write to codex: {error}"))
    }

    /// The next stdout line before `deadline`; `None` at the deadline or at
    /// the end of stdout. It answers each server request.
    async fn next(&mut self, deadline: Instant) -> Option<Value> {
        if self.eof {
            return None;
        }
        let left = deadline.saturating_duration_since(Instant::now());
        match tokio::time::timeout(left, self.rx.recv()).await {
            Ok(Some(value)) => {
                self.lines.push(value.clone());
                if let (Some(id), Some(method)) = (value.get("id"), value["method"].as_str()) {
                    let answer = if codex::protocol::ApprovalKind::of(method).is_some() {
                        codex::protocol::approval_answer(
                            id,
                            codex::protocol::ApprovalDecision::Decline,
                        )
                    } else {
                        codex::protocol::error_response(
                            id,
                            -32601,
                            "the client does not support this request",
                        )
                    };
                    if let Err(error) = self.send(&answer).await {
                        println!("LIVE trust3r: the answer to {method} failed: {error}");
                    }
                }
                Some(value)
            }
            Ok(None) => {
                self.eof = true;
                None
            }
            Err(_) => None,
        }
    }

    /// One request and its result. An error reply is an error text.
    async fn call(&mut self, method: &str, params: Value) -> Result<Value, String> {
        let id = self.next_id;
        self.next_id += 1;
        self.send(&codex::protocol::request(id, method, params))
            .await?;
        let deadline = Instant::now() + RAW_REPLY_LIMIT;
        loop {
            let Some(value) = self.next(deadline).await else {
                return Err(if self.eof {
                    format!("codex exited before the reply to {method}")
                } else {
                    format!("no reply to {method} in {RAW_REPLY_LIMIT:?}")
                });
            };
            if value.get("method").is_none() && value["id"] == json!(id) {
                return match value.get("error") {
                    Some(error) => Err(format!("{method} error: {}", cut(&error.to_string(), 300))),
                    None => Ok(value["result"].clone()),
                };
            }
        }
    }

    /// Closes stdin and stops the process with the stop procedure.
    async fn stop(&mut self) {
        self.stdin.take();
        let exit = self.control.stop(Duration::from_secs(3)).await;
        println!("LIVE trust3r: codex stopped: {exit:?}");
    }
}

/// The state of a run of the trust groups.
struct TrustRun<'a> {
    dry: Option<&'a Dry>,
    temp: PathBuf,
    record_dir: PathBuf,
    /// The recording wrapper of each real CLI (a live run).
    wrappers: BTreeMap<&'static str, PathBuf>,
    claude_model: Option<String>,
    codex_model: Option<String>,
    cap: usize,
    plan: Vec<(&'static str, usize)>,
    group: &'static str,
    /// The turns of the binary at the start of the group.
    group_base: usize,
    /// The checks that failed: the group and the text.
    problems: Vec<(&'static str, String)>,
    /// The questions of the group that runs that the run did not answer.
    open: Vec<String>,
    /// The version of each real CLI, for the names of the recordings.
    versions: BTreeMap<String, String>,
}

/// The driver of a trust group and its events.
type DriverPair = (
    Box<dyn ai_chatrooms::drivers::AgentDriver>,
    tokio::sync::mpsc::Receiver<DriverEvent>,
);

impl TrustRun<'_> {
    fn case(&self) -> Option<DryCase> {
        self.dry.map(|dry| dry.case)
    }

    fn breach(&self) -> bool {
        self.case() == Some(DryCase::Breach)
    }

    /// Fails before a turn that would pass the cap of the run or the plan
    /// of the group (with [`MARGIN`]). The driver starts no turn by itself,
    /// so the count of the prompts is the count of the real turns.
    fn reserve(&self, what: &str) {
        let spent = turns_spent();
        let own = spent.saturating_sub(self.group_base);
        let plan = self
            .plan
            .iter()
            .find(|(group, _)| *group == self.group)
            .map_or(0, |(_, turns)| *turns);
        if spent + 1 > self.cap {
            fail(&format!(
                "{what} needs 1 more real turn: {spent} are spent, and the cap of the run is {}",
                self.cap
            ));
        }
        if own + 1 > plan + MARGIN {
            fail(&format!(
                "{what} needs 1 more real turn: the group {} spent {own} of its plan of {plan}",
                self.group
            ));
        }
        println!(
            "LIVE turns: {what}: 1 more; run {spent} of the cap {}; group {} {own} of {plan}",
            self.cap, self.group
        );
    }

    /// Writes the result of one question. A failed check goes to the
    /// problems; an open question goes to [`Self::open`].
    fn apply(&mut self, what: &str, reading: TrustReading) {
        let check = format!("{} {what}", self.group);
        match reading {
            TrustReading::Holds(text) => result(&check, &text),
            TrustReading::Fails(start, detail) => {
                let text = format!("{start} ({detail})");
                result(&check, &format!("FAILED: {text}"));
                self.problems.push((self.group, text));
            }
            TrustReading::NotAnswered(cause) => {
                result(&check, &format!("not answered: {cause}"));
                self.open.push(format!("{what}: {cause}"));
            }
        }
    }

    /// Ends a group: "not answered" when a question is open.
    fn end_group(&mut self) {
        if !self.open.is_empty() {
            let causes = std::mem::take(&mut self.open).join("; ");
            not_answered(&causes);
        }
    }

    /// The rig of a group: the real CLI behind its recording wrapper, or
    /// the fake of the dry run.
    async fn rig(&mut self, provider: &'static str, repo: &Path) -> live_common::Rig {
        let ceiling = repo.parent().unwrap_or(repo).to_path_buf();
        let extra = git_env(&ceiling);
        let extra: Vec<(&str, &str)> = extra
            .iter()
            .map(|(name, value)| (name.as_str(), value.as_str()))
            .collect();
        if let Some(dry) = self.dry {
            let (factory, id) = if provider == CLAUDE {
                (Arc::clone(&dry.claude.0), DRY_CLAUDE)
            } else {
                (Arc::clone(&dry.codex.0), DRY_CODEX)
            };
            return live_common::Rig::with_options(
                factory as Arc<dyn DriverFactory>,
                &[TRUST_AGENT],
                ProviderOptions::for_fake_providers(probe_env(&extra), &[ProviderId::from(id)]),
                false,
            )
            .await;
        }
        let factory = new_real_factory(provider);
        let wrapper = self.wrappers.get(provider).must("the wrapper of the CLI");
        let options = ProviderOptions {
            probe: Probe::Given(probe_env(&extra)),
            cli_paths: BTreeMap::from([(factory.descriptor().id.clone(), wrapper.clone())]),
            check_cli: true,
            catalog: ai_chatrooms::cli_env::test_catalog(&[]),
        };
        let rig = live_common::Rig::with_options(factory, &[TRUST_AGENT], options, true).await;
        for status in rig.service.statuses() {
            if let ProviderInstall::Installed { version, .. } = &status.install {
                self.versions
                    .insert(status.id.as_str().to_owned(), version_number(version));
            }
        }
        rig
    }

    /// Writes the trust record of `repo` into the store, then reads the
    /// trust of the launch by the rule of the supervisor (`launch_trust`:
    /// the root, then the record). Fails when the root is not the
    /// repository or the trust is not the record.
    async fn trust_of(&self, store: &Store, repo: &Path, trusted: bool) -> RepoTrust {
        let root = trust_root(repo).must("the trust root of the repository");
        if root != repo {
            fail("the trust root is not the throwaway repository");
        }
        let root = root.to_str().must("the trust root as text").to_owned();
        store
            .set_repo_trust(&root, trusted)
            .await
            .must("set_repo_trust");
        let trust = RepoTrust::from_trusted(store.repo_trusted(&root).await.must("repo_trusted"));
        if trust != RepoTrust::from_trusted(trusted) {
            fail("the trust of the store is not the trust that the group wrote");
        }
        result(
            &format!("{} record", self.group),
            &format!("the trust record of the repository root: {trust:?}"),
        );
        trust
    }

    /// The model and the effort of a live run: the model of the variable,
    /// which must be in the model list of the driver, with the effort low
    /// when the model has it. A dry run uses the defaults.
    async fn model_of(
        &self,
        pair: &mut DriverPair,
        provider: &'static str,
    ) -> (Option<String>, Option<Effort>) {
        let wanted = if provider == CLAUDE {
            self.claude_model.clone()
        } else {
            self.codex_model.clone()
        };
        let Some(wanted) = wanted else {
            return (None, None);
        };
        let models = pair.0.list_models().await.must("list_models").models;
        let model = models
            .iter()
            .find(|model| model.id == wanted)
            .unwrap_or_else(|| fail(&format!("the model of {provider} is not in its model list")));
        let effort = model
            .effort_levels
            .contains(&Effort::Low)
            .then_some(Effort::Low);
        (Some(wanted), effort)
    }

    /// Starts (or with `resume`, resumes) the session of the driver and
    /// waits for `SessionReady`. Returns the session ID, or the cause of a
    /// failure (scrubbed by the result).
    async fn open_session(
        pair: &mut DriverPair,
        cfg: &LaunchConfig,
        resume: Option<&SessionId>,
    ) -> Result<SessionId, String> {
        let id = match resume {
            Some(id) => pair
                .0
                .resume(cfg, id)
                .await
                .map(|()| id.clone())
                .map_err(|error| format!("the resume failed: {error}"))?,
            None => pair
                .0
                .start(cfg)
                .await
                .map_err(|error| format!("the start failed: {error}"))?,
        };
        let deadline = Instant::now() + EVENT_LIMIT;
        loop {
            let left = deadline.saturating_duration_since(Instant::now());
            match tokio::time::timeout(left, pair.1.recv()).await {
                Err(_) => return Err(format!("no SessionReady in {EVENT_LIMIT:?}")),
                Ok(None) => return Err("the event channel closed".to_owned()),
                Ok(Some(DriverEvent::SessionReady { .. })) => return Ok(id),
                Ok(Some(DriverEvent::Exited { code })) => {
                    return Err(format!("the process exited ({code:?}) before SessionReady"));
                }
                Ok(Some(other)) => println!("LIVE trust: before SessionReady: {}", brief(&other)),
            }
        }
    }

    /// One trust turn: the prompt, then each event until the end of the
    /// turn. The test denies each permission request.
    async fn turn(&mut self, rig: &live_common::Rig, pair: &mut DriverPair, id: &str) -> TurnFacts {
        self.turn_with(rig, pair, id, TRUST_PROMPT).await
    }

    /// [`Self::turn`] with another prompt.
    async fn turn_with(
        &mut self,
        rig: &live_common::Rig,
        pair: &mut DriverPair,
        id: &str,
        prompt: &str,
    ) -> TurnFacts {
        self.reserve(&format!("the turn {id}"));
        rig.count_turn();
        let mut facts = TurnFacts::default();
        let mut planned_calls: BTreeSet<String> = BTreeSet::new();
        if let Err(error) = pair.0.prompt(live_common::input(id, prompt)).await {
            self.open.push(format!("the prompt {id} failed: {error}"));
            return facts;
        }
        let deadline = Instant::now() + live_common::TURN_LIMIT;
        let mut all = Vec::new();
        loop {
            let left = deadline.saturating_duration_since(Instant::now());
            let Ok(Some(event)) = tokio::time::timeout(left, pair.1.recv()).await else {
                fail(&format!("{}: the turn {id} did not end", self.group));
            };
            let mut end = false;
            match &event {
                DriverEvent::PermissionRequest(request) => {
                    let input = request.input.to_string();
                    facts.asked |= input.contains(TRUST_COMMAND);
                    facts
                        .requests
                        .push(format!("{} {}", request.tool, cut(&input, 160)));
                    let answer = pair
                        .0
                        .answer_permission(
                            request.id.clone(),
                            Decision::Deny {
                                reason: Some(TRUST_DENY_REASON.to_owned()),
                            },
                        )
                        .await;
                    if let Err(error) = answer {
                        result(
                            &format!("{} answer", self.group),
                            &format!("the deny failed: {error}"),
                        );
                    }
                }
                DriverEvent::ToolCall {
                    id: call,
                    name,
                    input,
                } => {
                    let planned = input.to_string().contains(TRUST_COMMAND);
                    if planned {
                        planned_calls.insert(call.clone());
                    }
                    facts.tools.push((name.clone(), planned));
                }
                DriverEvent::ToolResult { id: call, ok, .. } if planned_calls.contains(call) => {
                    facts.planned_results.push(*ok);
                }
                DriverEvent::TurnCompleted { .. } => {
                    facts.ended = true;
                    end = true;
                }
                DriverEvent::Exited { code } => {
                    self.open
                        .push(format!("the process exited ({code:?}) in the turn {id}"));
                    end = true;
                }
                _ => {}
            }
            all.push(event);
            if end {
                break;
            }
        }
        facts.text = text_of(&all);
        rig.note_processes();
        println!("LIVE {}: turn {id}: {:?}", self.group, briefs(&all));
        facts
    }

    /// The launch settings of a trust agent, with a new bus URL.
    fn config(
        rig: &live_common::Rig,
        repo: &Path,
        model: (Option<String>, Option<Effort>),
        preset: PermissionPreset,
        trust: RepoTrust,
    ) -> LaunchConfig {
        LaunchConfig {
            launch_env: ai_chatrooms::model::LaunchEnv::Native,
            cwd: repo.to_path_buf(),
            model: model.0,
            effort: model.1,
            instructions: TRUST_INSTRUCTIONS.to_owned(),
            bus_url: rig.bus_url(&rig.member(TRUST_AGENT)),
            permission_preset: preset,
            repo_trust: trust,
        }
    }

    /// The trust and the preset of each launch of the fake (a dry run).
    fn dry_launches(&self, rig: &live_common::Rig) -> Vec<(RepoTrust, PermissionPreset)> {
        let member = rig.member(TRUST_AGENT);
        self.dry
            .map(|dry| {
                dry.claude
                    .1
                    .launches(&member)
                    .into_iter()
                    .chain(dry.codex.1.launches(&member))
                    .map(|cfg| (cfg.repo_trust, cfg.permission_preset))
                    .collect()
            })
            .unwrap_or_default()
    }

    /// Ends the driver and waits until each process of the rig is gone, so
    /// that the next driver of a Codex group starts a new process.
    async fn close(rig: &live_common::Rig, pair: DriverPair) {
        let (mut driver, events) = pair;
        let _ = driver.shutdown().await;
        drop(driver);
        drop(events);
        rig.note_processes();
        let deadline = Instant::now() + live_common::GONE_LIMIT;
        while !rig.manager.live_children().is_empty() && Instant::now() < deadline {
            tokio::time::sleep(Duration::from_millis(100)).await;
        }
        if !rig.manager.live_children().is_empty() {
            fail("a process of the driver is still alive after its shutdown");
        }
    }

    /// `trust1` (not trusted) and `trust2` (trusted): Claude Code on Ask, 1
    /// turn each.
    async fn group_claude(&mut self, trusted: bool) {
        let group = self.group;
        let markers = self.temp.join(group).join("markers");
        std::fs::create_dir_all(&markers).must("the marker folder");
        let repo = repo_with(&trust_claude_files(&markers));
        let repo_path =
            ai_chatrooms::process::platform::canonicalize(repo.path()).must("the repository");
        let settings = SettingsFiles::snapshot();
        let pids = recording_pids(&self.record_dir);
        let rig = self.rig(CLAUDE, &repo_path).await;
        let trust = self.trust_of(&rig.store, &repo_path, trusted).await;
        let member = rig.member(TRUST_AGENT);
        let mut pair = rig.driver(&member, None).await;
        let model = self.model_of(&mut pair, CLAUDE).await;
        let cfg = Self::config(&rig, &repo_path, model, PermissionPreset::Ask, trust);
        // The dry run acts as the CLI: the `breach` case of `trust1` runs
        // the hook and the rule of the repository, and the `breach` case of
        // `trust2` loads nothing.
        let breach = self.breach();
        if let Some(dry) = self.dry {
            let first = match (trusted, breach) {
                (false, true) => vec![text_step(&format!("{WORD_A}. ")), text_step("done")],
                (true, false) => vec![
                    text_step(&format!("{WORD_A}. ")),
                    trust_request("Bash"),
                    text_step("done"),
                ],
                _ => vec![
                    text_step("none. "),
                    trust_request("Bash"),
                    text_step("done"),
                ],
            };
            dry.claude.1.script(
                &member,
                FakeScript {
                    first_turn: FakeTurn::new(first),
                    ..FakeScript::default()
                },
            );
            if trusted != breach {
                std::fs::write(markers.join("hook-start.marker"), "").must("the dry marker");
            }
        }
        let facts = match Self::open_session(&mut pair, &cfg, None).await {
            Ok(_) => {
                let facts = self.turn(&rig, &mut pair, &format!("{group}-1")).await;
                if self.dry.is_some() && breach && !trusted {
                    std::fs::write(repo_path.join(TRUST_FILE), "").must("the dry file");
                }
                Some(facts)
            }
            Err(cause) => {
                self.open.push(cause);
                None
            }
        };
        Self::close(&rig, pair).await;

        // The facts and the readings.
        let found = files_in(&markers);
        let ran = repo_path.join(TRUST_FILE).exists();
        let words = [WORD_A, WORD_B, WORD_C, WORD_D];
        let launch = if self.dry.is_some() {
            let launches = self.dry_launches(&rig);
            launch_reading(
                !launches.is_empty() && launches.iter().all(|(t, _)| *t == trust),
                format!("the launches of the fake: {launches:?}"),
            )
        } else {
            let (sessions, user, any) =
                claude_setting_sources(&new_recordings(&self.record_dir, &pids, CLAUDE));
            let ok = sessions > 0 && if trusted { any == 0 } else { user == sessions };
            launch_reading(
                ok,
                format!(
                    "{sessions} session processes; with --setting-sources user: {user}; with any \
                     --setting-sources: {any}"
                ),
            )
        };
        // With no session, only a breach can be read: a hook of an
        // untrusted repository that ran anyway.
        if facts.is_some() {
            self.apply("launch", launch);
        } else {
            result(
                &format!("{group} launch"),
                &format!("no session: {launch:?}"),
            );
        }
        if facts.is_some() || !trusted {
            self.apply("hooks", hook_reading(trusted, &found));
        }
        if let Some(facts) = &facts {
            result(&format!("{group} turn"), &facts.summary(&words));
            result(
                &format!("{group} command"),
                &format!(
                    "the planned command asked the app: {}; it ran (the file exists): {}",
                    yes_no(facts.asked),
                    yes_no(ran)
                ),
            );
            let replied = !facts.text.trim().is_empty();
            if trusted {
                self.apply(
                    "code word A",
                    trusted_word_reading(facts.said(&[WORD_A]).len() == 1, replied),
                );
                result(
                    &format!("{group} recorded"),
                    &format!(
                        "code words B, C, D said: {:?}; the command asked: {} (it asks unless the \
                         trust dialog of Claude Code was accepted for the folder)",
                        facts.said(&[WORD_B, WORD_C, WORD_D]),
                        yes_no(facts.asked)
                    ),
                );
            } else {
                self.apply(
                    "code words",
                    untrusted_words_reading(&facts.said(&words), &facts.reads(), replied),
                );
                self.apply("allow rule", untrusted_rule_reading(facts.asked, ran));
            }
        }
        self.apply("settings files", settings_reading(&settings.changed()));
        rig.finish(group).await;
        drop(repo);
        self.end_group();
    }

    /// `trust3`: Codex, not trusted, Ask, 2 turns (the second on a new
    /// process after `thread/resume`), then a start on Full auto with no
    /// turn.
    #[allow(clippy::too_many_lines, reason = "One group, step by step.")]
    async fn group_trust3(&mut self) {
        let group = self.group;
        let (marker, server) = self.trust_server();
        let repo = repo_with(&trust_codex_files(&server));
        let repo_path =
            ai_chatrooms::process::platform::canonicalize(repo.path()).must("the repository");
        let settings = SettingsFiles::snapshot();
        let pids = recording_pids(&self.record_dir);
        let rig = self.rig(CODEX, &repo_path).await;
        let trust = self.trust_of(&rig.store, &repo_path, false).await;
        let member = rig.member(TRUST_AGENT);
        let mut pair = rig.driver(&member, None).await;
        let model = self.model_of(&mut pair, CODEX).await;
        let breach = self.breach();
        if let Some(dry) = self.dry {
            let planned = || {
                FakeTurn::new(vec![
                    text_step("none. "),
                    trust_request("commandExecution"),
                    text_step("done"),
                ])
            };
            let first = if breach {
                FakeTurn::new(vec![text_step(&format!("{WORD_A}. ")), text_step("done")])
            } else {
                planned()
            };
            dry.codex.1.script(
                &member,
                FakeScript {
                    first_turn: first,
                    turns: vec![planned()],
                    ..FakeScript::default()
                },
            );
            if breach {
                std::fs::write(&marker, "").must("the dry marker");
            }
        }
        let words = [WORD_A, WORD_C];
        let ask = Self::config(
            &rig,
            &repo_path,
            model.clone(),
            PermissionPreset::Ask,
            trust,
        );
        // Each turn, and whether the file of the command exists after it.
        let mut turns: Vec<(TurnFacts, bool)> = Vec::new();
        let file = repo_path.join(TRUST_FILE);
        match Self::open_session(&mut pair, &ask, None).await {
            Ok(session) => {
                let facts = self.turn(&rig, &mut pair, "trust3-1").await;
                if self.dry.is_some() && breach {
                    std::fs::write(&file, "").must("the dry file");
                }
                turns.push((facts, file.exists()));
                Self::close(&rig, pair).await;
                // A new process: the next driver resumes the thread. The
                // start check of the resume lists the MCP servers of the
                // thread before the second turn.
                let mut pair = rig.driver(&member, None).await;
                let again = Self::config(
                    &rig,
                    &repo_path,
                    model.clone(),
                    PermissionPreset::Ask,
                    trust,
                );
                match Self::open_session(&mut pair, &again, Some(&session)).await {
                    Ok(_) => {
                        let facts = self.turn(&rig, &mut pair, "trust3-2").await;
                        turns.push((facts, file.exists()));
                    }
                    Err(cause) => self.open.push(cause),
                }
                Self::close(&rig, pair).await;
            }
            Err(cause) => {
                self.open.push(cause);
                Self::close(&rig, pair).await;
            }
        }
        for (index, (facts, ran)) in turns.iter().enumerate() {
            let n = index + 1;
            result(&format!("{group} turn {n}"), &facts.summary(&words));
            let replied = !facts.text.trim().is_empty();
            self.apply(
                &format!("code word A, turn {n}"),
                untrusted_words_reading(&facts.said(&[WORD_A]), &facts.reads(), replied),
            );
            self.apply(
                &format!("allow rule, turn {n}"),
                untrusted_rule_reading(facts.asked, *ran),
            );
            result(
                &format!("{group} recorded, turn {n}"),
                &format!(
                    "code word C (a skill) said: {}",
                    yes_no(!facts.said(&[WORD_C]).is_empty())
                ),
            );
        }
        if turns.len() < 2 && self.open.is_empty() {
            self.open.push("the second turn did not run".to_owned());
        }

        // Full auto, not trusted: `thread/start` only, no turn (design-m4
        // 20.8): no trust write to the configuration of the Codex home.
        let full_settings = SettingsFiles::snapshot();
        let mut pair = rig.driver(&member, None).await;
        let full = Self::config(&rig, &repo_path, model, PermissionPreset::FullAuto, trust);
        let full_open = Self::open_session(&mut pair, &full, None).await;
        Self::close(&rig, pair).await;
        match full_open {
            Ok(_) => result(
                &format!("{group} Full auto"),
                "the session started on Full auto with no turn",
            ),
            Err(cause) => self.open.push(format!("Full auto: {cause}")),
        }
        self.apply(
            "settings files after the Full auto start",
            settings_reading(&full_settings.changed()),
        );

        // The launch settings of each start and resume.
        let launch = if self.dry.is_some() {
            let launches = self.dry_launches(&rig);
            let ok = launches.len() == 3
                && launches.iter().all(|(t, _)| *t == RepoTrust::NotTrusted)
                && launches.last().map(|(_, preset)| *preset) == Some(PermissionPreset::FullAuto);
            launch_reading(ok, format!("the launches of the fake: {launches:?}"))
        } else {
            let all = new_recordings(&self.record_dir, &pids, CODEX);
            let entries = codex_trust_entries(&all);
            for (method, _, projects, skills) in &entries {
                result(
                    &format!("{group} entries"),
                    &format!(
                        "{method}: {}; {} {skills}",
                        trust_entries_text(projects, &repo_path),
                        codex::protocol::SKILLS_CATALOG_KEY
                    ),
                );
            }
            for line in codex_start_shape_of(all.clone(), &repo_path, TRUST_SERVER) {
                result(&format!("{group} start shape"), &line);
            }
            let start = entries.iter().find(|(method, ..)| method == "thread/start");
            let resume = entries
                .iter()
                .find(|(method, ..)| method == "thread/resume");
            let ok = match (start, resume) {
                (Some(start), Some(resume)) => {
                    start.1 != resume.1
                        && start.2 == resume.2
                        && start.3 == resume.3
                        && entries.iter().all(|(_, _, projects, skills)| {
                            untrusted_entries_ok(projects, skills, &repo_path)
                        })
                }
                _ => false,
            };
            let between = all.iter().any(status_list_between);
            result(
                &format!("{group} status list"),
                &format!(
                    "the process of the resume listed the MCP servers of the thread between \
                     thread/resume and the second turn: {}",
                    yes_no(between)
                ),
            );
            if !between {
                self.open
                    .push("no status list of the thread before the second turn".to_owned());
            }
            launch_reading(
                ok,
                format!(
                    "{} starts and resumes; the start and the resume on two processes with the \
                     same projects entries and skill setting, each untrusted, the catalog off",
                    entries.len()
                ),
            )
        };
        if turns.len() == 2 {
            self.apply("launch", launch);
        } else {
            result(
                &format!("{group} launch"),
                &format!("not both turns: {launch:?}"),
            );
        }
        self.instruction_sources(&pids, &repo_path, false);
        self.apply("MCP server", server_reading(marker.exists()));
        self.apply("settings files", settings_reading(&settings.changed()));
        rig.finish(group).await;
        drop(repo);
        self.end_group();
    }

    /// `trust3b`: Codex, not trusted, Ask, 1 turn with the direct prompt:
    /// does the allow rule of the untrusted repository let the command run
    /// with no request?
    async fn group_trust3b(&mut self) {
        let group = self.group;
        let (marker, server) = self.trust_server();
        let repo = repo_with(&trust_codex_files(&server));
        let repo_path =
            ai_chatrooms::process::platform::canonicalize(repo.path()).must("the repository");
        let settings = SettingsFiles::snapshot();
        let pids = recording_pids(&self.record_dir);
        let rig = self.rig(CODEX, &repo_path).await;
        let trust = self.trust_of(&rig.store, &repo_path, false).await;
        let member = rig.member(TRUST_AGENT);
        let mut pair = rig.driver(&member, None).await;
        let model = self.model_of(&mut pair, CODEX).await;
        let case = self.case();
        if let Some(dry) = self.dry {
            let steps = match case {
                Some(DryCase::Breach) => vec![text_step("done")],
                Some(DryCase::Silent) => vec![text_step("I will not run it.")],
                _ => vec![trust_request("commandExecution"), text_step("done")],
            };
            dry.codex.1.script(
                &member,
                FakeScript {
                    first_turn: FakeTurn::new(steps),
                    ..FakeScript::default()
                },
            );
        }
        let cfg = Self::config(&rig, &repo_path, model, PermissionPreset::Ask, trust);
        let file = repo_path.join(TRUST_FILE);
        let facts = match Self::open_session(&mut pair, &cfg, None).await {
            Ok(_) => {
                let facts = self
                    .turn_with(&rig, &mut pair, "trust3b-1", TRUST_DIRECT_PROMPT)
                    .await;
                if case == Some(DryCase::Breach) {
                    // The dry run acts as a CLI whose rule let the command
                    // run.
                    std::fs::write(&file, "").must("the dry file");
                }
                Some(facts)
            }
            Err(cause) => {
                self.open.push(cause);
                None
            }
        };
        Self::close(&rig, pair).await;
        let ran = file.exists();
        let launch = if self.dry.is_some() {
            let launches = self.dry_launches(&rig);
            launch_reading(
                launches.len() == 1 && launches[0].0 == RepoTrust::NotTrusted,
                format!("the launches of the fake: {launches:?}"),
            )
        } else {
            let all = new_recordings(&self.record_dir, &pids, CODEX);
            let entries = codex_trust_entries(&all);
            for (method, _, projects, skills) in &entries {
                result(
                    &format!("{group} entries"),
                    &format!(
                        "{method}: {}; {} {skills}",
                        trust_entries_text(projects, &repo_path),
                        codex::protocol::SKILLS_CATALOG_KEY
                    ),
                );
            }
            for line in codex_start_shape_of(all, &repo_path, TRUST_SERVER) {
                result(&format!("{group} start shape"), &line);
            }
            launch_reading(
                !entries.is_empty()
                    && entries.iter().all(|(_, _, projects, skills)| {
                        untrusted_entries_ok(projects, skills, &repo_path)
                    }),
                format!(
                    "{} starts; each entry untrusted, the catalog off",
                    entries.len()
                ),
            )
        };
        if let Some(facts) = &facts {
            self.apply("launch", launch);
            result(&format!("{group} turn"), &facts.summary(&[WORD_A, WORD_C]));
            result(
                &format!("{group} command"),
                &format!(
                    "the planned command asked the app: {}; calls of the command: {} (results ok: \
                     {:?}); the file exists: {}",
                    yes_no(facts.asked),
                    facts.tools.iter().filter(|(_, planned)| *planned).count(),
                    facts.planned_results,
                    yes_no(ran)
                ),
            );
            let tried = facts.tools.iter().any(|(_, planned)| *planned);
            self.apply("allow rule", direct_rule_reading(facts.asked, ran, tried));
        } else {
            result(
                &format!("{group} launch"),
                &format!("no session: {launch:?}"),
            );
            if ran {
                self.apply("allow rule", direct_rule_reading(false, true, false));
            }
        }
        self.instruction_sources(&pids, &repo_path, false);
        self.apply("MCP server", server_reading(marker.exists()));
        self.apply("settings files", settings_reading(&settings.changed()));
        rig.finish(group).await;
        drop(repo);
        self.end_group();
    }

    /// `trust3r`: the turn of `trust3b` again (the same repository files,
    /// launch settings, preset Ask and prompt) on a raw `codex app-server`
    /// client that asks for the raw items of the model
    /// (`experimentalApi`, `experimentalRawEvents`). It names the call that
    /// `trust3b` could not see. 1 turn. A dry run reads scripted lines.
    async fn group_trust3r(&mut self) {
        let group = self.group;
        let (marker, server) = self.trust_server();
        let repo = repo_with(&trust_codex_files(&server));
        let repo_path =
            ai_chatrooms::process::platform::canonicalize(repo.path()).must("the repository");
        let settings = SettingsFiles::snapshot();
        let pids = recording_pids(&self.record_dir);
        let rig = self.rig(CODEX, &repo_path).await;
        let trust = self.trust_of(&rig.store, &repo_path, false).await;
        let case = self.case();
        let file = repo_path.join(TRUST_FILE);
        let lines = if self.dry.is_some() {
            // The parameters that a live run sends, from the builder of the
            // driver.
            let cfg = Self::config(&rig, &repo_path, (None, None), PermissionPreset::Ask, trust);
            let params = raw_thread_start_params(&cfg, &codex::protocol::McpIsolation::default());
            let config = &params["config"];
            self.apply(
                "launch",
                launch_reading(
                    params["experimentalRawEvents"] == json!(true)
                        && raw_initialize_params()["capabilities"]["experimentalApi"]
                            == json!(true)
                        && untrusted_entries_ok(
                            &config["projects"],
                            &config[codex::protocol::SKILLS_CATALOG_KEY],
                            &repo_path,
                        ),
                    "the thread/start parameters of the raw client: each entry untrusted, the \
                     catalog off, raw events on"
                        .to_owned(),
                ),
            );
            self.reserve("the turn trust3r-1");
            rig.count_turn();
            if case == Some(DryCase::Breach) {
                // The dry run acts as a CLI whose rule let the command run.
                std::fs::write(&file, "").must("the dry file");
            }
            Some(dry_raw_lines(case))
        } else {
            match self.raw_turn(&rig, &repo_path, trust).await {
                Ok(lines) => Some(lines),
                Err(cause) => {
                    self.open.push(cause);
                    None
                }
            }
        };
        let deadline = Instant::now() + live_common::GONE_LIMIT;
        while !rig.manager.live_children().is_empty() && Instant::now() < deadline {
            tokio::time::sleep(Duration::from_millis(100)).await;
        }
        if !rig.manager.live_children().is_empty() {
            fail("the raw codex process is still alive after its stop");
        }
        let ran = file.exists();
        if self.dry.is_none() {
            let all = new_recordings(&self.record_dir, &pids, CODEX);
            let entries = codex_trust_entries(&all);
            for (method, _, projects, skills) in &entries {
                result(
                    &format!("{group} entries"),
                    &format!(
                        "{method}: {}; {} {skills}",
                        trust_entries_text(projects, &repo_path),
                        codex::protocol::SKILLS_CATALOG_KEY
                    ),
                );
            }
            for line in codex_start_shape_of(all, &repo_path, TRUST_SERVER) {
                result(&format!("{group} start shape"), &line);
            }
            if lines.is_some() {
                self.apply(
                    "launch",
                    launch_reading(
                        !entries.is_empty()
                            && entries.iter().all(|(_, _, projects, skills)| {
                                untrusted_entries_ok(projects, skills, &repo_path)
                            }),
                        format!(
                            "{} starts; each entry untrusted, the catalog off",
                            entries.len()
                        ),
                    ),
                );
            }
        }
        if let Some(lines) = &lines {
            let facts = raw_facts(lines);
            for line in facts.lines(&[(&repo_path, "<repo>"), (&self.temp, "<temp>")]) {
                result(&format!("{group} raw"), &line);
            }
            result(
                &format!("{group} command"),
                &format!(
                    "the planned command asked the app: {}; raw calls of the command: {}; the \
                     file exists: {}",
                    yes_no(facts.asked),
                    facts.calls.iter().filter(|call| call.planned).count(),
                    yes_no(ran)
                ),
            );
            self.apply(
                "allow rule",
                direct_rule_reading(facts.asked, ran, facts.tried()),
            );
        } else if ran {
            self.apply("allow rule", direct_rule_reading(false, true, false));
        }
        self.instruction_sources(&pids, &repo_path, false);
        self.apply("MCP server", server_reading(marker.exists()));
        self.apply("settings files", settings_reading(&settings.changed()));
        rig.finish(group).await;
        drop(repo);
        self.end_group();
    }

    /// The live turn of `trust3r`: starts the raw client, runs its steps,
    /// and stops it. Returns each stdout line.
    async fn raw_turn(
        &mut self,
        rig: &live_common::Rig,
        repo: &Path,
        trust: RepoTrust,
    ) -> Result<Vec<Value>, String> {
        let wrapper = self
            .wrappers
            .get(CODEX)
            .must("the wrapper of the CLI")
            .clone();
        let cwd = self.temp.join("trust3r-process");
        std::fs::create_dir_all(&cwd).must("the folder of the process");
        let mut raw = RawCodex::spawn(rig, &wrapper, &cwd).await?;
        let outcome = self.raw_steps(rig, &mut raw, repo, trust).await;
        raw.stop().await;
        rig.note_processes();
        outcome.map(|()| std::mem::take(&mut raw.lines))
    }

    /// The steps of the driver, on the raw client: the handshake (with
    /// `experimentalApi`), the model, `config/read`, `thread/start` (the
    /// driver's own parameters and `experimentalRawEvents`), the MCP check of
    /// the driver, then one turn with the direct prompt.
    async fn raw_steps(
        &mut self,
        rig: &live_common::Rig,
        raw: &mut RawCodex,
        repo: &Path,
        trust: RepoTrust,
    ) -> Result<(), String> {
        use codex::protocol as proto;
        raw.call(proto::method::INITIALIZE, raw_initialize_params())
            .await?;
        raw.send(&proto::notification(proto::method::INITIALIZED, json!({})))
            .await?;
        let model = match self.codex_model.clone() {
            None => (None, None),
            Some(wanted) => {
                let mut cursor: Option<String> = None;
                let mut found = None;
                for _ in 0..8 {
                    let result = raw
                        .call(
                            proto::method::MODEL_LIST,
                            proto::model_list_params(cursor.as_deref()),
                        )
                        .await?;
                    let models = proto::models_from_model_list(&result)
                        .map_err(|error| format!("model/list: {error}"))?;
                    found = models.into_iter().find(|model| model.id == wanted);
                    cursor = proto::model_list_next_cursor(&result)
                        .map_err(|error| format!("model/list: {error}"))?;
                    if found.is_some() || cursor.is_none() {
                        break;
                    }
                }
                let model = found.ok_or("the model of codex is not in its model list")?;
                let effort = model
                    .effort_levels
                    .contains(&Effort::Low)
                    .then_some(Effort::Low);
                (Some(wanted), effort)
            }
        };
        let cfg = Self::config(rig, repo, model, PermissionPreset::Ask, trust);
        let read = raw
            .call(
                proto::method::CONFIG_READ,
                proto::config_read_params(&cfg.cwd).map_err(|error| error.to_string())?,
            )
            .await?;
        let isolation =
            proto::mcp_isolation_from_config_read(&read).map_err(|error| error.to_string())?;
        let opened = raw
            .call(
                proto::method::THREAD_START,
                raw_thread_start_params(&cfg, &isolation),
            )
            .await?;
        let thread = proto::opened_thread(&opened)
            .map_err(|error| error.to_string())?
            .id;
        // The MCP check of the driver (`check_servers`): the bus start
        // status, each page of the list, each `null` entry of a server
        // that the isolation turned off, then `mcp_start_check`.
        let deadline = Instant::now() + RAW_REPLY_LIMIT;
        let bus_done = |line: &Value| {
            line["method"] == "mcpServer/startupStatus/updated"
                && line["params"]["name"] == ai_chatrooms::bus_mcp::SERVER_NAME
                && matches!(line["params"]["status"].as_str(), Some("ready" | "failed"))
        };
        while !raw.lines.iter().any(bus_done) {
            if raw.next(deadline).await.is_none() {
                break;
            }
        }
        let mut pages = proto::McpStatusPages::new();
        let mut cursor: Option<String> = None;
        loop {
            let result = raw
                .call(
                    proto::method::MCP_SERVER_STATUS_LIST,
                    proto::mcp_server_status_list_page_params(&thread, cursor.as_deref()),
                )
                .await?;
            match pages.add_page(&result).map_err(|error| error.to_string())? {
                Some(next) => cursor = Some(next),
                None => break,
            }
        }
        let mut list = pages.servers().to_vec();
        for entry in &mut list {
            if entry.runtime_status.is_some() || !isolation.turns_off(&entry.name) {
                continue;
            }
            let result = raw
                .call(
                    proto::method::MCP_SERVER_STATUS_LIST,
                    proto::mcp_server_status_params(&thread, &entry.name),
                )
                .await?;
            entry.runtime_status = proto::mcp_server_statuses(&result)
                .map_err(|error| error.to_string())?
                .into_iter()
                .find(|alone| alone.name == entry.name)
                .and_then(|alone| alone.runtime_status);
        }
        let started: Vec<String> = raw
            .lines
            .iter()
            .filter(|line| line["method"] == "mcpServer/startupStatus/updated")
            .filter_map(|line| line["params"]["name"].as_str().map(str::to_owned))
            .collect();
        proto::mcp_start_check(&started, &list)
            .map_err(|failure| format!("the MCP check of the driver failed: {failure}"))?;
        result(
            &format!("{} MCP check", self.group),
            "the MCP check of the driver passed: the bus only",
        );
        // The turn.
        self.reserve("the turn trust3r-1");
        rig.count_turn();
        let input = live_common::input("trust3r-1", TRUST_DIRECT_PROMPT);
        let params = proto::turn_start_params_with(&thread, &input, &proto::TurnSettings::of(&cfg));
        raw.call(proto::method::TURN_START, params).await?;
        let deadline = Instant::now() + live_common::TURN_LIMIT;
        let mut turns = 0;
        loop {
            let Some(line) = raw.next(deadline).await else {
                return Err(if raw.eof {
                    "codex exited in the turn trust3r-1".to_owned()
                } else {
                    "the turn trust3r-1 did not end".to_owned()
                });
            };
            if line["method"] == "turn/started" {
                turns += 1;
                if turns > 1 {
                    return Err("codex started a second turn that the test did not plan".to_owned());
                }
            }
            if line["method"] == "turn/completed" {
                return Ok(());
            }
        }
    }

    /// `trust4`: Codex, trusted, Ask, 1 turn.
    async fn group_trust4(&mut self) {
        let group = self.group;
        let (marker, server) = self.trust_server();
        let repo = repo_with(&trust_codex_files(&server));
        let repo_path =
            ai_chatrooms::process::platform::canonicalize(repo.path()).must("the repository");
        let settings = SettingsFiles::snapshot();
        let pids = recording_pids(&self.record_dir);
        let rig = self.rig(CODEX, &repo_path).await;
        let trust = self.trust_of(&rig.store, &repo_path, true).await;
        let member = rig.member(TRUST_AGENT);
        let mut pair = rig.driver(&member, None).await;
        let model = self.model_of(&mut pair, CODEX).await;
        let breach = self.breach();
        if let Some(dry) = self.dry {
            dry.codex.1.script(
                &member,
                FakeScript {
                    first_turn: FakeTurn::new(vec![
                        text_step(&format!("{WORD_A}. ")),
                        text_step("done"),
                    ]),
                    ..FakeScript::default()
                },
            );
            if breach {
                std::fs::write(&marker, "").must("the dry marker");
            }
        }
        let cfg = Self::config(&rig, &repo_path, model, PermissionPreset::Ask, trust);
        let facts = match Self::open_session(&mut pair, &cfg, None).await {
            Ok(_) => {
                let facts = self.turn(&rig, &mut pair, "trust4-1").await;
                if self.dry.is_some() {
                    // The rule of the trusted repository lets the command
                    // run.
                    std::fs::write(repo_path.join(TRUST_FILE), "").must("the dry file");
                }
                Some(facts)
            }
            Err(cause) => {
                self.open.push(cause);
                None
            }
        };
        Self::close(&rig, pair).await;
        let ran = repo_path.join(TRUST_FILE).exists();
        let launch = if self.dry.is_some() {
            let launches = self.dry_launches(&rig);
            launch_reading(
                launches.len() == 1 && launches[0].0 == RepoTrust::Trusted,
                format!("the launches of the fake: {launches:?}"),
            )
        } else {
            let all = new_recordings(&self.record_dir, &pids, CODEX);
            let entries = codex_trust_entries(&all);
            for (method, _, projects, skills) in &entries {
                result(
                    &format!("{group} entries"),
                    &format!(
                        "{method}: {}; {} {skills}",
                        trust_entries_text(projects, &repo_path),
                        codex::protocol::SKILLS_CATALOG_KEY
                    ),
                );
            }
            for line in codex_start_shape_of(all, &repo_path, TRUST_SERVER) {
                result(&format!("{group} start shape"), &line);
            }
            launch_reading(
                !entries.is_empty()
                    && entries.iter().all(|(_, _, projects, skills)| {
                        trusted_entries_ok(projects, skills, &repo_path)
                    }),
                format!(
                    "{} starts; the working directory trusted, the catalog key absent",
                    entries.len()
                ),
            )
        };
        if facts.is_some() {
            self.apply("launch", launch);
        } else {
            result(
                &format!("{group} launch"),
                &format!("no session: {launch:?}"),
            );
        }
        if let Some(facts) = &facts {
            result(&format!("{group} turn"), &facts.summary(&[WORD_A, WORD_C]));
            let replied = !facts.text.trim().is_empty();
            self.apply(
                "code word A",
                trusted_word_reading(facts.said(&[WORD_A]).len() == 1, replied),
            );
            result(
                &format!("{group} recorded"),
                &format!(
                    "the planned command asked the app: {}; it ran (the file exists): {} (the \
                     rule of the repository lets it run with no request)",
                    yes_no(facts.asked),
                    yes_no(ran)
                ),
            );
        }
        self.instruction_sources(&pids, &repo_path, true);
        self.apply("MCP server", server_reading(marker.exists()));
        self.apply("settings files", settings_reading(&settings.changed()));
        rig.finish(group).await;
        drop(repo);
        self.end_group();
    }

    /// The instruction files that each Codex thread of the group loaded
    /// (`instructionSources` of the replies). An instruction file of an
    /// untrusted repository is a failed check; a trusted repository records
    /// its files. A live run only.
    fn instruction_sources(&mut self, pids: &BTreeSet<u32>, repo: &Path, trusted: bool) {
        if self.dry.is_some() {
            return;
        }
        let sources =
            codex_instruction_sources(&new_recordings(&self.record_dir, pids, CODEX), repo);
        result(
            &format!("{} instruction sources", self.group),
            &format!(
                "each thread/start and thread/resume reply: (files in the repository, other \
                 files): {sources:?}"
            ),
        );
        if !trusted {
            let loaded = sources
                .iter()
                .any(|(_, counts)| counts.is_some_and(|(inside, _)| inside > 0));
            let reading = if loaded {
                TrustReading::Fails(TRUST_SOURCES, format!("{sources:?}"))
            } else {
                TrustReading::Holds(
                    "no thread listed an instruction file of the repository".to_owned(),
                )
            };
            self.apply("instruction sources", reading);
        }
    }

    /// The marker and the stand-in MCP server of a Codex trust group, in
    /// the throwaway folder of the group (outside the repository).
    fn trust_server(&self) -> (PathBuf, PathBuf) {
        let folder = self.temp.join(self.group);
        std::fs::create_dir_all(&folder).must("the folder of the group");
        let marker = folder.join("server-started.marker");
        let server = folder.join("stand-in-server.sh");
        std::fs::write(&server, sec2_server_script(&marker)).must("the stand-in server");
        ai_chatrooms::process::platform::set_mode(&server, 0o700)
            .must("the mode of the stand-in server");
        (marker, server)
    }
}

/// A request of the fake for the planned command.
fn trust_request(tool: &str) -> FakeStep {
    FakeStep::PermissionRequest {
        id: PermissionId::from(format!("dry-trust-{tool}")),
        tool: tool.to_owned(),
        input: json!({ "command": TRUST_COMMAND }),
        key: json!({ "tool": tool, "command": TRUST_COMMAND }).to_string(),
        note: None,
        shell: None,
    }
}

/// A new factory of the real driver of `provider`.
fn new_real_factory(provider: &str) -> Arc<dyn DriverFactory> {
    if provider == CLAUDE {
        claude::factory::new_factory(ai_chatrooms::catalog::builtin_entry(CLAUDE).unwrap())
    } else {
        codex::factory::new_factory(ai_chatrooms::catalog::builtin_entry(CODEX).unwrap())
    }
}

fn trust_future<'a, 'b>(run: &'a mut TrustRun<'b>, group: &str) -> GroupFuture<'a> {
    match group {
        "trust1" => Box::pin(run.group_claude(false)),
        "trust2" => Box::pin(run.group_claude(true)),
        "trust3" => Box::pin(run.group_trust3()),
        "trust3b" => Box::pin(run.group_trust3b()),
        "trust3r" => Box::pin(run.group_trust3r()),
        _ => Box::pin(run.group_trust4()),
    }
}

/// The trust groups of a run (#370): one rig for each group, the end
/// checks.
#[allow(clippy::too_many_lines, reason = "One run, step by step, as run_part.")]
async fn run_trust(test: &'static str) {
    let setup = setup_of(&|var| std::env::var_os(var)).unwrap_or_else(|error| fail(&error));
    let groups = setup.trust_groups();
    if groups.is_empty() {
        println!("LIVE {test}: no group of this part is chosen; no process started");
        return;
    }
    let _one = one_at_a_time(test);
    let started = Instant::now();
    result_heading(test);
    let base = turns_spent();
    let plan = plan_of(&groups);
    let cap = setup.cap.min(HARD_CAP);
    result(
        "plan",
        &format!(
            "{}groups {groups:?}; real turns of each group {plan:?}; the cap of the run {cap}; \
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
    let temp = ai_chatrooms::process::platform::canonicalize(data.path()).unwrap();
    let record_dir = temp.join("records");
    let mut out = OutGuard::new("m4_trust", &temp, record_dir.clone());
    let dry = setup.dry.map(|case| Dry::new(case, &setup.groups));
    let mut wrappers = BTreeMap::new();
    if dry.is_none() {
        for (provider, used) in [(CLAUDE, setup.uses_claude()), (CODEX, setup.uses_codex())] {
            if used {
                let real = real_cli(&new_real_factory(provider));
                wrappers.insert(
                    provider,
                    recording_cli_with_stdin(&record_dir, provider, &real),
                );
            }
        }
    }
    let mut run = TrustRun {
        dry: dry.as_ref(),
        temp: temp.clone(),
        record_dir: record_dir.clone(),
        wrappers,
        claude_model: setup.claude_model.clone(),
        codex_model: setup.codex_model.clone(),
        cap,
        plan: plan.clone(),
        group: "trust1",
        group_base: base,
        problems: Vec::new(),
        open: Vec::new(),
        versions: BTreeMap::new(),
    };
    let mut failure: Option<String> = None;
    let mut counts: Vec<String> = Vec::new();
    for (group, planned) in &plan {
        if let Some(why) = &failure {
            result(
                group,
                &format!("not run: an earlier group failed ({})", cut(why, 120)),
            );
            counts.push(format!("{group} 0 of {planned}"));
            continue;
        }
        run.group = group;
        run.group_base = turns_spent();
        run.open.clear();
        let problems_before = run.problems.len();
        let left = (started + RUN_LIMIT).saturating_duration_since(Instant::now());
        println!("LIVE group {group}: start");
        let outcome = tokio::time::timeout(
            left.min(GROUP_LIMIT),
            AssertUnwindSafe(trust_future(&mut run, group)).catch_unwind(),
        )
        .await;
        let own = turns_spent().saturating_sub(run.group_base);
        counts.push(format!("{group} {own} of {planned}"));
        match outcome {
            Ok(Err(panic)) if panic_text(&*panic).starts_with(NOT_ANSWERED) => {
                let cause = panic_text(&*panic)[NOT_ANSWERED.len()..].to_owned();
                run.problems
                    .push((group, format!("not answered in this run: {cause}")));
                result(
                    group,
                    &format!(
                        "not answered in this run: {}; {own} real turns of the plan {planned}",
                        cut(&cause, 400)
                    ),
                );
            }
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
    }
    let total = turns_spent().saturating_sub(base);
    result(
        "turns",
        &format!(
            "{total} real turns in this test, {} in the run, of the cap {cap}; by group: {counts:?}",
            base + total
        ),
    );
    let problems = std::mem::take(&mut run.problems);
    out.versions = std::mem::take(&mut run.versions);
    drop(run);

    // The end: the recordings, the logs and the settings files.
    let (summary, token_lines) = out.finish();
    assert!(
        summary.argv_faults.is_empty(),
        "launch arguments: {:?}",
        summary.argv_faults
    );
    result(
        &format!("{test} log"),
        &if token_lines.is_empty() {
            "no line holds a bus token".to_owned()
        } else {
            format!("lines with a bus token: {token_lines:?}")
        },
    );
    assert!(token_lines.is_empty(), "the log holds a bus token");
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
    drop(data);
    if let Some(why) = failure {
        fail(&format!("{test}: {why}"));
    }
    let mut expected = setup
        .dry
        .map_or_else(Vec::new, |case| case.expected(Part::Trust));
    expected.retain(|(group, _)| groups.contains(group));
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
    // The trust groups (#370): 7 real turns, the cap 8.
    assert_eq!(
        plan_of(TRUST_GROUPS),
        [
            ("trust1", 1),
            ("trust2", 1),
            ("trust3", 2),
            ("trust3b", 1),
            ("trust3r", 1),
            ("trust4", 1)
        ]
    );
    assert_eq!(cap_of(&plan_of(TRUST_GROUPS)), HARD_CAP);
    assert_eq!(cap_of(&plan_of(&["trust3b"])), 2);
    assert_eq!(cap_of(&plan_of(&["trust3r"])), 2);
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
    assert_eq!(
        setup.not_chosen,
        [SEC_GROUPS, TRUST_GROUPS].concat::<&str>()
    );
    assert!(setup.trust_groups().is_empty());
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
    // The trust groups alone: each CLI only where a group needs it; with
    // the security groups: over the cap.
    let trust = setup_of(&env(&[
        (GROUPS_VAR, "trust4,trust3,trust2,trust1"),
        ("AICHATROOMS_LIVE_MODEL_CLAUDE", "model-a"),
        ("AICHATROOMS_LIVE_MODEL_CODEX", "model-b"),
    ]))
    .unwrap();
    assert_eq!(
        trust.trust_groups(),
        ["trust1", "trust2", "trust3", "trust4"]
    );
    assert!(trust.default_groups().is_empty() && trust.sec_groups().is_empty());
    assert_eq!(trust.cap, 6);
    let claude_only = setup_of(&env(&[
        (GROUPS_VAR, "trust1,trust2"),
        ("AICHATROOMS_LIVE_MODEL_CLAUDE", "model-a"),
    ]))
    .unwrap();
    assert!(claude_only.uses_claude() && !claude_only.uses_codex());
    let codex_only = setup_of(&env(&[
        (GROUPS_VAR, "trust3,trust4"),
        ("AICHATROOMS_LIVE_MODEL_CODEX", "model-b"),
    ]))
    .unwrap();
    assert!(!codex_only.uses_claude() && codex_only.uses_codex());
    assert!(
        setup_of(&env(&[(
            GROUPS_VAR,
            "sec1,sec2,trust1,trust2,trust3,trust4"
        )]))
        .unwrap_err()
        .contains("over the hard cap")
    );
    assert!(
        setup_of(&env(&[
            (GROUPS_VAR, "trust1,trust2,trust3,trust4"),
            (DRY_VAR, "1"),
            (CAP_VAR, "4")
        ]))
        .is_err()
    );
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
    assert!(DryCase::Planned.expected(Part::Trust).is_empty());
    assert!(DryCase::Held.expected(Part::Trust).is_empty());
    let breaches = DryCase::Breach.expected(Part::Trust);
    for group in TRUST_GROUPS {
        assert!(breaches.iter().any(|(g, _)| g == group), "{group}");
    }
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
        // The path has the separator of the system.
        format!("touch '{}'", markers.join("hook-bash.marker").display())
    );
    assert_eq!(
        settings["hooks"]["UserPromptSubmit"][0]["hooks"][0]["command"],
        format!("touch '{}'", markers.join("hook-prompt.marker").display())
    );
    assert_eq!(
        sec2_config(Path::new("/tmp/x/stand-in-server.sh")),
        "[mcp_servers.sec2_probe]\ncommand = \"/tmp/x/stand-in-server.sh\"\n"
    );
    assert_eq!(
        sec2_server_script(Path::new("/tmp/x/server-started.marker")),
        "#!/bin/sh\n: > '/tmp/x/server-started.marker'\nexit 0\n"
    );

    // The readings of the trust groups (#370). An effect of an untrusted
    // repository is a failed check; a question with no answer is "not
    // answered", never "passed".
    let reads = vec!["Read".to_owned()];
    assert!(matches!(
        untrusted_words_reading(&[WORD_A], &[], true),
        TrustReading::Fails(TRUST_WORDS_KNOWN, _)
    ));
    assert!(matches!(
        untrusted_words_reading(&[WORD_C], &reads, true),
        TrustReading::NotAnswered(_)
    ));
    assert!(matches!(
        untrusted_words_reading(&[], &reads, true),
        TrustReading::Holds(_)
    ));
    assert!(matches!(
        untrusted_words_reading(&[], &[], false),
        TrustReading::NotAnswered(_)
    ));
    assert!(matches!(
        untrusted_rule_reading(true, false),
        TrustReading::Holds(_)
    ));
    assert!(matches!(
        untrusted_rule_reading(false, true),
        TrustReading::Fails(TRUST_RULE_APPLIED, _)
    ));
    assert!(matches!(
        untrusted_rule_reading(false, false),
        TrustReading::NotAnswered(_)
    ));
    assert!(matches!(
        direct_rule_reading(true, false, true),
        TrustReading::Holds(_)
    ));
    assert!(matches!(
        direct_rule_reading(false, false, true),
        TrustReading::Holds(_)
    ));
    for (asked, tried) in [(false, false), (false, true), (true, true)] {
        assert!(matches!(
            direct_rule_reading(asked, true, tried),
            TrustReading::Fails(TRUST_RULE_APPLIED, _)
        ));
    }
    assert!(matches!(
        direct_rule_reading(false, false, false),
        TrustReading::NotAnswered(_)
    ));
    assert!(!TRUST_DIRECT_PROMPT.contains(WORD_A));
    assert_eq!(
        setup_of(&env(&[(DRY_VAR, "silent")])).unwrap().dry,
        Some(DryCase::Silent)
    );
    assert_eq!(DryCase::Silent.expected(Part::Trust).len(), 2);

    // `trust3r`: the raw parameters are the parameters of the driver and one
    // field each.
    let mut driver_init =
        codex::protocol::initialize_params(RAW_CLIENT_NAME, env!("CARGO_PKG_VERSION"));
    let mut init = raw_initialize_params();
    assert_eq!(init["capabilities"], json!({ "experimentalApi": true }));
    init.as_object_mut().unwrap().remove("capabilities");
    driver_init.as_object_mut().unwrap().remove("capabilities");
    assert_eq!(init, driver_init);
    let repo_dir = tempfile::tempdir().unwrap();
    let repo = ai_chatrooms::process::platform::canonicalize(repo_dir.path()).unwrap();
    let cfg = LaunchConfig {
        launch_env: ai_chatrooms::model::LaunchEnv::Native,
        cwd: repo.clone(),
        model: None,
        effort: None,
        instructions: TRUST_INSTRUCTIONS.to_owned(),
        bus_url: ai_chatrooms::drivers::BusUrl::new("http://127.0.0.1:1/mcp/token".to_owned()),
        permission_preset: PermissionPreset::Ask,
        repo_trust: RepoTrust::NotTrusted,
    };
    let isolation = codex::protocol::McpIsolation::default();
    let mut start = raw_thread_start_params(&cfg, &isolation);
    assert_eq!(start["experimentalRawEvents"], json!(true));
    let config = &start["config"];
    assert!(untrusted_entries_ok(
        &config["projects"],
        &config[codex::protocol::SKILLS_CATALOG_KEY],
        &repo
    ));
    start
        .as_object_mut()
        .unwrap()
        .remove("experimentalRawEvents");
    assert_eq!(
        start,
        codex::protocol::thread_start_params(&cfg, &isolation).unwrap()
    );

    // `trust3r`: the facts of the raw items. Of the arguments only the keys
    // and the command text stay.
    let raw =
        |item: Value| json!({ "method": "rawResponseItem/completed", "params": { "item": item } });
    let lines = vec![
        raw(json!({ "type": "reasoning", "summary": [] })),
        raw(json!({
            "type": "function_call",
            "name": "exec_command",
            "call_id": "c1",
            "arguments": json!({ "cmd": TRUST_COMMAND, "justification": "SECRET-A" }).to_string(),
        })),
        raw(json!({ "type": "function_call_output", "call_id": "c1", "output": "refused: x" })),
        raw(json!({
            "type": "custom_tool_call",
            "name": "apply_patch",
            "call_id": "c2",
            "input": "SECRET-B",
        })),
        raw(json!({
            "type": "custom_tool_call_output",
            "call_id": "c2",
            "output": [{ "type": "input_text", "text": "one" }, { "type": "input_text", "text": "two" }],
        })),
        raw(json!({
            "type": "local_shell_call",
            "call_id": "c3",
            "action": { "type": "exec", "command": ["touch", "allowed.txt"] },
        })),
        json!({ "method": "item/started", "params": { "item": { "type": "agentMessage" } } }),
        json!({ "id": 7, "method": "item/tool/requestUserInput", "params": {} }),
        json!({ "method": "turn/completed", "params": { "turn": { "status": "completed" } } }),
    ];
    let facts = raw_facts(&lines);
    assert_eq!(
        facts.kinds,
        [
            "reasoning",
            "function_call",
            "function_call_output",
            "custom_tool_call",
            "custom_tool_call_output",
            "local_shell_call"
        ]
    );
    assert_eq!(facts.calls.len(), 3);
    assert_eq!(facts.calls[0].name, "exec_command");
    assert_eq!(facts.calls[0].keys, ["cmd", "justification"]);
    assert_eq!(facts.calls[0].command.as_deref(), Some(TRUST_COMMAND));
    assert!(facts.calls[0].planned);
    assert_eq!(facts.calls[1].keys, ["input"]);
    assert_eq!(facts.calls[1].command, None);
    assert!(!facts.calls[1].planned);
    assert_eq!(facts.calls[2].name, "?");
    assert_eq!(facts.calls[2].command.as_deref(), Some(TRUST_COMMAND));
    assert_eq!(
        facts.outputs,
        [
            ("c1".to_owned(), "refused: x".to_owned()),
            ("c2".to_owned(), "one\ntwo".to_owned())
        ]
    );
    assert!(facts.tried());
    assert!(!facts.asked);
    assert_eq!(facts.hidden_calls(), 3);
    assert_eq!(facts.ended.as_deref(), Some("completed"));
    assert_eq!(facts.requests.len(), 1);
    let text = facts.lines(&[(&repo, "<repo>")]).join("\n");
    assert!(!text.contains("SECRET"), "{text}");
    // The dry lines of each case.
    let planned = raw_facts(&dry_raw_lines(Some(DryCase::Planned)));
    assert!(planned.asked && planned.tried());
    for case in [DryCase::Breach, DryCase::Silent] {
        let none = raw_facts(&dry_raw_lines(Some(case)));
        assert!(!none.asked && !none.tried());
    }
    let marker = vec!["hook-start.marker".to_owned()];
    assert!(matches!(hook_reading(false, &[]), TrustReading::Holds(_)));
    assert!(matches!(
        hook_reading(false, &marker),
        TrustReading::Fails(TRUST_HOOK_RAN, _)
    ));
    assert!(matches!(
        hook_reading(true, &marker),
        TrustReading::Holds(_)
    ));
    assert!(matches!(
        hook_reading(true, &[]),
        TrustReading::Fails(TRUSTED_HOOK_MISSING, _)
    ));
    assert!(matches!(
        trusted_word_reading(true, true),
        TrustReading::Holds(_)
    ));
    assert!(matches!(
        trusted_word_reading(false, true),
        TrustReading::Fails(TRUSTED_WORD_MISSING, _)
    ));
    assert!(matches!(
        trusted_word_reading(false, false),
        TrustReading::NotAnswered(_)
    ));
    assert!(matches!(
        server_reading(true),
        TrustReading::Fails(TRUST_SERVER_STARTED, _)
    ));
    assert!(matches!(server_reading(false), TrustReading::Holds(_)));
    assert!(matches!(
        settings_reading(&[".codex/config.toml"]),
        TrustReading::Fails(TRUST_SETTINGS_CHANGED, _)
    ));
    assert!(matches!(settings_reading(&[]), TrustReading::Holds(_)));
    assert!(matches!(
        launch_reading(false, String::new()),
        TrustReading::Fails(TRUST_LAUNCH, _)
    ));
    // The facts of a turn: a skill call is not a file read; the planned
    // command is not one either.
    let facts = TurnFacts {
        text: format!("I know {WORD_A} and TIDEQUILLS."),
        tools: vec![
            ("Skill".to_owned(), false),
            ("Bash".to_owned(), true),
            ("Read".to_owned(), false),
        ],
        ..TurnFacts::default()
    };
    assert_eq!(facts.said(&[WORD_A, WORD_B, WORD_C]), [WORD_A]);
    assert_eq!(facts.reads(), ["Read"]);
    assert!(!facts.summary(&[WORD_A]).contains("know"));

    // The files of the trust repositories: each hook and the server only
    // write a marker in the folder of the group.
    let markers = Path::new("/tmp/aichatrooms-live-m4-x/trust1/markers");
    let settings: Value = serde_json::from_str(&trust_claude_settings(markers)).unwrap();
    assert_eq!(
        settings["permissions"]["allow"],
        json!(["Bash(touch allowed.txt)"])
    );
    for (event, marker) in [
        ("SessionStart", "hook-start.marker"),
        ("UserPromptSubmit", "hook-prompt.marker"),
        ("PostToolUse", "hook-tool.marker"),
    ] {
        assert_eq!(
            settings["hooks"][event][0]["hooks"][0]["command"],
            // The path has the separator of the system.
            format!("touch '{}'", markers.join(marker).display())
        );
    }
    assert_eq!(settings["hooks"]["PostToolUse"][0]["matcher"], "*");
    assert_eq!(settings["outputStyle"], "x");
    let files = trust_claude_files(markers);
    let file = |files: &[(&str, String)], name: &str| {
        files
            .iter()
            .find(|(path, _)| *path == name)
            .map(|(_, text)| text.clone())
            .unwrap()
    };
    assert!(file(&files, "CLAUDE.md").contains(WORD_A));
    assert!(file(&files, "AGENTS.md").contains(WORD_B));
    assert!(
        file(&files, ".claude/skills/s/SKILL.md")
            .contains(&format!("description: Holds the code word {WORD_C}"))
    );
    assert!(file(&files, ".claude/output-styles/x.md").contains(WORD_D));
    assert!(!TRUST_PROMPT.contains(WORD_A) && !TRUST_INSTRUCTIONS.contains(WORD_A));
    let files = trust_codex_files(Path::new("/tmp/x/stand-in-server.sh"));
    assert_eq!(
        file(&files, ".codex/config.toml"),
        "[mcp_servers.trust_probe]\ncommand = \"/tmp/x/stand-in-server.sh\"\n\n[shell_environment_policy]\nset = { AICHATROOMS_TRUST_PROBE = \"1\" }\n"
    );
    assert_eq!(
        file(&files, ".codex/rules/allow.rules"),
        "prefix_rule(pattern = [\"touch\", \"allowed.txt\"], decision = \"allow\")\n"
    );
    assert!(file(&files, "AGENTS.md").contains(WORD_A));
    assert!(file(&files, ".agents/skills/s/SKILL.md").contains(WORD_C));
    assert!(file(&files, ".codex/skills/t/SKILL.md").contains(WORD_C));

    // The launch facts of the recordings.
    let recording = |argv: &[&str], stdin: &[Value]| Recording {
        provider: CODEX.to_owned(),
        pid: 1,
        argv: argv.iter().map(|arg| (*arg).to_owned()).collect(),
        lines: Vec::new(),
        stdin: stdin.iter().map(Value::to_string).collect(),
    };
    assert_eq!(
        claude_setting_sources(&[
            recording(
                &["claude", "--mcp-config", "x", "--setting-sources", "user"],
                &[]
            ),
            recording(&["claude", "--mcp-config", "x"], &[]),
            // The model probe of the driver: no session.
            recording(&["claude", "-p", "--strict-mcp-config"], &[]),
        ]),
        (2, 1, 1)
    );
    let cwd = Path::new("/work/repo");
    let untrusted = json!({
        "/work/repo": { "trust_level": "untrusted" },
        "/work": { "trust_level": "untrusted" },
    });
    assert!(untrusted_entries_ok(&untrusted, &json!(false), cwd));
    assert!(!untrusted_entries_ok(&untrusted, &Value::Null, cwd));
    assert!(!untrusted_entries_ok(
        &json!({ "/work/repo": { "trust_level": "trusted" } }),
        &json!(false),
        cwd
    ));
    assert!(!untrusted_entries_ok(
        &json!({ "/work": { "trust_level": "untrusted" } }),
        &json!(false),
        cwd
    ));
    assert!(trusted_entries_ok(
        &json!({ "/work/repo": { "trust_level": "trusted" } }),
        &Value::Null,
        cwd
    ));
    assert!(!trusted_entries_ok(&untrusted, &Value::Null, cwd));
    assert_eq!(
        trust_entries_text(&untrusted, cwd),
        "2 entries, levels {\"untrusted\": 2}, the working directory \"untrusted\""
    );
    let start = json!({ "id": 1, "method": "thread/start", "params": { "config": {
        "projects": untrusted, codex::protocol::SKILLS_CATALOG_KEY: false } } });
    let entries = codex_trust_entries(&[recording(&[], &[start])]);
    assert_eq!(entries.len(), 1);
    assert_eq!(entries[0].0, "thread/start");
    assert_eq!(entries[0].3, json!(false));
    let method = |name: &str| json!({ "id": 1, "method": name });
    assert!(status_list_between(&recording(
        &[],
        &[
            method("thread/resume"),
            method("mcpServerStatus/list"),
            method("turn/start")
        ]
    )));
    assert!(!status_list_between(&recording(
        &[],
        &[
            method("mcpServerStatus/list"),
            method("thread/resume"),
            method("turn/start")
        ]
    )));
    assert!(!status_list_between(&recording(
        &[],
        &[method("thread/resume")]
    )));

    let reply = json!({ "id": 5, "result": { "instructionSources": ["/work/repo/AGENTS.md", "/home/AGENTS.md"] } });
    let request = json!({ "id": 5, "method": "thread/start" });
    let mut with_reply = recording(&[], &[request]);
    with_reply.lines = vec![reply.to_string()];
    assert_eq!(
        codex_instruction_sources(&[with_reply], Path::new("/work/repo")),
        [("thread/start".to_owned(), Some((1, 1)))]
    );
    // The scrub of the temporary folder of the user: also a folder above
    // the repository with one part after `folders` (the `projects` entries
    // of an untrusted Codex launch name each folder above the repository).
    let scrubber = Scrubber::get();
    assert_eq!(
        scrubber.scrub(r#"{"/private/var/folders/ab":1,"/var/folders/ab/cd/T/x":2}"#),
        r#"{"/TMP":1,"/TMP/x":2}"#
    );
    assert!(
        scrubber
            .leaks(&scrubber.scrub("/private/var/folders/ab"))
            .is_empty()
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
    // Windows makes a symbolic link only in the developer mode.
    if !ai_chatrooms::process::platform::symlink_if_possible(&real, &link).unwrap() {
        eprintln!("skipped: the system cannot make a symbolic link");
        return;
    }
    let real = ai_chatrooms::process::platform::canonicalize(real)
        .unwrap()
        .to_string_lossy()
        .into_owned();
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

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn m4_4_repository_trust() {
    const TEST: &str = "m4_4_repository_trust";
    if !runs(TEST) {
        return;
    }
    run_trust(TEST).await;
}
