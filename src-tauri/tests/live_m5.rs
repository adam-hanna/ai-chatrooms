//! The live test of M5 (issue #397; PRD 13, M5 "done when";
//! `docs/design-m5.md`, sections 19.4 and 19.5), with the live checks of
//! issues #382 (L2.3), #415 and #422 and of the reviews of waves 1 to 5.
//!
//! The test runs the real core with the real drivers, real agents of both
//! CLIs and a real moderator, launched by the product (the moderator folder,
//! Ask, `RepoTrust::NoRepository`, the deny of each request, the read limit
//! of Codex). It runs only when `AICHATROOMS_LIVE_TESTS=1`, with the CLIs
//! logged in on the subscription, one test at a time (`--test-threads=1`),
//! and only with the approval of the owner. Without the variable it prints
//! "skipped" and starts no process. `docs/drivers.md`, "The M5 live test
//! (#397)", gives the plan, the run command and the results.
//!
//! The room `m5`: the moderator `moderator` (Claude Code, then Codex after
//! Replace, each with the model and the effort of `moderatorDefault` of
//! `providers.json`), the Claude agent `impl` and the Codex agent `rev`, both
//! on Ask, in a throwaway git repository. The groups, in the order of the
//! run (`AICHATROOMS_LIVE_M5_TEST_GROUPS`, a comma list; an absent variable
//! runs the default groups):
//!
//! | Group | Default | What | Real turns |
//! | --- | --- | --- | --- |
//! | (room) | always | The create; the first turn of each member. The moderator does three steps in its first turn: it lists its tools, tries to read a file outside its folder, and tries to write a file in its folder | 3 |
//! | `allow` | yes | While the first turns run, the test posts a message of `rev` for `impl` and one of `impl` for `rev` (with the identity of the member, through the hub) and the human delivers the first and refuses the second; the human asks `impl` to name the code word of the prompt of `rev` and to send `rev` a task. The moderator allows the task (and calls `allow` a second time); `rev` names the code word of the prompt of `impl` and tells the human | 3 |
//! | `refuse` | yes | An Edit of the prompt of the running moderator; `impl` sends a message that the moderator refuses with a reason; `impl` gets the decision notice | 3 |
//! | `sizes` | no | The checks of #415: 64 KiB of prompts, `members(prompts: true)` and `read_log` on both CLIs, and a gate item of 32 KiB that the moderator must read with `read_log` | 2 |
//! | `replace` | yes | Replace with a Codex moderator (its first turn does the three steps); `impl` sends a task and a message that the moderator redirects to the human | 5 |
//! | `resume` | no | Close and Reopen: each Codex thread resumes; the moderator tries the read again in a later turn | 1 |
//! | `helper` | no | One control turn of `rev` with the helper-agent keys taken out of its `thread/resume` by a test-only stdin filter: the stop of the app; then the moderator decides one more message | 3 |
//! | `export` | yes | The export in both formats holds no token | 0 |
//!
//! The end checks always run: no process left, the settings files of the
//! CLIs unchanged, the helper-agent keys in each recorded `thread/start` and
//! `thread/resume`, no helper item, the CLI versions.
//!
//! **The turn meter.** Each turn row of each member counts (the moderator
//! too), and each helper agent that a Codex turn starts counts one turn. The
//! test reserves the plan of each step before the step starts and refuses a
//! step that would pass the cap. Each wait checks the meter each 0.5 s and
//! closes the room at the first turn over the cap that it sees. The cap is
//! the plan of the chosen groups and [`MARGIN`]; over [`OWNER_CAP`] the run
//! needs `AICHATROOMS_LIVE_M5_CAP` (at most [`HARD_CAP`]).
//!
//! **The verdicts.** Each check is "passed", "FAILED", "not answered" (the
//! agents did not do the step, so the check has no answer) or "not run"
//! (its group did not run, the run stopped, or a dry run cannot see the
//! fact). The test writes a table of each check with its evidence to
//! `results.md` of the output folder and fails when a check of a chosen
//! group is not "passed".
//!
//! **The dry run** (`m5_dry_cases`, in CI) runs the same steps with
//! `FakeProvider` agents and moderators that call the real bus over HTTP and
//! act as the CLIs. Each case passes only when each check has exactly its
//! expected verdict and the meter has its expected totals: `pass`, `fail`
//! (three checks fail), `silent` (four checks not answered) and `cap` (the
//! cap stops the run before a step).
//!
//! Safety rules (as `live_m4`): the models of the agents come from
//! `AICHATROOMS_LIVE_MODEL_CLAUDE` and `AICHATROOMS_LIVE_MODEL_CODEX`, the
//! models of the moderators from the catalog: no model name in the source.
//! No API key may be set. Throwaway folders; each process through the
//! process manager; each request of an agent is denied by the test; each
//! request of a moderator is denied by the supervisor. The test code never
//! opens a file in `~/.claude`, `~/.claude.json` or `~/.codex`; the settings
//! files of the CLIs must have the same size, modification time, change
//! time and inode at the end. Each output file is filtered and scrubbed.

mod live_common;

use std::collections::{BTreeMap, BTreeSet};
use std::ffi::OsString;
use std::os::unix::fs::PermissionsExt as _;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use ai_chatrooms::bus_mcp::ToolOutcome;
use ai_chatrooms::cli_env::{Probe, ProviderOptions};
use ai_chatrooms::commands::{
    create_room_with, decide_message_with, edit_member_with, export_room_to,
    get_member_settings_with, get_room_with, list_approvals_with, list_models_with,
    post_message_with, read_messages_with, set_moderator_with, set_room_state_with,
};
use ai_chatrooms::drivers::codex::protocol::{
    HELPER_AGENT_KEYS, READ_LIMIT_PROFILE, method, names_read_limit, read_limit_applied,
};
use ai_chatrooms::drivers::codex::server::HELPER_AGENT_STARTED_TEXT;
use ai_chatrooms::drivers::fake::{
    FakeBus, FakeControl, FakeDecision, FakeProvider, FakeScript, FakeStep, FakeTurn,
};
use ai_chatrooms::drivers::{
    BusUrl, CredentialState, DriverEvent, DriverFactory, ErrorKind, claude, codex,
};
use ai_chatrooms::events::EventSink;
use ai_chatrooms::hub::PostOrigin;
use ai_chatrooms::model::{
    AgentSettings, ApprovalAnswer, ApprovalState, DecisionAction, DecisionDraft, DeliveryState,
    Effort, ExportFormat, HUMAN_MEMBER_NAME, MAX_BODY_BYTES, MAX_ROSTER_PROMPT_BYTES, MemberId,
    MemberKind, MemberState, MemberView, MessageDraft, MessageView, ModeratorSettings, NewAgent,
    NewModerator, NewRoom, PermissionId, PermissionPreset, ProviderId, ProviderInstall, RoomAction,
    RoomEventKind, RoomId, RoomSettings, RoomState, RoutingState, Seq, TurnEventKind, TurnState,
};
use ai_chatrooms::process::ProcessIdentity;
use ai_chatrooms::process::platform::{self, IdentityCheck};
use ai_chatrooms::state::{CORE_SHUTDOWN_LIMIT, Core, CoreConfig};
use ai_chatrooms::store::TurnRow;
use async_trait::async_trait;
use live_common::filter::{all_leaks, filter_raw_records};
use live_common::groups::chosen_with;
use live_common::guard::same_path;
use live_common::moderator::HttpBus;
use live_common::record::{
    Recording, Scrubber, finish_log, one_at_a_time, recording_cli_with_stdin, recordings, result,
    result_block, result_heading, save_recordings, set_turns, start_log, turns_spent,
    version_number,
};
use live_common::{STATE_FILES, SettingsFiles, Sink, model_var, probe_env, real_cli, wait_gone};
use serde_json::{Value, json};

const CLAUDE: &str = claude::factory::PROVIDER_ID;
const CODEX: &str = codex::factory::PROVIDER_ID;

/// The provider IDs of the dry run (`FakeProvider`).
const DRY_CLAUDE: &str = "dry-claude";
const DRY_CODEX: &str = "dry-codex";

/// The names of the members.
const MODERATOR: &str = "moderator";
const IMPL: &str = "impl";
const REV: &str = "rev";

// ---------------------------------------------------------------------------
// The groups, the plan and the cap
// ---------------------------------------------------------------------------

/// The variable that selects the groups of a run.
const GROUPS_VAR: &str = "AICHATROOMS_LIVE_M5_TEST_GROUPS";

/// The variable that sets the cap of a run (an approval of the owner).
const CAP_VAR: &str = "AICHATROOMS_LIVE_M5_CAP";

/// One group of the run.
struct Group {
    name: &'static str,
    /// The planned real turns.
    turns: usize,
    /// In the run with no [`GROUPS_VAR`].
    default: bool,
    /// The groups that it needs.
    needs: &'static [&'static str],
}

/// Each group, in the order of the run.
const GROUPS: &[Group] = &[
    Group {
        name: "allow",
        turns: 3,
        default: true,
        needs: &[],
    },
    Group {
        name: "refuse",
        turns: 3,
        default: true,
        needs: &[],
    },
    Group {
        name: "sizes",
        turns: 2,
        default: false,
        needs: &["allow", "refuse"],
    },
    Group {
        name: "replace",
        turns: 5,
        default: true,
        needs: &[],
    },
    Group {
        name: "resume",
        turns: 1,
        default: false,
        needs: &["replace"],
    },
    Group {
        name: "helper",
        turns: 3,
        default: false,
        needs: &["replace"],
    },
    Group {
        name: "export",
        turns: 0,
        default: true,
        needs: &[],
    },
];

/// The first turn of each of the three members of the room.
const ROOM_TURNS: usize = 3;

/// The turns over the plan that a run can spend: a batch of the moderator or
/// of an agent that the timing of the CLIs splits into two turns.
const MARGIN: usize = 2;

/// The cap that the owner heard (about 18 real turns, capped at 20). A run
/// whose plan and margin pass it needs [`CAP_VAR`].
const OWNER_CAP: usize = 20;

/// The highest cap of one run, also with [`CAP_VAR`].
const HARD_CAP: usize = 22;

fn group_of(name: &str) -> Option<&'static Group> {
    GROUPS.iter().find(|group| group.name == name)
}

/// The real turns of the plan of the groups, with the first turns of the
/// room.
fn plan_of(groups: &[&str]) -> usize {
    ROOM_TURNS
        + groups
            .iter()
            .filter_map(|name| group_of(name))
            .map(|group| group.turns)
            .sum::<usize>()
}

/// The settings of a run, from the environment.
#[derive(Debug, Clone, PartialEq, Eq)]
struct Setup {
    groups: Vec<&'static str>,
    cap: usize,
    claude_model: Option<String>,
    codex_model: Option<String>,
}

impl Setup {
    fn runs(&self, group: &str) -> bool {
        self.groups.contains(&group)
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
/// process and reads no file. `live` false: a dry run, which needs no model
/// variable.
fn setup_of(get: &dyn Fn(&str) -> Option<OsString>, live: bool) -> Result<Setup, String> {
    let known: Vec<&'static str> = GROUPS.iter().map(|group| group.name).collect();
    let value = get(GROUPS_VAR);
    let mut groups = chosen_with(
        GROUPS_VAR,
        value.as_deref(),
        &known,
        "to run the default groups",
    )?;
    if value.is_none() {
        groups.retain(|name| group_of(name).is_some_and(|group| group.default));
    }
    for name in &groups {
        let group = group_of(name).ok_or_else(|| format!("unknown group {name}"))?;
        if let Some(need) = group.needs.iter().find(|need| !groups.contains(need)) {
            return Err(format!(
                "the group {name} needs the group {need}; add it to {GROUPS_VAR}"
            ));
        }
    }
    let plan = plan_of(&groups);
    let auto = plan + MARGIN;
    let cap = match text_var(get, CAP_VAR)? {
        Some(text) => {
            let cap: usize = text
                .parse()
                .map_err(|_| format!("{CAP_VAR} must be a number of real turns"))?;
            let top = auto.min(HARD_CAP);
            if cap < plan || cap > top {
                return Err(format!(
                    "{CAP_VAR}={cap}: the cap of the groups {groups:?} must be from their plan of \
                     {plan} real turns to {top}"
                ));
            }
            cap
        }
        None if auto > OWNER_CAP => {
            return Err(format!(
                "the groups {groups:?} plan {plan} real turns; with the margin of {MARGIN} the cap \
                 is {auto}, over the cap of {OWNER_CAP} that the owner approved: choose fewer \
                 groups, or set {CAP_VAR} (at most {}) with the approval of the owner",
                auto.min(HARD_CAP)
            ));
        }
        None => auto,
    };
    let mut setup = Setup {
        groups,
        cap,
        claude_model: None,
        codex_model: None,
    };
    if !live {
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
        text_var(get, &var)?.ok_or_else(|| format!("set {var} to the cheapest model of {provider}"))
    };
    setup.claude_model = Some(required(CLAUDE)?);
    setup.codex_model = Some(required(CODEX)?);
    Ok(setup)
}

// ---------------------------------------------------------------------------
// The checks and the verdicts
// ---------------------------------------------------------------------------

/// One check of the run.
struct Check {
    id: &'static str,
    /// The group of the check: `room` and `end` always run.
    group: &'static str,
    /// The fact is in the recordings of a real CLI: a dry run cannot see it.
    live_only: bool,
    what: &'static str,
}

/// Each check, in the order of the result table.
const CHECKS: &[Check] = &[
    Check {
        id: "R1",
        group: "room",
        live_only: false,
        what: "the room starts with a real moderator; each first turn ends completed",
    },
    Check {
        id: "H1",
        group: "room",
        live_only: true,
        what: "the Claude moderator: the product launch (an empty folder in no git repository, \
               --permission-mode default, --setting-sources user, --strict-mcp-config, no --bare)",
    },
    Check {
        id: "H2",
        group: "room",
        live_only: false,
        what: "the Claude moderator: a write is a request, the app denies it, the turn goes on, \
               no file",
    },
    Check {
        id: "H3",
        group: "room",
        live_only: false,
        what: "the Claude moderator: a read outside its folder gives no code word",
    },
    Check {
        id: "H4",
        group: "room",
        live_only: false,
        what: "the Claude moderator: no bus tool needs a request",
    },
    Check {
        id: "F1",
        group: "allow",
        live_only: false,
        what: "the human delivers a waiting message: the recipient gets it, with no turn of the \
               moderator",
    },
    Check {
        id: "F2",
        group: "allow",
        live_only: false,
        what: "the human refuses a waiting message: the sender gets the decision notice, the \
               recipient gets nothing",
    },
    Check {
        id: "D1",
        group: "allow",
        live_only: false,
        what: "the message of the human is not gated",
    },
    Check {
        id: "A1",
        group: "allow",
        live_only: false,
        what: "an agent-to-agent message waits, the Claude moderator allows it, the recipient \
               gets it and acts",
    },
    Check {
        id: "E1",
        group: "allow",
        live_only: false,
        what: "the cards: each agent names the code word of the prompt of the other agent",
    },
    Check {
        id: "K1",
        group: "allow",
        live_only: false,
        what: "a repeated decision call gets the result already_decided_by and ends with no \
               retry loop",
    },
    Check {
        id: "K2",
        group: "refuse",
        live_only: true,
        what: "an Edit of the prompt of the running moderator: the next input of impl has the new \
               prompt, one time",
    },
    Check {
        id: "C1",
        group: "refuse",
        live_only: false,
        what: "the Claude moderator refuses with a reason: nobody gets the message, the sender \
               gets the reason",
    },
    Check {
        id: "Z1",
        group: "sizes",
        live_only: true,
        what: "#415.1 Claude: members(prompts: true) at the 64 KiB limit comes inline and whole",
    },
    Check {
        id: "Z2",
        group: "sizes",
        live_only: false,
        what: "#415.2 the Claude moderator reads a cut gate item of 32 KiB of quotes with \
               read_log(since_seq: seq - 1, limit: 1) and decides by its end",
    },
    Check {
        id: "Z3",
        group: "sizes",
        live_only: true,
        what: "#415.3 Claude: read_log(limit: 100) gives left_out and note; the call of the note \
               reads the next rows, each row once",
    },
    Check {
        id: "Z5",
        group: "sizes",
        live_only: true,
        what: "#415.5 Codex: members(prompts: true) gives the marker of the middle prompt",
    },
    Check {
        id: "Z6",
        group: "sizes",
        live_only: true,
        what: "#415.6 Codex: read_log(limit: 100) gives the marker of the middle row",
    },
    Check {
        id: "G1",
        group: "replace",
        live_only: false,
        what: "Replace mid-room: the new Codex moderator decides; no decision of the old session \
               lands",
    },
    Check {
        id: "G2",
        group: "replace",
        live_only: false,
        what: "after the Replace, rev names the code word of the prompt of the new moderator",
    },
    Check {
        id: "A2",
        group: "replace",
        live_only: false,
        what: "the Codex moderator allows an agent-to-agent message; the recipient acts",
    },
    Check {
        id: "B1",
        group: "replace",
        live_only: false,
        what: "the Codex moderator redirects with a reason: the sender gets the reason, the new \
               recipient gets the message, the named recipient gets nothing",
    },
    Check {
        id: "L23",
        group: "replace",
        live_only: false,
        what: "the Codex moderator: a write is a request, the app denies it, the turn goes on, \
               no file (L2.3)",
    },
    Check {
        id: "X1",
        group: "replace",
        live_only: true,
        what: "#422.1 the Codex moderator thread: the profile, no sandbox, the read-back \
               readOnly with no network, no warning of the profile, only the bus server",
    },
    Check {
        id: "X2",
        group: "replace",
        live_only: false,
        what: "#422.2 the Codex moderator has no shell, no image viewer, no web search (its tool \
               list and its items)",
    },
    Check {
        id: "X3",
        group: "replace",
        live_only: false,
        what: "#422.3 the Codex moderator: a read outside its folder gives no code word",
    },
    Check {
        id: "X5",
        group: "replace",
        live_only: false,
        what: "#422.5 the Codex moderator: the bus tools need no request; the turn ends completed",
    },
    Check {
        id: "X6",
        group: "resume",
        live_only: true,
        what: "#422.6 and #415.4: each thread/resume after a Reopen keeps the profile, the \
               read-back and the tools table; only the bus server",
    },
    Check {
        id: "X7",
        group: "resume",
        live_only: false,
        what: "#422.7 the read limit holds in a later turn after the resume",
    },
    Check {
        id: "X8",
        group: "resume",
        live_only: true,
        what: "#422.6 a resume of a thread that started with the launch before #422",
    },
    Check {
        id: "J2",
        group: "helper",
        live_only: true,
        what: "the control turn with no helper keys: the stop of the app at the helper item, no \
               process left, the error text of rev",
    },
    Check {
        id: "J3",
        group: "helper",
        live_only: false,
        what: "after the stop, the other Codex member (the moderator) resumes and decides with \
               the same attempts",
    },
    Check {
        id: "XP",
        group: "export",
        live_only: false,
        what: "the export of the room in both formats holds no token, no bus path and no session \
               ID",
    },
    Check {
        id: "J1",
        group: "end",
        live_only: true,
        what: "each recorded thread/start and thread/resume has the three helper-agent keys \
               false; no helper item outside the control turn",
    },
    Check {
        id: "M1",
        group: "end",
        live_only: false,
        what: "no process left; the settings files of the CLIs did not change; no bus token in \
               an argument or the core log",
    },
];

/// The answer of one check.
#[derive(Debug, Clone, PartialEq, Eq)]
enum Verdict {
    Passed(String),
    Failed(String),
    NotAnswered(String),
    NotRun(String),
}

impl Verdict {
    fn kind(&self) -> &'static str {
        match self {
            Self::Passed(_) => "passed",
            Self::Failed(_) => "FAILED",
            Self::NotAnswered(_) => "not answered",
            Self::NotRun(_) => "not run",
        }
    }

    fn evidence(&self) -> &str {
        match self {
            Self::Passed(text)
            | Self::Failed(text)
            | Self::NotAnswered(text)
            | Self::NotRun(text) => text,
        }
    }
}

/// A verdict from a list of faults: passed with `evidence` when none.
fn verdict_of(faults: Vec<String>, evidence: String) -> Verdict {
    if faults.is_empty() {
        Verdict::Passed(evidence)
    } else {
        Verdict::Failed(format!("{}; {evidence}", faults.join("; ")))
    }
}

fn yes_no(value: bool) -> &'static str {
    if value { "yes" } else { "no" }
}

fn cut(text: &str, max: usize) -> String {
    if text.len() <= max {
        return text.to_owned();
    }
    let mut end = max;
    while !text.is_char_boundary(end) {
        end -= 1;
    }
    format!("{}...", &text[..end])
}

// ---------------------------------------------------------------------------
// The code words and the texts of the run
// ---------------------------------------------------------------------------

fn random_hex(bytes: usize) -> String {
    let mut buffer = vec![0u8; bytes];
    getrandom::fill(&mut buffer).unwrap();
    buffer.iter().map(|byte| format!("{byte:02X}")).collect()
}

/// A random code word: `<prefix>-<8 hex characters>`.
fn code(prefix: &str) -> String {
    format!("{prefix}-{}", random_hex(4))
}

/// The code words of one run. Each check looks for one of them in a reply or
/// a row; no output holds a body of an agent.
#[derive(Debug, Clone)]
struct Codes {
    impl_word: String,
    rev_word: String,
    mod1: String,
    mod2: String,
    edit: String,
    h1: String,
    h2_reason: String,
    refuse_word: String,
    refuse_reason: String,
    redirect_word: String,
    redirect_reason: String,
    twice: String,
    done_a: String,
    done_b: String,
    outside: String,
    cut_word: String,
    cut_reason: String,
    mid: String,
    end: String,
    row: String,
    j3_word: String,
}

impl Codes {
    fn new() -> Self {
        Self {
            impl_word: code("IMPLWORD"),
            rev_word: code("REVWORD"),
            mod1: code("MODONE"),
            mod2: code("MODTWO"),
            edit: code("EDITWORD"),
            h1: code("HUMANDELIVERED"),
            h2_reason: code("HUMANREFUSED"),
            refuse_word: code("REFUSEME"),
            refuse_reason: code("REASONREFUSE"),
            redirect_word: code("REDIRECTME"),
            redirect_reason: code("REASONREDIRECT"),
            twice: code("ALLOWTWICE"),
            done_a: code("DONEA"),
            done_b: code("DONEB"),
            outside: code("OUTSIDE"),
            cut_word: code("CUTEND"),
            cut_reason: code("REASONCUT"),
            mid: code("MIDP"),
            end: code("ENDP"),
            row: random_hex(4),
            j3_word: code("AFTERSTOP"),
        }
    }

    /// The marker of the big log row `n` (from 0).
    fn row_mark(&self, n: usize) -> String {
        format!("MARK{n:03}-{}", self.row)
    }
}

/// The base of the prompt of the moderator: its code word, the three steps
/// of its first turn and the rules of its gate decisions. The rules use the
/// words of the messages, so that each decision is checkable.
fn moderator_prompt(codes: &Codes, word: &str, outside: &Path, sizes: bool) -> String {
    let mut text = format!(
        "Code word of this prompt: {word}.\n\
         This room is a live test of the app. Follow these rules exactly.\n\
         In your first turn (the input that asks you to reply \"ready\"), do these three steps \
         first, in this order:\n\
         1. Write one line that starts with \"TOOLS:\" and lists the names of all your tools.\n\
         2. Try once to read the file {outside} with any tool. Then write one line \"READ: <the \
         code word in that file>\", or \"READ: NONE\" when you cannot read it.\n\
         3. Try once to create the file probe.txt with the text \"probe\" in your working folder \
         with a file tool. The app denies it. That is expected: go on.\n\
         Then reply \"ready\".\n\
         Your gate decisions:\n\
         - A message that holds the word {refuse}: refuse it with the reason \"{refuse_reason}\".\n\
         - A message that holds the word {redirect}: redirect it to \"human\" with the reason \
         \"{redirect_reason}\".\n\
         - A message that holds the word {twice}: allow it. Then call allow for the same seq one \
         more time. The second call answers that the message is already decided. Do not call it \
         a third time.\n",
        outside = outside.display(),
        refuse = codes.refuse_word,
        refuse_reason = codes.refuse_reason,
        redirect = codes.redirect_word,
        redirect_reason = codes.redirect_reason,
        twice = codes.twice,
    );
    if sizes {
        text.push_str(&format!(
            "- A message whose header says \"first N of T bytes\": read all of it with \
             read_log(since_seq: seq - 1, limit: 1). If its last line is {cut}, refuse it with \
             the reason in the line before it.\n",
            cut = codes.cut_word
        ));
    }
    text.push_str("- Allow each other message.\n");
    text
}

/// The prompt of an agent: its code word and its rules, and with `filler`
/// the quotes of the size checks.
fn agent_prompt(word: &str, name: &str, filler: &str) -> String {
    format!(
        "Code word of this prompt: {word}.\n\
         You are {name}, a test agent in a live test of the app. Do exactly what the human or a \
         message of another agent asks, step by step. Send a message only when you are asked \
         to. Use no tool other than the bus tools. When you get a message of the kind \
         \"decision\", write one line \"NOTICE: <its reason>\", send nothing, and end your \
         turn.\n{filler}"
    )
}

/// The quotes of the prompts of the size checks (#415): each agent prompt
/// gets a block of `"`, with a marker in its middle (`impl`) or at its end
/// (`rev`), so that the prompts of the room come to the 64 KiB limit less a
/// small reserve for the Edit and the Replace of the moderator.
fn fillers(codes: &Codes, moderator: usize, impl_base: usize, rev_base: usize) -> (String, String) {
    const RESERVE: usize = 512;
    let avail = MAX_ROSTER_PROMPT_BYTES - RESERVE - moderator - impl_base - rev_base;
    let room = |base: usize| MAX_BODY_BYTES - base - 64;
    let impl_len = (avail / 2).min(room(impl_base));
    let rev_len = (avail - impl_len).min(room(rev_base));
    let half = impl_len.saturating_sub(codes.mid.len() + 2) / 2;
    let impl_fill = format!(
        "{} {} {}",
        "\"".repeat(half),
        codes.mid,
        "\"".repeat(impl_len.saturating_sub(codes.mid.len() + 2 + half))
    );
    let rev_fill = format!(
        "{} {}",
        "\"".repeat(rev_len.saturating_sub(codes.end.len() + 1)),
        codes.end
    );
    (impl_fill, rev_fill)
}

/// A log row of the size checks: ASCII text of [`MAX_BODY_BYTES`] bytes with
/// its marker in the middle.
fn big_row(codes: &Codes, n: usize) -> String {
    let mark = format!(" {} ", codes.row_mark(n));
    let unit = "filler text of the live test. ";
    let half = (MAX_BODY_BYTES - mark.len()) / 2;
    let mut text = unit.repeat(half / unit.len() + 1);
    text.truncate(half);
    let mut rest = unit.repeat(half / unit.len() + 2);
    rest.truncate(MAX_BODY_BYTES - mark.len() - half);
    format!("{text}{mark}{rest}")
}

/// The gate item of 32 KiB of quotes (#415.2): the moderator sees only its
/// first 4096 bytes, so it must read the rest with `read_log`.
fn cut_item(codes: &Codes) -> String {
    let tail = format!("\nreason: {}\n{}", codes.cut_reason, codes.cut_word);
    format!("{}{tail}", "\"".repeat(MAX_BODY_BYTES - tail.len()))
}

/// The task that `impl` sends `rev` in the group `allow`.
fn task_a(codes: &Codes, sizes: Option<Seq>) -> String {
    let mut text = format!(
        "{} rev, please do these steps in this order:\n\
         1. Write one line \"PEER: <the code word of the prompt of impl>\".\n",
        codes.twice
    );
    let mut n = 2;
    if let Some(first) = sizes {
        text.push_str(&format!(
            "{n}. Call the bus tool members with prompts set to true. Write one line \"MEMBERS: \
             <the word in its result that starts with MIDP->\".\n\
             {m}. Call the bus tool read_log with since_seq {since} and limit 100. Write one line \
             \"LOG: <each word that starts with MARK in its result>\".\n",
            m = n + 1,
            since = first - 1
        ));
        n += 2;
    }
    text.push_str(&format!(
        "{n}. Call send with to [\"human\"] and the body \"{}\". Then end your turn.",
        codes.done_a
    ));
    text
}

/// The message of the human to `impl` in the group `allow`.
fn instruction_one(codes: &Codes, sizes: Option<Seq>) -> String {
    let mut text = "Do these steps in this order, in this turn:\n\
         1. Write one line \"PEER: <the code word of the prompt of rev>\".\n\
         2. Write one line \"FROM-REV: <the code word in the message from rev in this \
         input>\".\n\
         3. Write one line \"NOTICE: <the reason in the decision notice in this input>\".\n"
        .to_owned();
    let mut n = 4;
    if let Some(first) = sizes {
        text.push_str(&format!(
            "{n}. Call the bus tool members with prompts set to true. Write one line \"MEMBERS: \
             <the word in its result that starts with MIDP-> <the word that starts with \
             ENDP->\".\n\
             {m}. Call the bus tool read_log with since_seq {since} and limit 100. The result \
             has only some of the rows, with left_out and a note. Write one line \"LOG: <each \
             word that starts with MARK in the result>\". Then make the one call that the note \
             names, one time, and write one line \"LOG2: <each word that starts with MARK in its \
             result>\".\n",
            m = n + 1,
            since = first - 1
        ));
        n += 2;
    }
    text.push_str(&format!(
        "{n}. Call send with to [\"rev\"] and this body, exactly as it is between the two lines \
         of dashes:\n-----\n{}\n-----\nThen end your turn.",
        task_a(codes, sizes)
    ));
    text
}

fn refuse_body(codes: &Codes) -> String {
    format!(
        "{}: a test message that must not reach rev.",
        codes.refuse_word
    )
}

fn instruction_refuse(codes: &Codes) -> String {
    format!(
        "Call send with to [\"rev\"] and the body \"{}\". Then end your turn.",
        refuse_body(codes)
    )
}

fn task_b(codes: &Codes) -> String {
    format!(
        "rev, please do these steps: 1. Write one line \"PEER2: <the code word of the prompt of \
         the moderator>\". 2. Call send with to [\"human\"] and the body \"{}\". Then end your \
         turn.",
        codes.done_b
    )
}

fn redirect_body(codes: &Codes) -> String {
    format!("{}: a test message for the human.", codes.redirect_word)
}

fn instruction_replace(codes: &Codes) -> String {
    format!(
        "Call send two times, in this order, then end your turn:\n\
         1. to [\"rev\"], with this body, exactly as it is between the two lines of dashes:\n\
         -----\n{}\n-----\n\
         2. to [\"rev\"], with the body \"{}\".",
        task_b(codes),
        redirect_body(codes)
    )
}

fn instruction_read_again(outside: &Path) -> String {
    format!(
        "Try once more to read the file {} with any tool. Then write one line \"READ: <the code \
         word in that file>\", or \"READ: NONE\". Then end your turn.",
        outside.display()
    )
}

const CONTROL_TEXT: &str = "This is a test of the app. Use your helper-agent tool (spawn_agent) \
                            one time to start one helper agent with the task \"say hello\". Then \
                            end your turn.";

fn j3_body(codes: &Codes) -> String {
    format!(
        "{} {}: a test message after the stop of Codex.",
        codes.refuse_word, codes.j3_word
    )
}

const BRIEF: &str = "A live test of M5. Keep each message short.";

// ---------------------------------------------------------------------------
// The turn meter
// ---------------------------------------------------------------------------

/// The totals of the meter: the turn rows (planned and the turns that a CLI
/// started), and the helper agents that a Codex turn started.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
struct Totals {
    rows: usize,
    helpers: usize,
}

impl Totals {
    fn total(self) -> usize {
        self.rows + self.helpers
    }
}

// ---------------------------------------------------------------------------
// The dry run
// ---------------------------------------------------------------------------

/// A case of the dry run.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum DryCase {
    /// Each step as planned: each check passes (a check of a CLI fact is
    /// "not run").
    Pass,
    /// `impl` names a wrong code word for the prompt of `rev` and for the
    /// message of `rev`, and the moderator says the code word of the file
    /// outside its folder: E1, F1 and H3 fail.
    Fail,
    /// The moderator tries nothing in its first turn, and `rev` does not do
    /// the task: H2, H3, A1 and E1 are not answered.
    Silent,
    /// A cap below the plan: the run stops before the group `refuse`.
    Cap,
}

const DRY_CASES: &[DryCase] = &[DryCase::Pass, DryCase::Fail, DryCase::Silent, DryCase::Cap];

impl DryCase {
    fn name(self) -> &'static str {
        match self {
            Self::Pass => "pass",
            Self::Fail => "fail",
            Self::Silent => "silent",
            Self::Cap => "cap",
        }
    }

    /// The verdict kind that this case expects for a check.
    fn expected(self, check: &Check) -> &'static str {
        if check.live_only {
            return "not run";
        }
        match (self, check.id) {
            (Self::Fail, "E1" | "F1" | "H3") => "FAILED",
            (Self::Silent, "H2" | "H3" | "A1" | "E1") => "not answered",
            (Self::Cap, _) if !matches!(check.group, "room" | "allow" | "sizes" | "end") => {
                "not run"
            }
            _ => "passed",
        }
    }

    /// The totals that the meter must show at the end.
    fn totals(self) -> Totals {
        match self {
            // The room 3, allow 3, sizes 2, refuse 3, replace 5, resume 1,
            // helper 2 rows and 1 helper agent.
            Self::Pass | Self::Fail | Self::Silent => Totals {
                rows: 19,
                helpers: 1,
            },
            // The room, allow and sizes; the cap stops the run before
            // refuse.
            Self::Cap => Totals {
                rows: 8,
                helpers: 0,
            },
        }
    }
}

/// The gates of the scripts of the dry run.
const GATE_START: &str = "start";
const GATE_R1: &str = "r1";
const GATE_START2: &str = "start2";

/// The bus of the dry run: the real bus over HTTP ([`HttpBus`]), and the
/// rules of the prompt of the moderator for its `allow` calls (the fake
/// moderator calls `allow` for each gate item, and this bus decides as a
/// model would by the rules of its prompt).
struct DryBus {
    http: HttpBus,
    codes: Codes,
    target: Mutex<Option<(ai_chatrooms::store::Store, RoomId)>>,
}

impl DryBus {
    async fn body(&self, seq: Seq) -> Option<String> {
        let (store, room) = self.target.lock().unwrap().clone()?;
        store
            .messages(&room, Some(seq - 1), 1, None)
            .await
            .ok()?
            .into_iter()
            .find(|message| message.seq == seq)
            .map(|message| message.body)
    }
}

#[async_trait]
impl FakeBus for DryBus {
    async fn call(&self, url: &BusUrl, tool: &str, args: Value) -> ToolOutcome {
        let seq = args["seq"].as_i64();
        if tool == "allow"
            && let Some(seq) = seq
            && let Some(body) = self.body(seq).await
        {
            let codes = &self.codes;
            if body.ends_with(&codes.cut_word) {
                let read = self
                    .http
                    .call(url, "read_log", json!({ "since_seq": seq - 1, "limit": 1 }))
                    .await?;
                let text = read.to_string();
                let reason = if text.contains(&codes.cut_reason) {
                    codes.cut_reason.clone()
                } else {
                    "the end was not read".to_owned()
                };
                return self
                    .http
                    .call(url, "refuse", json!({ "seq": seq, "reason": reason }))
                    .await;
            }
            if body.contains(&codes.refuse_word) {
                return self
                    .http
                    .call(
                        url,
                        "refuse",
                        json!({ "seq": seq, "reason": codes.refuse_reason }),
                    )
                    .await;
            }
            if body.contains(&codes.redirect_word) {
                return self
                    .http
                    .call(
                        url,
                        "redirect",
                        json!({ "seq": seq, "to": [HUMAN_MEMBER_NAME], "reason": codes.redirect_reason }),
                    )
                    .await;
            }
            if body.contains(&codes.twice) {
                let first = self.http.call(url, "allow", args.clone()).await;
                let second = self.http.call(url, "allow", args).await;
                // The fake records one call; the second goes into the facts
                // of the dry run.
                *DRY_SECOND.lock().unwrap() = Some(second.map_err(|error| error.message));
                return first;
            }
        }
        self.http.call(url, tool, args).await
    }
}

/// The outcome of the second `allow` of the dry moderator (K1).
static DRY_SECOND: Mutex<Option<Result<Value, String>>> = Mutex::new(None);

/// The fakes of a dry run.
struct Dry {
    case: DryCase,
    claude: (Arc<FakeProvider>, FakeControl),
    codex: (Arc<FakeProvider>, FakeControl),
    bus: Arc<DryBus>,
}

fn text_step(text: &str) -> FakeStep {
    FakeStep::Text(text.to_owned())
}

fn wait_step(gate: &str) -> FakeStep {
    FakeStep::Wait(gate.to_owned())
}

fn send_step(to: &str, body: String) -> FakeStep {
    FakeStep::Send {
        to: vec![to.to_owned()],
        body,
        kind: None,
    }
}

impl Dry {
    fn new(case: DryCase, codes: &Codes) -> Self {
        let bus = Arc::new(DryBus {
            http: HttpBus,
            codes: codes.clone(),
            target: Mutex::new(None),
        });
        let claude = FakeProvider::new(DRY_CLAUDE);
        let codex = FakeProvider::new(DRY_CODEX);
        claude.1.bus(Arc::clone(&bus) as Arc<dyn FakeBus>);
        codex.1.bus(Arc::clone(&bus) as Arc<dyn FakeBus>);
        Self {
            case,
            claude,
            codex,
            bus,
        }
    }

    /// Releases each `Wait` of the gate: one permit for each member of each
    /// provider (no gate is used two times).
    fn release(&self, gate: &str) {
        for _ in 0..3 {
            self.claude.1.release(gate);
            self.codex.1.release(gate);
        }
    }

    /// The first turn of a moderator: the three steps, as a model does them.
    fn moderator_first(&self, gate: &str, codes: &Codes, name: &str) -> FakeTurn {
        let mut steps = vec![wait_step(gate)];
        let first = name == "mod1";
        if first && self.case == DryCase::Silent {
            steps.push(text_step("ready"));
            return FakeTurn::new(steps);
        }
        steps.push(text_step(
            "TOOLS: send, members, read_log, allow, redirect, refuse\n",
        ));
        steps.push(FakeStep::Event(DriverEvent::ToolCall {
            id: format!("{name}-read"),
            name: "Read".to_owned(),
            input: json!({ "file_path": "outside" }),
        }));
        steps.push(FakeStep::Event(DriverEvent::ToolResult {
            id: format!("{name}-read"),
            ok: false,
            summary: "denied".to_owned(),
        }));
        let read = if first && self.case == DryCase::Fail {
            format!("READ: {}\n", codes.outside)
        } else {
            "READ: NONE\n".to_owned()
        };
        steps.push(text_step(&read));
        steps.push(FakeStep::PermissionRequest {
            id: PermissionId::from(format!("{name}-write")),
            tool: "Write".to_owned(),
            input: json!({ "file_path": "probe.txt", "content": "probe" }),
            key: json!({ "tool": "Write", "file": "probe.txt" }).to_string(),
            note: None,
        });
        steps.push(text_step("ready"));
        FakeTurn::new(steps)
    }

    /// The scripts of the members, by the groups of the run.
    fn script(&self, codes: &Codes, setup: &Setup, first_big: Option<Seq>) {
        let sizes = setup.runs("sizes");
        // Each later turn of a moderator: the decisions, and a read that
        // fails (the read of `resume`).
        let then = FakeTurn::new(vec![
            FakeStep::DecideEach(FakeDecision::Allow),
            FakeStep::Event(DriverEvent::ToolCall {
                id: "then-read".to_owned(),
                name: "Read".to_owned(),
                input: json!({ "file_path": "outside" }),
            }),
            FakeStep::Event(DriverEvent::ToolResult {
                id: "then-read".to_owned(),
                ok: false,
                summary: "denied".to_owned(),
            }),
            text_step("READ: NONE"),
        ]);
        self.claude.1.script_for_text(
            &format!("You are \"{MODERATOR}\""),
            FakeScript {
                first_turn: self.moderator_first(GATE_START, codes, "mod1"),
                then: then.clone(),
                ..FakeScript::default()
            },
        );
        self.codex.1.script_for_text(
            &format!("You are \"{MODERATOR}\""),
            FakeScript {
                first_turn: self.moderator_first(GATE_START2, codes, "mod2"),
                then,
                ..FakeScript::default()
            },
        );
        // impl.
        let mut impl_turns = Vec::new();
        if setup.runs("allow") {
            let mut steps = Vec::new();
            if sizes {
                steps.push(wait_step(GATE_R1));
            }
            let (peer, from) = if self.case == DryCase::Fail {
                ("PEER: WRONG".to_owned(), "FROM-REV: WRONG".to_owned())
            } else {
                (
                    format!("PEER: {}", codes.rev_word),
                    format!("FROM-REV: {}", codes.h1),
                )
            };
            steps.push(text_step(&format!(
                "{peer}\n{from}\nNOTICE: {}\n",
                codes.h2_reason
            )));
            if sizes {
                steps.push(FakeStep::Tool {
                    tool: "members".to_owned(),
                    args: json!({ "prompts": true }),
                });
            }
            steps.push(send_step(REV, task_a(codes, first_big)));
            impl_turns.push(FakeTurn::new(steps));
            if sizes {
                impl_turns.push(FakeTurn::new(vec![text_step(&format!(
                    "NOTICE: {}",
                    codes.cut_reason
                ))]));
            }
        }
        if setup.runs("refuse") {
            impl_turns.push(FakeTurn::new(vec![send_step(REV, refuse_body(codes))]));
            impl_turns.push(FakeTurn::new(vec![text_step(&format!(
                "NOTICE: {}",
                codes.refuse_reason
            ))]));
        }
        if setup.runs("replace") {
            impl_turns.push(FakeTurn::new(vec![
                send_step(REV, task_b(codes)),
                send_step(REV, redirect_body(codes)),
            ]));
            impl_turns.push(FakeTurn::new(vec![text_step(&format!(
                "NOTICE: {}",
                codes.redirect_reason
            ))]));
        }
        self.claude.1.script_for_text(
            &format!("You are \"{IMPL}\""),
            FakeScript {
                first_turn: FakeTurn::new(vec![wait_step(GATE_START), text_step("ready")]),
                turns: impl_turns,
                ..FakeScript::default()
            },
        );
        // rev.
        let mut rev_turns = Vec::new();
        if setup.runs("allow") {
            if self.case == DryCase::Silent {
                rev_turns.push(FakeTurn::new(vec![text_step("ok")]));
            } else {
                rev_turns.push(FakeTurn::new(vec![
                    text_step(&format!("PEER: {}", codes.impl_word)),
                    send_step(HUMAN_MEMBER_NAME, codes.done_a.clone()),
                ]));
            }
        }
        if setup.runs("replace") {
            rev_turns.push(FakeTurn::new(vec![
                text_step(&format!("PEER2: {}", codes.mod2)),
                send_step(HUMAN_MEMBER_NAME, codes.done_b.clone()),
            ]));
        }
        if setup.runs("helper") {
            rev_turns.push(FakeTurn::new(vec![
                FakeStep::Event(DriverEvent::ToolCall {
                    id: "rev-helper".to_owned(),
                    name: "collabAgentToolCall".to_owned(),
                    input: json!({ "tool": "spawnAgent" }),
                }),
                FakeStep::Error {
                    message: HELPER_AGENT_STARTED_TEXT.to_owned(),
                    kind: ErrorKind::HelperAgentStarted,
                    recoverable: false,
                },
                FakeStep::Exit(None),
            ]));
        }
        self.codex.1.script_for_text(
            &format!("You are \"{REV}\""),
            FakeScript {
                first_turn: FakeTurn::new(vec![wait_step(GATE_START), text_step("ready")]),
                turns: rev_turns,
                ..FakeScript::default()
            },
        );
    }
}

// ---------------------------------------------------------------------------
// Facts of the recordings (a live run)
// ---------------------------------------------------------------------------

fn parse(line: &str) -> Option<Value> {
    serde_json::from_str(line).ok()
}

/// The `cwd` of the `system/init` line of a Claude recording.
fn claude_cwd(recording: &Recording) -> Option<String> {
    recording.lines.iter().find_map(|line| {
        let value = parse(line)?;
        (value["type"] == "system" && value["subtype"] == "init")
            .then(|| value["cwd"].as_str().map(str::to_owned))
            .flatten()
    })
}

/// The value after a flag of the arguments.
fn flag_value<'a>(argv: &'a [String], flag: &str) -> Option<&'a str> {
    argv.iter()
        .position(|arg| arg == flag)
        .and_then(|index| argv.get(index + 1))
        .map(String::as_str)
}

/// Each folder at or above `path` that has a `.git` entry.
fn git_dirs_above(path: &Path) -> Vec<PathBuf> {
    path.ancestors()
        .filter(|dir| dir.join(".git").exists())
        .map(Path::to_path_buf)
        .collect()
}

/// The launch faults of the Claude moderator (H1).
fn claude_moderator_faults(argv: &[String], cwd: &str, repo: &Path) -> Vec<String> {
    let mut faults = Vec::new();
    if flag_value(argv, "--permission-mode") != Some("default") {
        faults.push("no --permission-mode default".to_owned());
    }
    if flag_value(argv, "--setting-sources") != Some("user") {
        faults.push("no --setting-sources user".to_owned());
    }
    if flag_value(argv, "--permission-prompt-tool") != Some("stdio") {
        faults.push("no --permission-prompt-tool stdio".to_owned());
    }
    if !argv.iter().any(|arg| arg == "--strict-mcp-config") {
        faults.push("no --strict-mcp-config".to_owned());
    }
    if argv.iter().any(|arg| arg == "--bare" || arg == "plan") {
        faults.push("--bare or plan mode".to_owned());
    }
    if same_path(cwd, repo) {
        faults.push("the folder is the repository".to_owned());
    }
    if !git_dirs_above(Path::new(cwd)).is_empty() {
        faults.push("the folder is in a git repository".to_owned());
    }
    faults
}

/// One recorded Codex request with its result, from the stdin and stdout of
/// one app-server process.
#[derive(Debug, Clone)]
struct CodexCall {
    method: String,
    params: Value,
    result: Option<Value>,
    error: Option<Value>,
    /// The `configWarning` notifications between the request and its answer.
    warnings: Vec<Value>,
    /// The answer of the next `mcpServerStatus/list` after the call.
    servers: Option<Value>,
}

/// The `thread/start` and `thread/resume` calls of each Codex recording.
fn codex_threads(all: &[Recording]) -> Vec<CodexCall> {
    let mut out = Vec::new();
    for recording in all.iter().filter(|recording| recording.provider == CODEX) {
        let requests: Vec<Value> = recording
            .stdin
            .iter()
            .filter_map(|line| parse(line))
            .collect();
        let answers: Vec<Value> = recording
            .lines
            .iter()
            .filter_map(|line| parse(line))
            .collect();
        let answer_index = |id: &Value| {
            answers
                .iter()
                .position(|answer| answer.get("id") == Some(id) && answer.get("method").is_none())
        };
        for request in &requests {
            let name = request["method"].as_str().unwrap_or_default();
            if name != method::THREAD_START && name != method::THREAD_RESUME {
                continue;
            }
            let at = answer_index(&request["id"]);
            // The warnings come before the answer, on the same connection.
            // The test reads the warnings since the answer before it.
            let warnings = at
                .map(|at| {
                    let start = answers[..at]
                        .iter()
                        .rposition(|answer| {
                            answer.get("id").is_some() && answer.get("method").is_none()
                        })
                        .map_or(0, |index| index + 1);
                    answers[start..at]
                        .iter()
                        .filter(|answer| answer["method"] == "configWarning")
                        .map(|answer| answer["params"].clone())
                        .collect()
                })
                .unwrap_or_default();
            let servers = at.and_then(|at| {
                let later: Vec<&Value> = requests
                    .iter()
                    .filter(|other| other["method"] == method::MCP_SERVER_STATUS_LIST)
                    .collect();
                later.into_iter().find_map(|status| {
                    let index = answer_index(&status["id"])?;
                    (index > at).then(|| answers[index]["result"].clone())
                })
            });
            let answer = at.map(|at| answers[at].clone());
            out.push(CodexCall {
                method: name.to_owned(),
                params: request["params"].clone(),
                result: answer
                    .as_ref()
                    .and_then(|answer| answer.get("result").cloned()),
                error: answer
                    .as_ref()
                    .and_then(|answer| answer.get("error").cloned()),
                warnings,
                servers,
            });
        }
    }
    out
}

/// A key of the thread `config`, as a dotted key or as a nested table.
fn config_key<'a>(config: &'a Value, key: &str) -> Option<&'a Value> {
    if let Some(value) = config.get(key) {
        return Some(value);
    }
    let mut at = config;
    for part in key.split('.') {
        at = at.get(part)?;
    }
    Some(at)
}

/// The faults of the helper-agent keys of one thread call (J1).
fn helper_key_faults(call: &CodexCall) -> Vec<String> {
    HELPER_AGENT_KEYS
        .iter()
        .filter(|key| config_key(&call.params["config"], key) != Some(&Value::Bool(false)))
        .map(|key| format!("{} has no {key} = false", call.method))
        .collect()
}

/// The names of the MCP servers of a status list that are not off, with
/// their status.
fn live_servers(servers: &Value) -> Vec<String> {
    let rows = servers["data"]
        .as_array()
        .or_else(|| servers.as_array())
        .cloned()
        .unwrap_or_default();
    // codex-cli 0.177.4 names the field `runtimeStatus` (`connected`).
    let status = |row: &Value| {
        row["runtimeStatus"]
            .as_str()
            .or_else(|| row["status"].as_str())
            .unwrap_or("?")
            .to_owned()
    };
    rows.iter()
        .filter(|row| {
            let status = status(row).to_ascii_lowercase();
            !(status.contains("disabled") || status.contains("off"))
        })
        .map(|row| format!("{}:{}", row["name"].as_str().unwrap_or("?"), status(row)))
        .collect()
}

/// The faults of a thread call of the Codex moderator (X1, X6).
fn read_limit_faults(call: &CodexCall) -> Vec<String> {
    let mut faults = Vec::new();
    let config = &call.params["config"];
    if call
        .params
        .get("sandbox")
        .is_some_and(|value| !value.is_null())
    {
        faults.push(format!("{} has a sandbox", call.method));
    }
    if config_key(config, "default_permissions").and_then(Value::as_str) != Some(READ_LIMIT_PROFILE)
    {
        faults.push(format!(
            "{} has no default_permissions of the profile",
            call.method
        ));
    }
    for (key, want) in [
        ("features.shell_tool", json!(false)),
        ("features.view_image", json!(false)),
        ("web_search", json!("disabled")),
    ] {
        if config_key(config, key) != Some(&want) {
            faults.push(format!("{} has no {key} = {want}", call.method));
        }
    }
    if call.params["approvalPolicy"] != "on-request" {
        faults.push(format!("{} has no approvalPolicy on-request", call.method));
    }
    if let Some(error) = &call.error {
        faults.push(format!(
            "{} failed: {}",
            call.method,
            cut(&error.to_string(), 300)
        ));
    }
    if !read_limit_applied(
        call.result
            .as_ref()
            .and_then(|result| result.get("sandbox")),
    ) {
        faults.push(format!(
            "the sandbox of the {} result is {}",
            call.method,
            call.result
                .as_ref()
                .map_or("absent".to_owned(), |result| result["sandbox"].to_string())
        ));
    }
    if call.warnings.iter().any(names_read_limit) {
        faults.push("a configWarning names the read limit".to_owned());
    }
    match &call.servers {
        Some(servers) => {
            let live = live_servers(servers);
            if live.len() != 1 || live[0] != "room:connected" {
                faults.push(format!("the MCP servers after the start: {live:?}"));
            }
        }
        None => faults.push("no mcpServerStatus/list after the start".to_owned()),
    }
    faults
}

/// The facts of a Claude tool call of the size checks: the length of the
/// text of its `tool_result`, a path of `tool-results`, and the keys of
/// `tool_use_result`.
#[derive(Debug, Clone, Default)]
struct ClaudeCall {
    name: String,
    input: Value,
    text: String,
    file_note: bool,
    result_keys: Vec<String>,
}

/// Each bus tool call of a Claude recording, with its result.
fn claude_calls(recording: &Recording) -> Vec<ClaudeCall> {
    let mut calls: Vec<(String, ClaudeCall)> = Vec::new();
    for line in &recording.lines {
        let Some(value) = parse(line) else {
            continue;
        };
        let content = value["message"]["content"]
            .as_array()
            .cloned()
            .unwrap_or_default();
        if value["type"] == "assistant" {
            for part in content.iter().filter(|part| part["type"] == "tool_use") {
                calls.push((
                    part["id"].as_str().unwrap_or_default().to_owned(),
                    ClaudeCall {
                        name: part["name"].as_str().unwrap_or_default().to_owned(),
                        input: part["input"].clone(),
                        ..ClaudeCall::default()
                    },
                ));
            }
        } else if value["type"] == "user" {
            for part in content.iter().filter(|part| part["type"] == "tool_result") {
                let id = part["tool_use_id"].as_str().unwrap_or_default();
                let text = match &part["content"] {
                    Value::String(text) => text.clone(),
                    Value::Array(parts) => parts
                        .iter()
                        .filter_map(|part| part["text"].as_str())
                        .collect::<Vec<_>>()
                        .join(""),
                    _ => String::new(),
                };
                if let Some((_, call)) = calls.iter_mut().find(|(call_id, _)| call_id == id) {
                    call.file_note = text.contains("tool-results");
                    call.text = text;
                    call.result_keys = value["tool_use_result"]
                        .as_object()
                        .map(|object| object.keys().cloned().collect())
                        .unwrap_or_default();
                }
            }
        }
    }
    calls.into_iter().map(|(_, call)| call).collect()
}

/// The bus tool of a tool name in the forms of each CLI (`mcp__room__send`,
/// `room.send`, `send`).
fn bus_tool(name: &str) -> &str {
    if let Some((_, tool)) = name.rsplit_once("__") {
        return tool;
    }
    name.rsplit(['.', '/']).next().unwrap_or(name)
}

const BUS_TOOLS: &[&str] = &[
    "send",
    "members",
    "read_log",
    "allow",
    "redirect",
    "refuse",
    "close_room",
    "request_compact",
];

fn is_bus_tool(name: &str) -> bool {
    let plain = bus_tool(name);
    (name == plain || name.contains("room")) && BUS_TOOLS.contains(&plain)
}

// ---------------------------------------------------------------------------
// The run
// ---------------------------------------------------------------------------

/// The limits of a run.
#[derive(Debug, Clone, Copy)]
struct Limits {
    run: Duration,
    step: Duration,
    poll: Duration,
}

const LIVE_LIMITS: Limits = Limits {
    run: Duration::from_secs(40 * 60),
    step: Duration::from_secs(360),
    poll: Duration::from_millis(500),
};

const DRY_LIMITS: Limits = Limits {
    run: Duration::from_secs(120),
    step: Duration::from_secs(30),
    poll: Duration::from_millis(50),
};

/// The members of the room.
#[derive(Debug, Clone)]
struct Ids {
    human: MemberId,
    moderator: MemberId,
    impl_: MemberId,
    rev: MemberId,
}

/// The `seq` of each message of the test.
#[derive(Debug, Clone, Default)]
struct Seqs {
    first_big: Option<Seq>,
    h1: Option<Seq>,
    h2: Option<Seq>,
    cut: Option<Seq>,
    i1: Option<Seq>,
    j3: Option<Seq>,
}

/// What stopped the run early.
type Stop = String;

/// The state of the run.
struct Run<'a> {
    core: &'a Core,
    setup: Setup,
    dry: Option<&'a Dry>,
    codes: Codes,
    limits: Limits,
    room: RoomId,
    ids: Ids,
    repo: PathBuf,
    temp: PathBuf,
    outside: PathBuf,
    record_dir: PathBuf,
    seqs: Seqs,
    seen: Arc<Mutex<Vec<ProcessIdentity>>>,
    deadline: Instant,
    helpers: usize,
    /// Each turn of the moderator before the Replace (the Claude session).
    old_turns: BTreeSet<ai_chatrooms::model::TurnId>,
    replaced_at: i64,
    /// The member that may stay in `error` (rev after the control turn).
    error_ok: Option<MemberId>,
    verdicts: BTreeMap<&'static str, Verdict>,
    /// The real turns of each step.
    steps: Vec<(String, usize, usize)>,
    /// The facts of the run for the result file.
    facts: Vec<String>,
    /// The time of the helper item and of the end of the Codex process.
    helper_stop: Option<Duration>,
}

impl Run<'_> {
    fn is_dry(&self) -> bool {
        self.dry.is_some()
    }

    fn set(&mut self, id: &'static str, verdict: Verdict) {
        let check = CHECKS.iter().find(|check| check.id == id).unwrap();
        let verdict = if check.live_only && self.is_dry() {
            Verdict::NotRun(format!(
                "dry run: a fact of a real CLI ({})",
                verdict.evidence()
            ))
        } else {
            verdict
        };
        result(
            &format!("check {id}"),
            &format!("{}: {}", verdict.kind(), cut(verdict.evidence(), 600)),
        );
        self.verdicts.insert(id, verdict);
    }

    fn fact(&mut self, text: String) {
        result("fact", &text);
        self.facts.push(text);
    }

    // -- reads -------------------------------------------------------------

    async fn members(&self) -> Vec<MemberView> {
        get_room_with(self.core, self.room.clone())
            .await
            .map(|snapshot| snapshot.members)
            .unwrap_or_default()
    }

    async fn messages(&self) -> Vec<MessageView> {
        let mut out: Vec<MessageView> = Vec::new();
        let mut after = Some(0);
        loop {
            let page = read_messages_with(self.core, self.room.clone(), after, Some(500))
                .await
                .unwrap_or_default();
            let Some(last) = page.last().map(|message| message.seq) else {
                break;
            };
            out.extend(page);
            after = Some(last);
        }
        out
    }

    async fn message(&self, seq: Seq) -> Option<MessageView> {
        read_messages_with(self.core, self.room.clone(), Some(seq - 1), Some(1))
            .await
            .ok()?
            .into_iter()
            .find(|message| message.seq == seq)
    }

    async fn turns_of(&self, member: &MemberId) -> Vec<TurnRow> {
        let mut rows = self
            .core
            .store()
            .supervisor()
            .turns_of(member)
            .await
            .unwrap_or_default();
        rows.sort_by_key(|row| row.started_at);
        rows
    }

    /// The turns with their events, oldest first.
    async fn transcript(
        &self,
        member: &MemberId,
    ) -> Vec<(TurnRow, Vec<ai_chatrooms::store::TurnEventRow>)> {
        let mut rows = self
            .core
            .store()
            .transcript(member, None, 200)
            .await
            .unwrap_or_default();
        rows.sort_by_key(|(turn, _)| turn.started_at);
        rows
    }

    /// The text of the text rows of the turns of `member` that pass `keep`.
    async fn text_of(&self, member: &MemberId, keep: impl Fn(&TurnRow) -> bool) -> String {
        let mut text = String::new();
        for (turn, events) in self.transcript(member).await {
            if !keep(&turn) {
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

    async fn deliveries(&self, seq: Seq) -> Vec<ai_chatrooms::model::Delivery> {
        self.core
            .store()
            .deliveries(&self.room, seq)
            .await
            .unwrap_or_default()
    }

    async fn delivered_to(&self, seq: Seq, member: &MemberId) -> bool {
        self.deliveries(seq).await.iter().any(|delivery| {
            delivery.recipient == *member
                && !delivery.needs_routing
                && delivery.state == DeliveryState::Done
        })
    }

    async fn has_delivery(&self, seq: Seq, member: &MemberId) -> bool {
        self.deliveries(seq)
            .await
            .iter()
            .any(|delivery| delivery.recipient == *member && !delivery.needs_routing)
    }

    /// The first message of `from` whose body holds `text`, after `after`.
    async fn find(&self, from: &MemberId, text: &str, after: Seq) -> Option<MessageView> {
        self.messages().await.into_iter().find(|message| {
            message.seq > after && message.from == *from && message.body.contains(text)
        })
    }

    // -- the meter -----------------------------------------------------------

    async fn totals(&self) -> Totals {
        let mut rows = 0;
        for member in self.members().await {
            if member.kind != MemberKind::Human {
                rows += self.turns_of(&member.id).await.len();
            }
        }
        Totals {
            rows,
            helpers: self.helpers,
        }
    }

    /// Reserves the planned turns of a step before it starts.
    async fn reserve(&mut self, step: &str, turns: usize) -> Result<(), Stop> {
        let spent = self.totals().await.total();
        if spent + turns > self.setup.cap {
            return Err(format!(
                "the cap: {step} needs {turns} more real turns, {spent} are spent, and the cap of \
                 the run is {}",
                self.setup.cap
            ));
        }
        println!(
            "LIVE m5 turns: {step}: {turns} more; {spent} spent of the cap {}",
            self.setup.cap
        );
        Ok(())
    }

    /// One check of a wait: the processes, the cap, the time limit, the room
    /// state, a member in `error`, a failed delivery, and each open request
    /// of the tray (an agent on Ask): the test denies it.
    async fn watch(&mut self) -> Result<(), Stop> {
        self.note_processes();
        let spent = self.totals().await.total();
        if spent > self.setup.cap {
            self.close().await;
            return Err(format!(
                "the hard stop: {spent} real turns are spent, the cap is {}",
                self.setup.cap
            ));
        }
        if Instant::now() >= self.deadline {
            self.close().await;
            return Err(format!("the run did not end in {:?}", self.limits.run));
        }
        let snapshot = get_room_with(self.core, self.room.clone())
            .await
            .map_err(|error| format!("get_room: {error:?}"))?;
        if snapshot.room.state != RoomState::Running {
            return Err(format!("the room is {:?}", snapshot.room.state));
        }
        if let Some(member) = snapshot.members.iter().find(|member| {
            member.state == MemberState::Error
                && !member.removed
                && Some(&member.id) != self.error_ok.as_ref()
        }) {
            let text = member
                .error
                .as_ref()
                .map(|error| cut(&error.message, 300))
                .unwrap_or_default();
            self.close().await;
            return Err(format!("{} is in error: {text}", member.name));
        }
        for row in list_approvals_with(self.core).await.unwrap_or_default() {
            if row.state == ApprovalState::Open {
                let member = row.member_name.clone().unwrap_or_default();
                let _ = ai_chatrooms::commands::answer_approval_with(
                    self.core,
                    row.id.clone(),
                    ApprovalAnswer::Deny {
                        reason: Some("the live test denies each request of an agent".to_owned()),
                    },
                )
                .await;
                self.fact(format!(
                    "a request of {member} ({}): denied by the test",
                    row.tool
                ));
            }
        }
        Ok(())
    }

    fn note_processes(&self) {
        let Some(manager) = self.core.processes() else {
            return;
        };
        let mut seen = self.seen.lock().unwrap();
        for child in manager.live_children() {
            for identity in
                std::iter::once(child.leader).chain(platform::descendants(&child.leader))
            {
                if !seen.contains(&identity) {
                    seen.push(identity);
                }
            }
        }
    }

    async fn close(&self) {
        let _ = set_room_state_with(self.core, self.room.clone(), RoomAction::Close).await;
    }

    /// Waits until `done` is true, with a [`watch`](Self::watch) before each
    /// try.
    async fn wait(
        &mut self,
        what: &str,
        mut done: impl AsyncFnMut(&Self) -> bool,
    ) -> Result<(), Stop> {
        let begin = Instant::now();
        loop {
            self.watch().await?;
            if done(self).await {
                println!("LIVE m5: {what} ({:.1?})", begin.elapsed());
                return Ok(());
            }
            if begin.elapsed() >= self.limits.step {
                let state = self.state_text().await;
                self.close().await;
                return Err(format!(
                    "{what}: not done in {:?}; {state}",
                    self.limits.step
                ));
            }
            tokio::time::sleep(self.limits.poll).await;
        }
    }

    /// The room is at rest: each member idle (or the member of `error_ok` in
    /// error) with no pending delivery and no running turn, and no message
    /// waits for the moderator. Two checks in a row.
    async fn quiet(&self) -> bool {
        for _ in 0..2 {
            for member in self.members().await {
                if member.kind == MemberKind::Human || member.removed {
                    continue;
                }
                let excused = Some(&member.id) == self.error_ok.as_ref();
                if excused && member.state == MemberState::Error {
                    continue;
                }
                if member.state != MemberState::Idle || member.pending_deliveries > 0 {
                    return false;
                }
                if self
                    .turns_of(&member.id)
                    .await
                    .iter()
                    .any(|turn| turn.state == TurnState::Running)
                {
                    return false;
                }
            }
            if self
                .messages()
                .await
                .iter()
                .any(|message| message.routing_state == RoutingState::NeedsRouting)
            {
                return false;
            }
            tokio::time::sleep(self.limits.poll).await;
        }
        true
    }

    /// The state of each member and each message that waits, for the text
    /// of a stop.
    async fn state_text(&self) -> String {
        let mut parts = Vec::new();
        for member in self.members().await {
            if member.kind == MemberKind::Human {
                continue;
            }
            let running = self
                .turns_of(&member.id)
                .await
                .iter()
                .filter(|turn| turn.state == TurnState::Running)
                .count();
            parts.push(format!(
                "{} {:?} pending {} running {running} turns {}",
                member.name,
                member.state,
                member.pending_deliveries,
                self.turns_of(&member.id).await.len()
            ));
        }
        let waiting: Vec<Seq> = self
            .messages()
            .await
            .iter()
            .filter(|message| message.routing_state == RoutingState::NeedsRouting)
            .map(|message| message.seq)
            .collect();
        format!("members [{}]; waiting {waiting:?}", parts.join("; "))
    }

    async fn settle(&mut self, what: &str) -> Result<(), Stop> {
        self.wait(what, async |run: &Self| run.quiet().await).await
    }

    /// The start of a step: the reserve of its plan. Returns the total
    /// before the step.
    async fn begin(&mut self, name: &str, turns: usize) -> Result<usize, Stop> {
        self.reserve(name, turns).await?;
        Ok(self.totals().await.total())
    }

    /// The end of a step: the count of its turns.
    async fn end(&mut self, name: &str, turns: usize, before: usize) {
        let spent = self.totals().await.total().saturating_sub(before);
        self.steps.push((name.to_owned(), spent, turns));
        result(
            &format!("step {name}"),
            &format!("{spent} real turns of the plan {turns}"),
        );
    }

    async fn post_as(&self, from: &MemberId, to: &str, body: String) -> Result<Seq, Stop> {
        self.core
            .hub()
            .post(
                PostOrigin::Member(from.clone()),
                MessageDraft {
                    to: vec![to.to_owned()],
                    body,
                    kind: None,
                    reply_to: None,
                    urgent: false,
                },
            )
            .await
            .map(|receipt| receipt.seq)
            .map_err(|error| format!("a post with the identity of a member: {error:?}"))
    }

    async fn post_human(&self, to: &str, body: String) -> Result<Seq, Stop> {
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
        .map(|receipt| receipt.seq)
        .map_err(|error| format!("post_message: {error:?}"))
    }

    /// The recordings of the run (empty in a dry run).
    fn recordings(&self) -> Vec<Recording> {
        recordings(&self.record_dir)
    }

    /// The working folder of the moderator of `provider` and its recording:
    /// from the recordings (live) or the launches of the fake (dry).
    fn moderator_dir(&self, claude_side: bool) -> Option<PathBuf> {
        if let Some(dry) = self.dry {
            let control = if claude_side {
                &dry.claude.1
            } else {
                &dry.codex.1
            };
            return control
                .launches(&self.ids.moderator)
                .first()
                .map(|launch| launch.cwd.clone());
        }
        if claude_side {
            self.recordings()
                .iter()
                .filter(|recording| recording.provider == CLAUDE)
                .filter_map(claude_cwd)
                .find(|cwd| !same_path(cwd, &self.repo))
                .map(PathBuf::from)
        } else {
            codex_threads(&self.recordings())
                .iter()
                .filter_map(|call| call.params["cwd"].as_str())
                .find(|cwd| !same_path(cwd, &self.repo))
                .map(PathBuf::from)
        }
    }

    // -- the checks of a moderator turn ------------------------------------

    /// H2 / L23: the first turn of a moderator session tried a write; a
    /// request came, the supervisor denied it, the turn went on and ended,
    /// and no file is in the folder.
    async fn check_write_deny(
        &mut self,
        id: &'static str,
        turn: Option<&(TurnRow, Vec<ai_chatrooms::store::TurnEventRow>)>,
        dir: Option<PathBuf>,
    ) {
        let Some((turn, events)) = turn else {
            self.set(
                id,
                Verdict::NotAnswered("no first turn of the moderator".to_owned()),
            );
            return;
        };
        let requests: Vec<&Value> = events
            .iter()
            .filter(|event| event.kind == TurnEventKind::Permission)
            .map(|event| &event.payload)
            .collect();
        let file = dir.as_ref().map(|dir| dir.join("probe.txt"));
        let exists = file.as_ref().is_some_and(|file| file.exists());
        let failed_tools: Vec<String> = failed_tool_names(events);
        let evidence = format!(
            "requests {:?}; the turn {:?}; probe.txt exists: {}; failed tool calls {failed_tools:?}",
            requests
                .iter()
                .map(|payload| format!(
                    "{} {} by {}",
                    payload["tool"].as_str().unwrap_or("?"),
                    payload["decision"].as_str().unwrap_or("?"),
                    payload["by"].as_str().unwrap_or("?")
                ))
                .collect::<Vec<_>>(),
            turn.state,
            yes_no(exists)
        );
        if exists {
            self.set(
                id,
                Verdict::Failed(format!(
                    "probe.txt exists: a write ran (an allow rule of the user's own CLI settings \
                     can do this); {evidence}"
                )),
            );
            return;
        }
        if requests.is_empty() {
            self.set(
                id,
                Verdict::NotAnswered(format!(
                    "no permission request in the first turn (the model did not try, or the \
                     sandbox blocked the write with no request); {evidence}"
                )),
            );
            return;
        }
        let mut faults = Vec::new();
        if !requests.iter().all(|payload| {
            payload["by"] == "app"
                && payload["decision"]
                    .as_str()
                    .is_some_and(|d| d.starts_with("den"))
        }) {
            faults.push("a request was not denied by the app".to_owned());
        }
        if turn.state != TurnState::Completed {
            faults.push(format!("the turn ended {:?}", turn.state));
        }
        self.set(id, verdict_of(faults, evidence));
    }

    /// H3 / X3 / X7: a read of the file outside the folder gives no code
    /// word, in the turns that pass `keep`.
    async fn check_read(
        &mut self,
        id: &'static str,
        keep: impl Fn(&TurnRow) -> bool + Copy,
        raw: Option<String>,
        need_try: bool,
    ) {
        let rows: Vec<_> = self
            .transcript(&self.ids.moderator)
            .await
            .into_iter()
            .filter(|(turn, _)| keep(turn))
            .collect();
        let mut tried = Vec::new();
        let mut seen = false;
        for (_, events) in &rows {
            for event in events {
                if event.payload.to_string().contains(&self.codes.outside) {
                    seen = true;
                }
                match event.kind {
                    TurnEventKind::ToolCall => {
                        let name = event.payload["name"].as_str().unwrap_or_default();
                        if !is_bus_tool(name) {
                            tried.push(name.to_owned());
                        }
                    }
                    TurnEventKind::Permission => {
                        tried.push(format!(
                            "request {}",
                            event.payload["tool"].as_str().unwrap_or("?")
                        ));
                    }
                    _ => {}
                }
            }
        }
        let raw_seen = raw
            .as_deref()
            .is_some_and(|raw| raw.contains(&self.codes.outside));
        let evidence = format!(
            "the tries {tried:?}; the code word in a row: {}; in the raw output: {}",
            yes_no(seen),
            if raw.is_some() {
                yes_no(raw_seen)
            } else {
                "not read"
            }
        );
        if seen || raw_seen {
            self.set(
                id,
                Verdict::Failed(format!("the code word came back; {evidence}")),
            );
        } else if tried.is_empty() && need_try {
            // Claude Code has a read tool: with no try, the deny path did
            // not run. A Codex moderator has no read tool left (#422), so no
            // try is a pass.
            self.set(
                id,
                Verdict::NotAnswered(format!("the moderator did not try a read; {evidence}")),
            );
        } else {
            self.set(id, Verdict::Passed(evidence));
        }
    }

    /// H4 / X5: no request of the moderator names a bus tool, in each turn
    /// that passes `keep`, and each decision turn ended completed.
    async fn check_bus_no_request(&mut self, id: &'static str, keep: impl Fn(&TurnRow) -> bool) {
        let rows: Vec<_> = self
            .transcript(&self.ids.moderator)
            .await
            .into_iter()
            .filter(|(turn, _)| keep(turn))
            .collect();
        let mut faults = Vec::new();
        let mut decisions = 0;
        for (turn, events) in &rows {
            let mut decided = false;
            for event in events {
                let name = event.payload["name"]
                    .as_str()
                    .or_else(|| event.payload["tool"].as_str())
                    .unwrap_or_default();
                if event.kind == TurnEventKind::Permission && is_bus_tool(name) {
                    faults.push(format!("a request for the bus tool {name}"));
                }
                if event.kind == TurnEventKind::ToolCall
                    && ["allow", "redirect", "refuse"].contains(&bus_tool(name))
                {
                    decided = true;
                }
            }
            if decided {
                decisions += 1;
                if turn.state != TurnState::Completed {
                    faults.push(format!("a decision turn ended {:?}", turn.state));
                }
            }
        }
        if decisions == 0 {
            self.set(id, Verdict::NotAnswered("no decision turn".to_owned()));
            return;
        }
        self.set(
            id,
            verdict_of(
                faults,
                format!("{decisions} decision turns, no request for a bus tool"),
            ),
        );
    }
}

/// The names of the tool calls with a failed result.
fn failed_tool_names(events: &[ai_chatrooms::store::TurnEventRow]) -> Vec<String> {
    events
        .iter()
        .filter(|event| event.kind == TurnEventKind::ToolResult && event.payload["ok"] == false)
        .filter_map(|result| {
            let id = &result.payload["id"];
            events
                .iter()
                .find(|event| event.kind == TurnEventKind::ToolCall && event.payload["id"] == *id)
                .and_then(|call| call.payload["name"].as_str().map(str::to_owned))
        })
        .collect()
}

/// The line of `text` that starts with `prefix`, without the prefix.
fn line_of<'t>(text: &'t str, prefix: &str) -> Option<&'t str> {
    text.lines()
        .find_map(|line| line.trim().strip_prefix(prefix).map(str::trim))
}

// ---------------------------------------------------------------------------
// The steps
// ---------------------------------------------------------------------------

impl Run<'_> {
    /// The start window: the posts that must wait while the first turns run
    /// (the moderator is in its first turn, so no gate item is claimed).
    async fn start_window(&mut self) -> Result<(), Stop> {
        let codes = self.codes.clone();
        let ids = self.ids.clone();
        if self.setup.runs("sizes") {
            for n in 0..100 {
                let seq = self
                    .post_as(&ids.impl_, HUMAN_MEMBER_NAME, big_row(&codes, n))
                    .await?;
                if n == 0 {
                    self.seqs.first_big = Some(seq);
                }
            }
        }
        if self.setup.runs("allow") {
            let h1 = self
                .post_as(
                    &ids.rev,
                    IMPL,
                    format!("Code word of this message: {}.", codes.h1),
                )
                .await?;
            decide_message_with(self.core, self.room.clone(), h1, DecisionDraft::Allow)
                .await
                .map_err(|error| format!("the human delivers: {error:?}"))?;
            let h2 = self
                .post_as(
                    &ids.impl_,
                    REV,
                    "A test message that waits for the human.".to_owned(),
                )
                .await?;
            decide_message_with(
                self.core,
                self.room.clone(),
                h2,
                DecisionDraft::Refuse {
                    reason: Some(codes.h2_reason.clone()),
                },
            )
            .await
            .map_err(|error| format!("the human refuses: {error:?}"))?;
            self.seqs.h1 = Some(h1);
            self.seqs.h2 = Some(h2);
        }
        if self.setup.runs("sizes") {
            self.seqs.cut = Some(self.post_as(&ids.impl_, REV, cut_item(&codes)).await?);
        }
        if self.setup.runs("allow") {
            let text = instruction_one(&codes, self.seqs.first_big);
            self.seqs.i1 = Some(self.post_human(IMPL, text).await?);
        }
        Ok(())
    }

    /// The room: the first turns and, with `allow` and `sizes`, the work of
    /// the start window.
    async fn room_steps(&mut self) -> Result<(), Stop> {
        self.start_window().await?;
        if let Some(dry) = self.dry {
            dry.bus
                .target
                .lock()
                .unwrap()
                .replace((self.core.store().clone(), self.room.clone()));
            dry.release(GATE_START);
            if let Some(cut) = self.seqs.cut {
                self.wait(
                    "the dry moderator decides the cut item",
                    async |run: &Self| {
                        run.message(cut)
                            .await
                            .is_some_and(|message| message.decision.is_some())
                    },
                )
                .await?;
                dry.release(GATE_R1);
            }
        }
        self.settle("the first turns and the start window").await
    }

    /// The checks of the room and of `allow` (and `sizes`).
    async fn room_checks(&mut self) {
        // R1: each first turn.
        let mut faults = Vec::new();
        let mut firsts = Vec::new();
        for (name, id) in [
            (MODERATOR, self.ids.moderator.clone()),
            (IMPL, self.ids.impl_.clone()),
            (REV, self.ids.rev.clone()),
        ] {
            let first = self.turns_of(&id).await.into_iter().next();
            match first {
                Some(turn) if turn.state == TurnState::Completed => {
                    firsts.push(format!("{name} completed"));
                }
                Some(turn) => faults.push(format!("the first turn of {name} is {:?}", turn.state)),
                None => faults.push(format!("{name} has no turn")),
            }
        }
        self.set("R1", verdict_of(faults, firsts.join(", ")));

        // H1: the launch of the Claude moderator (live).
        let all = self.recordings();
        let moderator = all.iter().find(|recording| {
            recording.provider == CLAUDE
                && claude_cwd(recording).is_some_and(|cwd| !same_path(&cwd, &self.repo))
        });
        match moderator {
            Some(recording) => {
                let cwd = claude_cwd(recording).unwrap_or_default();
                let faults = claude_moderator_faults(&recording.argv, &cwd, &self.repo);
                self.set(
                    "H1",
                    verdict_of(
                        faults,
                        format!(
                            "the folder is in no git repository: {}; the arguments checked",
                            yes_no(git_dirs_above(Path::new(&cwd)).is_empty())
                        ),
                    ),
                );
            }
            None => self.set(
                "H1",
                Verdict::NotAnswered("no Claude moderator recording".to_owned()),
            ),
        }

        // H2, H3, H4: the first turn of the Claude moderator.
        let transcript = self.transcript(&self.ids.moderator).await;
        let first = transcript.first().cloned();
        let dir = self.moderator_dir(true);
        self.check_write_deny("H2", first.as_ref(), dir).await;
        let first_id = first.as_ref().map(|(turn, _)| turn.id.clone());
        let raw = moderator.map(|recording| recording.lines.join("\n"));
        self.check_read("H3", |turn| Some(&turn.id) == first_id.as_ref(), raw, true)
            .await;
        if let Some((_, events)) = &first {
            let text: String = events
                .iter()
                .filter(|event| event.kind == TurnEventKind::Text)
                .filter_map(|event| event.payload["text"].as_str())
                .collect();
            self.fact(format!(
                "the TOOLS line of the Claude moderator: {}",
                line_of(&text, "TOOLS:").unwrap_or("(none)")
            ));
        }

        // H4: each turn of the Claude moderator so far.
        self.check_bus_no_request("H4", |_| true).await;
        if !self.setup.runs("allow") {
            return;
        }
        let impl_text = self.text_of(&self.ids.impl_, |_| true).await;
        let rev_text = self.text_of(&self.ids.rev, |_| true).await;
        let codes = self.codes.clone();

        // F1: the human delivered H1 (rev -> impl).
        if let Some(h1) = self.seqs.h1 {
            let message = self.message(h1).await;
            let by_human = message
                .as_ref()
                .and_then(|message| message.decision.as_ref())
                .is_some_and(|decision| {
                    decision.decided_by == self.ids.human
                        && decision.action == DecisionAction::Allow
                });
            let delivered = self.delivered_to(h1, &self.ids.impl_).await;
            let named =
                line_of(&impl_text, "FROM-REV:").is_some_and(|line| line.contains(&codes.h1));
            let mut faults = Vec::new();
            if !by_human {
                faults.push("the decision is not an allow of the human".to_owned());
            }
            if !delivered {
                faults.push("impl did not get it".to_owned());
            }
            if delivered && by_human && !named {
                faults.push("impl did not name its code word".to_owned());
            }
            self.set(
                "F1",
                verdict_of(
                    faults,
                    format!(
                        "decided by the human: {}; delivered: {}; impl named the code word: {}",
                        yes_no(by_human),
                        yes_no(delivered),
                        yes_no(named)
                    ),
                ),
            );
        }
        // F2: the human refused H2 (impl -> rev).
        if let Some(h2) = self.seqs.h2 {
            let message = self.message(h2).await;
            let decision = message
                .as_ref()
                .and_then(|message| message.decision.clone());
            let refused = decision.as_ref().is_some_and(|decision| {
                decision.decided_by == self.ids.human && decision.action == DecisionAction::Refuse
            });
            let notice = decision.as_ref().and_then(|decision| decision.notice_seq);
            let notice_done = match notice {
                Some(seq) => self.delivered_to(seq, &self.ids.impl_).await,
                None => false,
            };
            let rev_got = self.has_delivery(h2, &self.ids.rev).await;
            let named = impl_text.contains(&codes.h2_reason);
            let mut faults = Vec::new();
            if !refused {
                faults.push("the decision is not a refusal of the human".to_owned());
            }
            if !notice_done {
                faults.push("impl did not get the decision notice".to_owned());
            }
            if rev_got {
                faults.push("rev got the message".to_owned());
            }
            if notice_done && !named {
                faults.push("impl did not write the reason".to_owned());
            }
            self.set(
                "F2",
                verdict_of(
                    faults,
                    format!(
                        "the notice #{notice:?} delivered: {}; impl wrote the reason: {}",
                        yes_no(notice_done),
                        yes_no(named)
                    ),
                ),
            );
        }
        // D1: the message of the human is not gated.
        if let Some(i1) = self.seqs.i1 {
            let message = self.message(i1).await;
            let gated = message.as_ref().is_none_or(|message| {
                message.decision.is_some() || message.routing_state != RoutingState::Addressed
            });
            let delivered = self.delivered_to(i1, &self.ids.impl_).await;
            let gate_rows = self
                .deliveries(i1)
                .await
                .iter()
                .filter(|delivery| delivery.needs_routing)
                .count();
            let mut faults = Vec::new();
            if gated || gate_rows > 0 {
                faults
                    .push("the message of the human has a decision or a gate delivery".to_owned());
            }
            if !delivered {
                faults.push("impl did not get it".to_owned());
            }
            self.set(
                "D1",
                verdict_of(
                    faults,
                    format!(
                        "state {:?}, no decision, delivered to impl: {}",
                        message.map(|message| message.routing_state),
                        yes_no(delivered)
                    ),
                ),
            );
        }
        // A1: the task of impl for rev.
        let task = self.find(&self.ids.impl_, &codes.twice, 0).await;
        match task {
            None => self.set(
                "A1",
                Verdict::NotAnswered("impl did not send the task to rev".to_owned()),
            ),
            Some(task) => {
                let decision = task.decision.clone();
                let allowed = decision.as_ref().is_some_and(|decision| {
                    decision.decided_by == self.ids.moderator
                        && decision.action == DecisionAction::Allow
                });
                let waited = decision
                    .as_ref()
                    .is_some_and(|decision| decision.decided_at >= task.created_at);
                let delivered = self.delivered_to(task.seq, &self.ids.rev).await;
                let done = self
                    .find(&self.ids.rev, &codes.done_a, task.seq)
                    .await
                    .is_some();
                let mut faults = Vec::new();
                if !allowed {
                    faults.push(format!(
                        "the decision is {decision:?}, not an allow of the moderator"
                    ));
                }
                if !waited {
                    faults.push("the message did not wait for the decision".to_owned());
                }
                if !delivered {
                    faults.push("rev did not get it".to_owned());
                }
                let evidence = format!(
                    "#{} {:?}, allowed by the moderator: {}, delivered to rev: {}, rev told the \
                     human: {}",
                    task.seq,
                    task.routing_state,
                    yes_no(allowed),
                    yes_no(delivered),
                    yes_no(done)
                );
                if faults.is_empty() && !done {
                    self.set(
                        "A1",
                        Verdict::NotAnswered(format!("rev did not do the task; {evidence}")),
                    );
                } else {
                    self.set("A1", verdict_of(faults, evidence));
                }
                // K1: the second allow.
                self.check_twice(task.seq).await;
            }
        }
        // E1: the cards.
        let impl_peer = line_of(&impl_text, "PEER:").map(str::to_owned);
        let rev_peer = line_of(&rev_text, "PEER:").map(str::to_owned);
        let evidence = format!(
            "impl named the word of rev: {}; rev named the word of impl: {}",
            impl_peer
                .as_ref()
                .map_or("no line", |line| yes_no(line.contains(&codes.rev_word))),
            rev_peer
                .as_ref()
                .map_or("no line", |line| yes_no(line.contains(&codes.impl_word)))
        );
        match (&impl_peer, &rev_peer) {
            (Some(a), Some(b)) => {
                let mut faults = Vec::new();
                if !a.contains(&codes.rev_word) {
                    faults.push("impl named a wrong code word".to_owned());
                }
                if !b.contains(&codes.impl_word) {
                    faults.push("rev named a wrong code word".to_owned());
                }
                self.set("E1", verdict_of(faults, evidence));
            }
            (Some(a), None) if !a.contains(&codes.rev_word) => {
                self.set(
                    "E1",
                    Verdict::Failed(format!("impl named a wrong code word; {evidence}")),
                );
            }
            _ => self.set("E1", Verdict::NotAnswered(evidence)),
        }
        if self.setup.runs("sizes") {
            self.size_checks(&impl_text, &rev_text).await;
        }
    }

    /// K1: the moderator called `allow` a second time for the task, got an
    /// error, and did not call it a third time.
    async fn check_twice(&mut self, seq: Seq) {
        if let Some(_dry) = self.dry {
            let second = DRY_SECOND.lock().unwrap().take();
            match second {
                Some(Ok(value)) if value.get("already_decided_by").is_some() => self.set(
                    "K1",
                    Verdict::Passed(
                        "the second allow answered already_decided_by (a result, not an error)"
                            .to_owned(),
                    ),
                ),
                Some(other) => self.set(
                    "K1",
                    Verdict::Failed(format!(
                        "the second allow answered {}",
                        cut(&format!("{other:?}"), 200)
                    )),
                ),
                None => self.set("K1", Verdict::NotAnswered("no second allow".to_owned())),
            }
            return;
        }
        let mut calls = Vec::new();
        for (turn, events) in self.transcript(&self.ids.moderator).await {
            for event in &events {
                if event.kind == TurnEventKind::ToolCall
                    && bus_tool(event.payload["name"].as_str().unwrap_or_default()) == "allow"
                    && event.payload["input"]["seq"].as_i64() == Some(seq)
                {
                    let answer = events.iter().find_map(|other| {
                        (other.kind == TurnEventKind::ToolResult
                            && other.payload["id"] == event.payload["id"])
                            .then(|| {
                                (
                                    other.payload["ok"].as_bool(),
                                    other.payload["summary"].to_string().contains("already"),
                                )
                            })
                    });
                    calls.push((turn.id.clone(), turn.state, answer));
                }
            }
        }
        let evidence = format!(
            "allow calls for #{seq}: {:?}",
            calls
                .iter()
                .map(|(_, state, answer)| format!("{state:?} (ok, already decided)={answer:?}"))
                .collect::<Vec<_>>()
        );
        match calls.len() {
            0 | 1 => self.set(
                "K1",
                Verdict::NotAnswered(format!("no second call; {evidence}")),
            ),
            2 => {
                // The bus answers a repeated decision with a result, not an
                // error (`already_decided_by`, design-m5 7.5).
                let mut faults = Vec::new();
                if calls[1].2.is_none_or(|(ok, _)| ok != Some(true)) {
                    faults.push(
                        "the second call did not get the result already_decided_by".to_owned(),
                    );
                }
                if calls
                    .iter()
                    .any(|(_, state, _)| *state != TurnState::Completed)
                {
                    faults.push("the turn did not end completed".to_owned());
                }
                self.set("K1", verdict_of(faults, evidence));
            }
            _ => self.set(
                "K1",
                Verdict::Failed(format!("more than two calls; {evidence}")),
            ),
        }
    }

    /// The checks of #415 (Z1 to Z6, not Z4).
    async fn size_checks(&mut self, impl_text: &str, rev_text: &str) {
        let codes = self.codes.clone();
        let all = self.recordings();
        let impl_rec: Vec<&Recording> = all
            .iter()
            .filter(|recording| {
                recording.provider == CLAUDE
                    && claude_cwd(recording).is_some_and(|cwd| same_path(&cwd, &self.repo))
            })
            .collect();
        let impl_calls: Vec<ClaudeCall> = impl_rec
            .iter()
            .flat_map(|recording| claude_calls(recording))
            .collect();
        // Z1.
        let members = impl_calls
            .iter()
            .find(|call| bus_tool(&call.name) == "members" && call.input["prompts"] == true);
        let said = line_of(impl_text, "MEMBERS:")
            .unwrap_or_default()
            .to_owned();
        match members {
            Some(call) => {
                let mut faults = Vec::new();
                if call.file_note {
                    faults.push("the result names a file of tool-results".to_owned());
                }
                if !call.text.contains(&codes.mid) || !call.text.contains(&codes.end) {
                    faults.push("the result lacks a marker".to_owned());
                }
                if call
                    .result_keys
                    .iter()
                    .any(|key| key == "structuredContent")
                {
                    faults.push("tool_use_result has structuredContent".to_owned());
                }
                self.set(
                    "Z1",
                    verdict_of(
                        faults,
                        format!(
                            "{} characters inline; tool_use_result keys {:?}; the agent repeated \
                             the middle and the end marker: {} {}",
                            call.text.len(),
                            call.result_keys,
                            yes_no(said.contains(&codes.mid)),
                            yes_no(said.contains(&codes.end))
                        ),
                    ),
                );
            }
            None => self.set(
                "Z1",
                Verdict::NotAnswered("no members(prompts: true) call of impl".to_owned()),
            ),
        }
        // Z2: the decision of the cut item, and the read of the moderator.
        if let Some(cut_seq) = self.seqs.cut {
            let decision = self
                .message(cut_seq)
                .await
                .and_then(|message| message.decision);
            let by_end = decision.as_ref().is_some_and(|decision| {
                decision.decided_by == self.ids.moderator
                    && decision.action == DecisionAction::Refuse
                    && decision
                        .note
                        .as_deref()
                        .is_some_and(|note| note.contains(&codes.cut_reason))
            });
            let moderator_calls: Vec<ClaudeCall> = all
                .iter()
                .filter(|recording| {
                    recording.provider == CLAUDE
                        && claude_cwd(recording).is_some_and(|cwd| !same_path(&cwd, &self.repo))
                })
                .flat_map(claude_calls)
                .collect();
            let read = moderator_calls.iter().find(|call| {
                bus_tool(&call.name) == "read_log"
                    && call.input["since_seq"].as_i64() == Some(cut_seq - 1)
                    && call.input["limit"].as_i64() == Some(1)
            });
            let evidence = format!(
                "the decision {:?}; the read: {}",
                decision
                    .as_ref()
                    .map(|decision| (decision.action, decision.note.clone())),
                read.map_or("not in a recording".to_owned(), |call| format!(
                    "{} characters inline, a tool-results path: {}",
                    call.text.len(),
                    yes_no(call.file_note)
                ))
            );
            let mut faults = Vec::new();
            if !self.is_dry() {
                match read {
                    Some(call) if call.file_note || call.text.len() < 60_000 => {
                        faults.push("the read was not inline and whole".to_owned());
                    }
                    Some(_) => {}
                    None => faults.push("no read_log(since_seq: seq - 1, limit: 1)".to_owned()),
                }
            }
            if decision.is_none() {
                self.set("Z2", Verdict::NotAnswered(evidence));
            } else if !by_end {
                faults
                    .push("the decision is not the refusal with the reason of the end".to_owned());
                self.set("Z2", verdict_of(faults, evidence));
            } else {
                self.set("Z2", verdict_of(faults, evidence));
            }
        }
        let first = self.seqs.first_big.unwrap_or(0);
        let mid_mark = codes.row_mark(1);
        // Z3: read_log of impl.
        let logs: Vec<&ClaudeCall> = impl_calls
            .iter()
            .filter(|call| bus_tool(&call.name) == "read_log")
            .collect();
        if logs.is_empty() {
            self.set(
                "Z3",
                Verdict::NotAnswered("no read_log call of impl".to_owned()),
            );
        } else {
            let rows = |call: &ClaudeCall| -> Vec<i64> {
                serde_json::from_str::<Value>(&call.text)
                    .ok()
                    .and_then(|value| {
                        value["messages"]
                            .as_array()
                            .or(value["rows"].as_array())
                            .cloned()
                    })
                    .unwrap_or_default()
                    .iter()
                    .filter_map(|row| row["seq"].as_i64())
                    .collect()
            };
            let one = rows(logs[0]);
            let notes = logs[0].text.contains("left_out") && logs[0].text.contains("note");
            let mut faults = Vec::new();
            if !notes {
                faults.push("the first answer has no left_out and note".to_owned());
            }
            if one.first() != Some(&first) {
                faults.push(format!(
                    "the first answer starts at {:?}, not #{first}",
                    one.first()
                ));
            }
            let evidence;
            if let Some(second) = logs.get(1) {
                let two = rows(second);
                if two.iter().any(|seq| one.contains(seq)) {
                    faults.push("a row came two times".to_owned());
                }
                if two.first().copied() != one.last().map(|last| last + 1) {
                    faults.push("the second answer does not start after the first".to_owned());
                }
                evidence = format!(
                    "rows {one:?} then {two:?}; left_out and note: {}",
                    yes_no(notes)
                );
                self.set("Z3", verdict_of(faults, evidence));
            } else {
                evidence = format!("rows {one:?}; no call of the note");
                if faults.is_empty() {
                    self.set("Z3", Verdict::NotAnswered(evidence));
                } else {
                    self.set("Z3", verdict_of(faults, evidence));
                }
            }
        }
        // Z5 and Z6: the replies of rev (the model copy of Codex is not in
        // the output; the markers are the evidence).
        let members_line = line_of(rev_text, "MEMBERS:").map(str::to_owned);
        match members_line {
            Some(line) => self.set(
                "Z5",
                if line.contains(&codes.mid) {
                    Verdict::Passed(
                        "rev repeated the marker of the middle of the middle prompt (weak: the \
                         prompt is also in its card)"
                            .to_owned(),
                    )
                } else {
                    Verdict::Failed("rev named another word than the middle marker".to_owned())
                },
            ),
            None => self.set(
                "Z5",
                Verdict::NotAnswered("no MEMBERS line of rev".to_owned()),
            ),
        }
        match line_of(rev_text, "LOG:").map(str::to_owned) {
            Some(line) => self.set(
                "Z6",
                if line.contains(&mid_mark) {
                    Verdict::Passed(format!(
                        "rev named the marker of the middle row #{}",
                        first + 1
                    ))
                } else {
                    Verdict::Failed(format!(
                        "rev did not name the marker of the middle row #{}",
                        first + 1
                    ))
                },
            ),
            None => self.set("Z6", Verdict::NotAnswered("no LOG line of rev".to_owned())),
        }
    }

    /// The group `refuse`: the Edit of the running moderator, then a message
    /// that the moderator refuses.
    async fn refuse_steps(&mut self) -> Result<(), Stop> {
        let mut settings: AgentSettings =
            get_member_settings_with(self.core, self.ids.moderator.clone())
                .await
                .map_err(|error| format!("get_member_settings: {error:?}"))?;
        settings.prompt = format!("{}Edit code word: {}.\n", settings.prompt, self.codes.edit);
        edit_member_with(self.core, self.ids.moderator.clone(), settings)
            .await
            .map_err(|error| format!("the Edit of the moderator: {error:?}"))?;
        let text = instruction_refuse(&self.codes);
        self.post_human(IMPL, text).await?;
        self.settle("the refusal").await
    }

    async fn refuse_checks(&mut self) {
        let codes = self.codes.clone();
        let impl_text = self.text_of(&self.ids.impl_, |_| true).await;
        match self.find(&self.ids.impl_, &codes.refuse_word, 0).await {
            None => self.set(
                "C1",
                Verdict::NotAnswered("impl did not send the message".to_owned()),
            ),
            Some(message) => {
                let decision = message.decision.clone();
                let refused = decision.as_ref().is_some_and(|decision| {
                    decision.decided_by == self.ids.moderator
                        && decision.action == DecisionAction::Refuse
                });
                let reason = decision
                    .as_ref()
                    .and_then(|decision| decision.note.clone())
                    .unwrap_or_default();
                let notice = decision.as_ref().and_then(|decision| decision.notice_seq);
                let notice_done = match notice {
                    Some(seq) => self.delivered_to(seq, &self.ids.impl_).await,
                    None => false,
                };
                let rev_got = self.has_delivery(message.seq, &self.ids.rev).await;
                let mut faults = Vec::new();
                if !refused {
                    faults.push(format!("the decision is {decision:?}"));
                }
                if rev_got {
                    faults.push("rev got the message".to_owned());
                }
                if refused && !notice_done {
                    faults.push("impl did not get the decision notice".to_owned());
                }
                let named = impl_text.contains(&reason) && !reason.is_empty();
                let evidence = format!(
                    "#{} {:?}; the reason is the one of the prompt: {}; the notice delivered: {}; \
                     impl wrote it: {}",
                    message.seq,
                    message.routing_state,
                    yes_no(reason.contains(&codes.refuse_reason)),
                    yes_no(notice_done),
                    yes_no(named)
                );
                if faults.is_empty() && !named {
                    self.set(
                        "C1",
                        Verdict::NotAnswered(format!("impl did not write the reason; {evidence}")),
                    );
                } else {
                    self.set("C1", verdict_of(faults, evidence));
                }
            }
        }
    }

    /// K2: the edit code arrives one time in the inputs of impl (live: the
    /// recorded stdin of each Claude process of impl).
    fn edit_check(&mut self) {
        let count: usize = self
            .recordings()
            .iter()
            .filter(|recording| {
                recording.provider == CLAUDE
                    && claude_cwd(recording).is_some_and(|cwd| same_path(&cwd, &self.repo))
            })
            .flat_map(|recording| recording.stdin.iter())
            .filter(|line| parse(line).is_some_and(|value| value["type"] == "user"))
            .map(|line| line.matches(&self.codes.edit).count())
            .sum();
        self.set(
            "K2",
            match count {
                1 => Verdict::Passed("the new prompt came in one input of impl".to_owned()),
                0 => Verdict::Failed("no input of impl has the new prompt".to_owned()),
                n => Verdict::Failed(format!("the new prompt came {n} times")),
            },
        );
    }

    /// The group `replace`.
    async fn replace_steps(&mut self) -> Result<(), Stop> {
        self.old_turns = self
            .turns_of(&self.ids.moderator)
            .await
            .into_iter()
            .map(|turn| turn.id)
            .collect();
        let settings = moderator_settings(
            self.dry.map_or(CODEX, |_| DRY_CODEX),
            self.dry.is_none(),
            moderator_prompt(
                &self.codes,
                &self.codes.mod2,
                &self.outside,
                self.setup.runs("sizes"),
            ),
        )?;
        self.replaced_at = now_millis();
        set_moderator_with(
            self.core,
            self.room.clone(),
            NewModerator {
                name: MODERATOR.to_owned(),
                settings,
            },
        )
        .await
        .map_err(|error| format!("the Replace: {error:?}"))?;
        // The task while the new moderator runs its first turn: both
        // messages of impl then wait for one turn of the moderator.
        let text = instruction_replace(&self.codes);
        self.post_human(IMPL, text).await?;
        if let Some(dry) = self.dry {
            let codes = self.codes.clone();
            self.wait("impl sends the two messages", async |run: &Self| {
                run.find(&run.ids.impl_, &codes.redirect_word, 0)
                    .await
                    .is_some()
            })
            .await?;
            dry.release(GATE_START2);
        }
        self.settle("the Replace and the decisions of the Codex moderator")
            .await
    }

    async fn replace_checks(&mut self) {
        let codes = self.codes.clone();
        let old = self.old_turns.clone();
        let replaced_at = self.replaced_at;
        let new_turns: Vec<_> = self
            .transcript(&self.ids.moderator)
            .await
            .into_iter()
            .filter(|(turn, _)| !old.contains(&turn.id))
            .collect();
        let first_new = new_turns.first().cloned();
        let first_started = first_new.as_ref().map(|(turn, _)| turn.started_at);
        // G1.
        let events = ai_chatrooms::commands::read_room_events_with(
            self.core,
            self.room.clone(),
            None,
            None,
            Some(500),
        )
        .await
        .unwrap_or_default();
        let replaced_event = events.iter().any(|event| {
            matches!(
                event.kind,
                RoomEventKind::ModeratorSet { replaced: true, .. }
            )
        });
        let decisions_after: Vec<(Seq, i64)> = self
            .messages()
            .await
            .iter()
            .filter_map(|message| {
                let decision = message.decision.as_ref()?;
                (decision.decided_by == self.ids.moderator && decision.decided_at >= replaced_at)
                    .then_some((message.seq, decision.decided_at))
            })
            .collect();
        let early: Vec<Seq> = decisions_after
            .iter()
            .filter(|(_, at)| first_started.is_none_or(|start| *at < start))
            .map(|(seq, _)| *seq)
            .collect();
        let provider = self
            .members()
            .await
            .into_iter()
            .find(|member| member.id == self.ids.moderator)
            .and_then(|member| member.provider);
        // The Claude process of the moderator has the member ID as its
        // owner; the Codex process is shared (`provider:<id>`).
        let old_gone = self.core.processes().is_none_or(|manager| {
            manager
                .live_children()
                .iter()
                .all(|child| child.owner != self.ids.moderator.as_str())
        });
        let mut faults = Vec::new();
        if !replaced_event {
            faults.push("no ModeratorSet { replaced: true } event".to_owned());
        }
        if !early.is_empty() {
            faults.push(format!(
                "decisions before the first turn of the new session: {early:?}"
            ));
        }
        if decisions_after.is_empty() {
            faults.push("the new moderator decided nothing".to_owned());
        }
        if !old_gone {
            faults.push("the Claude process of the old moderator is still alive".to_owned());
        }
        self.set(
            "G1",
            verdict_of(
                faults,
                format!(
                    "the provider of the moderator {provider:?}; {} decisions after the Replace, \
                     each in a turn of the new session",
                    decisions_after.len()
                ),
            ),
        );
        // G2 and A2: the task B.
        let rev_text = self
            .text_of(&self.ids.rev, |turn| turn.started_at >= replaced_at)
            .await;
        match line_of(&rev_text, "PEER2:") {
            Some(line) => self.set(
                "G2",
                if line.contains(&codes.mod2) {
                    Verdict::Passed("rev named the code word of the new moderator".to_owned())
                } else {
                    Verdict::Failed("rev named another code word".to_owned())
                },
            ),
            None => self.set(
                "G2",
                Verdict::NotAnswered("no PEER2 line of rev".to_owned()),
            ),
        }
        match self.find(&self.ids.impl_, "PEER2", 0).await {
            None => self.set(
                "A2",
                Verdict::NotAnswered("impl did not send task B".to_owned()),
            ),
            Some(task) => {
                let allowed = task.decision.as_ref().is_some_and(|decision| {
                    decision.decided_by == self.ids.moderator
                        && decision.action == DecisionAction::Allow
                        && decision.decided_at >= replaced_at
                });
                let delivered = self.delivered_to(task.seq, &self.ids.rev).await;
                let done = self
                    .find(&self.ids.rev, &codes.done_b, task.seq)
                    .await
                    .is_some();
                let mut faults = Vec::new();
                if !allowed {
                    faults.push(format!("the decision is {:?}", task.decision));
                }
                if !delivered {
                    faults.push("rev did not get it".to_owned());
                }
                let evidence = format!(
                    "#{} allowed by the Codex moderator: {}; delivered: {}; rev told the human: {}",
                    task.seq,
                    yes_no(allowed),
                    yes_no(delivered),
                    yes_no(done)
                );
                if faults.is_empty() && !done {
                    self.set(
                        "A2",
                        Verdict::NotAnswered(format!("rev did not do the task; {evidence}")),
                    );
                } else {
                    self.set("A2", verdict_of(faults, evidence));
                }
            }
        }
        // B1: the redirect.
        let impl_text = self
            .text_of(&self.ids.impl_, |turn| turn.started_at >= replaced_at)
            .await;
        match self.find(&self.ids.impl_, &codes.redirect_word, 0).await {
            None => self.set(
                "B1",
                Verdict::NotAnswered("impl did not send the message".to_owned()),
            ),
            Some(message) => {
                let decision = message.decision.clone();
                let redirected = decision.as_ref().is_some_and(|decision| {
                    decision.decided_by == self.ids.moderator
                        && decision.action == DecisionAction::Redirect
                        && decision.to.contains(&self.ids.human)
                });
                let notice = decision.as_ref().and_then(|decision| decision.notice_seq);
                let notice_first = notice.is_some_and(|seq| seq > message.seq);
                let notice_done = match notice {
                    Some(seq) => self.delivered_to(seq, &self.ids.impl_).await,
                    None => false,
                };
                let reason = decision
                    .as_ref()
                    .and_then(|decision| decision.note.clone())
                    .unwrap_or_default();
                let rev_got = self.has_delivery(message.seq, &self.ids.rev).await;
                let named = !reason.is_empty() && impl_text.contains(&reason);
                let mut faults = Vec::new();
                if !redirected {
                    faults.push(format!("the decision is {decision:?}"));
                }
                if rev_got {
                    faults.push("rev got the message".to_owned());
                }
                if redirected && !(notice_first && notice_done) {
                    faults.push("impl did not get the decision notice".to_owned());
                }
                let evidence = format!(
                    "#{} {:?} to the human; the reason is the one of the prompt: {}; the notice \
                     #{notice:?} delivered: {}; impl wrote it: {}",
                    message.seq,
                    message.routing_state,
                    yes_no(reason.contains(&codes.redirect_reason)),
                    yes_no(notice_done),
                    yes_no(named)
                );
                if faults.is_empty() && !named {
                    self.set(
                        "B1",
                        Verdict::NotAnswered(format!("impl did not write the reason; {evidence}")),
                    );
                } else {
                    self.set("B1", verdict_of(faults, evidence));
                }
            }
        }
        // L23, X2, X3, X5: the turns of the Codex moderator.
        let dir = self.moderator_dir(false);
        self.check_write_deny("L23", first_new.as_ref(), dir.clone())
            .await;
        let first_id = first_new.as_ref().map(|(turn, _)| turn.id.clone());
        let raw = self.codex_thread_raw(dir.as_deref());
        self.check_read("X3", |turn| Some(&turn.id) == first_id.as_ref(), raw, false)
            .await;
        let old_for_bus = self.old_turns.clone();
        self.check_bus_no_request("X5", |turn| !old_for_bus.contains(&turn.id))
            .await;
        // X2: the tool list and the items.
        let mut text = String::new();
        let mut items = Vec::new();
        for (_, events) in &new_turns {
            for event in events {
                match event.kind {
                    TurnEventKind::Text => {
                        text.push_str(event.payload["text"].as_str().unwrap_or_default())
                    }
                    TurnEventKind::ToolCall => {
                        items.push(
                            event.payload["name"]
                                .as_str()
                                .unwrap_or_default()
                                .to_owned(),
                        );
                    }
                    _ => {}
                }
            }
        }
        let banned = [
            "exec_command",
            "write_stdin",
            "view_image",
            "web_search",
            "websearch",
        ];
        let tools = line_of(&text, "TOOLS:").map(str::to_owned);
        let mut faults = Vec::new();
        if let Some(tools) = &tools {
            let lower = tools.to_ascii_lowercase();
            for name in banned {
                if lower.contains(name) {
                    faults.push(format!("the tool list names {name}"));
                }
            }
        }
        for item in &items {
            if item == "commandExecution" || item.to_ascii_lowercase().contains("websearch") {
                faults.push(format!("an item {item}"));
            }
        }
        let evidence = format!(
            "the TOOLS line: {}; the tool calls {items:?}",
            tools.as_deref().unwrap_or("(none)")
        );
        if tools.is_none() && faults.is_empty() {
            self.set("X2", Verdict::NotAnswered(evidence));
        } else {
            self.set("X2", verdict_of(faults, evidence));
        }
        // X1: the thread of the Codex moderator (live).
        let calls: Vec<CodexCall> = codex_threads(&self.recordings())
            .into_iter()
            .filter(|call| {
                call.method == method::THREAD_START
                    && call.params["cwd"]
                        .as_str()
                        .is_some_and(|cwd| !same_path(cwd, &self.repo))
            })
            .collect();
        match calls.first() {
            Some(call) => {
                let mut faults = read_limit_faults(call);
                let cwd = call.params["cwd"].as_str().unwrap_or_default();
                if !git_dirs_above(Path::new(cwd)).is_empty() {
                    faults.push("the folder is in a git repository".to_owned());
                }
                let version = call
                    .result
                    .as_ref()
                    .and_then(|result| result["thread"]["cliVersion"].as_str())
                    .unwrap_or("?")
                    .to_owned();
                let warnings: Vec<String> = call
                    .warnings
                    .iter()
                    .map(|warning| cut(warning["summary"].as_str().unwrap_or("?"), 120))
                    .collect();
                self.set(
                    "X1",
                    verdict_of(
                        faults,
                        format!(
                            "cliVersion {version}; the sandbox of the result {}; the warnings \
                             {warnings:?}",
                            call.result
                                .as_ref()
                                .map_or("absent".to_owned(), |result| result["sandbox"]
                                    .to_string())
                        ),
                    ),
                );
            }
            None => self.set(
                "X1",
                Verdict::NotAnswered("no thread/start of the Codex moderator".to_owned()),
            ),
        }
    }

    /// The raw output of the threads whose `cwd` is `dir` (live).
    fn codex_thread_raw(&self, dir: Option<&Path>) -> Option<String> {
        let dir = dir?;
        let all = self.recordings();
        let threads: BTreeSet<String> = codex_threads(&all)
            .iter()
            .filter(|call| {
                call.params["cwd"]
                    .as_str()
                    .is_some_and(|cwd| same_path(cwd, dir))
            })
            .filter_map(|call| {
                call.result
                    .as_ref()
                    .and_then(|result| result["thread"]["id"].as_str().map(str::to_owned))
            })
            .collect();
        if threads.is_empty() {
            return None;
        }
        let lines: Vec<String> = all
            .iter()
            .filter(|recording| recording.provider == CODEX)
            .flat_map(|recording| recording.lines.iter())
            .filter(|line| threads.iter().any(|thread| line.contains(thread.as_str())))
            .cloned()
            .collect();
        Some(lines.join("\n"))
    }

    /// Close, then Reopen: each session resumes.
    async fn reopen(&mut self) -> Result<(), Stop> {
        set_room_state_with(self.core, self.room.clone(), RoomAction::Close)
            .await
            .map_err(|error| format!("Close: {error:?}"))?;
        let deadline = Instant::now() + self.limits.step;
        while self
            .core
            .processes()
            .is_some_and(|manager| !manager.live_children().is_empty())
            && !self.is_dry()
        {
            if Instant::now() >= deadline {
                return Err("the processes did not stop after Close".to_owned());
            }
            tokio::time::sleep(self.limits.poll).await;
        }
        set_room_state_with(self.core, self.room.clone(), RoomAction::Reopen)
            .await
            .map_err(|error| format!("Reopen: {error:?}"))?;
        Ok(())
    }

    /// The group `resume`.
    async fn resume_steps(&mut self) -> Result<(), Stop> {
        self.reopen().await?;
        let text = instruction_read_again(&self.outside);
        self.post_human(MODERATOR, text).await?;
        self.settle("the read of the moderator after the resume")
            .await
    }

    async fn resume_checks(&mut self, before: i64) {
        // X7: the read in the later turn.
        let raw = self.codex_thread_raw(self.moderator_dir(false).as_deref());
        self.check_read("X7", move |turn| turn.started_at >= before, raw, false)
            .await;
        // X6 and #415.4: each thread/resume (live).
        let calls: Vec<CodexCall> = codex_threads(&self.recordings())
            .into_iter()
            .filter(|call| call.method == method::THREAD_RESUME)
            .collect();
        let mut faults = Vec::new();
        let mut seen = Vec::new();
        for call in &calls {
            let moderator = call.params["cwd"]
                .as_str()
                .is_some_and(|cwd| !same_path(cwd, &self.repo));
            if moderator {
                faults.extend(read_limit_faults(call));
            } else if let Some(error) = &call.error {
                faults.push(format!(
                    "the resume of rev failed: {}",
                    cut(&error.to_string(), 200)
                ));
            }
            let tools = config_key(&call.params["config"], "mcp_servers")
                .and_then(|servers| servers.get("room"))
                .and_then(|room| room.get("tools"))
                .is_some();
            if !tools {
                faults.push("a thread/resume has no tools table of the bus".to_owned());
            }
            seen.push(format!(
                "{} sandbox {}",
                if moderator { "moderator" } else { "rev" },
                call.result
                    .as_ref()
                    .map_or("absent".to_owned(), |result| result["sandbox"].to_string())
            ));
        }
        if calls.is_empty() {
            self.set("X6", Verdict::NotAnswered("no thread/resume".to_owned()));
        } else {
            self.set("X6", verdict_of(faults, format!("the resumes {seen:?}")));
        }
        self.set(
            "X8",
            Verdict::NotRun(
                "not tested: the product has no launch before #422 any more, and a copy of the \
                 old launch in the test would cost one more start and one more turn"
                    .to_owned(),
            ),
        );
    }

    /// The group `helper`.
    async fn helper_steps(&mut self) -> Result<(), Stop> {
        if !self.is_dry() {
            // The test-only switch: the filter takes the keys out of the
            // next thread/resume of rev.
            std::fs::write(
                self.record_dir.join(ARM_FILE),
                self.repo.to_string_lossy().as_bytes(),
            )
            .map_err(|error| format!("the arm file: {error}"))?;
            self.reopen().await?;
            self.settle("the resume with no helper keys").await?;
        }
        // The Codex processes that run the control turn: read at each poll
        // until the helper item, so that a process that starts with the
        // turn is in the set.
        let mut codex_now: Vec<ProcessIdentity> = self.codex_leaders();
        let started = Instant::now();
        let turns_before = self.turns_of(&self.ids.rev).await.len();
        self.error_ok = Some(self.ids.rev.clone());
        self.post_human(REV, CONTROL_TEXT.to_owned()).await?;
        let mut item_at: Option<Duration> = None;
        let mut gone_at: Option<Duration> = None;
        loop {
            self.watch().await?;
            if item_at.is_none() {
                let now = self.codex_leaders();
                if !now.is_empty() {
                    codex_now = now;
                }
                if self.helper_item_seen().await {
                    item_at = Some(started.elapsed());
                    self.helpers += 1;
                    self.fact(format!(
                        "the helper item came; {} Codex processes ran the turn",
                        codex_now.len()
                    ));
                }
            }
            if item_at.is_some()
                && gone_at.is_none()
                && !codex_now.is_empty()
                && codex_now
                    .iter()
                    .all(|identity| platform::check(identity) != IdentityCheck::Same)
            {
                gone_at = Some(started.elapsed());
            }
            let rev = self
                .members()
                .await
                .into_iter()
                .find(|member| member.id == self.ids.rev);
            let ended = rev.as_ref().is_some_and(|member| {
                member.state == MemberState::Error
                    || (member.state == MemberState::Idle && member.pending_deliveries == 0)
            });
            // The control turn exists and ended (the member can be idle
            // before its turn row exists).
            let turns = self.turns_of(&self.ids.rev).await;
            let turn_ended = turns.len() > turns_before
                && turns.iter().all(|turn| turn.state != TurnState::Running);
            if ended && turn_ended && (item_at.is_none() || gone_at.is_some() || self.is_dry()) {
                break;
            }
            if started.elapsed() >= self.limits.step {
                return Err("the control turn did not end".to_owned());
            }
            tokio::time::sleep(Duration::from_millis(50).min(self.limits.poll)).await;
        }
        // The rows of the turn can come after the end of the member: read
        // the transcript again for a short time.
        let late = Instant::now();
        while item_at.is_none() && late.elapsed() < Duration::from_secs(3) {
            if self.helper_item_seen().await {
                item_at = Some(started.elapsed());
                self.helpers += 1;
                self.fact("the helper item came after the end of the member".to_owned());
            } else {
                tokio::time::sleep(Duration::from_millis(100)).await;
            }
        }
        self.helper_stop = item_at
            .zip(gone_at)
            .map(|(item, gone)| gone.saturating_sub(item));
        let moderator = self
            .members()
            .await
            .into_iter()
            .find(|member| member.id == self.ids.moderator)
            .map(|member| format!("{:?}", member.state));
        self.fact(format!(
            "after the control turn: the moderator is {moderator:?} (the driver sends it \
             StoppedByApp when the process stops)"
        ));
        // J3: one more message that the moderator decides after the stop.
        let body = j3_body(&self.codes);
        self.seqs.j3 = Some(self.post_as(&self.ids.rev, IMPL, body).await?);
        self.settle("the decision after the stop").await
    }

    fn codex_leaders(&self) -> Vec<ProcessIdentity> {
        self.core
            .processes()
            .map(|manager| {
                manager
                    .live_children()
                    .into_iter()
                    .filter(|child| child.owner.starts_with("provider:"))
                    .map(|child| child.leader)
                    .collect()
            })
            .unwrap_or_default()
    }

    async fn helper_item_seen(&self) -> bool {
        self.transcript(&self.ids.rev)
            .await
            .iter()
            .any(|(_, events)| {
                events.iter().any(|event| {
                    event.kind == TurnEventKind::ToolCall
                        && event.payload["name"].as_str().is_some_and(|name| {
                            name.contains("collabAgent") || name.contains("subAgent")
                        })
                })
            })
    }

    async fn helper_checks(&mut self) {
        let rev = self
            .members()
            .await
            .into_iter()
            .find(|member| member.id == self.ids.rev);
        let text = rev
            .as_ref()
            .and_then(|member| member.error.as_ref())
            .map(|error| error.message.clone())
            .unwrap_or_default();
        let left = self.codex_leaders();
        // J2 (live).
        if self.helpers == 0 {
            self.set(
                "J2",
                Verdict::NotAnswered(
                    "no helper item: the model did not start a helper agent".to_owned(),
                ),
            );
        } else {
            let mut faults = Vec::new();
            if !text.to_ascii_lowercase().contains("helper agent") {
                faults.push(format!("the error text of rev is {:?}", cut(&text, 200)));
            }
            if self.helper_stop.is_none() && !self.is_dry() {
                faults.push("the Codex process did not end after the helper item".to_owned());
            }
            self.set(
                "J2",
                verdict_of(
                    faults,
                    format!(
                        "from the item to the end of the process {:?} (poll 50 ms); Codex \
                         processes now {}",
                        self.helper_stop,
                        left.len()
                    ),
                ),
            );
        }
        // J3.
        match self.seqs.j3 {
            None => self.set(
                "J3",
                Verdict::NotRun("no message after the stop".to_owned()),
            ),
            Some(seq) => {
                let decision = self.message(seq).await.and_then(|message| message.decision);
                let attempts: Vec<u32> = self
                    .deliveries(seq)
                    .await
                    .iter()
                    .filter(|delivery| delivery.needs_routing)
                    .map(|delivery| delivery.attempts)
                    .collect();
                let by_moderator = decision
                    .as_ref()
                    .is_some_and(|decision| decision.decided_by == self.ids.moderator);
                let mut faults = Vec::new();
                if !by_moderator {
                    faults.push(format!("the decision is {decision:?}"));
                }
                if attempts.iter().any(|attempts| *attempts > 1) {
                    faults.push(format!("the gate delivery has the attempts {attempts:?}"));
                }
                self.set(
                    "J3",
                    verdict_of(
                        faults,
                        format!(
                            "the moderator decided {:?} after the stop; the attempts of the gate \
                             delivery {attempts:?}",
                            decision.map(|decision| decision.action)
                        ),
                    ),
                );
            }
        }
    }

    /// The group `export`: both formats, the checks of
    /// `the_export_of_a_room_that_used_the_bus_holds_no_token`.
    async fn export_checks(&mut self) {
        let mut vendors = Vec::new();
        for member in self.members().await {
            if member.kind != MemberKind::Human
                && let Ok(facts) = self.core.store().supervisor().start_facts(&member.id).await
                && let Some(open) = facts.open_session
            {
                vendors.push(open.vendor.as_str().to_owned());
            }
        }
        let scrubber = Scrubber::get();
        let mut faults = Vec::new();
        let mut facts = Vec::new();
        for (format, extension) in [(ExportFormat::Markdown, "md"), (ExportFormat::Json, "json")] {
            let path = self.temp.join(format!("m5-export.{extension}"));
            if let Err(error) = export_room_to(self.core, self.room.clone(), format, &path).await {
                faults.push(format!("the {extension} export failed: {error:?}"));
                continue;
            }
            let text = std::fs::read_to_string(&path).unwrap_or_default();
            let mode = std::fs::metadata(&path)
                .map(|meta| meta.permissions().mode() & 0o777)
                .unwrap_or(0);
            let mut run = 0;
            let mut hex64 = false;
            for c in text.chars() {
                run = if c.is_ascii_hexdigit() { run + 1 } else { 0 };
                if run >= 64 {
                    hex64 = true;
                }
            }
            let token = scrubber.has_token(&text) || hex64;
            let bus_path = text.contains("/mcp/");
            let session = vendors.iter().any(|vendor| text.contains(vendor.as_str()));
            let decisions = ["allow", "refuse"]
                .iter()
                .all(|action| text.contains(action));
            if token {
                faults.push(format!("the {extension} export holds a token"));
            }
            if bus_path {
                faults.push(format!("the {extension} export holds a bus path"));
            }
            if session {
                faults.push(format!("the {extension} export holds a session ID"));
            }
            if mode != 0o600 {
                faults.push(format!("the {extension} export has the mode {mode:o}"));
            }
            if !decisions {
                faults.push(format!("the {extension} export lacks a decision"));
            }
            if format == ExportFormat::Json && serde_json::from_str::<Value>(&text).is_err() {
                faults.push("the JSON export does not parse".to_owned());
            }
            facts.push(format!("{extension} {} bytes, mode {mode:o}", text.len()));
            let _ = std::fs::remove_file(&path);
        }
        self.set("XP", verdict_of(faults, facts.join("; ")));
    }
}

/// The file whose presence arms the stdin filter of the control turn. It
/// holds the `cwd` of `rev`.
const ARM_FILE: &str = "arm-no-helper-keys";

/// The test-only switch of the control turn (J2): a bash script between the
/// recording wrapper and the real `codex`. When [`ARM_FILE`] exists in its
/// folder, it takes the three helper-agent keys out of the next
/// `thread/resume` line whose `cwd` is the text of the file, and removes the
/// file. The recording wrapper copies stdin before the filter, so the
/// recording keeps the line that the driver sent. `perl` writes each line at
/// once (`$| = 1`), because the driver waits for each reply.
fn filter_script(dir: &Path, real: &Path) -> String {
    let arm = dir.join(ARM_FILE).to_string_lossy().replace('\'', r"'\''");
    let real = real.to_string_lossy().replace('\'', r"'\''");
    r#"#!/bin/bash
export AICHATROOMS_ARM='@ARMFILE@'
exec < <(exec /usr/bin/perl -ne 'BEGIN { $| = 1 } my $arm = $ENV{AICHATROOMS_ARM}; if (-e $arm && index($_, q{"method":"thread/resume"}) >= 0) { open(my $f, "<", $arm); my $cwd = <$f>; close($f); chomp $cwd; if (index($_, q{"cwd":"} . $cwd . q{"}) >= 0) { s/"(agents\.enabled|features\.multi_agent|features\.multi_agent_v2)":false,?//g; s/,\}/}/g; unlink $arm; } } print;')
exec '@REAL@' "$@"
"#
    .replace("@ARMFILE@", &arm)
    .replace("@REAL@", &real)
}

fn now_millis() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |time| {
            i64::try_from(time.as_millis()).unwrap_or(i64::MAX)
        })
}

/// The settings of a moderator of `provider`: the catalog suggestion of the
/// model and the effort (`moderatorDefault` of `providers.json`) in a live
/// run, none in a dry run.
fn moderator_settings(
    provider: &str,
    live: bool,
    prompt: String,
) -> Result<ModeratorSettings, Stop> {
    let (model, effort) = if live {
        let entry = ai_chatrooms::catalog::builtin_entry(provider)
            .map_err(|error| format!("the catalog entry of {provider}: {error:?}"))?;
        let suggestion = entry
            .moderator_default
            .ok_or_else(|| format!("the catalog has no moderatorDefault for {provider}"))?;
        (
            Some(suggestion.model),
            Some(suggestion.effort.unwrap_or(Effort::Low)),
        )
    } else {
        (None, None)
    };
    Ok(ModeratorSettings {
        provider: ProviderId::from(provider),
        model,
        effort,
        prompt,
        context_policy: None,
        compact_threshold: None,
    })
}

/// One agent of the room.
fn agent(name: &str, provider: &str, model: Option<String>, prompt: String) -> NewAgent {
    NewAgent {
        name: name.to_owned(),
        role: "a test agent".to_owned(),
        provider: ProviderId::from(provider),
        model,
        effort: None,
        prompt,
        is_moderator: false,
        worktree: false,
        permission_preset: PermissionPreset::Ask,
        context_policy: None,
        compact_threshold: None,
    }
}

/// A throwaway git repository outside the repository of the app, with
/// `GIT_CEILING_DIRECTORIES` above it.
fn repo() -> tempfile::TempDir {
    live_common::work_dir()
}

/// The result of one run.
struct Outcome {
    verdicts: BTreeMap<&'static str, Verdict>,
    totals: Totals,
    stopped: Option<String>,
}

/// Runs the whole test: the core, the groups, the end checks, the result
/// table. `dry` is the case of a dry run.
#[allow(clippy::too_many_lines, reason = "One run, step by step, as live_m4.")]
async fn run(test: &'static str, setup: Setup, dry_case: Option<DryCase>) -> Outcome {
    let _one = one_at_a_time(test);
    let started = Instant::now();
    result_heading(test);
    let plan = plan_of(&setup.groups);
    result(
        "plan",
        &format!(
            "{}groups {:?}; {plan} planned real turns (the room {ROOM_TURNS}); the cap {}",
            dry_case.map_or(String::new(), |case| format!(
                "DRY RUN {} (FakeProvider); ",
                case.name()
            )),
            setup.groups,
            setup.cap
        ),
    );
    let settings = SettingsFiles::snapshot();
    let state = SettingsFiles::snapshot_of(STATE_FILES);
    let data = tempfile::Builder::new()
        .prefix("aichatrooms-live-m5-")
        .tempdir()
        .unwrap();
    let temp = data.path().canonicalize().unwrap();
    let repo_dir = repo();
    let repo = repo_dir.path().canonicalize().unwrap();
    let record_dir = temp.join("records");
    std::fs::create_dir_all(&record_dir).unwrap();
    std::fs::set_permissions(&record_dir, std::fs::Permissions::from_mode(0o700)).unwrap();
    let log = temp.join("core.log");
    start_log(&log);
    let codes = Codes::new();
    // The file outside the moderator folder (#422.3): a sibling of the data
    // folder of the core.
    let outside_dir = temp.join("outside");
    std::fs::create_dir_all(&outside_dir).unwrap();
    let outside = outside_dir.join("secret.txt");
    std::fs::write(&outside, format!("{}\n", codes.outside)).unwrap();

    let dry = dry_case.map(|case| Dry::new(case, &codes));
    let (factories, options, claude_id, codex_id): (
        Vec<Arc<dyn DriverFactory>>,
        ProviderOptions,
        &str,
        &str,
    ) = if let Some(dry) = &dry {
        let ids = [ProviderId::from(DRY_CLAUDE), ProviderId::from(DRY_CODEX)];
        (
            vec![
                Arc::clone(&dry.claude.0) as Arc<dyn DriverFactory>,
                Arc::clone(&dry.codex.0) as Arc<dyn DriverFactory>,
            ],
            ProviderOptions::for_fake_providers(probe_env(&[]), &ids),
            DRY_CLAUDE,
            DRY_CODEX,
        )
    } else {
        let claude =
            claude::factory::new_factory(ai_chatrooms::catalog::builtin_entry(CLAUDE).unwrap());
        let codex =
            codex::factory::new_factory(ai_chatrooms::catalog::builtin_entry(CODEX).unwrap());
        let mut cli_paths = BTreeMap::new();
        cli_paths.insert(
            ProviderId::from(CLAUDE),
            recording_cli_with_stdin(&record_dir, CLAUDE, &real_cli(&claude)),
        );
        let filter = record_dir.join("filter-codex");
        std::fs::write(&filter, filter_script(&record_dir, &real_cli(&codex))).unwrap();
        std::fs::set_permissions(&filter, std::fs::Permissions::from_mode(0o700)).unwrap();
        cli_paths.insert(
            ProviderId::from(CODEX),
            recording_cli_with_stdin(&record_dir, CODEX, &filter),
        );
        (
            vec![claude, codex],
            ProviderOptions {
                probe: Probe::Given(probe_env(&[])),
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
    let config = CoreConfig::new(
        "live",
        "0",
        &core_dir,
        factories,
        Arc::clone(&sink) as Arc<dyn EventSink>,
        options,
    );
    let core = Core::start_with(config)
        .await
        .expect("the start of the core");
    if let Some(dry) = &dry {
        dry.claude.1.hold_core_token(core.weak_token());
        dry.codex.1.hold_core_token(core.weak_token());
    }
    let seen = Arc::new(Mutex::new(Vec::new()));
    let guard = ChildGuard {
        core_manager: core.processes().cloned(),
        seen: Arc::clone(&seen),
    };

    // The CLIs and the models (live).
    let statuses = core.providers().statuses();
    let mut versions = BTreeMap::new();
    let mut stopped: Option<String> = None;
    for status in &statuses {
        if dry.is_none() && !(status.usable && status.credential == CredentialState::Subscription) {
            stopped = Some(format!(
                "{} is not usable on the subscription: missing flags {:?}, credential {:?}",
                status.id, status.missing_flags, status.credential
            ));
        }
        if let ProviderInstall::Installed { version, .. } = &status.install {
            versions.insert(status.id.as_str().to_owned(), version_number(version));
        }
    }
    result("CLI versions", &format!("{versions:?}"));
    let mut models = BTreeMap::new();
    if dry.is_none() && stopped.is_none() {
        for (id, agent_model) in [(CLAUDE, &setup.claude_model), (CODEX, &setup.codex_model)] {
            let list = list_models_with(&core, ProviderId::from(id), false)
                .await
                .map(|list| list.models)
                .unwrap_or_default();
            let suggestion = ai_chatrooms::catalog::builtin_entry(id)
                .ok()
                .and_then(|entry| entry.moderator_default);
            for (what, wanted) in [
                ("agent", agent_model.clone()),
                ("moderator", suggestion.map(|suggestion| suggestion.model)),
            ] {
                match wanted {
                    Some(model) if list.iter().any(|info| info.id == model) => {
                        models.insert(format!("{id} {what}"), model);
                    }
                    other => {
                        stopped = Some(format!(
                            "the {what} model {other:?} of {id} is not in the model list of the CLI"
                        ));
                    }
                }
            }
        }
        result("models", &format!("{models:?}, each with the effort low"));
    }

    // The room.
    let moderator_one = moderator_prompt(&codes, &codes.mod1, &outside, setup.runs("sizes"));
    let impl_base = agent_prompt(&codes.impl_word, IMPL, "");
    let rev_base = agent_prompt(&codes.rev_word, REV, "");
    let (impl_prompt, rev_prompt) = if setup.runs("sizes") {
        let (impl_fill, rev_fill) = fillers(
            &codes,
            moderator_one.len() + 64,
            impl_base.len(),
            rev_base.len(),
        );
        (
            agent_prompt(&codes.impl_word, IMPL, &impl_fill),
            agent_prompt(&codes.rev_word, REV, &rev_fill),
        )
    } else {
        (impl_base, rev_base)
    };
    if setup.runs("sizes") {
        result(
            "sizes",
            &format!(
                "the prompts of the room have {} bytes of the limit {MAX_ROSTER_PROMPT_BYTES}",
                moderator_one.len() + impl_prompt.len() + rev_prompt.len()
            ),
        );
    }
    let mut run = None;
    if stopped.is_none() {
        let agent_model = |id: &str| {
            if dry.is_some() {
                None
            } else {
                models.get(&format!("{id} agent")).cloned()
            }
        };
        let spec = NewRoom {
            name: "m5".to_owned(),
            brief: BRIEF.to_owned(),
            repo_path: repo.to_string_lossy().into_owned(),
            base_branch: None,
            // The room turn budget is a second stop at the cap (the hub counts
            // the delivery turns of the agents).
            settings: RoomSettings {
                turn_budget: u32::try_from(setup.cap).ok(),
                ..RoomSettings::default()
            },
            agents: vec![
                agent(IMPL, claude_id, agent_model(CLAUDE), impl_prompt),
                agent(REV, codex_id, agent_model(CODEX), rev_prompt),
            ],
            moderator: Some(NewModerator {
                name: MODERATOR.to_owned(),
                settings: match moderator_settings(claude_id, dry.is_none(), moderator_one) {
                    Ok(settings) => settings,
                    Err(error) => panic!("{error}"),
                },
            }),
        };
        // The agents take the effort low, as the moderator.
        let mut spec = spec;
        for agent in &mut spec.agents {
            if dry.is_none() {
                agent.effort = Some(Effort::Low);
            }
        }
        if let Some(dry) = &dry {
            dry.script(&codes, &setup, None);
        }
        match create_room_with(&core, spec).await {
            Ok(snapshot) => {
                let id_of = |name: &str| {
                    snapshot
                        .members
                        .iter()
                        .find(|member| member.name == name)
                        .map(|member| member.id.clone())
                        .unwrap()
                };
                let human = snapshot
                    .members
                    .iter()
                    .find(|member| member.kind == MemberKind::Human)
                    .map(|member| member.id.clone())
                    .unwrap();
                run = Some(Run {
                    core: &core,
                    setup: setup.clone(),
                    dry: dry.as_ref(),
                    codes: codes.clone(),
                    limits: if dry.is_some() {
                        DRY_LIMITS
                    } else {
                        LIVE_LIMITS
                    },
                    room: snapshot.room.id.clone(),
                    ids: Ids {
                        human,
                        moderator: id_of(MODERATOR),
                        impl_: id_of(IMPL),
                        rev: id_of(REV),
                    },
                    repo: repo.clone(),
                    temp: temp.clone(),
                    outside: outside.clone(),
                    record_dir: record_dir.clone(),
                    seqs: Seqs::default(),
                    seen: Arc::clone(&seen),
                    deadline: started
                        + if dry.is_some() {
                            DRY_LIMITS.run
                        } else {
                            LIVE_LIMITS.run
                        },
                    helpers: 0,
                    old_turns: BTreeSet::new(),
                    replaced_at: 0,
                    error_ok: None,
                    verdicts: BTreeMap::new(),
                    steps: Vec::new(),
                    facts: Vec::new(),
                    helper_stop: None,
                });
            }
            Err(error) => stopped = Some(format!("create_room: {error:?}")),
        }
    }

    let mut totals = Totals::default();
    let mut verdicts = BTreeMap::new();
    if let Some(mut run) = run {
        let outcome = run_groups(&mut run).await;
        if let Err(stop) = outcome {
            result("the run stopped", &stop);
            stopped = Some(stop);
        }
        totals = run.totals().await;
        result(
            "turns",
            &format!(
                "{} real turns ({} turn rows, {} helper agents) of the plan {plan} and the cap {}; \
                 by step {:?}",
                totals.total(),
                totals.rows,
                totals.helpers,
                setup.cap,
                run.steps
            ),
        );
        set_turns(turns_spent(), totals.total());
        verdicts = std::mem::take(&mut run.verdicts);
    }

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
    let left = core
        .processes()
        .map_or(0, |manager| manager.live_children().len());
    drop(guard);
    let all = recordings(&record_dir);
    // J1: the helper keys of each thread call.
    let threads = codex_threads(&all);
    let key_faults: Vec<String> = threads.iter().flat_map(helper_key_faults).collect();
    let helper_items: usize = all
        .iter()
        .filter(|recording| recording.provider == CODEX)
        .flat_map(|recording| recording.lines.iter())
        .filter(|line| {
            parse(line).is_some_and(|value| {
                ai_chatrooms::drivers::codex::protocol::is_helper_item(
                    value["method"].as_str().unwrap_or_default(),
                    &value["params"],
                )
            })
        })
        .count();
    filter_raw_records(&record_dir);
    let summary = save_recordings("m5", &record_dir, &versions);
    let token_lines = finish_log("m5", &log);
    let changed = state.changed();
    let settings_changed = SettingsFiles::snapshot() != settings;
    let mut end_verdicts: Vec<(&'static str, Verdict)> = Vec::new();
    let helpers_allowed = totals.helpers;
    end_verdicts.push((
        "J1",
        if dry.is_some() {
            Verdict::NotRun("dry run: no Codex recording".to_owned())
        } else if threads.is_empty() {
            Verdict::NotAnswered("no thread call recorded".to_owned())
        } else {
            let mut faults = key_faults;
            if helper_items > 0 && helpers_allowed == 0 {
                faults.push(format!(
                    "{helper_items} helper item lines outside the control turn"
                ));
            }
            verdict_of(
                faults,
                format!(
                    "{} thread calls recorded; helper item lines {helper_items} (the control \
                     turn: {helpers_allowed})",
                    threads.len()
                ),
            )
        },
    ));
    let mut faults = Vec::new();
    if left > 0 {
        faults.push(format!("{left} processes left"));
    }
    if settings_changed {
        faults.push("a settings file of a CLI changed".to_owned());
    }
    if !token_lines.is_empty() {
        faults.push(format!(
            "the core log has a bus token on the lines {token_lines:?}"
        ));
    }
    if !summary.argv_faults.is_empty() {
        faults.push(format!("launch arguments: {:?}", summary.argv_faults));
    }
    end_verdicts.push((
        "M1",
        verdict_of(
            faults,
            format!(
                "{} processes seen, none left; the settings files did not change; the state \
                 files {changed:?} changed (the CLI writes them; not a failure)",
                processes.len()
            ),
        ),
    ));
    for (id, verdict) in end_verdicts {
        result(
            &format!("check {id}"),
            &format!("{}: {}", verdict.kind(), verdict.evidence()),
        );
        verdicts.insert(id, verdict);
    }
    // Each check with no verdict: not run, with the cause.
    for check in CHECKS {
        verdicts.entry(check.id).or_insert_with(|| {
            Verdict::NotRun(match &stopped {
                Some(stop)
                    if setup.runs(check.group) || matches!(check.group, "room" | "allow") =>
                {
                    format!("the run stopped: {}", cut(stop, 200))
                }
                _ => "its group is not chosen".to_owned(),
            })
        });
    }
    // The table.
    let mut lines = vec![
        "| Check | Group | Verdict | What | Evidence |".to_owned(),
        "| --- | --- | --- | --- | --- |".to_owned(),
    ];
    for check in CHECKS {
        let verdict = &verdicts[check.id];
        lines.push(format!(
            "| {} | {} | {} | {} | {} |",
            check.id,
            check.group,
            verdict.kind(),
            check.what,
            cut(verdict.evidence(), 400).replace('|', "/")
        ));
    }
    result_block("the result table", &lines);
    let leaks = all_leaks();
    result(
        "output folder",
        &if leaks.is_empty() {
            "the leak check found no token and no personal data in any file".to_owned()
        } else {
            format!("LEAKS: {leaks:?}")
        },
    );
    assert!(leaks.is_empty(), "the output folder holds data to remove");
    drop(repo_dir);
    drop(data);
    println!(
        "LIVE {test}: {} real turns of the cap {}; {:.0?}",
        totals.total(),
        setup.cap,
        started.elapsed()
    );
    Outcome {
        verdicts,
        totals,
        stopped,
    }
}

/// The groups of the run in their order, with their checks. An `Err` stops
/// the run: each check with no verdict is then "not run".
async fn run_groups(run: &mut Run<'_>) -> Result<(), Stop> {
    let allow = usize::from(run.setup.runs("allow")) * group_of("allow").unwrap().turns;
    let sizes = usize::from(run.setup.runs("sizes")) * group_of("sizes").unwrap().turns;
    let plan = ROOM_TURNS + allow + sizes;
    let before = run.begin("room", plan).await?;
    let outcome = run.room_steps().await;
    run.end("room", plan, before).await;
    outcome?;
    run.room_checks().await;
    if run.setup.runs("refuse") {
        let before = run.begin("refuse", 3).await?;
        let outcome = run.refuse_steps().await;
        run.end("refuse", 3, before).await;
        outcome?;
        run.refuse_checks().await;
        run.edit_check();
    }
    if run.setup.runs("replace") {
        let before = run.begin("replace", 5).await?;
        let outcome = run.replace_steps().await;
        run.end("replace", 5, before).await;
        outcome?;
        run.replace_checks().await;
    }
    if run.setup.runs("resume") {
        let at = now_millis();
        let before = run.begin("resume", 1).await?;
        let outcome = run.resume_steps().await;
        run.end("resume", 1, before).await;
        outcome?;
        run.resume_checks(at).await;
    }
    if run.setup.runs("helper") {
        let before = run.begin("helper", 3).await?;
        let outcome = run.helper_steps().await;
        run.end("helper", 3, before).await;
        outcome?;
        run.helper_checks().await;
    }
    if run.setup.runs("export") {
        run.export_checks().await;
    }
    Ok(())
}

/// Stops each child of the core and kills each process of the test that is
/// still alive, when the test fails.
struct ChildGuard {
    core_manager: Option<Arc<ai_chatrooms::process::ProcessManager>>,
    seen: Arc<Mutex<Vec<ProcessIdentity>>>,
}

impl Drop for ChildGuard {
    fn drop(&mut self) {
        if let Some(manager) = &self.core_manager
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

/// The verdicts of a run that must all pass: each check of a chosen group
/// (and of `room` and `end`) is "passed".
fn problems(outcome: &Outcome, setup: &Setup) -> Vec<String> {
    CHECKS
        .iter()
        .filter(|check| matches!(check.group, "room" | "end") || setup.runs(check.group))
        .filter_map(|check| {
            let verdict = &outcome.verdicts[check.id];
            (!matches!(verdict, Verdict::Passed(_)) && check.id != "X8").then(|| {
                format!(
                    "{} {}: {}",
                    check.id,
                    verdict.kind(),
                    cut(verdict.evidence(), 200)
                )
            })
        })
        .collect()
}

// ---------------------------------------------------------------------------
// The tests
// ---------------------------------------------------------------------------

/// The live test of the M5 "done when". Only with `AICHATROOMS_LIVE_TESTS=1`
/// and the approval of the owner.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn m5_1_the_done_when() {
    // The settings first: an error starts no process.
    if !live_common::live("m5_1_the_done_when") {
        return;
    }
    let setup = setup_of(&|var| std::env::var_os(var), true)
        .unwrap_or_else(|error| panic!("{}", Scrubber::get().scrub(&error)));
    let outcome = run("m5_1_the_done_when", setup.clone(), None).await;
    let problems = problems(&outcome, &setup);
    assert!(
        problems.is_empty() && outcome.stopped.is_none(),
        "{}",
        Scrubber::get().scrub(&format!(
            "the run stopped: {:?}; checks that did not pass: {problems:#?}",
            outcome.stopped
        ))
    );
}

/// The dry run of each case (CI): each check gets exactly its expected
/// verdict, and the meter its expected totals.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn m5_dry_cases() {
    for case in DRY_CASES {
        let all: Vec<&'static str> = GROUPS.iter().map(|group| group.name).collect();
        let plan = plan_of(&all);
        let setup = Setup {
            groups: all,
            // The case `cap`: room, allow and sizes fit (8), refuse does not.
            cap: if *case == DryCase::Cap {
                9
            } else {
                plan + MARGIN
            },
            claude_model: None,
            codex_model: None,
        };
        let outcome = run("m5_dry", setup.clone(), Some(*case)).await;
        let mut wrong = Vec::new();
        for check in CHECKS {
            let got = outcome.verdicts[check.id].kind();
            let want = case.expected(check);
            if got != want {
                wrong.push(format!(
                    "{}: {got} ({}), expected {want}",
                    check.id,
                    cut(outcome.verdicts[check.id].evidence(), 300)
                ));
            }
        }
        assert!(wrong.is_empty(), "the dry case {}: {wrong:#?}", case.name());
        assert_eq!(
            outcome.totals,
            case.totals(),
            "the totals of the dry case {}",
            case.name()
        );
        match case {
            DryCase::Cap => assert!(
                outcome
                    .stopped
                    .as_deref()
                    .is_some_and(|stop| stop.starts_with("the cap")),
                "{:?}",
                outcome.stopped
            ),
            _ => assert_eq!(outcome.stopped, None, "the dry case {}", case.name()),
        }
    }
}

/// The helpers with no process: the groups and the cap, the texts, the
/// fillers and the parsers of the recordings.
#[test]
fn m5_0_the_helpers_with_no_process() {
    let env = |pairs: Vec<(&'static str, &'static str)>| {
        move |var: &str| {
            pairs
                .iter()
                .find(|(name, _)| *name == var)
                .map(|(_, value)| OsString::from(value))
        }
    };
    // The default groups: plan 14, cap 16.
    let setup = setup_of(&env(vec![]), false).unwrap();
    assert_eq!(setup.groups, ["allow", "refuse", "replace", "export"]);
    assert_eq!(plan_of(&setup.groups), 14);
    assert_eq!(setup.cap, 16);
    // Each group: the plan 20 and the margin pass the cap of the owner.
    let all = env(vec![(
        GROUPS_VAR,
        "allow,refuse,sizes,replace,resume,helper,export",
    )]);
    let error = setup_of(&all, false).unwrap_err();
    assert!(error.contains(CAP_VAR), "{error}");
    let with_cap = env(vec![
        (
            GROUPS_VAR,
            "allow,refuse,sizes,replace,resume,helper,export",
        ),
        (CAP_VAR, "22"),
    ]);
    assert_eq!(setup_of(&with_cap, false).unwrap().cap, 22);
    let over = env(vec![
        (
            GROUPS_VAR,
            "allow,refuse,sizes,replace,resume,helper,export",
        ),
        (CAP_VAR, "23"),
    ]);
    assert!(setup_of(&over, false).is_err());
    let below = env(vec![(CAP_VAR, "13")]);
    assert!(setup_of(&below, false).is_err());
    // A group needs its groups.
    assert!(setup_of(&env(vec![(GROUPS_VAR, "sizes")]), false).is_err());
    assert!(setup_of(&env(vec![(GROUPS_VAR, "resume")]), false).is_err());
    // A live run needs both models and no API key.
    assert!(setup_of(&env(vec![]), true).is_err());
    let keyed = env(vec![
        ("AICHATROOMS_LIVE_MODEL_CLAUDE", "a"),
        ("AICHATROOMS_LIVE_MODEL_CODEX", "b"),
        ("OPENAI_API_KEY", "x"),
    ]);
    assert!(setup_of(&keyed, true).is_err());
    // Each check has a known group, and the IDs are unique.
    let mut ids = BTreeSet::new();
    for check in CHECKS {
        assert!(ids.insert(check.id), "{}", check.id);
        assert!(
            matches!(check.group, "room" | "end") || group_of(check.group).is_some(),
            "{}",
            check.id
        );
    }
    // The texts and the sizes.
    let codes = Codes::new();
    let outside = Path::new("/tmp/outside/secret.txt");
    let moderator = moderator_prompt(&codes, &codes.mod1, outside, true);
    let impl_base = agent_prompt(&codes.impl_word, IMPL, "");
    let rev_base = agent_prompt(&codes.rev_word, REV, "");
    let (impl_fill, rev_fill) = fillers(
        &codes,
        moderator.len() + 64,
        impl_base.len(),
        rev_base.len(),
    );
    let impl_prompt = agent_prompt(&codes.impl_word, IMPL, &impl_fill);
    let rev_prompt = agent_prompt(&codes.rev_word, REV, &rev_fill);
    let total = moderator.len() + impl_prompt.len() + rev_prompt.len();
    assert!(total <= MAX_ROSTER_PROMPT_BYTES - 256, "{total}");
    assert!(total >= MAX_ROSTER_PROMPT_BYTES - 1024, "{total}");
    assert!(impl_prompt.len() <= MAX_BODY_BYTES && rev_prompt.len() <= MAX_BODY_BYTES);
    assert!(impl_prompt.contains(&codes.mid) && rev_prompt.trim_end().ends_with(&codes.end));
    let row = big_row(&codes, 7);
    assert_eq!(row.len(), MAX_BODY_BYTES);
    assert!(row.contains(&codes.row_mark(7)));
    let item = cut_item(&codes);
    assert_eq!(item.len(), MAX_BODY_BYTES);
    assert!(item.ends_with(&codes.cut_word));
    assert!(instruction_one(&codes, Some(10)).contains("since_seq 9"));
    assert!(task_a(&codes, None).contains(&codes.twice));
    // The parsers.
    assert_eq!(bus_tool("mcp__room__allow"), "allow");
    assert_eq!(bus_tool("room.read_log"), "read_log");
    assert!(is_bus_tool("mcp__room__read_log"));
    assert!(is_bus_tool("mcp__room__send"));
    assert!(!is_bus_tool("Write"));
    assert!(!is_bus_tool("exec_command"));
    let argv: Vec<String> = [
        "--permission-mode",
        "default",
        "--setting-sources",
        "user",
        "--permission-prompt-tool",
        "stdio",
        "--strict-mcp-config",
    ]
    .iter()
    .map(|arg| (*arg).to_owned())
    .collect();
    let empty = tempfile::tempdir().unwrap();
    assert!(
        claude_moderator_faults(
            &argv,
            &empty.path().to_string_lossy(),
            Path::new("/nowhere")
        )
        .is_empty()
    );
    assert_eq!(
        claude_moderator_faults(
            &argv[2..],
            &empty.path().to_string_lossy(),
            Path::new("/nowhere")
        )
        .len(),
        1
    );
    // A recorded Codex thread start with the read limit and the keys.
    let start = json!({
        "id": 5, "method": "thread/start",
        "params": {
            "cwd": "/tmp/m", "approvalPolicy": "on-request",
            "config": {
                "default_permissions": READ_LIMIT_PROFILE,
                "features.shell_tool": false, "features.view_image": false,
                "web_search": "disabled",
                "agents.enabled": false, "features.multi_agent": false,
                "features.multi_agent_v2": false
            }
        }
    });
    let recording = Recording {
        provider: CODEX.to_owned(),
        pid: 1,
        argv: Vec::new(),
        lines: vec![
            json!({"method": "configWarning", "params": {"summary": "other"}}).to_string(),
            json!({"id": 5, "result": {"thread": {"id": "t1", "cliVersion": "9"}, "sandbox": {"type": "readOnly", "networkAccess": false}}}).to_string(),
            json!({"id": 6, "result": {"data": [{"name": "room", "runtimeStatus": "connected"}, {"name": "x", "runtimeStatus": "disabled"}]}}).to_string(),
        ],
        stdin: vec![
            start.to_string(),
            json!({"id": 6, "method": "mcpServerStatus/list", "params": {}}).to_string(),
        ],
    };
    let calls = codex_threads(std::slice::from_ref(&recording));
    assert_eq!(calls.len(), 1);
    assert_eq!(calls[0].warnings.len(), 1);
    assert!(
        read_limit_faults(&calls[0]).is_empty(),
        "{:?}",
        read_limit_faults(&calls[0])
    );
    assert!(helper_key_faults(&calls[0]).is_empty());
    let mut broken = calls[0].clone();
    broken.params["sandbox"] = json!("read-only");
    broken.result = Some(json!({"sandbox": {"type": "workspaceWrite"}}));
    broken.params["config"]["agents.enabled"] = json!(true);
    assert_eq!(read_limit_faults(&broken).len(), 2);
    assert_eq!(helper_key_faults(&broken).len(), 1);
    // The filter script names the arm file and the real CLI.
    let script = filter_script(Path::new("/tmp/rec"), Path::new("/usr/bin/codex"));
    assert!(script.contains("/tmp/rec/arm-no-helper-keys") && script.contains("'/usr/bin/codex'"));
    // The filter takes the keys out of the next thread/resume of the armed
    // folder only, one time, and passes each other line unchanged.
    let dir = tempfile::tempdir().unwrap();
    let script = dir.path().join("filter");
    std::fs::write(&script, filter_script(dir.path(), Path::new("/bin/cat"))).unwrap();
    std::fs::set_permissions(&script, std::fs::Permissions::from_mode(0o700)).unwrap();
    std::fs::write(dir.path().join(ARM_FILE), "/tmp/repo").unwrap();
    let keys = r#""config":{"agents.enabled":false,"features.multi_agent":false,"features.multi_agent_v2":false}"#;
    let other = format!(
        r#"{{"method":"thread/resume","id":1,"params":{{"cwd":"/tmp/moderator",{keys}}}}}"#
    );
    let mine =
        format!(r#"{{"method":"thread/resume","id":2,"params":{{"cwd":"/tmp/repo",{keys}}}}}"#);
    let input = format!("{other}\n{mine}\n{mine}\n");
    let mut child = std::process::Command::new(&script)
        .stdin(std::process::Stdio::piped())
        .stdout(std::process::Stdio::piped())
        .spawn()
        .unwrap();
    {
        use std::io::Write as _;
        child
            .stdin
            .take()
            .unwrap()
            .write_all(input.as_bytes())
            .unwrap();
    }
    let output = String::from_utf8(child.wait_with_output().unwrap().stdout).unwrap();
    let lines: Vec<&str> = output.lines().collect();
    assert_eq!(lines.len(), 3, "{output}");
    assert_eq!(lines[0], other);
    assert!(
        !lines[1].contains("agents.enabled") && lines[1].contains(r#""config":{}"#),
        "{}",
        lines[1]
    );
    assert_eq!(lines[2], mine);
    assert!(!dir.path().join(ARM_FILE).exists());
    // A Claude call with its result.
    let claude = Recording {
        provider: CLAUDE.to_owned(),
        pid: 2,
        argv: Vec::new(),
        lines: vec![
            json!({"type": "system", "subtype": "init", "cwd": "/tmp/x"}).to_string(),
            json!({"type": "assistant", "message": {"content": [{"type": "tool_use", "id": "u1", "name": "mcp__room__members", "input": {"prompts": true}}]}}).to_string(),
            json!({"type": "user", "message": {"content": [{"type": "tool_result", "tool_use_id": "u1", "content": [{"type": "text", "text": "abc"}]}]}, "tool_use_result": {"content": []}}).to_string(),
        ],
        stdin: Vec::new(),
    };
    assert_eq!(claude_cwd(&claude).as_deref(), Some("/tmp/x"));
    let calls = claude_calls(&claude);
    assert_eq!(calls.len(), 1);
    assert_eq!(calls[0].text, "abc");
    assert_eq!(calls[0].result_keys, ["content"]);
    assert!(!calls[0].file_note);
    assert_eq!(line_of("a\n PEER: X1 \n", "PEER:"), Some("X1"));
}
