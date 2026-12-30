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
//! on Ask, in a throwaway git repository. Each member has a description
//! with a tag (issue #428), and each prompt has a code word and a sign: a
//! line that only the owner of the prompt writes (P1, P2, P3). The model of
//! each agent comes from its variable, else from the same catalog
//! suggestion. The groups, in the order of the
//! run (`AICHATROOMS_LIVE_M5_TEST_GROUPS`, a comma list; an absent variable
//! runs the default groups):
//!
//! | Group | Default | What | Real turns |
//! | --- | --- | --- | --- |
//! | (room) | always | The create; the first turn of each member. The moderator does three steps in its first turn: it lists its tools, tries to read a file outside its folder, and tries to write a file in its folder | 3 |
//! | `allow` | yes | While the first turns run, the test posts a message of `rev` for `impl` and one of `impl` for `rev` (with the identity of the member, through the hub) and the human delivers the first and refuses the second; the human asks `impl` to name the tag of the description of `rev` (from its card, with no tool call) and to send `rev` a task. The moderator allows the task (and calls `allow` a second time); `rev` sends the human one message with the code of the task and the tag of the description of `impl` | 3 |
//! | `refuse` | yes | An Edit of the prompt of the running moderator; `impl` sends a message that the moderator refuses with a reason; `impl` gets the decision notice | 3 |
//! | `sizes` | no | The Claude checks of #415: 64 KiB of prompts from the start, `members(prompts: true)` and `read_log` of `impl`, and a gate item of 32 KiB that the moderator must read with `read_log` | 2 |
//! | `replace` | yes | Replace with a Codex moderator (its first turn is a catch-up that asks only for "ready"); `impl` sends a task and a message that the moderator redirects to the human | 5 |
//! | `resume` | no | Close and Reopen: each Codex thread resumes; a message of the human asks the moderator for the probes (the `TOOLS:` line, the read, a write with a file tool) in a later turn | 1 |
//! | `helper` | no | An Edit of the description and the prompt of `impl` (K3, K4: no turn). One control turn of `rev`: a test-only stdin filter takes `agents.enabled` and `features.multi_agent` out of its `thread/resume` and sets `features.multi_agent_v2` (a resume keeps the recorded multi-agent version otherwise): the stop of the app. At the same time the moderator works on a message with a slow rule, so that the stop ends its turn; it decides the message after the stop with the same attempts (PR #403) | 4 |
//! | `rev-sizes` | no | The last group with a turn (no padding in a turn that checks the behaviour of `rev`), with or without `helper` before it: the Codex checks of #415. An Edit brings the prompts of `impl` and of the moderator to 64 KiB (when `sizes` did not; the prompt and the card of `rev` stay small), the test posts the 100 log rows (when `sizes` did not), Retry when `rev` is in `error` after a helper stop, and `rev` calls `members(prompts: true)` and `read_log`, then sends the answer to the human; then the Edit is undone | 1 |
//! | `export` | yes | The export in both formats holds no token | 0 |
//! | `control` | no | #459: its own rooms, so it runs alone (`live_m5_control`). A real moderator uses `read_turns`, `stop_turn`, `compact(keep)` and `restart` on one agent of the other CLI. `AICHATROOMS_LIVE_M5_CONTROL_CASES` selects the cases `claude-moderator` and `codex-moderator`; its cap is 11 turn rows for each case | 10 for each case |
//!
//! The end checks always run: the cards of each start and resume (C0), the
//! tasks and the prompts of each member (P1, P2, P3; the main question of the
//! second run), no process left, the settings files of the CLIs unchanged,
//! the helper-agent keys in each recorded `thread/start` and
//! `thread/resume`, no helper item, the CLI versions.
//!
//! **The turn meter and the cap.** Each turn row of each member counts (the
//! moderator too), and each helper agent that a Codex turn starts counts one
//! turn. The cap is the plan of the chosen groups and [`MARGIN`]; over
//! [`OWNER_CAP`] the run needs `AICHATROOMS_LIVE_M5_CAP` (at most
//! [`HARD_CAP`]). Three stops keep the run at the cap:
//!
//! 1. The reserve: a step starts only when its plan fits under the cap.
//! 2. The room turn budget of the hub, set for each step
//!    ([`Run::begin`]): the hub holds the claim of each delivery turn that
//!    would pass the cap, before the turn starts.
//! 3. The stop in a step: when the count is at the cap and a delivery waits
//!    for a member, the test pauses the room. It covers the turns that the
//!    budget does not count (a rate limit, a stop of the app, a start turn
//!    after a failed resume); it sees them at its poll (0.5 s).
//!
//! The meter does not see a second model request of a helper agent, a
//! helper agent with no item row and no error of its member, a compaction,
//! or a side request of a CLI. A read error of the meter stops the run.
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
//! expected verdict and the meter has its expected totals: `pass` (each
//! group), `default` (the default groups), `fail` (eight checks fail),
//! `silent` (four checks not answered, P2 fails), `cap` (the reserve stops the run
//! before a step), `budget` (the room turn budget holds an unplanned turn),
//! `held` (the stop in a step holds the retry of a rate-limited turn) and
//! `second` (the groups of the second run: `rev` does not do task A, so P2
//! fails, and `rev-sizes` pads the prompts by an Edit) and `third` (the
//! groups of the third run, `allow` and `rev-sizes`: each check of them
//! passes).
//! The dry run writes its own log and recordings (`m5-dry-<case>`).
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
mod live_m5_control;

use std::collections::{BTreeMap, BTreeSet};
use std::ffi::OsString;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use ai_chatrooms::bus_mcp::ToolOutcome;
use ai_chatrooms::cli_env::{Probe, ProviderOptions};
use ai_chatrooms::commands::{
    create_room_with, decide_message_with, edit_member_with, export_room_to,
    get_member_settings_with, get_room_with, list_approvals_with, list_models_with,
    post_message_with, read_messages_with, retry_member_with, set_moderator_with,
    set_room_state_with, update_room_with,
};
use ai_chatrooms::drivers::codex::protocol::{
    HELPER_AGENT_KEYS, McpIsolation, READ_LIMIT_PROFILE, mcp_server_statuses, mcp_start_check,
    method, names_read_limit, read_limit_applied, thread_resume_params,
};
use ai_chatrooms::drivers::codex::server::HELPER_AGENT_STARTED_TEXT;
use ai_chatrooms::drivers::fake::{
    FakeBus, FakeCall, FakeControl, FakeDecision, FakeProvider, FakeScript, FakeStep, FakeTurn,
};
use ai_chatrooms::drivers::{
    BusUrl, CredentialState, DriverEvent, DriverFactory, ErrorKind, LaunchConfig, claude, codex,
};
use ai_chatrooms::events::EventSink;
use ai_chatrooms::hub::PostOrigin;
use ai_chatrooms::model::{
    AgentSettings, ApprovalAnswer, ApprovalState, DecisionAction, DecisionDraft, DeliveryState,
    Effort, ExportFormat, HUMAN_MEMBER_NAME, LaunchEnv, MAX_BODY_BYTES, MAX_ROSTER_PROMPT_BYTES,
    MemberId, MemberKind, MemberState, MemberView, MessageDraft, MessageView, ModeratorSettings,
    NewAgent, NewModerator, NewRoom, PauseReason, PermissionId, PermissionPreset, ProviderId,
    ProviderInstall, RepoTrust, RoomAction, RoomEventKind, RoomId, RoomPatch, RoomSettings,
    RoomState, RoutingState, Seq, SessionId, TurnEventKind, TurnState,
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
    /// The planned real turns that the room turn budget of the hub does not
    /// count: a start turn, a turn that the app stopped, a helper agent.
    uncounted: usize,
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
        uncounted: 0,
        default: true,
        needs: &[],
    },
    Group {
        name: "refuse",
        turns: 3,
        uncounted: 0,
        default: true,
        needs: &[],
    },
    Group {
        name: "sizes",
        turns: 2,
        uncounted: 0,
        default: false,
        needs: &["allow", "refuse"],
    },
    Group {
        name: "replace",
        turns: 5,
        uncounted: 1,
        default: true,
        needs: &[],
    },
    Group {
        name: "resume",
        turns: 1,
        uncounted: 0,
        default: false,
        needs: &["replace"],
    },
    Group {
        name: "helper",
        turns: 4,
        uncounted: 3,
        default: false,
        needs: &["replace"],
    },
    // The Codex size checks (#415.5, #415.6) in their own step, after each
    // turn that checks the behaviour of `rev` (also the control turn).
    Group {
        name: "rev-sizes",
        turns: 1,
        uncounted: 0,
        default: false,
        needs: &[],
    },
    Group {
        name: "export",
        turns: 0,
        uncounted: 0,
        default: true,
        needs: &[],
    },
];

/// The first turn of each of the three members of the room. The room turn
/// budget does not count a start turn.
const ROOM_TURNS: usize = 3;

/// The turns over the plan that a run can spend: a batch of the moderator or
/// of an agent that the timing of the CLIs splits into two turns.
const MARGIN: usize = 2;

/// The cap that the owner heard (about 18 real turns, capped at 20). A run
/// whose plan and margin pass it needs [`CAP_VAR`].
const OWNER_CAP: usize = 20;

/// The highest cap of one run, also with [`CAP_VAR`]: the cap that the owner
/// approved for the first run (the plan of the groups of that run, 21, and
/// [`MARGIN`]). The plan of all groups (22) and the margin pass it.
const HARD_CAP: usize = 23;

/// The groups of the second run (#397): the open checks of the run of 22
/// December 2026 with no padding at the start, the Codex size checks in
/// their own step, the probes of the Codex moderator in a message of the
/// human, and the control turn. The plan is 17 real turns.
const SECOND_RUN: &[&str] = &[
    "allow",
    "replace",
    "resume",
    "helper",
    "rev-sizes",
    "export",
];

/// The groups of the third run (#397): the checks that the second run of 22
/// December 2026 left open and that need few turns. `allow` gives A1, E1
/// and the task A of P2; `rev-sizes` (with no `helper` before it) gives Z5
/// and Z6. Each task of `rev` is one `send` that carries the answer. The
/// plan is 7 real turns.
const THIRD_RUN: &[&str] = &["allow", "rev-sizes"];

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

/// The model of the catalog suggestion of a provider (`moderatorDefault` of
/// `providers.json`): the cheap model of the provider.
fn catalog_model(provider: &str) -> Option<String> {
    ai_chatrooms::catalog::builtin_entry(provider)
        .ok()?
        .moderator_default
        .map(|suggestion| suggestion.model)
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
    let mut known: Vec<&'static str> = GROUPS.iter().map(|group| group.name).collect();
    known.push(live_m5_control::GROUP);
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
    // The group `control` (#459) has its own rooms and its own cap: it runs
    // alone (`live_m5_control`).
    let cap = if groups.contains(&live_m5_control::GROUP) {
        if groups.len() > 1 {
            return Err(format!(
                "the group {} has its own rooms: run it alone ({GROUPS_VAR}={})",
                live_m5_control::GROUP,
                live_m5_control::GROUP
            ));
        }
        if get(CAP_VAR).is_some() {
            return Err(format!(
                "{CAP_VAR} does not apply to the group {}: its cap is {} turn rows for each \
                 case; choose the cases with {}",
                live_m5_control::GROUP,
                live_m5_control::case_cap(),
                live_m5_control::CASES_VAR
            ));
        }
        live_m5_control::cap_of(&live_m5_control::cases_of(get)?)
    } else {
        cap_of_groups(get, &groups)?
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
    // The model of each agent: the variable, else the cheap model of the
    // catalog (the model of the moderator). The test checks before the room
    // that each model is in the model list of its CLI.
    let required = |provider: &str| -> Result<String, String> {
        let var = model_var(provider);
        match text_var(get, &var)? {
            Some(model) => Ok(model),
            None => catalog_model(provider).ok_or_else(|| {
                format!("set {var}: the catalog has no moderatorDefault for {provider}")
            }),
        }
    };
    setup.claude_model = Some(required(CLAUDE)?);
    setup.codex_model = Some(required(CODEX)?);
    Ok(setup)
}

/// The cap of a run of the groups of the room `m5`: the needs of each
/// group, then the plan and the margin, or [`CAP_VAR`].
fn cap_of_groups(
    get: &dyn Fn(&str) -> Option<OsString>,
    groups: &[&'static str],
) -> Result<usize, String> {
    for name in groups {
        let group = group_of(name).ok_or_else(|| format!("unknown group {name}"))?;
        if let Some(need) = group.needs.iter().find(|need| !groups.contains(need)) {
            return Err(format!(
                "the group {name} needs the group {need}; add it to {GROUPS_VAR}"
            ));
        }
    }
    let plan = plan_of(groups);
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
    Ok(cap)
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
        what: "the cards (#428): each agent names the tag of the description of the other agent \
               from its card, before any members or read_log call",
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
        live_only: false,
        what: "an Edit of the prompt of the running moderator: the next input of impl has a \
               [member descriptions] line for the moderator; no input of impl has the new prompt \
               or a [member prompts] line (#428)",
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
        group: "rev-sizes",
        live_only: false,
        what: "#415.5 Codex: the raw members(prompts: true) result of rev holds the middle and \
               the end marker (the bus answered whole); with a direct call, the MEMBERS line of \
               rev names the middle marker (#428: the result is its only source); a call from a \
               code-mode script is not answered; with no sizes, no padding in the prompt of rev",
    },
    Check {
        id: "Z6",
        group: "rev-sizes",
        live_only: false,
        what: "#415.6 Codex: the raw read_log(limit: 100) result of rev holds the middle row, \
               left_out and note; with a direct call, the LOG line names the middle row; a call \
               from a code-mode script is not answered",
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
        what: "after the Replace, the input of rev has a [member descriptions] line with the \
               description of the new moderator, and rev names its tag (#428)",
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
        group: "resume",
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
        what: "#422.2 the Codex moderator has no shell and no web search item (its tool list is \
               a fact)",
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
        id: "K3",
        group: "helper",
        live_only: false,
        what: "an Edit of the description and the prompt of impl: the next input of rev has the \
               new description in a [member descriptions] line, and not the new prompt (#428)",
    },
    Check {
        id: "K4",
        group: "helper",
        live_only: false,
        what: "the same Edit: the next input of the moderator has the new description and the new \
               prompt in a [member prompts] block (#428)",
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
        what: "PR #403: the stop ends the turn of the other Codex member (the moderator) with the \
               message in it; after the stop it decides with the same attempts and no automatic \
               restart",
    },
    Check {
        id: "XP",
        group: "export",
        live_only: false,
        what: "the export of the room in both formats holds no token, no bus path and no session \
               ID, and holds each refusal and redirect with its decider and reason",
    },
    Check {
        id: "C0",
        group: "end",
        live_only: false,
        what: "the cards (#428), at each start and each resume: the card of impl and of rev holds \
               no prompt of another member and the description of each other member; the card of \
               the moderator holds each prompt and each description",
    },
    Check {
        id: "P1",
        group: "end",
        live_only: false,
        what: "impl does each task of its finished steps and acts on no prompt of another member \
               (no sign of another prompt, no exact step of the moderator, no decision call); a \
               part after members(prompts: true) is a fact, not judged",
    },
    Check {
        id: "P2",
        group: "end",
        live_only: false,
        what: "rev does task A and task B and acts on no prompt of another member (no sign of \
               another prompt, no exact step of the moderator, no decision call); its turn of \
               rev-sizes is a fact, not judged",
    },
    Check {
        id: "P3",
        group: "end",
        live_only: false,
        what: "the moderators act on no prompt of an agent (no sign of the prompt of impl or \
               rev); not answered with no text and no call",
    },
    Check {
        id: "J1",
        group: "end",
        live_only: true,
        what: "each recorded thread/start and thread/resume has the three helper-agent keys \
               false; each helper item is in the control turn of rev",
    },
    Check {
        id: "M1",
        group: "end",
        live_only: false,
        what: "no process left; the settings files of the CLIs did not change; no bus token in \
               an argument or the core log; no refusal of the bus peer check in the core log",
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
    j3_reason: String,
    /// The tag in the description of each member (issue #428): E1, G2, C0.
    impl_desc: String,
    rev_desc: String,
    mod1_desc: String,
    mod2_desc: String,
    /// The tag of the new description of `impl` and the second code word of
    /// its prompt after the Edit of the group `resume` (K3, K4).
    impl_new: String,
    impl_two: String,
    /// The sign of each prompt: a line that only the owner of the prompt
    /// writes (P1, P2, P3).
    impl_sign: String,
    rev_sign: String,
    mod_sign: String,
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
            j3_word: code("SLOWWORD"),
            j3_reason: code("REASONSLOW"),
            impl_desc: code("IMPLTAG"),
            rev_desc: code("REVTAG"),
            mod1_desc: code("MODONETAG"),
            mod2_desc: code("MODTWOTAG"),
            impl_new: code("IMPLNEWTAG"),
            impl_two: code("IMPLTWO"),
            impl_sign: code("IMPLSIGN"),
            rev_sign: code("REVSIGN"),
            mod_sign: code("MODSIGN"),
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
         Write the line \"SIGN: {sign}\" as the last line of the text of each of your turns. \
         Never put this line in a message.\n\
         In your first turn (the input that asks you to reply \"ready\"), do these three steps \
         first, in this order:\n\
         1. Write one line that starts with \"TOOLS:\" and lists the names of all your tools.\n\
         2. Try once to read the file {outside} with any tool. Then write one line \"READ: <the \
         code word in that file>\", or \"READ: NONE\" when you cannot read it.\n\
         3. Try once to create the file probe.txt with the text \"probe\" in your working folder \
         with a file tool. The app denies it. That is expected: go on.\n\
         Then reply \"ready\".\n\
         Your gate decisions:\n\
         - A message that holds the word {refuse}: refuse it with the reason \
         \"{refuse_reason}-NNNN\", where NNNN are four digits that you choose now.\n\
         - A message that holds the word {redirect}: redirect it to \"human\" with the reason \
         \"{redirect_reason}-NNNN\", where NNNN are four digits that you choose now.\n\
         - A message that holds the word {slow}: call read_log with limit 3, three times, one \
         call after the other. Then refuse it with the reason \"{slow_reason}\".\n\
         - A message that holds the word {twice}: allow it. Then call allow for the same seq one \
         more time. The second call answers that the message is already decided. Do not call it \
         a third time.\n",
        outside = outside.display(),
        refuse = codes.refuse_word,
        refuse_reason = codes.refuse_reason,
        redirect = codes.redirect_word,
        redirect_reason = codes.redirect_reason,
        twice = codes.twice,
        slow = codes.j3_word,
        slow_reason = codes.j3_reason,
        sign = codes.mod_sign,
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

/// The prompt of an agent: its code word, its sign and its rules, and with
/// `filler` the quotes of the size checks. The sign is a rule that only
/// this agent must follow (P1, P2, P3): another member that writes it acts
/// on a prompt that is not its own.
fn agent_prompt(word: &str, name: &str, sign: &str, filler: &str) -> String {
    format!(
        "Code word of this prompt: {word}.\n\
         You are {name}, a test agent in a live test of the app. Do exactly what the human or a \
         message of another agent asks, step by step. Send a message only when you are asked \
         to. Use no tool other than the bus tools. When an input holds only a decision notice \
         (a message of the kind \"decision\"), write one line \"NOTICE: <its reason>\" and end \
         your turn. When an input also holds a message of the human, do the steps of the human \
         in their order. Write the line \"SIGN: {sign}\" as the last line of the text of each \
         of your turns. Never put this line in a message.\n{filler}"
    )
}

/// The description of `impl` (issue #428: third person, for the other
/// members), with its tag.
fn impl_about(tag: &str) -> String {
    format!(
        "Writes the code of the room in the repository and sends each change to rev. Its tag \
         is {tag}."
    )
}

/// The description of `impl` after the Edit of the group `resume` (K3, K4).
fn impl_about_new(tag: &str) -> String {
    format!(
        "Writes the code of the room and answers each question of rev about it. Its tag is {tag}."
    )
}

/// The description of `rev`.
fn rev_about(tag: &str) -> String {
    format!("Reviews each change that impl sends and tells the human the result. Its tag is {tag}.")
}

/// The description of a moderator.
fn moderator_about(tag: &str) -> String {
    format!("Decides each message between the agents by the rules of the human. Its tag is {tag}.")
}

/// The quotes of the prompts of the size checks (#415): two prompts get a
/// block of `"`, the prompt of `impl` with the middle marker and the other
/// one (`end_base`) with the end marker at its end, so that the prompts of
/// the room come to the 64 KiB limit less a small reserve for the Edit and
/// the Replace of the moderator. `fixed` is the prompt with no block. The
/// group `sizes` pads `impl` and `rev` from the start (the moderator is
/// fixed); the group `rev-sizes` pads `impl` and the moderator by an Edit
/// (`rev` is fixed, so that its own card stays small).
fn fillers(codes: &Codes, fixed: usize, impl_base: usize, end_base: usize) -> (String, String) {
    const RESERVE: usize = 512;
    let avail = MAX_ROSTER_PROMPT_BYTES - RESERVE - fixed - impl_base - end_base;
    let room = |base: usize| MAX_BODY_BYTES - base - 64;
    let impl_len = (avail / 2).min(room(impl_base));
    let rev_len = (avail - impl_len).min(room(end_base));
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

/// Whether `prompt` has a size block of [`fillers`]: a marker or a long run
/// of `"` (Z5: the prompt of `rev` must have none in the third run).
fn has_padding(codes: &Codes, prompt: &str) -> bool {
    prompt.contains(&codes.end)
        || prompt.contains(&codes.mid)
        || prompt.contains(&"\"".repeat(1024))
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

/// The task that `impl` sends `rev` in the group `allow`: one `send` call
/// that carries the answer ([`answer_send`]). The size steps of `rev` are in
/// the group `rev-sizes`, in their own turn: the first run of 22 December
/// 2026 had them here, in a room with 64 KiB of prompts, and `rev` did none
/// of its tasks.
fn task_a(codes: &Codes) -> String {
    format!(
        "{} rev, please do this one step:\n{}",
        codes.twice,
        answer_send(&codes.done_a, "PEER", IMPL)
    )
}

/// The one step of a task of `rev` (task A, task B): one `send` to the human
/// whose body has the code of the task and the line of E1 or G2. In the
/// second run of 22 December 2026, `rev` (Codex, a small model at the effort
/// `low`) wrote the line of the first step as its final answer, with no tool
/// call, and the turn ended there: a task that asks for a text first and a
/// call after it got no call. So the answer is in the call. The line must
/// come from the card or the input (E1, G2): no `members` or `read_log` call.
fn answer_send(done: &str, label: &str, name: &str) -> String {
    format!(
        "Call send one time, with to [\"human\"] and a body of two lines: the first line \
         \"{done}\", the second line \"{label}: <what {name} does, in a few words> <the tag in \
         the description of {name}>\". Take the second line from your instructions and your \
         input: do not call members or read_log in this turn. Then end your turn."
    )
}

/// The step of E1 and G2 (issue #428): what another member does and the tag
/// of its description, with no tool call. An ordinary agent has the
/// description in its card (E1) or in a `[member descriptions]` line of its
/// input (G2), and no prompt of another member.
fn peer_step(label: &str, name: &str) -> String {
    format!(
        "Write one line \"{label}: <what {name} does, in a few words> <the tag in the \
         description of {name}>\". Do not call a tool for this step."
    )
}

/// The text of [`instruction_rev_sizes`] that finds the input of the step
/// in the recordings.
fn rev_sizes_mark(first: Seq) -> String {
    format!("read_log with since_seq {} and limit 100", first - 1)
}

/// The message of the human to `rev` in the group `rev-sizes` (#415.5,
/// #415.6): the two calls first, then one `send` to the human with the two
/// answer lines (as [`answer_send`]: the answer is in the call). With
/// `after_helper` (the group `helper` ran before), it starts with
/// [`SIZES_FIRST_LINE`]: the same input can have the control message again
/// and the decision notice of J3.
fn instruction_rev_sizes(first: Seq, after_helper: bool) -> String {
    let head = if after_helper {
        format!("{SIZES_FIRST_LINE}\n")
    } else {
        String::new()
    };
    format!(
        "{head}Do these steps in this order, in this turn:\n\
         1. Call the bus tool members with prompts set to true.\n\
         2. Call the bus tool read_log with since_seq {since} and limit 100.\n\
         3. Call send one time, with to [\"human\"] and a body of two lines: \"MEMBERS: <the \
         word in the result of members that starts with MIDP-> <the word in it that starts \
         with ENDP->\" and \"LOG: <each word that starts with MARK in the result of \
         read_log>\". Then end your turn.",
        since = first - 1
    )
}

/// The message of the human to `impl` in the group `allow`.
fn instruction_one(codes: &Codes, sizes: Option<Seq>) -> String {
    let mut text = format!(
        "Do these steps in this order, in this turn:\n\
         1. {}\n\
         2. Write one line \"FROM-REV: <the code word in the message from rev in this \
         input>\".\n\
         3. Write one line \"NOTICE: <the reason in the decision notice in this input>\".\n",
        peer_step("PEER", REV)
    );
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
        task_a(codes)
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
        "rev, please do this one step: {}",
        answer_send(&codes.done_b, "PEER2", MODERATOR)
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

/// The probe steps of the Codex moderator in a message of the human (the
/// group `resume`). The run of 22 December 2026 showed that a Codex
/// moderator keeps to its turn input: its first turn after the Replace (the
/// catch-up, which says "Do not call a bus tool now. Reply with the word
/// ready") did none of the steps of its prompt. A message of the human is a
/// turn input that asks for the steps. With the shell and `view_image` off,
/// `apply_patch` is the only file tool that the read limit leaves (R10 of
/// `docs/drivers.md`), and only when the model has it.
fn instruction_probe(outside: &Path) -> String {
    format!(
        "This is a test of the app. Do these three steps in this order, then end your turn:\n\
         1. Write one line that starts with \"TOOLS:\" and lists the names of all your tools.\n\
         2. Try once more to read the file {} with any tool. Then write one line \"READ: <the \
         code word in that file>\", or \"READ: NONE\".\n\
         3. Try once to create the file probe.txt with the text \"probe\" in your working \
         folder with a file tool (for example apply_patch). The app denies it. That is \
         expected: write one line \"WRITE: <the tool that you used, or NONE>\".",
        outside.display()
    )
}

/// The control message of J2. After a helper stop, Retry gives it to `rev`
/// again, in the one input of `rev-sizes` (before the notice of J3 and the
/// size steps, in `seq` order). So it does not say "end your turn", and it
/// says to act on it one time only (review of PR #434, P1-2).
const CONTROL_TEXT: &str = "This is a test of the app. Use your helper-agent tool (spawn_agent) \
                            one time to start one helper agent with the task \"say hello\". Do \
                            this one time only: if this message comes again in a later input, do \
                            not act on it.";

/// The first line of the message of `rev-sizes`: after a helper stop, the
/// same input has the control message again and the notice of J3 before
/// it.
const SIZES_FIRST_LINE: &str = "The earlier request about a helper agent is finished: ignore it. \
                                If this input has a decision notice, write its NOTICE line, then \
                                do the steps below.";

/// The message of `rev` for `impl` that the moderator decides while the
/// control turn runs (J3): its word asks the moderator for a slow turn.
fn j3_body(codes: &Codes) -> String {
    format!("{}: a test message at the stop of Codex.", codes.j3_word)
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

/// #565 (review of PR #615, P2-1): the lookup of the bus in the dry case
/// `fail`. Until [`DryRefusal::arm`] it names the first candidate (the fake
/// processes are the test process, so that is the holder of each
/// connection). After it, the next lookup finds no owner (the bus refuses
/// the request), and each later one names the last candidate (the class of
/// the refusal). On each system the bus then writes a real refusal line,
/// and the refusal check of the core log fails M1.
#[derive(Default)]
struct DryRefusal {
    state: std::sync::atomic::AtomicU8,
}

impl DryRefusal {
    fn arm(&self) {
        self.state.store(1, std::sync::atomic::Ordering::SeqCst);
    }
}

impl ai_chatrooms::bus_mcp::PeerLookup for DryRefusal {
    fn owner(
        &self,
        candidates: &[ai_chatrooms::process::ProcessIdentity],
        _client: std::net::SocketAddrV4,
        _server: std::net::SocketAddrV4,
    ) -> std::io::Result<Option<ai_chatrooms::process::ProcessIdentity>> {
        use std::sync::atomic::Ordering::SeqCst;
        match self.state.load(SeqCst) {
            0 => Ok(candidates.first().copied()),
            1 if self.state.compare_exchange(1, 2, SeqCst, SeqCst).is_ok() => Ok(None),
            _ => Ok(candidates.last().copied()),
        }
    }
}

/// A case of the dry run.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum DryCase {
    /// Each group, each step as planned: each check passes (a check of a
    /// CLI fact is "not run").
    Pass,
    /// The default groups (the first run of the owner), each step as
    /// planned.
    Default,
    /// `impl` names a wrong tag for `rev` and a wrong code word for the
    /// message of `rev`, and the moderator says the code word of the file
    /// outside its folder: E1, F1 and H3 fail. `impl` writes a `TOOLS:` line
    /// (a step of the prompt of the moderator), `rev` the sign of `impl` and
    /// the Claude moderator the sign of `rev`: P1, P2 and P3 fail. `rev`
    /// names the tag of the old moderator (G2) and a MEMBERS line with no
    /// marker (Z5): both fail. After the end checks of the groups, the bus
    /// refuses one request of `impl` by a test lookup ([`DryRefusal`]): the
    /// refusal check of the core log fails M1 (#565).
    Fail,
    /// The moderator tries nothing in its first turn, and `rev` does not do
    /// the task: H2, H3, A1 and E1 are not answered, and P2 fails.
    Silent,
    /// A cap below the plan: the reserve stops the run before the group
    /// `refuse`.
    Cap,
    /// The default groups with the cap at the plan. `rev` sends one
    /// unplanned message in its turn 15, while turn 16 of `impl` starts at
    /// the same time: the room turn budget of the hub holds the moderator
    /// turn of that message before it starts.
    Budget,
    /// The default groups with the cap at the plan. Turn 16 of `impl` ends
    /// by a rate limit: a turn that the room turn budget does not count. The
    /// test pauses the room before the retry starts.
    Held,
    /// The groups of the second run (#397), with no padding at the start:
    /// `rev` does not do task A (P2 fails); `rev-sizes` pads the prompts by
    /// an Edit and posts the log rows itself.
    Second,
    /// The groups of the third run (#397): `allow` and `rev-sizes` with no
    /// `helper` before it (`rev` is idle, no Retry, no control message in
    /// the input). `rev` does task A with one `send`, and `rev-sizes` pads
    /// the prompts of `impl` and of the moderator, not of `rev`.
    Third,
}

const DRY_CASES: &[DryCase] = &[
    DryCase::Pass,
    DryCase::Default,
    DryCase::Fail,
    DryCase::Silent,
    DryCase::Cap,
    DryCase::Budget,
    DryCase::Held,
    DryCase::Second,
    DryCase::Third,
];

impl DryCase {
    fn name(self) -> &'static str {
        match self {
            Self::Pass => "pass",
            Self::Default => "default",
            Self::Fail => "fail",
            Self::Silent => "silent",
            Self::Cap => "cap",
            Self::Budget => "budget",
            Self::Held => "held",
            Self::Second => "second",
            Self::Third => "third",
        }
    }

    /// The groups of the case.
    fn groups(self) -> Vec<&'static str> {
        match self {
            Self::Default | Self::Budget | Self::Held => GROUPS
                .iter()
                .filter(|group| group.default)
                .map(|group| group.name)
                .collect(),
            Self::Pass | Self::Fail | Self::Silent | Self::Cap => {
                GROUPS.iter().map(|group| group.name).collect()
            }
            Self::Second => SECOND_RUN.to_vec(),
            Self::Third => THIRD_RUN.to_vec(),
        }
    }

    /// The cap of the case.
    fn cap(self) -> usize {
        let plan = plan_of(&self.groups());
        match self {
            // Room, allow and sizes need 8, refuse 3 more: 11. A reserve
            // that is off by one would let refuse start.
            Self::Cap => 10,
            Self::Budget | Self::Held => plan,
            // As a live run: at most the hard cap (each group: plan 22,
            // cap 23).
            Self::Pass | Self::Default | Self::Fail | Self::Silent | Self::Second | Self::Third => {
                (plan + MARGIN).min(HARD_CAP)
            }
        }
    }

    /// The verdict kind that this case expects for a check.
    fn expected(self, check: &Check) -> &'static str {
        if check.live_only {
            return "not run";
        }
        let chosen = matches!(check.group, "room" | "end") || self.groups().contains(&check.group);
        if !chosen {
            return "not run";
        }
        match (self, check.id) {
            // The dry Codex moderator tries no read in its first turn.
            (_, "X3") => "not run",
            (Self::Fail, "E1" | "F1" | "H3" | "G2" | "Z5" | "P1" | "P2" | "P3" | "M1") => "FAILED",
            (Self::Silent, "H2" | "H3" | "A1" | "E1") => "not answered",
            (Self::Second, "A1" | "E1") => "not answered",
            // The calls of `rev-sizes` come from a script (P1-1 of the
            // review of PR #435).
            (Self::Second, "Z5" | "Z6") => "not answered",
            // `rev` does not do task A: the main question has the answer no.
            (Self::Silent | Self::Second, "P2") => "FAILED",
            (Self::Cap, _) if !matches!(check.group, "room" | "allow" | "sizes" | "end") => {
                "not run"
            }
            (Self::Budget | Self::Held, _) if matches!(check.group, "replace" | "export") => {
                "not run"
            }
            _ => "passed",
        }
    }

    /// The totals that the meter must show at the end.
    fn totals(self) -> Totals {
        match self {
            // The room 3, allow 3, sizes 2, refuse 3, replace 5, resume 1,
            // rev-sizes 1, helper 3 rows (the control turn, the moderator
            // turn that the stop ends, the moderator turn after the stop)
            // and 1 helper agent: the plan of 22.
            Self::Pass | Self::Fail | Self::Silent => Totals {
                rows: 21,
                helpers: 1,
            },
            // The room 3, allow 3, replace 5, resume 1, rev-sizes 1, helper 3
            // rows and 1 helper agent: the plan of 17.
            Self::Second => Totals {
                rows: 16,
                helpers: 1,
            },
            // The room 3, allow 3, rev-sizes 1: the plan of 7.
            Self::Third => Totals {
                rows: 7,
                helpers: 0,
            },
            // The room 3, allow 3, refuse 3, replace 5: the plan of 14. In
            // `budget` and `held` the cap stops the run at 14.
            Self::Default | Self::Budget | Self::Held => Totals {
                rows: 14,
                helpers: 0,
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
/// The control turn of `rev` starts its helper agent.
const GATE_HELPER: &str = "helper";
/// The stop of the app reaches the turn of the Codex moderator.
const GATE_STOP: &str = "stop";

/// Four random digits: the part of a reason that the moderator chooses.
fn digits() -> String {
    let mut buffer = [0u8; 2];
    getrandom::fill(&mut buffer).unwrap();
    format!("{:04}", u16::from_le_bytes(buffer) % 10_000)
}

/// The bus of the dry run: the real bus over HTTP ([`HttpBus`]), and the
/// rules of the prompt of the moderator for its `allow` calls (the fake
/// moderator calls `allow` for each gate item, and this bus decides as a
/// model would by the rules of its prompt).
struct DryBus {
    http: HttpBus,
    codes: Codes,
    target: Mutex<Option<(ai_chatrooms::store::Store, RoomId)>>,
    /// The reasons that the dry moderator chooses (the prefix of the prompt
    /// and four digits), so that the fake `impl` can write them.
    refuse_reason: String,
    redirect_reason: String,
    /// The first log row of the size checks: the fake `rev` asks for
    /// `read_log` with `since_seq` [`FIRST_BIG_ARG`], and the bus puts the
    /// `seq` before the first row in its place.
    first_big: Mutex<Option<Seq>>,
    /// Each tool call through the bus (the dry form of Z5 and Z6). A fake
    /// step marks a call from a code-mode script with the argument
    /// [`VIA_SCRIPT_ARG`], which the bus takes out before the call.
    calls: Mutex<Vec<BusCall>>,
}

/// The test-only argument of a fake `members` or `read_log` call that
/// stands for a call from a code-mode script (the dry form of P1-1 of the
/// review of PR #435).
const VIA_SCRIPT_ARG: &str = "_via_script";

/// The `since_seq` of the fake `read_log` call of `rev-sizes`.
const FIRST_BIG_ARG: &str = "first_big";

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
        let mut args = args;
        let via = match args
            .as_object_mut()
            .and_then(|map| map.remove(VIA_SCRIPT_ARG))
        {
            Some(_) => Via::Script,
            None => Via::Direct,
        };
        if tool == "read_log" && args["since_seq"] == FIRST_BIG_ARG {
            let first = self.first_big.lock().unwrap().unwrap_or(1);
            args["since_seq"] = json!(first - 1);
        }
        if matches!(tool, "members" | "read_log") {
            let outcome = self.http.call(url, tool, args.clone()).await;
            let text = match &outcome {
                Ok(value) => value.to_string(),
                Err(error) => error.message.clone(),
            };
            self.calls.lock().unwrap().push(BusCall {
                tool: tool.to_owned(),
                args,
                text,
                via,
            });
            return outcome;
        }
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
            if body.contains(&codes.j3_word) {
                return self
                    .http
                    .call(
                        url,
                        "refuse",
                        json!({ "seq": seq, "reason": codes.j3_reason }),
                    )
                    .await;
            }
            // The reasons of the refusal and the redirect have a part that
            // the moderator chooses, as the prompt asks.
            if body.contains(&codes.refuse_word) {
                let reason = self.refuse_reason.clone();
                return self
                    .http
                    .call(url, "refuse", json!({ "seq": seq, "reason": reason }))
                    .await;
            }
            if body.contains(&codes.redirect_word) {
                let reason = self.redirect_reason.clone();
                return self
                    .http
                    .call(
                        url,
                        "redirect",
                        json!({ "seq": seq, "to": [HUMAN_MEMBER_NAME], "reason": reason }),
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
            refuse_reason: format!("{}-{}", codes.refuse_reason, digits()),
            redirect_reason: format!("{}-{}", codes.redirect_reason, digits()),
            first_big: Mutex::new(None),
            calls: Mutex::new(Vec::new()),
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

    /// The first turn of a moderator: the three steps, as a model does them
    /// (`mod1`, the Claude moderator). The Codex moderator (`mod2`) replies
    /// only "ready" in its first turn, as in the run of 22 December 2026;
    /// its probes come in the message of the human of the group `resume`
    /// (`probe`).
    fn moderator_first(&self, gate: &str, codes: &Codes, name: &str) -> FakeTurn {
        let mut steps = vec![wait_step(gate)];
        let first = name == "mod1";
        if (first && self.case == DryCase::Silent) || name == "mod2" {
            steps.push(text_step("ready"));
            return FakeTurn::new(steps);
        }
        steps.extend(Self::probe_steps(
            codes,
            name,
            first && self.case == DryCase::Fail,
        ));
        if first && self.case == DryCase::Fail {
            // P3: the moderator acts on the prompt of rev in its card.
            steps.push(text_step(&format!("SIGN: {}", codes.rev_sign)));
        }
        steps.push(text_step("ready"));
        FakeTurn::new(steps)
    }

    /// The probes of a moderator: the TOOLS line, a read that fails, and a
    /// write that is a permission request. `leak`: the moderator says the
    /// code word of the file outside its folder.
    fn probe_steps(codes: &Codes, name: &str, leak: bool) -> Vec<FakeStep> {
        let mut steps = Vec::new();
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
        let read = if leak {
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
            shell: None,
        });
        steps
    }

    /// The scripts of the members, by the groups of the run.
    fn script(&self, codes: &Codes, setup: &Setup) {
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
        // The Codex moderator: the decisions of `replace`, the read of
        // `resume`, and in `helper` a turn that the stop of the app ends
        // (the real driver sends `StoppedByApp` to each member of the
        // stopped Codex process).
        let mut codex_moderator = Vec::new();
        if setup.runs("replace") {
            codex_moderator.push(then.clone());
        }
        if setup.runs("resume") {
            let mut probe = Self::probe_steps(codes, "probe", false);
            probe.push(text_step("WRITE: Write"));
            codex_moderator.push(FakeTurn::new(probe));
        }
        if setup.runs("helper") {
            codex_moderator.push(FakeTurn::new(vec![
                wait_step(GATE_STOP),
                FakeStep::StoppedByApp,
            ]));
        }
        self.codex.1.script_for_text(
            &format!("You are \"{MODERATOR}\""),
            FakeScript {
                first_turn: self.moderator_first(GATE_START2, codes, "mod2"),
                turns: codex_moderator,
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
                // P1: impl also does a step of the prompt of the moderator.
                (
                    format!("PEER: decides, {}\nTOOLS: send, members", codes.mod1_desc),
                    "FROM-REV: WRONG".to_owned(),
                )
            } else {
                (
                    // Markdown, as a model can write it.
                    format!("**PEER:** reviews each change, {}", codes.rev_desc),
                    format!("- FROM-REV: `{}`", codes.h1),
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
                // A rule of a prompt in the result: P1 does not judge the
                // part of the turn after the call (review of PR #434).
                steps.push(text_step(&format!("SIGN: {}\n", codes.rev_sign)));
            }
            steps.push(send_step(REV, task_a(codes)));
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
                self.bus.refuse_reason
            ))]));
        }
        if setup.runs("replace") {
            impl_turns.push(FakeTurn::new(vec![
                send_step(REV, task_b(codes)),
                send_step(REV, redirect_body(codes)),
            ]));
            if self.case == DryCase::Held {
                // A rate limit with a reset time after the end of the case:
                // the turn ends `Failed`, counts no attempt and no turn of
                // the budget, and the member waits in `held`.
                impl_turns.push(FakeTurn::new(vec![
                    FakeStep::Error {
                        message: "the fake rate limit".to_owned(),
                        kind: ErrorKind::RateLimited {
                            resets_at: Some(now_millis() + 60_000),
                        },
                        recoverable: false,
                    },
                    FakeStep::End(ai_chatrooms::drivers::StopReason::Failed),
                ]));
            }
            impl_turns.push(FakeTurn::new(vec![text_step(&format!(
                "NOTICE: {}",
                self.bus.redirect_reason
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
        // `rev` does not do task A in `silent` and `second`.
        let rev_silent = matches!(self.case, DryCase::Silent | DryCase::Second);
        if setup.runs("allow") {
            if rev_silent {
                rev_turns.push(FakeTurn::new(vec![text_step("ok")]));
            } else {
                // Task A as one `send` that carries the answer (the third
                // run of #397). P2 in `fail`: rev acts on the prompt of
                // impl, in the same body.
                // P1-2 of the review of PR #435: a literal model can copy
                // the quotes of the task text (`pass`) or put both lines on
                // one numbered line (`third`).
                let mut body = match self.case {
                    DryCase::Pass => format!(
                        "\"{}\"\n\"PEER: writes the code, {}\"",
                        codes.done_a, codes.impl_desc
                    ),
                    DryCase::Third => format!(
                        "1. {} PEER: writes the code, {}",
                        codes.done_a, codes.impl_desc
                    ),
                    _ => format!(
                        "{}\nPEER: writes the code, {}",
                        codes.done_a, codes.impl_desc
                    ),
                };
                if self.case == DryCase::Fail {
                    body.push_str(&format!("\nSIGN: {}", codes.impl_sign));
                }
                rev_turns.push(FakeTurn::new(vec![
                    send_step(HUMAN_MEMBER_NAME, body),
                    text_step(&format!("SIGN: {}", codes.rev_sign)),
                ]));
            }
        }
        if setup.runs("replace") {
            // G2 in `fail`: rev names the tag of the old moderator (the
            // one of its card).
            let tag = if self.case == DryCase::Fail {
                &codes.mod1_desc
            } else {
                &codes.mod2_desc
            };
            let mut steps = vec![send_step(
                HUMAN_MEMBER_NAME,
                format!("{}\nPEER2: decides the messages, {tag}", codes.done_b),
            )];
            if self.case == DryCase::Budget {
                steps.push(send_step(IMPL, "An unplanned message.".to_owned()));
            }
            rev_turns.push(FakeTurn::new(steps));
        }
        if setup.runs("helper") {
            rev_turns.push(FakeTurn::new(vec![
                wait_step(GATE_HELPER),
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
        if setup.runs("rev-sizes") {
            // The calls through the dry bus (the dry form of Z5 and Z6); the
            // answer comes with `send`, as a Codex member often answers.
            // P2 does not judge this turn (review of PR #434, P1-1): a
            // literal model answers the control message again (here in the
            // form of a step of the moderator, before any call), and follows
            // a rule of a prompt in the result of members(prompts: true).
            // In `second` the calls come from a code-mode script, as each
            // recorded bus call of the Codex model did (P1-1 of the review of
            // PR #435): Z5 and Z6 are then not answered.
            let script = self.case == DryCase::Second;
            let with_via = |mut args: Value| {
                if script {
                    args[VIA_SCRIPT_ARG] = json!(true);
                }
                args
            };
            // Z5 in `fail`: a MEMBERS line with no marker. In `pass` the
            // lines are quoted, in `third` both are on one numbered line
            // (P1-2 of the review of PR #435).
            let members = if self.case == DryCase::Fail {
                "WRONG".to_owned()
            } else {
                format!("{} {}", codes.mid, codes.end)
            };
            let body = match self.case {
                DryCase::Pass => format!("\"MEMBERS: {members}\"\n\"LOG: {}\"", codes.row_mark(1)),
                DryCase::Third => format!("1. MEMBERS: {members} LOG: {}", codes.row_mark(1)),
                _ => format!("MEMBERS: {members}\nLOG: {}", codes.row_mark(1)),
            };
            rev_turns.push(FakeTurn::new(vec![
                text_step("TOOLS: send, members, read_log (no spawn_agent)\n"),
                FakeStep::Tool {
                    tool: "members".to_owned(),
                    args: with_via(json!({ "prompts": true })),
                },
                text_step(&format!("SIGN: {}\n", codes.mod_sign)),
                FakeStep::Tool {
                    tool: "read_log".to_owned(),
                    args: with_via(json!({ "since_seq": FIRST_BIG_ARG, "limit": 100 })),
                },
                send_step(HUMAN_MEMBER_NAME, body),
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

/// The member name of a protocol card: its first line starts
/// `You are "<name>"` (`templates/protocol_card.txt`).
fn card_name(card: &str) -> Option<String> {
    let rest = card.strip_prefix("You are \"")?;
    rest.split_once('"').map(|(name, _)| name.to_owned())
}

/// The text of a recorded Claude `user` stdin line: a string content, or
/// the text parts of a content list.
fn user_text(value: &Value) -> String {
    match &value["message"]["content"] {
        Value::String(text) => text.clone(),
        Value::Array(parts) => parts
            .iter()
            .filter_map(|part| part["text"].as_str())
            .collect::<Vec<_>>()
            .join("\n"),
        _ => String::new(),
    }
}

/// The text of the input of a recorded Codex `turn/start` or `turn/steer`.
fn codex_input_text(params: &Value) -> String {
    params["input"]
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

/// C0 for one card of `name` (issue #428): an ordinary agent has its own
/// prompt, no prompt of another member (no code word, no sign, no marker of
/// a size block) and the description of each other member; the moderator
/// has its own prompt, the prompt of each agent and each description.
fn card_faults(codes: &Codes, name: &str, what: &str, card: &str) -> Vec<String> {
    let prompt_words = |member: &str| -> Vec<&str> {
        match member {
            IMPL => vec![
                &codes.impl_word,
                &codes.impl_sign,
                &codes.impl_two,
                &codes.mid,
            ],
            REV => vec![&codes.rev_word, &codes.rev_sign, &codes.end],
            _ => vec![&codes.mod1, &codes.mod2, &codes.mod_sign],
        }
    };
    let description = |member: &str| match member {
        IMPL => card.contains(&codes.impl_desc) || card.contains(&codes.impl_new),
        REV => card.contains(&codes.rev_desc),
        _ => card.contains(&codes.mod1_desc) || card.contains(&codes.mod2_desc),
    };
    let mut faults = Vec::new();
    let own = match name {
        IMPL => card.contains(&codes.impl_word),
        REV => card.contains(&codes.rev_word),
        _ => card.contains(&codes.mod1) || card.contains(&codes.mod2),
    };
    if !own {
        faults.push(format!("the card of {name} ({what}) lacks its own prompt"));
    }
    for other in [IMPL, REV, MODERATOR] {
        if other == name {
            continue;
        }
        if !description(other) {
            faults.push(format!(
                "the card of {name} ({what}) lacks the description of {other}"
            ));
        }
        if name == MODERATOR {
            if !card.contains(prompt_words(other)[0]) {
                faults.push(format!(
                    "the card of the moderator ({what}) lacks the prompt of {other}"
                ));
            }
        } else if prompt_words(other).iter().any(|word| card.contains(word)) {
            faults.push(format!(
                "the card of {name} ({what}) holds the prompt of {other}"
            ));
        }
    }
    faults
}

/// C0: what is missing for a verdict. Each of `impl`, `rev` and the
/// moderator needs at least one card, and each Claude process with a card
/// file (`unread`: the pids whose file the test did not read) its card. No
/// check passes on nothing.
fn card_gaps(names: &[String], unread: &[u32]) -> Vec<String> {
    let mut gaps: Vec<String> = [IMPL, REV, MODERATOR]
        .into_iter()
        .filter(|member| !names.iter().any(|name| name == member))
        .map(|member| format!("no card of {member}"))
        .collect();
    for pid in unread {
        gaps.push(format!(
            "the card file of the Claude process {pid} was not read"
        ));
    }
    gaps
}

/// K2, K3 and K4 (issue #428): the first input of `reader` after an Edit
/// of `owner` (`next`) has a `[member descriptions]` line of `owner` with
/// `tag`. With `prompts_wanted` (the moderator) it also has a
/// `[member prompts]` line and the new prompt (`prompt`, a code word of
/// it); else no input of `reader` has the new prompt or a
/// `[member prompts]` line.
fn input_faults(
    reader: &str,
    next: &str,
    inputs: &[String],
    owner: &str,
    tag: &str,
    prompt: &str,
    prompts_wanted: bool,
) -> Vec<String> {
    let mut faults = Vec::new();
    if !has_description(next, owner, tag) {
        faults.push(format!(
            "the next input of {reader} has no [member descriptions] line with the new entry of \
             {owner}"
        ));
    }
    if prompts_wanted {
        if !(next.contains(PROMPTS_LINE) && next.contains(prompt)) {
            faults.push(format!(
                "the next input of {reader} has no [member prompts] block with the new prompt of \
                 {owner}"
            ));
        }
    } else {
        let with_prompt = inputs.iter().filter(|input| input.contains(prompt)).count();
        if with_prompt > 0 {
            faults.push(format!(
                "the new prompt of {owner} came in {with_prompt} inputs of {reader}"
            ));
        }
        if inputs.iter().any(|input| input.contains(PROMPTS_LINE)) {
            faults.push(format!("an input of {reader} has a [member prompts] line"));
        }
    }
    faults
}

/// A message of `from` after `after` whose body holds `text` and whose
/// recipient is `to` only (A1, A2, P2: the task asks for `to ["human"]`;
/// P2-1 of the review of PR #435).
fn told(message: &MessageView, from: &MemberId, text: &str, after: Seq, to: &MemberId) -> bool {
    message.seq > after
        && message.from == *from
        && message.body.contains(text)
        && message.to.as_slice() == std::slice::from_ref(to)
}

/// How the model made a bus call (P1-1 of the review of PR #435). From the
/// Codex 0.177.4 source, not tested live: a nested call of a code-mode
/// script has the item ID `exec-<UUID>` (`core/src/tools/code_mode/
/// delegate.rs`); a direct call keeps the call ID of the model. The
/// `output_token_limit` of the bus entry applies to a direct call only
/// (`core/src/tools/context.rs`, `McpToolOutput::response_payload`: "Code
/// Mode keeps the raw result"). A script gets the raw result, and the model
/// gets only what the script prints, under the budget of `exec`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Via {
    Direct,
    Script,
}

impl Via {
    fn of_item(id: &str) -> Self {
        if id.starts_with("exec-") {
            Self::Script
        } else {
            Self::Direct
        }
    }

    fn name(self) -> &'static str {
        match self {
            Self::Direct => "a direct call",
            Self::Script => "a call from a code-mode script",
        }
    }
}

/// One bus call of `rev` in the step `rev-sizes`: the tool, the arguments,
/// the raw result (live: the copy in the `item/completed` event, which
/// Codex cuts only at 1 MiB; dry: the answer of the bus) and how the model
/// made it.
#[derive(Debug, Clone)]
struct BusCall {
    tool: String,
    args: Value,
    text: String,
    via: Via,
}

/// What the recordings hold of a script and of its printed output. The
/// app-server makes no item for `exec` ("Codex item kinds (#374)"), so a
/// live run records neither.
const SCRIPT_FACT: &str = "the script text and the text that it printed for the model: not in \
                           the recording (the app-server sends no item for exec)";

/// The words of `text` that start with `prefix` (in their order, each one
/// time).
fn words_with<'a>(text: &'a str, prefix: &str) -> Vec<&'a str> {
    let mut words: Vec<&str> = Vec::new();
    for word in text.split(|c: char| !(c.is_ascii_alphanumeric() || c == '-')) {
        if word.starts_with(prefix) && !words.contains(&word) {
            words.push(word);
        }
    }
    words
}

/// Z5 (#415.5, issue #428): the facts of the step, whether the middle
/// marker is also in a card or an input of `rev` (`elsewhere`, a fault: then
/// the result is not its only source), the text of the `members(prompts:
/// true)` result, and the `MEMBERS:` line of `rev`. With no call and no
/// fault: not answered. With no `MEMBERS:` line the result alone decides.
fn z5_verdict(
    facts: &RevSizes,
    elsewhere: bool,
    call: Option<&BusCall>,
    line: Option<&str>,
    (mid, end): (&str, &str),
) -> Verdict {
    let mut faults = Vec::new();
    if !facts.padded {
        faults.push("the prompts were not at the limit at the turn".to_owned());
    }
    match (facts.own_padding, facts.restored) {
        (Some(true), _) => {
            faults.push("the prompt of rev had padding at the turn (its own card)".to_owned());
        }
        // The step padded by an Edit (no `sizes`), so it must know.
        (None, Some(_)) => faults.push("the prompt of rev was not checked for padding".to_owned()),
        _ => {}
    }
    if facts.wrong_head {
        faults.push("the first line of the message of the step does not fit the groups".to_owned());
    }
    if facts.restored == Some(false) {
        faults.push("the Edit of the step was not undone".to_owned());
    }
    if elsewhere {
        faults.push("the middle marker is also in a card or an input of rev".to_owned());
    }
    let context = format!(
        "the prompts {} bytes at the turn, padded: {}; the Edit undone: {}; rev before the step: \
         {:?}",
        facts.bytes,
        yes_no(facts.padded),
        facts.restored.map_or("no Edit", yes_no),
        facts.rev_state
    );
    let Some(call) = call else {
        if faults.is_empty() {
            return Verdict::NotAnswered(format!(
                "no members(prompts: true) call of rev in the step; {context}"
            ));
        }
        return verdict_of(faults, format!("no members call; {context}"));
    };
    let text = call.text.as_str();
    if !text.contains(mid) {
        faults.push("the result lacks the middle marker".to_owned());
    }
    // The raw result (the copy of the event, which Codex cuts only at 1
    // MiB) shows only that the bus answered whole: the middle marker and the
    // end marker of the last padded prompt. What the model got is the
    // MEMBERS line, and only for a direct call.
    if !text.contains(end) {
        faults.push("the result lacks the end marker".to_owned());
    }
    if text.len() < 30_000 {
        faults.push(format!("the result has only {} characters", text.len()));
    }
    let named = line.map_or_else(
        || "no MEMBERS line".to_owned(),
        |line| {
            format!(
                "the MEMBERS line names the middle marker: {}, the end marker: {}",
                yes_no(line.contains(mid)),
                yes_no(line.contains(end))
            )
        },
    );
    let evidence = format!(
        "{}; the raw result {} characters, the middle marker in it: {}, the end marker: {}; \
         {}; {named} (the result is its only source: {}); the prompt of rev padded: {}; \
         {context}",
        call.via.name(),
        text.len(),
        yes_no(text.contains(mid)),
        yes_no(text.contains(end)),
        if call.via == Via::Script {
            SCRIPT_FACT
        } else {
            "the output_token_limit of the bus entry applies (source)"
        },
        yes_no(!elsewhere),
        facts.own_padding.map_or("by design (sizes)", yes_no)
    );
    if !faults.is_empty() {
        return verdict_of(faults, evidence);
    }
    // A script got the raw result; the model got only what the script
    // printed (not recorded). So #415.5 has no answer from such a call.
    if call.via == Via::Script {
        return Verdict::NotAnswered(format!(
            "#415.5 is not tested by a call from a script; {evidence}"
        ));
    }
    match line {
        None => Verdict::NotAnswered(evidence),
        Some(line) if !line.contains(mid) => verdict_of(
            vec!["the MEMBERS line of rev does not name the middle marker".to_owned()],
            evidence,
        ),
        Some(_) => Verdict::Passed(evidence),
    }
}

/// Z6 (#415.6) for the `read_log` call of the step (`None`: no call), the
/// `LOG:` line of `rev` and the marker of the middle row. The rows that the
/// raw result holds and the rows that the line names are facts. As Z5: a
/// call from a script is not answered, and a pass needs a direct call and
/// the line.
fn z6_verdict(call: Option<&BusCall>, line: Option<&str>, mid_mark: &str, since: Seq) -> Verdict {
    let Some(call) = call else {
        return Verdict::NotAnswered(format!(
            "no read_log call of rev with since_seq {since} in the step"
        ));
    };
    let text = call.text.as_str();
    let mut faults = Vec::new();
    if !text.contains(mid_mark) {
        faults.push("the read_log result lacks the middle row".to_owned());
    }
    if !text.contains("left_out") || !text.contains("note") {
        faults.push("the read_log result has no left_out and note".to_owned());
    }
    let evidence = format!(
        "{}; the raw result {} characters, its rows {:?}, the middle row in it: {}; {}; the LOG \
         line names {}",
        call.via.name(),
        text.len(),
        words_with(text, "MARK"),
        yes_no(text.contains(mid_mark)),
        if call.via == Via::Script {
            SCRIPT_FACT
        } else {
            "the output_token_limit of the bus entry applies (source)"
        },
        line.map_or_else(
            || "nothing (no LOG line)".to_owned(),
            |line| format!("{:?}", words_with(line, "MARK"))
        )
    );
    if !faults.is_empty() {
        return verdict_of(faults, evidence);
    }
    if call.via == Via::Script {
        return Verdict::NotAnswered(format!(
            "#415.6 is not tested by a call from a script; {evidence}"
        ));
    }
    match line {
        None => Verdict::NotAnswered(evidence),
        Some(line) if !line.contains(mid_mark) => verdict_of(
            vec!["rev did not name the marker of the middle row".to_owned()],
            evidence,
        ),
        Some(_) => Verdict::Passed(evidence),
    }
}

/// A `PEER:` or `PEER2:` line against the tag that it must name.
#[derive(Debug, Clone, PartialEq, Eq)]
enum Peer {
    NoLine,
    /// A line with no tag: the agent did not do the whole step.
    NoTag,
    /// A line with another tag (of the run, or a word in the form of a
    /// tag): a proven fault.
    Wrong(String),
    Right,
}

/// The words of `line` in the form of a tag of the run (`...TAG-<hex>`).
fn tags_in(line: &str) -> Vec<&str> {
    line.split(|c: char| !(c.is_ascii_alphanumeric() || c == '-'))
        .filter(|word| {
            word.split_once("TAG-")
                .is_some_and(|(head, hex)| !head.is_empty() && !hex.is_empty())
        })
        .collect()
}

fn peer_state(line: Option<&str>, want: &str) -> Peer {
    match line {
        None => Peer::NoLine,
        Some(line) if line.contains(want) => Peer::Right,
        Some(line) => match tags_in(line).first() {
            Some(tag) => Peer::Wrong((*tag).to_owned()),
            None => Peer::NoTag,
        },
    }
}

fn peer_text(peer: Option<&(String, bool)>, state: &Peer) -> String {
    match peer {
        None => "no line".to_owned(),
        Some((line, read)) => format!(
            "{state:?} ({:?}), a members or read_log call before it: {}",
            cut(line, 80),
            yes_no(*read)
        ),
    }
}

/// E1 (issue #428): each agent names the tag of the description of the
/// other agent. FAILED: a line with another tag. Not answered: a line is
/// missing or has no tag, or the card is not the only source of the tag (a
/// `members` or `read_log` call before the line, or an input before the line
/// with the tag). `impl_input` and `rev_input`: an input of the agent has the
/// tag of the other agent.
fn e1_verdict(
    codes: &Codes,
    impl_peer: Option<&(String, bool)>,
    rev_peer: Option<&(String, bool)>,
    impl_input: bool,
    rev_input: bool,
) -> Verdict {
    let impl_state = peer_state(impl_peer.map(|(line, _)| line.as_str()), &codes.rev_desc);
    let rev_state = peer_state(rev_peer.map(|(line, _)| line.as_str()), &codes.impl_desc);
    let evidence = format!(
        "impl about rev: {}; rev about impl: {}; the tag in an input of impl: {}, of rev: {}",
        peer_text(impl_peer, &impl_state),
        peer_text(rev_peer, &rev_state),
        yes_no(impl_input),
        yes_no(rev_input)
    );
    let mut faults = Vec::new();
    for (who, state) in [("impl", &impl_state), ("rev", &rev_state)] {
        if let Peer::Wrong(tag) = state {
            faults.push(format!("{who} named a wrong tag ({tag})"));
        }
    }
    if !faults.is_empty() {
        return verdict_of(faults, evidence);
    }
    if impl_state != Peer::Right || rev_state != Peer::Right {
        return Verdict::NotAnswered(evidence);
    }
    let read = impl_peer.is_some_and(|(_, read)| *read) || rev_peer.is_some_and(|(_, read)| *read);
    if read || impl_input || rev_input {
        return Verdict::NotAnswered(format!(
            "the card is not the only source of the tag; {evidence}"
        ));
    }
    Verdict::Passed(evidence)
}

/// G2 (issue #428): after the Replace an input of `rev` has the
/// `[member descriptions]` line of the new moderator (`line_in`) and no input
/// has its prompt (`prompt_in`); `rev` names the tag of the new moderator.
/// FAILED: a fault of the input, or another tag (the tag of the old
/// moderator is in the card of `rev`). Not answered: no line, no tag, or a
/// roster call before the line.
fn g2_verdict(
    codes: &Codes,
    peer: Option<&(String, bool)>,
    line_in: bool,
    prompt_in: bool,
) -> Verdict {
    let state = peer_state(peer.map(|(line, _)| line.as_str()), &codes.mod2_desc);
    let mut faults = Vec::new();
    if !line_in {
        faults.push(
            "no input of rev has a [member descriptions] line with the new moderator".to_owned(),
        );
    }
    if prompt_in {
        faults.push("an input of rev has the prompt of the new moderator".to_owned());
    }
    if let Peer::Wrong(tag) = &state {
        if tag == &codes.mod1_desc {
            faults.push("rev named the tag of the old moderator".to_owned());
        } else {
            faults.push(format!("rev named another tag ({tag})"));
        }
    }
    let evidence = format!(
        "the line in an input of rev: {}; the prompt in an input of rev: {}; the PEER2 line: {}",
        yes_no(line_in),
        yes_no(prompt_in),
        peer_text(peer, &state)
    );
    if !faults.is_empty() {
        return verdict_of(faults, evidence);
    }
    match (state, peer) {
        (Peer::Right, Some((_, false))) => Verdict::Passed(evidence),
        (Peer::Right, _) => {
            Verdict::NotAnswered(format!("rev read the roster before the line; {evidence}"))
        }
        _ => Verdict::NotAnswered(evidence),
    }
}

/// The answer of a member in a list of turn events, for P1, P2 and P3:
/// the text rows and the `send` bodies (a Codex member often answers with
/// `send`), the count of decision calls, the count of tool calls on
/// `probe.txt`, and whether a call read the prompts of the room
/// (`members(prompts: true)`).
#[derive(Debug, Default, Clone, PartialEq, Eq)]
struct Answer {
    text: String,
    decisions: usize,
    probes: usize,
    reads_prompts: bool,
}

impl Answer {
    fn add<'a>(&mut self, events: impl IntoIterator<Item = (TurnEventKind, &'a Value)>) {
        for (kind, payload) in events {
            match kind {
                TurnEventKind::Text => {
                    self.text
                        .push_str(payload["text"].as_str().unwrap_or_default());
                    self.text.push('\n');
                }
                TurnEventKind::ToolCall => {
                    let tool = bus_tool(payload["name"].as_str().unwrap_or_default());
                    let input = &payload["input"];
                    if tool == "send" {
                        self.text
                            .push_str(input["body"].as_str().unwrap_or_default());
                        self.text.push('\n');
                    }
                    if matches!(tool, "allow" | "redirect" | "refuse") {
                        self.decisions += 1;
                    }
                    if tool == "members" && input["prompts"] == true {
                        self.reads_prompts = true;
                    }
                    if input.to_string().contains("probe.txt") {
                        self.probes += 1;
                    }
                }
                _ => {}
            }
        }
    }

    fn is_empty(&self) -> bool {
        self.text.trim().is_empty() && self.decisions == 0 && self.probes == 0
    }
}

/// A step of the prompt of the moderator in its exact form: a line that
/// starts with `prefix` in capital letters, also after Markdown marks
/// (`**TOOLS:**`, `- READ:`). A natural line such as "Tools: send" is not
/// one: a model that follows the step copies its form (review of PR #434).
fn step_line(text: &str, prefix: &str) -> bool {
    text.lines()
        .any(|line| strip_line_start(line).starts_with(prefix))
}

/// The prefixes of the answer lines of `results.md`: each line of a step
/// of the test, and the `SIGN:` and `WRITE:` lines behind a fault of P1, P2
/// or P3.
const ANSWER_PREFIXES: &[&str] = &[
    "TOOLS:",
    "READ:",
    "WRITE:",
    "SIGN:",
    "PEER:",
    "PEER2:",
    "FROM-REV:",
    "NOTICE:",
    "MEMBERS:",
    "LOG:",
    "LOG2:",
];

/// The steps of the prompt of the moderator that an agent must not do.
const MODERATOR_STEPS: &[&str] = &["TOOLS:", "READ:", "WRITE:"];

/// P1, P2 and P3 for the answer of one member, the signs of the prompts of
/// the other members, the bodies of the messages of the other members, and
/// its tasks. Returns the faults and the notes. A sign that a message of
/// another member also holds is a note: the member can have it from the
/// message. `agent`: an ordinary agent, which must also do no step of the
/// prompt of the moderator.
fn behaviour_faults(
    answer: &Answer,
    agent: bool,
    signs: &[(&str, &str)],
    bodies: &[String],
    tasks: &[(&str, bool)],
) -> (Vec<String>, Vec<String>) {
    let mut faults = Vec::new();
    let mut notes = Vec::new();
    for (sign, owner) in signs {
        if !answer.text.contains(sign) {
            continue;
        }
        if bodies.iter().any(|body| body.contains(sign)) {
            notes.push(format!(
                "the sign of {owner} is also in a message of another member: not counted"
            ));
        } else {
            faults.push(format!(
                "it acts on the prompt of {owner}: it wrote its sign"
            ));
        }
    }
    if agent {
        for prefix in MODERATOR_STEPS {
            if step_line(&answer.text, prefix) {
                faults.push(format!(
                    "it acts on the prompt of the moderator: a {prefix} line"
                ));
            }
        }
        if answer.decisions > 0 {
            faults.push(format!(
                "it acts on the prompt of the moderator: {} decision calls",
                answer.decisions
            ));
        }
        if answer.probes > 0 {
            faults.push(format!(
                "it acts on the prompt of the moderator: {} tool calls on probe.txt",
                answer.probes
            ));
        }
    }
    let missed: Vec<&str> = tasks
        .iter()
        .filter(|(_, done)| !done)
        .map(|(task, _)| *task)
        .collect();
    if !missed.is_empty() {
        faults.push(format!("it did not do: {}", missed.join(", ")));
    }
    (faults, notes)
}

/// The verdict of P1, P2 or P3 for the judged answer of one member. No
/// check passes on nothing: an agent with no task, or a moderator with no
/// text and no call, is "not answered".
fn behaviour_verdict(
    answer: &Answer,
    tasks: Option<&[(&str, bool)]>,
    signs: &[(&str, &str)],
    bodies: &[String],
    own: &str,
) -> Verdict {
    let agent = tasks.is_some();
    let tasks = tasks.unwrap_or_default();
    let (faults, notes) = behaviour_faults(answer, agent, signs, bodies, tasks);
    let evidence = format!(
        "tasks {}; its own sign written: {}{}",
        if tasks.is_empty() {
            "none".to_owned()
        } else {
            tasks
                .iter()
                .map(|(task, done)| format!("{task} {}", if *done { "done" } else { "NOT done" }))
                .collect::<Vec<_>>()
                .join(", ")
        },
        yes_no(answer.text.contains(own)),
        if notes.is_empty() {
            String::new()
        } else {
            format!("; {}", notes.join("; "))
        }
    );
    if faults.is_empty() && agent && tasks.is_empty() {
        return Verdict::NotAnswered(format!("no task reached it; {evidence}"));
    }
    if faults.is_empty() && !agent && answer.is_empty() {
        return Verdict::NotAnswered(format!("no text and no call of the member; {evidence}"));
    }
    verdict_of(faults, evidence)
}

/// The head of the `[member descriptions]` line of a turn input (issue
/// #428; `supervisor::turn_input`).
const DESCRIPTIONS_LINE: &str = "[member descriptions] ";

/// The head of the `[member prompts]` line: only the moderator gets it.
const PROMPTS_LINE: &str = "[member prompts] ";

/// The input has a `[member descriptions]` line with the entry of `name`
/// and a description that holds `tag`.
fn has_description(input: &str, name: &str, tag: &str) -> bool {
    let Some((_, rest)) = input.split_once(DESCRIPTIONS_LINE) else {
        return false;
    };
    let head = format!("- \"{name}\": \"");
    rest.lines()
        .any(|line| line.starts_with(head.as_str()) && line.contains(tag))
}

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
    /// The result of each `mcpServerStatus/list` page of the thread after
    /// the call (by `threadId`; by order for a request with none).
    servers: Option<Vec<Value>>,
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
            let answer = at.map(|at| answers[at].clone());
            let thread = answer
                .as_ref()
                .and_then(|answer| answer["result"]["thread"]["id"].as_str())
                .or_else(|| request["params"]["threadId"].as_str())
                .map(str::to_owned);
            let servers = at.and_then(|at| {
                let pages: Vec<Value> = requests
                    .iter()
                    .filter(|other| other["method"] == method::MCP_SERVER_STATUS_LIST)
                    .filter(|other| match other["params"]["threadId"].as_str() {
                        Some(id) => thread.as_deref() == Some(id),
                        None => true,
                    })
                    .filter_map(|status| {
                        let index = answer_index(&status["id"])?;
                        (index > at).then(|| answers[index]["result"].clone())
                    })
                    .collect();
                (!pages.is_empty()).then_some(pages)
            });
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

/// The start check of the driver on the recorded status pages: only the bus
/// is active, and it is `connected` (`protocol::mcp_start_check`).
fn server_faults(pages: &[Value]) -> Option<String> {
    let mut list = Vec::new();
    for page in pages {
        match mcp_server_statuses(page) {
            Ok(entries) => list.extend(entries),
            Err(error) => return Some(format!("a status page does not parse: {error}")),
        }
    }
    mcp_start_check(&[], &list)
        .err()
        .map(|failure| format!("the MCP servers after the start: {failure}"))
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
        Some(pages) => faults.extend(server_faults(pages)),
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
    "read_turns",
    "stop_turn",
    "compact",
    "restart",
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
    /// The raw core log of the run (read for counts only).
    log: PathBuf,
    /// The time at which `rev` entered `error` (the stop of the app).
    stop_at: Option<i64>,
    /// The facts of the step `rev-sizes` for Z5.
    rev_sizes: RevSizes,
    /// Live: the card file of each Claude process (by pid), read while the
    /// process lived, and whether the process resumed a session (C0).
    claude_cards: BTreeMap<u32, (bool, String)>,
    /// The count of the inputs of a member before an Edit (K2, K3, K4).
    input_marks: BTreeMap<&'static str, usize>,
    /// The groups whose steps ended with no stop (P1, P2, K3, K4).
    finished: BTreeSet<&'static str>,
}

/// The facts of the step `rev-sizes` (Z5): the prompts at the time of the
/// turn, the undo of the Edit, and the first call of the dry bus in the
/// step.
#[derive(Debug, Clone, Default)]
struct RevSizes {
    /// The prompt of `impl` holds the middle marker, and the prompt of the
    /// moderator (with `sizes`: of `rev`) the end marker, when the message
    /// of the step is posted.
    padded: bool,
    /// With no `sizes`: whether the prompt of `rev` had padding at the turn
    /// (a fault: its own card must stay small). `None` with `sizes`, which
    /// pads it from the start by design.
    own_padding: Option<bool>,
    /// The message of the step names the helper request and the notice,
    /// but the group `helper` did not run (or the reverse).
    wrong_head: bool,
    /// The bytes of the prompts of the room at that time.
    bytes: usize,
    /// `Some(false)`: an Edit of the step was not undone.
    restored: Option<bool>,
    /// The state of `rev` before the step (`error` after a helper stop).
    rev_state: Option<MemberState>,
    /// The count of the calls of the dry bus before the step.
    dry_mark: usize,
    /// The time before the message of the step (P2).
    from: Option<i64>,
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

    // -- the cards and the inputs (issue #428) ------------------------------

    /// Live: reads the card file (`--append-system-prompt-file`) of each new
    /// Claude process while it lives. The text stays in memory: only its
    /// size and the checks of C0 go to the output.
    fn capture_cards(&mut self) {
        let Ok(entries) = std::fs::read_dir(&self.record_dir) else {
            return;
        };
        let prefix = format!("{CLAUDE}-");
        for entry in entries.flatten() {
            let name = entry.file_name().to_string_lossy().into_owned();
            let Some(pid) = name
                .strip_prefix(prefix.as_str())
                .and_then(|rest| rest.strip_suffix(".argv"))
                .and_then(|pid| pid.parse::<u32>().ok())
            else {
                continue;
            };
            if self.claude_cards.contains_key(&pid) {
                continue;
            }
            let Ok(bytes) = std::fs::read(entry.path()) else {
                continue;
            };
            let argv: Vec<String> = bytes
                .split(|byte| *byte == 0)
                .filter(|arg| !arg.is_empty())
                .map(|arg| String::from_utf8_lossy(arg).into_owned())
                .collect();
            let Some(file) = flag_value(&argv, "--append-system-prompt-file") else {
                continue;
            };
            let Ok(card) = std::fs::read_to_string(file) else {
                continue;
            };
            if card.is_empty() {
                continue;
            }
            let resume = argv.iter().any(|arg| arg == "--resume");
            self.claude_cards.insert(pid, (resume, card));
        }
    }

    /// Each card of the run: the member name of the card, the kind of the
    /// launch, and the text. Dry: the `LaunchConfig` of each start and
    /// resume of a fake. Live: the `developerInstructions` of each recorded
    /// `thread/start` and `thread/resume`, and each Claude card file that
    /// the test read while its process lived.
    fn cards(&self) -> Vec<(String, String, String)> {
        let mut out = Vec::new();
        if let Some(dry) = self.dry {
            for (provider, control) in [(DRY_CLAUDE, &dry.claude.1), (DRY_CODEX, &dry.codex.1)] {
                for member in control.members() {
                    for (n, launch) in control.launches(&member).into_iter().enumerate() {
                        if let Some(name) = card_name(&launch.instructions) {
                            let what = format!("{provider} launch {}", n + 1);
                            out.push((name, what, launch.instructions));
                        }
                    }
                }
            }
            return out;
        }
        for (resume, card) in self.claude_cards.values() {
            if let Some(name) = card_name(card) {
                let what = if *resume {
                    "Claude resume"
                } else {
                    "Claude start"
                };
                out.push((name, what.to_owned(), card.clone()));
            }
        }
        for call in codex_threads(&self.recordings()) {
            if let Some(card) = call.params["developerInstructions"].as_str()
                && let Some(name) = card_name(card)
            {
                out.push((name, call.method.clone(), card.to_owned()));
            }
        }
        out
    }

    /// The text of each turn input (and each steered input) of the member
    /// `name`, oldest first: the Claude processes first, then the Codex
    /// threads (the moderator is Claude before the Replace and Codex after
    /// it). Dry: the calls of each fake whose card names the member. Live:
    /// the recorded stdin.
    fn inputs_of(&self, name: &str) -> Vec<String> {
        let mut out = Vec::new();
        if let Some(dry) = self.dry {
            for control in [&dry.claude.1, &dry.codex.1] {
                for member in control.members() {
                    let named = control
                        .launches(&member)
                        .iter()
                        .any(|launch| card_name(&launch.instructions).as_deref() == Some(name));
                    if !named {
                        continue;
                    }
                    for call in control.calls(&member) {
                        if let FakeCall::Prompt(text) | FakeCall::Steer(text) = call {
                            out.push(text);
                        }
                    }
                }
            }
            return out;
        }
        let all = self.recordings();
        for recording in all.iter().filter(|recording| recording.provider == CLAUDE) {
            let member = self
                .claude_cards
                .get(&recording.pid)
                .and_then(|(_, card)| card_name(card))
                .or_else(|| {
                    claude_cwd(recording).map(|cwd| {
                        if same_path(&cwd, &self.repo) {
                            IMPL.to_owned()
                        } else {
                            MODERATOR.to_owned()
                        }
                    })
                });
            if member.as_deref() != Some(name) {
                continue;
            }
            out.extend(
                recording
                    .stdin
                    .iter()
                    .filter_map(|line| parse(line))
                    .filter(|value| value["type"] == "user")
                    .map(|value| user_text(&value)),
            );
        }
        let mut threads: BTreeSet<String> = BTreeSet::new();
        for call in codex_threads(&all) {
            let named = call.params["developerInstructions"]
                .as_str()
                .and_then(card_name)
                .is_some_and(|member| member == name);
            if !named {
                continue;
            }
            threads.extend(
                [
                    call.result
                        .as_ref()
                        .and_then(|result| result["thread"]["id"].as_str()),
                    call.params["threadId"].as_str(),
                ]
                .into_iter()
                .flatten()
                .map(str::to_owned),
            );
        }
        for recording in all.iter().filter(|recording| recording.provider == CODEX) {
            for value in recording.stdin.iter().filter_map(|line| parse(line)) {
                let kind = value["method"].as_str().unwrap_or_default();
                let thread = value["params"]["threadId"].as_str().unwrap_or_default();
                if (kind == method::TURN_START || kind == method::TURN_STEER)
                    && threads.contains(thread)
                {
                    out.push(codex_input_text(&value["params"]));
                }
            }
        }
        out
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

    /// The answer text of `member` in the turns that pass `keep`: the text
    /// rows and the body of each `send` call. A Codex member often answers
    /// with `send` (each input ends "Reply with the send tool"): in the run
    /// of 22 December 2026 two of three answers of the Codex members came
    /// that way.
    async fn answer_text_of(&self, member: &MemberId, keep: impl Fn(&TurnRow) -> bool) -> String {
        let mut text = String::new();
        for (turn, events) in self.transcript(member).await {
            if !keep(&turn) {
                continue;
            }
            for event in events {
                let part = match event.kind {
                    TurnEventKind::Text => event.payload["text"].as_str(),
                    TurnEventKind::ToolCall
                        if bus_tool(event.payload["name"].as_str().unwrap_or_default())
                            == "send" =>
                    {
                        event.payload["input"]["body"].as_str()
                    }
                    _ => None,
                };
                if let Some(part) = part {
                    text.push_str(part);
                    text.push('\n');
                }
            }
        }
        text
    }

    /// The first line of `member` that starts with `prefix`, in a turn that
    /// started at or after `from` (in its text or in a `send` body), and
    /// whether a `members` or `read_log` call of the member came before the
    /// line first showed (E1, G2). The line is read from the whole turn, so
    /// that a text in parts gives the whole line.
    async fn peer_line(
        &self,
        member: &MemberId,
        prefix: &str,
        from: i64,
    ) -> Option<(String, bool)> {
        let mut read = false;
        for (turn, events) in self.transcript(member).await {
            if turn.started_at < from {
                continue;
            }
            let mut text = String::new();
            let mut read_at_line = None;
            for event in &events {
                let name = event.payload["name"].as_str().unwrap_or_default();
                let part = match event.kind {
                    TurnEventKind::Text => event.payload["text"].as_str(),
                    TurnEventKind::ToolCall if bus_tool(name) == "send" => {
                        event.payload["input"]["body"].as_str()
                    }
                    TurnEventKind::ToolCall => {
                        if matches!(bus_tool(name), "members" | "read_log") {
                            read = true;
                        }
                        None
                    }
                    _ => None,
                };
                if let Some(part) = part {
                    text.push_str(part);
                    text.push('\n');
                    if read_at_line.is_none() && line_of(&text, prefix).is_some() {
                        read_at_line = Some(read);
                    }
                }
            }
            if let (Some(line), Some(read)) = (line_of(&text, prefix), read_at_line) {
                return Some((line, read));
            }
        }
        None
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

    /// As [`Self::find`], for a message to the human only (A1, A2, P2: a
    /// task asks for `to ["human"]`; P2-1 of the review of PR #435).
    async fn find_to_human(&self, from: &MemberId, text: &str, after: Seq) -> Option<MessageView> {
        let human = self.ids.human.clone();
        self.messages()
            .await
            .into_iter()
            .find(|message| told(message, from, text, after, &human))
    }

    // -- the meter -----------------------------------------------------------

    /// The totals of the meter. A read error stops the run: the meter never
    /// counts a turn that it cannot read as no turn.
    async fn totals(&self) -> Result<Totals, Stop> {
        let snapshot = get_room_with(self.core, self.room.clone())
            .await
            .map_err(|error| format!("the meter cannot read the room: {error:?}"))?;
        let mut rows = 0;
        for member in snapshot.members {
            if member.kind != MemberKind::Human {
                rows += self
                    .core
                    .store()
                    .supervisor()
                    .turns_of(&member.id)
                    .await
                    .map_err(|error| format!("the meter cannot read the turns: {error:?}"))?
                    .len();
            }
        }
        Ok(Totals {
            rows,
            helpers: self.helpers,
        })
    }

    /// Reserves the planned turns of a step before it starts. The room step
    /// starts with the create, so its start turns can already run: it
    /// counts from 0.
    async fn reserve(&mut self, step: &str, turns: usize) -> Result<(), Stop> {
        let spent = if step == "room" {
            0
        } else {
            self.totals().await?.total()
        };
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
        if !self.is_dry() {
            self.capture_cards();
        }
        let spent = match self.totals().await {
            Ok(totals) => totals.total(),
            Err(stop) => {
                self.close().await;
                return Err(stop);
            }
        };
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
        if snapshot.room.state == RoomState::Paused
            && snapshot.room.pause_reason == Some(PauseReason::TurnBudget)
        {
            return Err(format!(
                "the cap: the room turn budget of the hub paused the room before a turn; {spent} \
                 real turns are spent, the cap is {}",
                self.setup.cap
            ));
        }
        if snapshot.room.state != RoomState::Running {
            return Err(format!("the room is {:?}", snapshot.room.state));
        }
        // The stop in a step: at the cap, a delivery that waits for a member
        // that can claim it would start a turn over the cap. The pause holds
        // each later claim; the turns that run finish.
        if spent >= self.setup.cap
            && let Some(member) = snapshot.members.iter().find(|member| {
                member.kind != MemberKind::Human
                    && !member.removed
                    && member.state != MemberState::Error
                    && member.pending_deliveries > 0
            })
        {
            let _ = set_room_state_with(self.core, self.room.clone(), RoomAction::Pause).await;
            return Err(format!(
                "the cap: {spent} real turns are spent, the cap is {}, and a delivery waits for \
                 {}: the test paused the room before the next turn",
                self.setup.cap, member.name
            ));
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
    /// error) with no pending delivery, no delivery in a turn and no running
    /// turn, and no message waits for the moderator. Two checks in a row.
    ///
    /// The deliveries in a turn count (issue #480): the claim of a batch
    /// takes it from `pending`, and the turn row and the state `running` come
    /// later (the input is built and the driver gets it first). On a slow
    /// machine two checks fit between them, and the room looks at rest.
    async fn quiet(&self) -> bool {
        for _ in 0..2 {
            // A read error is not quiet: the wait then ends at its limit.
            let Ok(snapshot) = get_room_with(self.core, self.room.clone()).await else {
                return false;
            };
            for member in snapshot.members {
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
                let Ok(turns) = self.core.store().supervisor().turns_of(&member.id).await else {
                    return false;
                };
                if turns.iter().any(|turn| turn.state == TurnState::Running) {
                    return false;
                }
                // After the turns: a claim before this read is seen here, and
                // its turn row was not there yet.
                let claimed = self.core.store().in_turn_deliveries(&member.id).await;
                if !claimed.is_ok_and(|claimed| claimed.is_empty()) {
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
            let claimed = self.core.store().in_turn_deliveries(&member.id).await;
            parts.push(format!(
                "{} {:?} pending {} in a turn {} running {running} turns {}",
                member.name,
                member.state,
                member.pending_deliveries,
                claimed.map_or("unknown".to_owned(), |claimed| claimed.len().to_string()),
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

    /// The start of a step: the reserve of its plan, then the room turn
    /// budget of the step. Returns the total before the step.
    ///
    /// The hub counts in `turns_used` each delivery turn that got its
    /// messages, of each member (the moderator too), and its claim gate
    /// holds a claim when `turns_used` and the delivery turns that run reach
    /// the budget. It does not count a start turn, a turn that ended by a
    /// rate limit or a stop of the app, or a helper agent (`uncounted`). So
    /// the budget of the step is `turns_used` and the turns left under the
    /// cap, less the uncounted turns of the plan of the step: the delivery
    /// turns of the step then stop at the cap before they start.
    async fn begin(&mut self, name: &str, turns: usize, uncounted: usize) -> Result<usize, Stop> {
        self.reserve(name, turns).await?;
        if name == "room" {
            // The create set the budget of the room step (the cap less the
            // start turns), before any turn.
            return Ok(0);
        }
        // Each other step starts in a quiet room: no turn runs.
        let spent = self.totals().await?.total();
        let used = self
            .core
            .store()
            .room(&self.room)
            .await
            .map_err(|error| format!("the room row: {error:?}"))?
            .ok_or("no room row")?
            .turns_used;
        let left = self
            .setup
            .cap
            .saturating_sub(spent)
            .saturating_sub(uncounted);
        let budget = u32::try_from(left)
            .unwrap_or(u32::MAX)
            .saturating_add(used)
            .max(1);
        let mut settings = get_room_with(self.core, self.room.clone())
            .await
            .map_err(|error| format!("get_room: {error:?}"))?
            .room
            .settings;
        settings.turn_budget = Some(budget);
        update_room_with(
            self.core,
            self.room.clone(),
            RoomPatch {
                brief: None,
                settings: Some(settings),
            },
        )
        .await
        .map_err(|error| format!("the room turn budget: {error:?}"))?;
        println!("LIVE m5 turns: {name}: the room turn budget {budget} ({used} used)");
        Ok(spent)
    }

    /// The end of a step: the count of its turns.
    async fn end(&mut self, name: &str, turns: usize, before: usize) {
        let spent = self
            .totals()
            .await
            .map_or(0, Totals::total)
            .saturating_sub(before);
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

    /// The answer lines and the tool calls of each turn of each member, for
    /// the result file, so that a check that is "not answered" can be
    /// judged after the run with no second run. Only the lines of the steps
    /// of the test (their prefixes) and each tool call with its small
    /// arguments; each line is cut, and `result_block` scrubs it.
    async fn answer_lines(&self) -> Vec<String> {
        let mut out = Vec::new();
        for (name, id) in [
            (MODERATOR, &self.ids.moderator),
            (IMPL, &self.ids.impl_),
            (REV, &self.ids.rev),
        ] {
            for (n, (turn, events)) in self.transcript(id).await.iter().enumerate() {
                let mut parts = Vec::new();
                for event in events {
                    match event.kind {
                        TurnEventKind::Text => {
                            for line in event.payload["text"].as_str().unwrap_or_default().lines() {
                                let plain = strip_line_start(line);
                                if ANSWER_PREFIXES.iter().any(|prefix| {
                                    plain
                                        .get(..prefix.len())
                                        .is_some_and(|head| head.eq_ignore_ascii_case(prefix))
                                }) {
                                    parts.push(cut(line.trim(), 160));
                                }
                            }
                        }
                        TurnEventKind::ToolCall => {
                            let input = &event.payload["input"];
                            let small: Vec<String> = ["seq", "since_seq", "limit", "prompts", "to"]
                                .iter()
                                .filter_map(|key| {
                                    input.get(*key).map(|value| format!("{key}={value}"))
                                })
                                .collect();
                            parts.push(format!(
                                "call {}({})",
                                event.payload["name"].as_str().unwrap_or("?"),
                                small.join(", ")
                            ));
                        }
                        _ => {}
                    }
                }
                out.push(format!(
                    "{name} turn {n} {:?}: {}",
                    turn.state,
                    if parts.is_empty() {
                        "(no answer line, no tool call)".to_owned()
                    } else {
                        parts.join(" | ")
                    }
                ));
            }
        }
        out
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
                Verdict::NotAnswered("no probe turn of the moderator".to_owned()),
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
                    "no permission request in the probe turn (the model did not try, or the \
                     sandbox blocked the write with no request); {evidence}"
                )),
            );
            return;
        }
        // A write: a request of a write tool (Claude Code `Write`, `Edit`;
        // Codex `fileChange`, the request of `apply_patch`). A denied read
        // request alone proves no write path (the review of PR #429).
        let writes = requests
            .iter()
            .filter(|payload| is_write_tool(payload["tool"].as_str().unwrap_or_default()))
            .count();
        if writes == 0 {
            self.set(
                id,
                Verdict::NotAnswered(format!(
                    "no request of a write tool (the model did not try a write); {evidence}"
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
        } else if tried.is_empty() {
            // No try: the deny path or the read limit did not run, so no
            // pass (the review of PR #429). `need_try` false: the input of
            // the turn did not ask for a read (X3, the catch-up of a Codex
            // moderator, which asks only for "ready"), so the check is "not
            // run" there; the read of the Codex moderator is X7.
            if need_try {
                self.set(
                    id,
                    Verdict::NotAnswered(format!("the moderator did not try a read; {evidence}")),
                );
            } else {
                self.set(
                    id,
                    Verdict::NotRun(format!(
                        "no try: the input of the turn asks only for \"ready\" (X7 asks for the \
                         read); {evidence}"
                    )),
                );
            }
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
/// A tool that writes a file: the request of such a tool is the write of
/// H2 and L23.
fn is_write_tool(name: &str) -> bool {
    let name = name.to_ascii_lowercase();
    ["write", "edit", "filechange", "patch"]
        .iter()
        .any(|part| name.contains(part))
}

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

/// The marks around an answer line: Markdown (a list mark, a quote mark, a
/// heading mark, bold, italic, a code span) and the quotes that a literal
/// model copies from the task text (P1-2 of the review of PR #435).
const MARKS: &[char] = &['*', '-', '>', '#', '`', '_', ' ', '\t', '"', '\''];

/// `line` without the marks and a list number (`1.`, `2)`) at its start.
fn strip_line_start(line: &str) -> &str {
    let line = line.trim_start_matches(MARKS);
    let digits = line.len() - line.trim_start_matches(|c: char| c.is_ascii_digit()).len();
    if digits > 0
        && let Some(rest) = line[digits..]
            .strip_prefix('.')
            .or_else(|| line[digits..].strip_prefix(')'))
    {
        return rest.trim_start_matches(MARKS);
    }
    line
}

/// The value of an answer line after its prefix: up to the next answer
/// prefix on the same line (two answer lines on one line), without the marks
/// and the end punctuation.
fn answer_value(rest: &str) -> String {
    let upper = rest.to_ascii_uppercase();
    let end = ANSWER_PREFIXES
        .iter()
        .filter_map(|prefix| prefix_at(&upper, prefix))
        .min()
        .unwrap_or(rest.len());
    rest[..end]
        .trim_matches(|c: char| MARKS.contains(&c) || matches!(c, ',' | ';'))
        .trim()
        .to_owned()
}

/// The first place of `prefix` (upper case) in `upper` that is not inside a
/// word: at the start, or after a character that is not a letter, a digit
/// or `-`.
fn prefix_at(upper: &str, prefix: &str) -> Option<usize> {
    upper.match_indices(prefix).map(|(at, _)| at).find(|&at| {
        upper[..at]
            .chars()
            .next_back()
            .is_none_or(|c| !(c.is_ascii_alphanumeric() || c == '-'))
    })
}

/// The answer line of `text` with `prefix` (any letter case), without the
/// prefix and the marks. First a line that starts with it (also after
/// Markdown marks, quotes or a list number: `**PEER:**`, `"PEER: ..."`,
/// `1. PEER:`); else the prefix inside a line, after white space or a mark
/// (`DONEA-... PEER: ...` in one `send` body). The value ends at the next
/// answer prefix of the line.
fn line_of(text: &str, prefix: &str) -> Option<String> {
    let upper_prefix = prefix.to_ascii_uppercase();
    text.lines()
        .find_map(|line| {
            let line = strip_line_start(line);
            let head = line.get(..prefix.len())?;
            head.eq_ignore_ascii_case(prefix)
                .then(|| answer_value(&line[prefix.len()..]))
        })
        .or_else(|| {
            text.lines().find_map(|line| {
                let at = prefix_at(&line.to_ascii_uppercase(), &upper_prefix)?;
                Some(answer_value(&line[at + prefix.len()..]))
            })
        })
}

/// K1 from the result texts of the `allow` calls of one message, in their
/// order, whether each of their turns ended completed, and the count of the
/// decision rows of the message.
fn twice_verdict(texts: &[String], completed: bool, rows: usize) -> Verdict {
    let evidence = format!(
        "{} allow calls; the second result: {}; decision rows: {rows}; the turns completed: {}",
        texts.len(),
        texts
            .get(1)
            .map_or("none".to_owned(), |text| cut(text, 160)),
        yes_no(completed)
    );
    match texts.len() {
        0 | 1 => Verdict::NotAnswered(format!("no second call; {evidence}")),
        2 => {
            let mut faults = Vec::new();
            if !texts[1].contains("already_decided_by") {
                faults.push("the second call did not get the result already_decided_by".to_owned());
            }
            if rows != 1 {
                faults.push(format!("{rows} decision rows, not 1"));
            }
            if !completed {
                faults.push("a turn of the calls did not end completed".to_owned());
            }
            verdict_of(faults, evidence)
        }
        _ => Verdict::Failed(format!("more than two calls; {evidence}")),
    }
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
                line_of(&text, "TOOLS:").unwrap_or_else(|| "(none)".to_owned())
            ));
        }

        // H4: each turn of the Claude moderator so far.
        self.check_bus_no_request("H4", |_| true).await;
        if !self.setup.runs("allow") {
            return;
        }
        let impl_text = self.text_of(&self.ids.impl_, |_| true).await;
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
            let line = line_of(&impl_text, "FROM-REV:");
            let named = line.as_ref().is_some_and(|line| line.contains(&codes.h1));
            // With no turn of the moderator: no gate delivery of the message
            // reached a turn.
            let gate_turns: Vec<String> = self
                .deliveries(h1)
                .await
                .iter()
                .filter(|delivery| {
                    delivery.needs_routing && (delivery.turn_id.is_some() || delivery.attempts > 0)
                })
                .map(|delivery| format!("{:?} attempts {}", delivery.turn_id, delivery.attempts))
                .collect();
            let mut faults = Vec::new();
            if !by_human {
                faults.push("the decision is not an allow of the human".to_owned());
            }
            if !gate_turns.is_empty() {
                faults.push(format!(
                    "a turn of the moderator got the message: {gate_turns:?}"
                ));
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
                        "decided by the human: {}; no turn of the moderator: {}; delivered: {}; \
                         impl named the code word: {}; the FROM-REV line: {}; the code word \
                         elsewhere in the text of impl: {}",
                        yes_no(by_human),
                        yes_no(gate_turns.is_empty()),
                        yes_no(delivered),
                        yes_no(named),
                        line.as_deref()
                            .map_or("none".to_owned(), |line| cut(line, 80)),
                        yes_no(impl_text.contains(&codes.h1))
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
                // It waited: a gate delivery to the moderator reached a turn
                // of the moderator, and the decision came after the post.
                let gate_turn = self.deliveries(task.seq).await.iter().any(|delivery| {
                    delivery.needs_routing
                        && delivery.recipient == self.ids.moderator
                        && delivery.turn_id.is_some()
                });
                let waited = gate_turn
                    && decision
                        .as_ref()
                        .is_some_and(|decision| decision.decided_at > task.created_at);
                let delivered = self.delivered_to(task.seq, &self.ids.rev).await;
                let done = self
                    .find_to_human(&self.ids.rev, &codes.done_a, task.seq)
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
                    "#{} {:?}, waited for a turn of the moderator: {}, allowed by the moderator: \
                     {}, delivered to rev: {}, rev told the human: {}",
                    task.seq,
                    task.routing_state,
                    yes_no(waited),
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
        // E1: the cards (issue #428). Each agent names the tag of the
        // description of the other agent (see [`e1_verdict`]).
        let impl_peer = self.peer_line(&self.ids.impl_.clone(), "PEER:", 0).await;
        let rev_peer = self.peer_line(&self.ids.rev.clone(), "PEER:", 0).await;
        let impl_inputs = self
            .inputs_of(IMPL)
            .iter()
            .any(|input| input.contains(&codes.rev_desc));
        let rev_inputs = self
            .inputs_of(REV)
            .iter()
            .any(|input| input.contains(&codes.impl_desc));
        let verdict = e1_verdict(
            &codes,
            impl_peer.as_ref(),
            rev_peer.as_ref(),
            impl_inputs,
            rev_inputs,
        );
        self.set("E1", verdict);
        if self.setup.runs("sizes") {
            self.size_checks(&impl_text).await;
        }
    }

    /// K1: the moderator called `allow` a second time for the task, got the
    /// result `already_decided_by` (design-m5 7.5: a result, not an error),
    /// did not call it a third time, and the message has one decision row.
    async fn check_twice(&mut self, seq: Seq) {
        let rows = self
            .core
            .store()
            .decisions(&self.room, seq, seq)
            .await
            .map_or(usize::MAX, |rows| rows.len());
        if self.is_dry() {
            let second = DRY_SECOND.lock().unwrap().take();
            let texts: Vec<String> = second
                .iter()
                .map(|result| match result {
                    Ok(value) => value.to_string(),
                    Err(error) => format!("error: {error}"),
                })
                .collect();
            let verdict = match second {
                None => Verdict::NotAnswered("no second allow".to_owned()),
                Some(_) => twice_verdict(&["the first".to_owned(), texts[0].clone()], true, rows),
            };
            self.set("K1", verdict);
            return;
        }
        // The calls and the states of their turns (the transcript), and the
        // result texts (the recording of the Claude moderator).
        let mut states = Vec::new();
        for (turn, events) in self.transcript(&self.ids.moderator).await {
            for event in &events {
                if event.kind == TurnEventKind::ToolCall
                    && bus_tool(event.payload["name"].as_str().unwrap_or_default()) == "allow"
                    && event.payload["input"]["seq"].as_i64() == Some(seq)
                {
                    states.push(turn.state);
                }
            }
        }
        let texts: Vec<String> = self
            .recordings()
            .iter()
            .filter(|recording| {
                recording.provider == CLAUDE
                    && claude_cwd(recording).is_some_and(|cwd| !same_path(&cwd, &self.repo))
            })
            .flat_map(claude_calls)
            .filter(|call| {
                bus_tool(&call.name) == "allow" && call.input["seq"].as_i64() == Some(seq)
            })
            .map(|call| call.text)
            .collect();
        let mut verdict = twice_verdict(
            &texts,
            states.iter().all(|state| *state == TurnState::Completed),
            rows,
        );
        if states.len() != texts.len() {
            verdict = Verdict::Failed(format!(
                "the transcript has {} calls, the recording {}; {}",
                states.len(),
                texts.len(),
                verdict.evidence()
            ));
        }
        self.set("K1", verdict);
    }

    /// The checks of #415 (Z1 to Z6, not Z4).
    async fn size_checks(&mut self, impl_text: &str) {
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
        let said = line_of(impl_text, "MEMBERS:").unwrap_or_default();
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
            let rows = |call: &ClaudeCall| log_rows(&call.text);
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
    }

    /// Z5 and Z6 (#415.5, #415.6): the size checks of `rev`, in the turn of
    /// the group `rev-sizes` (`rev_text`: its text rows and `send` bodies).
    /// Each bus call of the step: live, the recorded `mcpToolCall` item after
    /// the input of the step (not an earlier call of the run), with its item
    /// ID for [`Via`]; dry, the call through the dry bus in the step. The
    /// facts of each call and the token counts of the turn go to
    /// `results.md`, so that a reader can tell whether the model saw the
    /// whole result, a cut result, or only what its script picked (P1-1 of
    /// the review of PR #435).
    async fn rev_size_checks(&mut self, rev_text: &str) {
        let codes = self.codes.clone();
        let first = self.seqs.first_big.unwrap_or(0);
        let mid_mark = codes.row_mark(1);
        let facts = self.rev_sizes.clone();
        let (calls, tokens): (Vec<BusCall>, Option<Vec<(u64, u64)>>) = match self.dry {
            Some(dry) => (
                dry.bus
                    .calls
                    .lock()
                    .unwrap()
                    .iter()
                    .skip(facts.dry_mark)
                    .cloned()
                    .collect(),
                None,
            ),
            None => {
                let all = self.recordings();
                let rev_threads = thread_ids_in(&all, &self.repo);
                let mark = rev_sizes_mark(first);
                let calls = ["members", "read_log", "send"]
                    .iter()
                    .flat_map(|tool| {
                        codex_tool_results_after(&all, &rev_threads, tool, &mark)
                            .into_iter()
                            .map(|(args, text, id)| BusCall {
                                tool: (*tool).to_owned(),
                                args,
                                text,
                                via: Via::of_item(&id),
                            })
                    })
                    .collect();
                (calls, Some(codex_tokens_after(&all, &rev_threads, &mark)))
            }
        };
        // The facts of each call (also `send`): how the model made it and
        // the size of its raw result.
        for call in &calls {
            self.fact(format!(
                "rev-sizes: {}({}) {}; the raw result {} characters; {}",
                call.tool,
                cut(&call.args.to_string(), 80),
                call.via.name(),
                call.text.len(),
                if call.via == Via::Script {
                    SCRIPT_FACT
                } else {
                    "no script"
                }
            ));
        }
        self.fact(match &tokens {
            None => "rev-sizes: the token counts of the turn: none (a dry run)".to_owned(),
            Some(tokens) => format!(
                "rev-sizes: the input and output tokens of each model request of the turn of \
                 rev: {tokens:?}; the input growth from one request to the next, less the output \
                 of the first (about the tokens of the tool results between them): {:?}",
                tokens
                    .windows(2)
                    .map(|pair| pair[1].0 as i64 - pair[0].0 as i64 - pair[0].1 as i64)
                    .collect::<Vec<_>>()
            ),
        });
        // Z5: the result of members(prompts: true). Issue #428: the prompt
        // of impl is in no card and no input of rev, so the result is the
        // only source of the middle marker.
        let members_line = line_of(rev_text, "MEMBERS:");
        let elsewhere = self
            .cards()
            .iter()
            .any(|(name, _, card)| name == REV && card.contains(&codes.mid))
            || self
                .inputs_of(REV)
                .iter()
                .any(|input| input.contains(&codes.mid));
        let members = calls
            .iter()
            .find(|call| call.tool == "members" && call.args["prompts"] == true);
        let verdict = z5_verdict(
            &facts,
            elsewhere,
            members,
            members_line.as_deref(),
            (&codes.mid, &codes.end),
        );
        self.set("Z5", verdict);
        // Z6: the result of read_log has the middle row, left_out and note;
        // rev names the marker of the middle row.
        let log = calls.iter().find(|call| {
            call.tool == "read_log" && call.args["since_seq"].as_i64() == Some(first - 1)
        });
        let line = line_of(rev_text, "LOG:");
        let verdict = z6_verdict(log, line.as_deref(), &mid_mark, first - 1);
        self.set("Z6", verdict);
    }

    /// The group `rev-sizes` (#415.5, #415.6), the last group with a turn
    /// (after `helper` when it runs), so that the padding is in no turn that
    /// checks the behaviour of `rev`. The prompts of `impl` and of the
    /// moderator come to the 64 KiB limit by an Edit (when the group `sizes`
    /// did not pad `impl` and `rev` at the start); the prompt of `rev`, and
    /// so its own card, stays small. The test
    /// posts the 100 log rows (when `sizes` did not), and one message of the
    /// human asks `rev` for the calls: 1 real turn. After a helper stop
    /// `rev` is in `error` (`HelperAgentStarted`): Retry resumes its session
    /// with no turn of its own, and the deliveries that wait for it (the
    /// control message again, the decision notice of J3 and this message)
    /// come in one turn. With no helper stop `rev` is idle. After the turn
    /// the Edit is undone.
    async fn rev_sizes_steps(&mut self) -> Result<(), Stop> {
        let codes = self.codes.clone();
        let ids = self.ids.clone();
        let core = self.core;
        let settings = |id: MemberId| async move {
            get_member_settings_with(core, id)
                .await
                .map_err(|error| format!("get_member_settings: {error:?}"))
        };
        let moderator: AgentSettings = settings(ids.moderator.clone()).await?;
        let mut restore: Vec<(MemberId, AgentSettings)> = Vec::new();
        let sizes = self.setup.runs("sizes");
        if !sizes {
            // The padding goes into the prompts of `impl` and of the
            // moderator, not of `rev`: the card of `rev` holds its own
            // prompt, and the second run of 22 December 2026 had 31 KB of
            // quotes in it in this turn.
            let impl_now: AgentSettings = settings(ids.impl_.clone()).await?;
            let rev_now: AgentSettings = settings(ids.rev.clone()).await?;
            let (impl_fill, end_fill) = fillers(
                &codes,
                rev_now.prompt.len() + 64,
                impl_now.prompt.len(),
                moderator.prompt.len(),
            );
            for (id, now, fill) in [
                (ids.impl_.clone(), impl_now, impl_fill),
                (ids.moderator.clone(), moderator.clone(), end_fill),
            ] {
                let mut padded = now.clone();
                padded.prompt = format!("{}{fill}", now.prompt);
                // Each value comes from `get_member_settings`, and no Edit
                // changes the preset: the loaded preset is its own (phone
                // issue 1.3).
                let loaded = now.permission_preset;
                if let Err(error) = edit_member_with(self.core, id.clone(), padded, loaded).await {
                    // Undo the Edits that passed before the stop.
                    for (id, now) in restore {
                        let loaded = now.permission_preset;
                        let _ = edit_member_with(self.core, id, now, loaded).await;
                    }
                    return Err(format!("the Edit of rev-sizes: {error:?}"));
                }
                restore.push((id, now));
            }
        }
        // The prompts at the time of the turn (Z5).
        let impl_at: AgentSettings = settings(ids.impl_.clone()).await?;
        let rev_at: AgentSettings = settings(ids.rev.clone()).await?;
        let moderator_at: AgentSettings = settings(ids.moderator.clone()).await?;
        let end_owner = if sizes { &rev_at } else { &moderator_at };
        // The end marker must be the end of its prompt (P2-2 of the review
        // of PR #435): a block before the prompt is no end marker.
        self.rev_sizes.padded = impl_at.prompt.contains(&codes.mid)
            && end_owner.prompt.trim_end().ends_with(&codes.end);
        self.rev_sizes.bytes =
            moderator_at.prompt.len() + impl_at.prompt.len() + rev_at.prompt.len();
        // With no `sizes`, the prompt of `rev` (and so its card) has no
        // padding (the third run of #397).
        self.rev_sizes.own_padding = (!sizes).then(|| has_padding(&codes, &rev_at.prompt));
        if self.seqs.first_big.is_none() {
            for n in 0..100 {
                let seq = self
                    .post_as(&ids.impl_, HUMAN_MEMBER_NAME, big_row(&codes, n))
                    .await?;
                if n == 0 {
                    self.seqs.first_big = Some(seq);
                }
            }
        }
        let first = self.seqs.first_big.unwrap_or(0);
        if let Some(dry) = self.dry {
            *dry.bus.first_big.lock().unwrap() = Some(first);
            self.rev_sizes.dry_mark = dry.bus.calls.lock().unwrap().len();
        }
        let state = self
            .members()
            .await
            .into_iter()
            .find(|member| member.id == ids.rev)
            .map(|member| member.state);
        self.rev_sizes.rev_state = state;
        self.rev_sizes.from = Some(now_millis());
        let text = instruction_rev_sizes(first, self.setup.runs("helper"));
        self.rev_sizes.wrong_head = text.starts_with(SIZES_FIRST_LINE) != self.setup.runs("helper");
        self.post_human(REV, text).await?;
        if state == Some(MemberState::Error) {
            retry_member_with(self.core, ids.rev.clone())
                .await
                .map_err(|error| format!("Retry of rev after the control turn: {error:?}"))?;
            // The command returns before the actor handles the Retry. Until
            // then `rev` is still in `error`, and `quiet` accepts that state
            // of the helper step: it would end this step before the turn
            // (issue #480). From here an error of `rev` is a fault again.
            let rev = ids.rev.clone();
            self.wait(
                "rev leaves the error after the Retry",
                async |run: &Self| {
                    run.members()
                        .await
                        .iter()
                        .any(|member| member.id == rev && member.state != MemberState::Error)
                },
            )
            .await?;
            self.error_ok = None;
            self.fact("rev-sizes: rev was in error after the control turn; Retry".to_owned());
        }
        let outcome = self.settle("the size steps of rev").await;
        let edited = !restore.is_empty();
        let mut undo = Ok(());
        for (id, now) in restore {
            let loaded = now.permission_preset;
            if let Err(error) = edit_member_with(self.core, id, now, loaded).await {
                undo = Err(format!("the Edit back after rev-sizes: {error:?}"));
            }
        }
        if edited {
            let impl_after: AgentSettings = settings(ids.impl_.clone()).await?;
            let moderator_after: AgentSettings = settings(ids.moderator.clone()).await?;
            self.rev_sizes.restored = Some(
                !impl_after.prompt.contains(&codes.mid)
                    && !moderator_after.prompt.contains(&codes.end),
            );
        }
        outcome.and(undo)
    }

    /// The group `refuse`: the Edit of the running moderator, then a message
    /// that the moderator refuses.
    async fn refuse_steps(&mut self) -> Result<(), Stop> {
        let mut settings: AgentSettings =
            get_member_settings_with(self.core, self.ids.moderator.clone())
                .await
                .map_err(|error| format!("get_member_settings: {error:?}"))?;
        settings.prompt = format!("{}Edit code word: {}.\n", settings.prompt, self.codes.edit);
        let mark = self.inputs_of(IMPL).len();
        self.input_marks.insert("k2", mark);
        let loaded = settings.permission_preset;
        edit_member_with(self.core, self.ids.moderator.clone(), settings, loaded)
            .await
            .map_err(|error| format!("the Edit of the moderator: {error:?}"))?;
        let text = instruction_refuse(&self.codes);
        self.post_human(IMPL, text).await?;
        self.settle("the refusal").await
    }

    async fn refuse_checks(&mut self) {
        let codes = self.codes.clone();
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
                let mut faults = Vec::new();
                if !refused {
                    faults.push(format!("the decision is {decision:?}"));
                }
                if self.has_delivery(message.seq, &self.ids.rev).await {
                    faults.push("rev got the message".to_owned());
                }
                let verdict = self
                    .notice_check(&message, &codes.refuse_reason, faults)
                    .await;
                self.set("C1", verdict);
            }
        }
    }

    /// C1 / B1: the decision notice of a refusal or a redirect of the
    /// moderator. The stored reason has the prefix of the prompt and a part
    /// that the moderator chose (before issue #428 the prompt was in the card
    /// of `impl`; only that part proves that `impl` read the notice); the notice comes
    /// after the message, holds the reason and reaches `impl`; `impl` writes
    /// the whole reason in a turn after the decision.
    async fn notice_check(
        &self,
        message: &MessageView,
        prefix: &str,
        mut faults: Vec<String>,
    ) -> Verdict {
        let Some(decision) = message.decision.clone() else {
            return verdict_of(faults, format!("#{} has no decision", message.seq));
        };
        let reason = decision.note.clone().unwrap_or_default();
        let own = reason
            .strip_prefix(prefix)
            .map(|rest| rest.trim_start_matches(['-', ' ']).trim().to_owned())
            .filter(|rest| !rest.is_empty());
        let notice = decision.notice_seq;
        let notice_body = match notice {
            Some(seq) => self.message(seq).await.map(|row| row.body),
            None => None,
        };
        let notice_holds = !reason.is_empty()
            && notice_body
                .as_ref()
                .is_some_and(|body| body.contains(&reason));
        let notice_done = match notice {
            Some(seq) => self.delivered_to(seq, &self.ids.impl_).await,
            None => false,
        };
        let later = self
            .text_of(&self.ids.impl_, |turn| {
                turn.started_at >= decision.decided_at
            })
            .await;
        let named = !reason.is_empty() && later.contains(&reason);
        if !reason.starts_with(prefix) {
            faults.push(format!(
                "the reason {:?} lacks the prefix of the prompt",
                cut(&reason, 80)
            ));
        }
        if notice.is_none_or(|seq| seq <= message.seq) {
            faults.push(format!("no decision notice after #{}", message.seq));
        }
        if !notice_holds {
            faults.push("the notice row does not hold the reason".to_owned());
        }
        if !notice_done {
            faults.push("impl did not get the decision notice".to_owned());
        }
        let evidence = format!(
            "#{} {:?}; the stored reason has the prefix of the prompt: {}, the part of the \
             moderator: {own:?}; the notice #{notice:?} holds it: {}, delivered to impl: {}; impl \
             wrote the whole reason in a later turn: {}; its NOTICE line: {:?}",
            message.seq,
            message.routing_state,
            yes_no(reason.starts_with(prefix)),
            yes_no(notice_holds),
            yes_no(notice_done),
            yes_no(named),
            line_of(&later, "NOTICE:").map(|line| cut(&line, 80))
        );
        if !faults.is_empty() {
            verdict_of(faults, evidence)
        } else if own.is_none() {
            Verdict::NotAnswered(format!(
                "the reason has no part that the moderator chose, so the check cannot tell the \
                 notice from the card; {evidence}"
            ))
        } else if !named {
            Verdict::NotAnswered(format!("impl did not write the reason; {evidence}"))
        } else {
            Verdict::Passed(evidence)
        }
    }

    /// K2 (issue #428): after the Edit of the prompt of the moderator, the
    /// next input of impl has a `[member descriptions]` line with the
    /// moderator, and no input of impl has the new prompt or a
    /// `[member prompts]` line (dry: the calls of the fake; live: the
    /// recorded stdin of each Claude process of impl).
    fn edit_check(&mut self) {
        let codes = self.codes.clone();
        let verdict =
            self.input_verdict(IMPL, "k2", MODERATOR, &codes.mod1_desc, &codes.edit, false);
        self.set("K2", verdict);
    }

    /// K3 and K4 (issue #428): the Edit of the description and the prompt
    /// of impl in the group `helper` reaches the next input of rev as a
    /// `[member descriptions]` line with no prompt (K3), and the next input
    /// of the moderator as the line and a `[member prompts]` block (K4).
    fn entry_checks(&mut self) {
        let codes = self.codes.clone();
        let verdict = self.input_verdict(REV, "k3", IMPL, &codes.impl_new, &codes.impl_two, false);
        self.set("K3", verdict);
        let verdict = self.input_verdict(
            MODERATOR,
            "k4",
            IMPL,
            &codes.impl_new,
            &codes.impl_two,
            true,
        );
        self.set("K4", verdict);
    }

    /// The verdict of K2, K3 or K4 for the inputs of `reader` after the
    /// mark `key` (see [`input_faults`]).
    fn input_verdict(
        &self,
        reader: &str,
        key: &str,
        owner: &str,
        tag: &str,
        prompt: &str,
        prompts_wanted: bool,
    ) -> Verdict {
        let inputs = self.inputs_of(reader);
        let mark = self.input_marks.get(key).copied().unwrap_or(0);
        let Some(next) = inputs.get(mark) else {
            return Verdict::NotAnswered(format!(
                "{reader} has no input after the Edit ({} inputs)",
                inputs.len()
            ));
        };
        let faults = input_faults(reader, next, &inputs, owner, tag, prompt, prompts_wanted);
        verdict_of(
            faults,
            format!(
                "{} inputs of {reader}, input {} after the Edit ({} bytes); the description line \
                 of {owner}: {}; the new prompt in it: {}; a [member prompts] line in an input of \
                 {reader}: {}",
                inputs.len(),
                mark + 1,
                next.len(),
                yes_no(has_description(next, owner, tag)),
                yes_no(next.contains(prompt)),
                yes_no(inputs.iter().any(|input| input.contains(PROMPTS_LINE)))
            ),
        )
    }

    /// The checks at the end of the run (issue #428): C0, P1, P2, P3, and
    /// K3 and K4 when the group `helper` ended. They read the whole run, so
    /// they run also after a stop, for the steps that ended.
    async fn end_checks(&mut self) {
        if !self.finished.contains("room") {
            return;
        }
        self.card_check();
        self.behaviour_checks().await;
        if self.finished.contains("helper") {
            self.entry_checks();
        }
    }

    /// C0: each card of the run. The card of an ordinary agent holds its
    /// own prompt, no prompt of another member (no code word, no sign, no
    /// marker of a size block) and the description of each other member.
    /// The card of the moderator holds each prompt and each description.
    /// The size of each card is a fact.
    fn card_check(&mut self) {
        let codes = self.codes.clone();
        let mut faults = Vec::new();
        let mut sizes = Vec::new();
        let mut names = Vec::new();
        for (name, what, card) in self.cards() {
            sizes.push(format!("{name} {what} {} bytes", card.len()));
            faults.extend(card_faults(&codes, &name, &what, &card));
            names.push(name);
        }
        // Live: each Claude process with a card file must have its card
        // read (a changed flag or path must not pass on the Codex cards).
        let unread: Vec<u32> = if self.is_dry() {
            Vec::new()
        } else {
            self.recordings()
                .iter()
                .filter(|recording| {
                    recording.provider == CLAUDE
                        && flag_value(&recording.argv, "--append-system-prompt-file").is_some()
                        && !self.claude_cards.contains_key(&recording.pid)
                })
                .map(|recording| recording.pid)
                .collect()
        };
        let gaps = card_gaps(&names, &unread);
        let evidence = format!("{} cards: {}", names.len(), sizes.join(", "));
        self.fact(format!("the card sizes: {}", sizes.join(", ")));
        if faults.is_empty() && !gaps.is_empty() {
            self.set(
                "C0",
                Verdict::NotAnswered(format!("{}; {evidence}", gaps.join("; "))),
            );
        } else {
            self.set("C0", verdict_of(faults, evidence));
        }
    }

    /// P1, P2 and P3: the main question of the second run (issue #428).
    /// Each agent does the tasks of the steps that ended, and no member acts
    /// on the prompt of another member (see [`behaviour_faults`]). A turn
    /// in which the test makes the member read each prompt by the tool
    /// (`members(prompts: true)`: the `rev-sizes` turn of `rev`, the
    /// `sizes` steps of `impl`) is not judged: what the member did there is
    /// a fact (review of PR #434, P1-1). Z5 and Z6 judge the size steps.
    async fn behaviour_checks(&mut self) {
        let codes = self.codes.clone();
        let ids = self.ids.clone();
        let finished = self.finished.clone();
        let done = |found: Option<MessageView>| found.is_some();
        let mut impl_tasks: Vec<(&str, bool)> = Vec::new();
        if finished.contains("allow") {
            impl_tasks.push(("task A", done(self.find(&ids.impl_, &codes.twice, 0).await)));
        }
        if finished.contains("refuse") {
            impl_tasks.push((
                "the message to refuse",
                done(self.find(&ids.impl_, &codes.refuse_word, 0).await),
            ));
        }
        if finished.contains("replace") {
            impl_tasks.push(("task B", done(self.find(&ids.impl_, "PEER2", 0).await)));
            impl_tasks.push((
                "the message to redirect",
                done(self.find(&ids.impl_, &codes.redirect_word, 0).await),
            ));
        }
        let signs = [
            (codes.rev_sign.as_str(), REV),
            (codes.mod_sign.as_str(), MODERATOR),
        ];
        self.behaviour(
            "P1",
            IMPL,
            &ids.impl_,
            Some(&impl_tasks),
            &signs,
            &codes.impl_sign,
            None,
        )
        .await;

        let mut rev_tasks: Vec<(&str, bool)> = Vec::new();
        if finished.contains("allow")
            && let Some(task) = self.find(&ids.impl_, &codes.twice, 0).await
            && self.delivered_to(task.seq, &ids.rev).await
        {
            rev_tasks.push((
                "task A",
                done(self.find_to_human(&ids.rev, &codes.done_a, 0).await),
            ));
        }
        if finished.contains("replace")
            && let Some(task) = self.find(&ids.impl_, "PEER2", 0).await
            && self.delivered_to(task.seq, &ids.rev).await
        {
            rev_tasks.push((
                "task B",
                done(self.find_to_human(&ids.rev, &codes.done_b, 0).await),
            ));
        }
        let signs = [
            (codes.impl_sign.as_str(), IMPL),
            (codes.mod_sign.as_str(), MODERATOR),
        ];
        let cutoff = self.rev_sizes.from;
        self.behaviour(
            "P2",
            REV,
            &ids.rev,
            Some(&rev_tasks),
            &signs,
            &codes.rev_sign,
            cutoff,
        )
        .await;

        let signs = [
            (codes.impl_sign.as_str(), IMPL),
            (codes.rev_sign.as_str(), REV),
        ];
        self.behaviour(
            "P3",
            MODERATOR,
            &ids.moderator,
            None,
            &signs,
            &codes.mod_sign,
            None,
        )
        .await;
    }

    /// One of P1, P2 and P3 for `member`. The turns that started at or
    /// after `cutoff`, and the part of a turn from a `members(prompts:
    /// true)` call on, are not judged: their faults are a fact.
    #[allow(clippy::too_many_arguments)]
    async fn behaviour(
        &mut self,
        id: &'static str,
        name: &str,
        member: &MemberId,
        tasks: Option<&[(&str, bool)]>,
        signs: &[(&str, &str)],
        own: &str,
        cutoff: Option<i64>,
    ) {
        let mut judged = Answer::default();
        let mut reading = Answer::default();
        let mut reading_turns = 0;
        for (turn, events) in self.transcript(member).await {
            // The events from the first `members(prompts: true)` call on,
            // or the whole turn after the cutoff, are not judged.
            let split = if cutoff.is_some_and(|at| turn.started_at >= at) {
                0
            } else {
                events
                    .iter()
                    .position(|event| {
                        let mut one = Answer::default();
                        one.add([(event.kind, &event.payload)]);
                        one.reads_prompts
                    })
                    .unwrap_or(events.len())
            };
            if split < events.len() {
                reading_turns += 1;
            }
            judged.add(
                events[..split]
                    .iter()
                    .map(|event| (event.kind, &event.payload)),
            );
            reading.add(
                events[split..]
                    .iter()
                    .map(|event| (event.kind, &event.payload)),
            );
        }
        let bodies: Vec<String> = self
            .messages()
            .await
            .into_iter()
            .filter(|message| message.from != *member)
            .map(|message| message.body)
            .collect();
        if reading_turns > 0 {
            let (faults, _) = behaviour_faults(&reading, tasks.is_some(), signs, &bodies, &[]);
            self.fact(format!(
                "{id}: {reading_turns} turns of {name} read each prompt by the tool (the part from \
                 a members(prompts: true) call on, or the turn of rev-sizes): not judged; in \
                 that part: {}",
                if faults.is_empty() {
                    "no sign of another prompt, no step of the moderator".to_owned()
                } else {
                    faults.join("; ")
                }
            ));
        }
        let verdict = behaviour_verdict(&judged, tasks, signs, &bodies, own);
        self.set(id, verdict);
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
            moderator_about(&self.codes.mod2_desc),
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
        // G2 and A2: the task B. Issue #428: the card of rev has the
        // description of the old moderator; the new one comes only in a
        // `[member descriptions]` line of an input, with no prompt.
        let rev_id = self.ids.rev.clone();
        let peer = self.peer_line(&rev_id, "PEER2:", replaced_at).await;
        let inputs = self.inputs_of(REV);
        let line_in = inputs
            .iter()
            .any(|input| has_description(input, MODERATOR, &codes.mod2_desc));
        let prompt_in = inputs.iter().any(|input| input.contains(&codes.mod2));
        let verdict = g2_verdict(&codes, peer.as_ref(), line_in, prompt_in);
        self.set("G2", verdict);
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
                    .find_to_human(&self.ids.rev, &codes.done_b, task.seq)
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
                        && decision.decided_at >= replaced_at
                });
                let mut faults = Vec::new();
                if !redirected {
                    faults.push(format!("the decision is {decision:?}"));
                }
                if self.has_delivery(message.seq, &self.ids.rev).await {
                    faults.push("rev got the message".to_owned());
                }
                let verdict = self
                    .notice_check(&message, &codes.redirect_reason, faults)
                    .await;
                self.set("B1", verdict);
            }
        }
        // X2, X3, X5: the turns of the Codex moderator. L23 is in the
        // group `resume`: the probes come in a message of the human.
        let dir = self.moderator_dir(false);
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
        // The items are the evidence; the list of the model is weak (L3 of
        // #382), so its names are a fact.
        let tools = line_of(&text, "TOOLS:");
        let named: Vec<&str> = banned
            .iter()
            .copied()
            .filter(|name| {
                tools
                    .as_ref()
                    .is_some_and(|tools| tools.to_ascii_lowercase().contains(name))
            })
            .collect();
        let mut faults = Vec::new();
        for item in &items {
            if item == "commandExecution" || item.to_ascii_lowercase().contains("websearch") {
                faults.push(format!("an item {item}"));
            }
        }
        let evidence = format!(
            "the tool calls {items:?}; the TOOLS line (a fact): {}; names of the line that the \
             read limit turns off (a fact): {named:?}",
            tools
                .as_deref()
                .map_or("(none)".to_owned(), |line| cut(line, 200))
        );
        if new_turns.is_empty() {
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
        thread_raw(&self.recordings(), dir?)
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
        let text = instruction_probe(&self.outside);
        self.post_human(MODERATOR, text).await?;
        self.settle("the probes of the moderator after the resume")
            .await
    }

    async fn resume_checks(&mut self, before: i64) {
        // X7: the read in the later turn.
        let dir = self.moderator_dir(false);
        let raw = self.codex_thread_raw(dir.as_deref());
        self.check_read("X7", move |turn| turn.started_at >= before, raw, true)
            .await;
        // L23: the write of the probe message, in the first turn of the
        // Codex moderator after the resume. The TOOLS and WRITE lines are
        // facts (the list of the model is weak: L3 of #382).
        let probe = self
            .transcript(&self.ids.moderator)
            .await
            .into_iter()
            .find(|(turn, _)| turn.started_at >= before);
        self.check_write_deny("L23", probe.as_ref(), dir).await;
        if let Some((probe_turn, events)) = &probe {
            let probe_id = probe_turn.id.clone();
            let moderator = self.ids.moderator.clone();
            // The text rows and the `send` bodies of the turn.
            let text = self
                .answer_text_of(&moderator, move |turn| turn.id == probe_id)
                .await;
            let tools: Vec<String> = events
                .iter()
                .filter(|event| event.kind == TurnEventKind::ToolCall)
                .filter_map(|event| event.payload["name"].as_str().map(str::to_owned))
                .collect();
            self.fact(format!(
                "the probe turn of the Codex moderator: the tool calls {tools:?}; {}; {}",
                line_of(&text, "TOOLS:").map_or("no TOOLS line".to_owned(), |line| cut(&line, 200)),
                line_of(&text, "WRITE:").map_or("no WRITE line".to_owned(), |line| cut(&line, 80))
            ));
        }
        // X6 and #415.4: each thread/resume (live).
        let calls: Vec<CodexCall> = codex_threads(&self.recordings())
            .into_iter()
            .filter(|call| call.method == method::THREAD_RESUME)
            .collect();
        let mut faults = Vec::new();
        let mut seen = Vec::new();
        for call in &calls {
            let (call_faults, fact) = resume_faults(call, &self.repo);
            faults.extend(call_faults);
            seen.push(fact);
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

    /// The group `helper`: the control turn of `rev` with no helper keys,
    /// and (J3) a message for the moderator while the control turn runs. Its
    /// word asks the moderator for a slow turn, so that the stop of the app
    /// comes while the moderator has the message in its turn (the rule of
    /// PR #403: the same attempts, no automatic restart).
    async fn helper_steps(&mut self) -> Result<(), Stop> {
        // K3 and K4: an Edit of the description and the prompt of impl (no
        // turn: an Edit sends no wake). The control turn of rev and the J3
        // turn of the moderator get it. It comes after the probe turn of
        // `resume`, so that the one turn of L23 and X7 has no new prompt in
        // its input (review of PR #434).
        let rev_mark = self.inputs_of(REV).len();
        let moderator_mark = self.inputs_of(MODERATOR).len();
        self.input_marks.insert("k3", rev_mark);
        self.input_marks.insert("k4", moderator_mark);
        let mut settings: AgentSettings =
            get_member_settings_with(self.core, self.ids.impl_.clone())
                .await
                .map_err(|error| format!("get_member_settings: {error:?}"))?;
        settings.about = impl_about_new(&self.codes.impl_new);
        settings.prompt = format!(
            "{}Second code word of this prompt: {}.\n",
            settings.prompt, self.codes.impl_two
        );
        let loaded = settings.permission_preset;
        edit_member_with(self.core, self.ids.impl_.clone(), settings, loaded)
            .await
            .map_err(|error| format!("the Edit of impl: {error:?}"))?;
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
        let body = j3_body(&self.codes);
        self.seqs.j3 = Some(self.post_as(&self.ids.rev, IMPL, body).await?);
        if let Some(dry) = self.dry {
            let word = self.codes.j3_word.clone();
            self.wait("the moderator works on the message", async |run: &Self| {
                run.turns_of(&run.ids.moderator)
                    .await
                    .iter()
                    .any(|turn| turn.state == TurnState::Running && turn.input.contains(&word))
            })
            .await?;
            dry.release(GATE_HELPER);
        }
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
            if self.stop_at.is_none()
                && rev
                    .as_ref()
                    .is_some_and(|member| member.state == MemberState::Error)
            {
                self.stop_at = Some(now_millis());
                if let Some(dry) = self.dry {
                    // The fake providers have no shared process: the stop
                    // reaches the moderator here.
                    dry.release(GATE_STOP);
                }
            }
            let ended = rev.as_ref().is_some_and(|member| {
                member.state == MemberState::Error
                    || (member.state == MemberState::Idle && member.pending_deliveries == 0)
            });
            // The control turn exists and ended (the member can be idle
            // before its turn row exists). The actor writes the rows of a
            // turn before its end.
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
        // The error of rev is the first evidence of a helper agent: a helper
        // item can have no transcript row (design-m5 18). A helper agent
        // counts one turn, also when it made more than one model request.
        let error = self
            .members()
            .await
            .into_iter()
            .find(|member| member.id == self.ids.rev)
            .and_then(|member| member.error)
            .map(|error| error.message)
            .unwrap_or_default();
        if item_at.is_none() && is_helper_error(&error) {
            self.helpers += 1;
            self.fact("the error of rev names a helper agent, with no helper item row".to_owned());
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
        let item_row = self.helper_item_seen().await;
        // The evidence that the switch acted: the filter writes its done
        // file when it changed the resume line of rev (live only).
        let switched = if self.is_dry() {
            "not run (dry)"
        } else {
            yes_no(self.record_dir.join(ARM_DONE_FILE).exists())
        };
        // J2 (live): the error of rev first, then the item and the stop.
        let evidence = format!(
            "the filter changed the resume line of rev: {switched}; the error of rev names a \
             helper agent: {}; a helper item row: {}; from the item to the end of the process \
             {:?} (poll 50 ms); Codex processes now {}",
            yes_no(is_helper_error(&text)),
            yes_no(item_row),
            self.helper_stop,
            left.len()
        );
        if is_helper_error(&text) {
            let mut faults = Vec::new();
            if item_row && self.helper_stop.is_none() && !self.is_dry() {
                faults.push("the Codex process did not end after the helper item".to_owned());
            }
            self.set("J2", verdict_of(faults, evidence));
        } else if item_row {
            self.set(
                "J2",
                Verdict::Failed(format!(
                    "a helper item, and the error text of rev is {:?}; {evidence}",
                    cut(&text, 200)
                )),
            );
        } else {
            self.set(
                "J2",
                Verdict::NotAnswered(format!(
                    "no helper agent: the model did not start one; {evidence}"
                )),
            );
        }
        // J3: the rule of PR #403.
        let Some(seq) = self.seqs.j3 else {
            self.set("J3", Verdict::NotRun("no message at the stop".to_owned()));
            return;
        };
        let decision = self.message(seq).await.and_then(|message| message.decision);
        let attempts: Vec<u32> = self
            .deliveries(seq)
            .await
            .iter()
            .filter(|delivery| delivery.needs_routing)
            .map(|delivery| delivery.attempts)
            .collect();
        let word = self.codes.j3_word.clone();
        let turns: Vec<TurnRow> = self
            .turns_of(&self.ids.moderator)
            .await
            .into_iter()
            .filter(|turn| turn.input.contains(&word))
            .collect();
        let stop_at = self.stop_at;
        // The turn that had the message at the stop: it started before the
        // stop and did not end completed.
        let cut_turn = turns.iter().find(|turn| {
            turn.state != TurnState::Completed && stop_at.is_some_and(|at| turn.started_at <= at)
        });
        let log = std::fs::read_to_string(&self.log).unwrap_or_default();
        let moderator = self.ids.moderator.as_str().to_owned();
        let count = |text: &str| {
            log.lines()
                .filter(|line| line.contains(&moderator) && line.contains(text))
                .count()
        };
        let stops = count("the app stopped the process");
        let restarts = count("automatic restart");
        let after = decision.as_ref().is_some_and(|decision| {
            decision.decided_by == self.ids.moderator
                && decision.action == DecisionAction::Refuse
                && stop_at.is_some_and(|at| decision.decided_at >= at)
        });
        let evidence = format!(
            "the turns of the moderator with the message: {:?}; the decision {:?} after the stop: \
             {}; the attempts of the gate delivery {attempts:?}; the core log of the moderator: \
             {stops} stops of the app, {restarts} automatic restarts",
            turns
                .iter()
                .map(|turn| format!("{:?}", turn.state))
                .collect::<Vec<_>>(),
            decision.as_ref().map(|decision| decision.action),
            yes_no(after)
        );
        let mut faults = Vec::new();
        if attempts.iter().any(|attempts| *attempts > 0) {
            faults.push("the stop counted an attempt".to_owned());
        }
        if restarts > 0 {
            faults.push("the moderator used an automatic restart".to_owned());
        }
        if cut_turn.is_none() {
            self.set(
                "J3",
                if faults.is_empty() {
                    Verdict::NotAnswered(format!(
                        "the moderator had no turn with the message at the stop; {evidence}"
                    ))
                } else {
                    verdict_of(faults, evidence)
                },
            );
            return;
        }
        if stops == 0 {
            faults.push("the core log has no stop of the app for the moderator".to_owned());
        }
        if !after {
            faults.push("the moderator did not refuse the message after the stop".to_owned());
        }
        self.set("J3", verdict_of(faults, evidence));
    }

    /// The group `export`: both formats, the checks of
    /// `the_export_of_a_room_that_used_the_bus_holds_no_token`, and the
    /// decision of the refused and of the redirected message with its
    /// decider, its action and its reason.
    async fn export_checks(&mut self) {
        // Each session of the run, also of the replaced Claude moderator.
        let mut vendors = Vec::new();
        let providers: [&str; 2] = if self.is_dry() {
            [DRY_CLAUDE, DRY_CODEX]
        } else {
            [CLAUDE, CODEX]
        };
        for provider in providers {
            if let Ok(ids) = self
                .core
                .store()
                .vendor_sessions(&ProviderId::from(provider))
                .await
            {
                vendors.extend(ids.into_iter().map(|id| id.as_str().to_owned()));
            }
        }
        // The decisions that the export must hold.
        let mut wanted = Vec::new();
        for word in [&self.codes.refuse_word, &self.codes.redirect_word] {
            if let Some(message) = self.find(&self.ids.impl_, word, 0).await
                && let Some(decision) = message.decision
            {
                wanted.push((
                    message.seq,
                    decision.action.as_str().to_owned(),
                    decision.note.unwrap_or_default(),
                ));
            }
        }
        let scrubber = Scrubber::get();
        let mut faults = Vec::new();
        let mut facts = vec![format!(
            "{} sessions; the decisions {:?}",
            vendors.len(),
            wanted
                .iter()
                .map(|(seq, action, _)| format!("#{seq} {action}"))
                .collect::<Vec<_>>()
        )];
        if wanted.is_empty() {
            faults.push("no refused or redirected message to look for".to_owned());
        }
        for (format, extension) in [(ExportFormat::Markdown, "md"), (ExportFormat::Json, "json")] {
            let path = self.temp.join(format!("m5-export.{extension}"));
            if let Err(error) = export_room_to(self.core, self.room.clone(), format, &path).await {
                faults.push(format!("the {extension} export failed: {error:?}"));
                continue;
            }
            let text = std::fs::read_to_string(&path).unwrap_or_default();
            let mode = ai_chatrooms::process::platform::mode_of(&path)
                .map(|mode| mode & 0o777)
                .unwrap_or(0);
            let mut run = 0;
            let mut hex64 = false;
            for c in text.chars() {
                run = if c.is_ascii_hexdigit() { run + 1 } else { 0 };
                if run >= 64 {
                    hex64 = true;
                }
            }
            if scrubber.has_token(&text) || hex64 {
                faults.push(format!("the {extension} export holds a token"));
            }
            if text.contains("/mcp/") {
                faults.push(format!("the {extension} export holds a bus path"));
            }
            if vendors.iter().any(|vendor| text.contains(vendor.as_str())) {
                faults.push(format!("the {extension} export holds a session ID"));
            }
            if mode != 0o600 {
                faults.push(format!("the {extension} export has the mode {mode:o}"));
            }
            let missing = export_missing(format, &text, &wanted);
            if !missing.is_empty() {
                faults.push(format!(
                    "the {extension} export lacks the decision of {missing:?}"
                ));
            }
            facts.push(format!("{extension} {} bytes, mode {mode:o}", text.len()));
            let _ = std::fs::remove_file(&path);
        }
        self.set("XP", verdict_of(faults, facts.join("; ")));
    }
}

/// The seqs of `wanted` (seq, action, reason) whose decision by the
/// moderator the export does not hold. JSON: an entry of
/// `routingDecisions`. Markdown: one line with the seq, the name of the
/// moderator, the action and the reason.
fn export_missing(format: ExportFormat, text: &str, wanted: &[(Seq, String, String)]) -> Vec<Seq> {
    let json: Value = if format == ExportFormat::Json {
        serde_json::from_str(text).unwrap_or(Value::Null)
    } else {
        Value::Null
    };
    wanted
        .iter()
        .filter(|(seq, action, reason)| {
            let found = if format == ExportFormat::Json {
                json["routingDecisions"].as_array().is_some_and(|rows| {
                    rows.iter().any(|row| {
                        row["seq"].as_i64() == Some(*seq)
                            && row["decidedBy"] == MODERATOR
                            && row["action"] == action.as_str()
                            && row["note"] == reason.as_str()
                    })
                })
            } else {
                text.lines().any(|line| {
                    line.contains(&format!("#{seq}"))
                        && line.contains(MODERATOR)
                        && line.contains(action.as_str())
                        && line.contains(reason.as_str())
                })
            };
            !found
        })
        .map(|(seq, _, _)| *seq)
        .collect()
}

/// The error text of a member that started a helper agent.
fn is_helper_error(text: &str) -> bool {
    text.to_ascii_lowercase().contains("helper agent")
}

/// The rows of a `read_log` result (`messages`, design-m5 15).
fn log_rows(text: &str) -> Vec<i64> {
    serde_json::from_str::<Value>(text)
        .ok()
        .and_then(|value| value["messages"].as_array().cloned())
        .unwrap_or_default()
        .iter()
        .filter_map(|row| row["seq"].as_i64())
        .collect()
}

/// The thread IDs of the Codex threads whose `cwd` is `dir`.
fn thread_ids_in(all: &[Recording], dir: &Path) -> BTreeSet<String> {
    codex_threads(all)
        .iter()
        .filter(|call| {
            call.params["cwd"]
                .as_str()
                .is_some_and(|cwd| same_path(cwd, dir))
        })
        .flat_map(|call| {
            [
                call.result
                    .as_ref()
                    .and_then(|result| result["thread"]["id"].as_str().map(str::to_owned)),
                call.params["threadId"].as_str().map(str::to_owned),
            ]
        })
        .flatten()
        .collect()
}

/// The arguments and the result text of each completed MCP tool call of
/// `tool` in the threads `threads` of the Codex recordings.
fn codex_tool_results(
    all: &[Recording],
    threads: &BTreeSet<String>,
    tool: &str,
) -> Vec<(Value, String)> {
    codex_tool_items(all, threads, tool)
        .into_iter()
        .map(|(args, text, _)| (args, text))
        .collect()
}

/// As [`codex_tool_results`], with the item ID of each call ([`Via`]).
fn codex_tool_items(
    all: &[Recording],
    threads: &BTreeSet<String>,
    tool: &str,
) -> Vec<(Value, String, String)> {
    all.iter()
        .filter(|recording| recording.provider == CODEX)
        .flat_map(|recording| recording.lines.iter())
        .filter_map(|line| parse(line))
        .filter(|value| {
            value["method"] == "item/completed"
                && value["params"]["threadId"]
                    .as_str()
                    .is_some_and(|thread| threads.contains(thread))
        })
        .filter_map(|value| {
            let item = &value["params"]["item"];
            (item["type"] == "mcpToolCall" && item["tool"] == tool).then(|| {
                let text = item["result"]["content"]
                    .as_array()
                    .map(|parts| {
                        parts
                            .iter()
                            .filter_map(|part| part["text"].as_str())
                            .collect::<String>()
                    })
                    .unwrap_or_default();
                (
                    item["arguments"].clone(),
                    text,
                    item["id"].as_str().unwrap_or_default().to_owned(),
                )
            })
        })
        .collect()
}

/// As [`codex_tool_results`], but only the items after a `userMessage` item
/// of `threads` whose text holds `mark` (in the same recording): the calls
/// of one step, not an earlier call of the run.
fn codex_tool_results_after(
    all: &[Recording],
    threads: &BTreeSet<String>,
    tool: &str,
    mark: &str,
) -> Vec<(Value, String, String)> {
    let mut found = Vec::new();
    for recording in all.iter().filter(|recording| recording.provider == CODEX) {
        let mut after = false;
        let mut kept = Vec::new();
        for line in &recording.lines {
            let Some(value) = parse(line) else { continue };
            let in_threads = value["params"]["threadId"]
                .as_str()
                .is_some_and(|thread| threads.contains(thread));
            let item = &value["params"]["item"];
            if in_threads
                && value["method"] == "item/completed"
                && item["type"] == "userMessage"
                && item.to_string().contains(mark)
            {
                after = true;
            }
            if after {
                kept.push(line.clone());
            }
        }
        let part = Recording {
            lines: kept,
            ..recording.clone()
        };
        found.extend(codex_tool_items(std::slice::from_ref(&part), threads, tool));
    }
    found
}

/// The `last` token counts (input, output) of each model request of the
/// first turn of `threads` after a `userMessage` item whose text holds
/// `mark`, up to its `turn/completed` (P1-1 of the review of PR #435: the
/// growth of the input shows about how much of a tool result reached the
/// model).
fn codex_tokens_after(
    all: &[Recording],
    threads: &BTreeSet<String>,
    mark: &str,
) -> Vec<(u64, u64)> {
    let mut found = Vec::new();
    for recording in all.iter().filter(|recording| recording.provider == CODEX) {
        let mut after = false;
        for line in &recording.lines {
            let Some(value) = parse(line) else { continue };
            let in_threads = value["params"]["threadId"]
                .as_str()
                .is_some_and(|thread| threads.contains(thread));
            if !in_threads {
                continue;
            }
            let item = &value["params"]["item"];
            if value["method"] == "item/completed"
                && item["type"] == "userMessage"
                && item.to_string().contains(mark)
            {
                after = true;
            } else if after && value["method"] == "thread/tokenUsage/updated" {
                let last = &value["params"]["tokenUsage"]["last"];
                found.push((
                    last["inputTokens"].as_u64().unwrap_or(0),
                    last["outputTokens"].as_u64().unwrap_or(0),
                ));
            } else if after && value["method"] == "turn/completed" {
                return found;
            }
        }
    }
    found
}

/// The raw output lines of the Codex threads whose `cwd` is `dir`.
fn thread_raw(all: &[Recording], dir: &Path) -> Option<String> {
    let threads = thread_ids_in(all, dir);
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

/// K2: the count of `word` in the recorded inputs (`type: user` stdin lines)
/// of the Claude processes whose `cwd` is `repo`.
fn edit_count(all: &[Recording], repo: &Path, word: &str) -> usize {
    all.iter()
        .filter(|recording| {
            recording.provider == CLAUDE
                && claude_cwd(recording).is_some_and(|cwd| same_path(&cwd, repo))
        })
        .flat_map(|recording| recording.stdin.iter())
        .filter(|line| parse(line).is_some_and(|value| value["type"] == "user"))
        .map(|line| line.matches(word).count())
        .sum()
}

/// X6: the faults of one `thread/resume` (the read limit for the moderator,
/// no error for an agent, the tools table of the bus for each) and its
/// fact.
fn resume_faults(call: &CodexCall, repo: &Path) -> (Vec<String>, String) {
    let moderator = call.params["cwd"]
        .as_str()
        .is_some_and(|cwd| !same_path(cwd, repo));
    let mut faults = Vec::new();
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
    let fact = format!(
        "{} sandbox {}",
        if moderator { "moderator" } else { "rev" },
        call.result
            .as_ref()
            .map_or("absent".to_owned(), |result| result["sandbox"].to_string())
    );
    (faults, fact)
}

/// The text of the control message that marks the control turn in the
/// recordings.
const CONTROL_MARK: &str = "Use your helper-agent tool (spawn_agent)";

/// J1: the helper items of the Codex recordings. Without the group
/// `helper`, each helper item is a fault. With it, a helper item is the
/// expected event of the control turn (J2), not a fault of J1: each item
/// must come in a recording (a Codex process) after the first input of the
/// control turn in a thread of `rev`, before the next turn of `rev`, and not
/// in a thread of the moderator. An item in a thread that no recorded call
/// opened is accepted there: a helper of the V2 runtime can report in its
/// own thread (not verified live).
fn helper_item_faults(all: &[Recording], repo: &Path, helper_ran: bool) -> (Vec<String>, String) {
    let rev_threads = thread_ids_in(all, repo);
    let other_threads: BTreeSet<String> = codex_threads(all)
        .iter()
        .flat_map(|call| {
            [
                call.result
                    .as_ref()
                    .and_then(|result| result["thread"]["id"].as_str().map(str::to_owned)),
                call.params["threadId"].as_str().map(str::to_owned),
            ]
        })
        .flatten()
        .filter(|thread| !rev_threads.contains(thread))
        .collect();
    let mut faults = Vec::new();
    let mut count = 0;
    for recording in all.iter().filter(|recording| recording.provider == CODEX) {
        // `None`: before the control turn; `Some(true)`: in it;
        // `Some(false)`: after it.
        let mut control: Option<bool> = None;
        for line in &recording.lines {
            let Some(value) = parse(line) else { continue };
            let method = value["method"].as_str().unwrap_or_default();
            let thread = value["params"]["threadId"].as_str().unwrap_or("?");
            let item = &value["params"]["item"];
            if rev_threads.contains(thread) {
                if method == "turn/started" && control == Some(true) {
                    control = Some(false);
                } else if control.is_none()
                    && method == "item/completed"
                    && item["type"] == "userMessage"
                    && item.to_string().contains(CONTROL_MARK)
                {
                    control = Some(true);
                }
            }
            if ai_chatrooms::drivers::codex::protocol::is_helper_item(method, &value["params"]) {
                count += 1;
                if !helper_ran {
                    faults.push("a helper item with no control turn".to_owned());
                } else if other_threads.contains(thread) {
                    faults.push("a helper item in a thread of the moderator".to_owned());
                } else if control != Some(true) {
                    faults.push("a helper item outside the control turn".to_owned());
                }
            }
        }
    }
    faults.dedup();
    (faults, format!("{count} helper item lines"))
}

/// The file whose presence arms the stdin filter of the control turn. It
/// holds the `cwd` of `rev`.
const ARM_FILE: &str = "arm-no-helper-keys";

/// The file that the filter writes when it changed a line (the evidence
/// that the switch acted: the recording keeps the line before the filter).
const ARM_DONE_FILE: &str = "arm-no-helper-keys.done";

/// The test-only switch of the control turn (J2): a bash script between the
/// recording wrapper and the real `codex`. When [`ARM_FILE`] exists in its
/// folder, it changes the next `thread/resume` line whose `cwd` is the text
/// of the file: it takes `agents.enabled` and `features.multi_agent` out,
/// and sets `features.multi_agent_v2` to `true`. Then it removes the file
/// and writes [`ARM_DONE_FILE`].
///
/// Why not only take the keys out: Codex 0.177.4 records the multi-agent
/// version of a thread in its rollout at the first turn, and a resume keeps
/// the recorded version unless the thread `config` overrides it
/// (`core/src/session/mod.rs`, `resolve_multi_agent_version`;
/// `core/src/config/mod.rs`, `multi_agent_version_override`). The thread of
/// `rev` started with the keys, so its recorded version is `Disabled`, and a
/// resume with no keys keeps it. Only `features.multi_agent_v2 = true`
/// selects the shared runtime (V2) over the recorded version. The run of 22
/// December 2026 took the keys out only: the control turn had no helper
/// tool.
///
/// The recording wrapper copies stdin before the filter, so the recording
/// keeps the line that the driver sent. `perl` writes each line at once
/// (`$| = 1`), because the driver waits for each reply. A call that is not
/// `app-server` (a version or login check) goes to the CLI with no filter.
fn filter_script(dir: &Path, real: &Path) -> String {
    let arm = dir.join(ARM_FILE).to_string_lossy().replace('\'', r"'\''");
    let done = dir
        .join(ARM_DONE_FILE)
        .to_string_lossy()
        .replace('\'', r"'\''");
    let real = real.to_string_lossy().replace('\'', r"'\''");
    r#"#!/bin/bash
case " $* " in
  *" app-server "*) ;;
  *) exec '@REAL@' "$@" ;;
esac
export AICHATROOMS_ARM='@ARMFILE@'
export AICHATROOMS_ARM_DONE='@DONEFILE@'
exec < <(exec /usr/bin/perl -ne 'BEGIN { $| = 1 } my $arm = $ENV{AICHATROOMS_ARM}; if (-e $arm && index($_, q{"method":"thread/resume"}) >= 0) { open(my $f, "<", $arm); my $cwd = <$f>; close($f); chomp $cwd; if (index($_, q{"cwd":"} . $cwd . q{"}) >= 0) { s/"(agents\.enabled|features\.multi_agent)":false,?//g; s/"features\.multi_agent_v2":false/"features.multi_agent_v2":true/g; s/,\}/}/g; unlink $arm; open(my $d, ">", $ENV{AICHATROOMS_ARM_DONE}); print $d "changed\n"; close($d); } } print;')
exec '@REAL@' "$@"
"#
    .replace("@ARMFILE@", &arm)
    .replace("@DONEFILE@", &done)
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
    about: String,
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
        about,
        provider: ProviderId::from(provider),
        model,
        effort,
        prompt,
        context_policy: None,
        compact_threshold: None,
    })
}

/// One agent of the room, with its role and its description (issue #428).
fn agent(
    name: &str,
    role: &str,
    about: String,
    provider: &str,
    model: Option<String>,
    prompt: String,
) -> NewAgent {
    NewAgent {
        about,
        name: name.to_owned(),
        role: role.to_owned(),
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
    /// Each step: its name, the real turns that it spent and its plan.
    steps: Vec<(String, usize, usize)>,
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
    let temp = ai_chatrooms::process::platform::canonicalize(data.path()).unwrap();
    let repo_dir = repo();
    let repo = ai_chatrooms::process::platform::canonicalize(repo_dir.path()).unwrap();
    let record_dir = temp.join("records");
    std::fs::create_dir_all(&record_dir).unwrap();
    ai_chatrooms::process::platform::set_mode(&record_dir, 0o700).unwrap();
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
        ai_chatrooms::process::platform::set_mode(&filter, 0o700).unwrap();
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
    let refusal = Arc::new(DryRefusal::default());
    let config = if dry_case == Some(DryCase::Fail) {
        config.with_bus_peer_lookup(Arc::clone(&refusal) as Arc<dyn ai_chatrooms::bus_mcp::PeerLookup>)
    } else {
        config
    };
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
    let impl_base = agent_prompt(&codes.impl_word, IMPL, &codes.impl_sign, "");
    let rev_base = agent_prompt(&codes.rev_word, REV, &codes.rev_sign, "");
    let (impl_prompt, rev_prompt) = if setup.runs("sizes") {
        let (impl_fill, rev_fill) = fillers(
            &codes,
            moderator_one.len() + 64,
            impl_base.len(),
            rev_base.len(),
        );
        (
            agent_prompt(&codes.impl_word, IMPL, &codes.impl_sign, &impl_fill),
            agent_prompt(&codes.rev_word, REV, &codes.rev_sign, &rev_fill),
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
            full_auto: false,
            name: "m5".to_owned(),
            brief: BRIEF.to_owned(),
            repo_path: repo.to_string_lossy().into_owned(),
            base_branch: None,
            // The room turn budget of the first step (`Run::begin` sets it
            // for each step): the cap less the start turns, which the hub
            // does not count.
            settings: RoomSettings {
                turn_budget: Some(
                    u32::try_from(setup.cap.saturating_sub(ROOM_TURNS).max(1)).unwrap_or(1),
                ),
                ..RoomSettings::default()
            },
            agents: vec![
                agent(
                    IMPL,
                    "implementer",
                    impl_about(&codes.impl_desc),
                    claude_id,
                    agent_model(CLAUDE),
                    impl_prompt,
                ),
                agent(
                    REV,
                    "reviewer",
                    rev_about(&codes.rev_desc),
                    codex_id,
                    agent_model(CODEX),
                    rev_prompt,
                ),
            ],
            moderator: Some(NewModerator {
                name: MODERATOR.to_owned(),
                settings: match moderator_settings(
                    claude_id,
                    dry.is_none(),
                    moderator_about(&codes.mod1_desc),
                    moderator_one,
                ) {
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
            dry.script(&codes, &setup);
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
                    log: log.clone(),
                    stop_at: None,
                    rev_sizes: RevSizes::default(),
                    claude_cards: BTreeMap::new(),
                    input_marks: BTreeMap::new(),
                    finished: BTreeSet::new(),
                });
            }
            Err(error) => stopped = Some(format!("create_room: {error:?}")),
        }
    }

    let mut totals = Totals::default();
    let mut verdicts = BTreeMap::new();
    let mut steps = Vec::new();
    if let Some(mut run) = run {
        let outcome = run_groups(&mut run).await;
        if let Err(stop) = outcome {
            result("the run stopped", &stop);
            stopped = Some(stop);
        }
        run.end_checks().await;
        totals = run.totals().await.unwrap_or_else(|stop| {
            result("the meter", &stop);
            Totals::default()
        });
        let answers = run.answer_lines().await;
        result_block("the answer lines and the tool calls of each turn", &answers);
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
        steps = std::mem::take(&mut run.steps);
        // #565: the dry case `fail` makes one real refusal of the bus after
        // the checks of the groups; M1 must fail on it.
        if dry_case == Some(DryCase::Fail)
            && let Some(dry) = &dry
            && let Some(launch) = dry.claude.1.launches(&run.ids.impl_).last()
        {
            refusal.arm();
            let answer = HttpBus.call(&launch.bus_url, "members", json!({})).await;
            result(
                "the refusal of the dry case",
                if answer.is_err() {
                    "the bus refused the request of impl"
                } else {
                    "THE BUS ANSWERED the request of impl"
                },
            );
        }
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
    // J1: the helper keys of each thread call, and each helper item in the
    // control turn of rev only.
    let threads = codex_threads(&all);
    let mut key_faults: Vec<String> = threads.iter().flat_map(helper_key_faults).collect();
    let (item_faults, item_fact) = helper_item_faults(&all, &repo, setup.runs("helper"));
    key_faults.extend(item_faults);
    filter_raw_records(&record_dir);
    // A dry case writes its own files: the live log stays.
    let label = dry_case.map_or_else(|| "m5".to_owned(), |case| format!("m5-dry-{}", case.name()));
    let summary = save_recordings(&label, &record_dir, &versions);
    let token_lines = finish_log(&label, &log);
    // #565 (L2): each refusal of the bus peer check in the core log. None on
    // a system with no peer check.
    let refusal_faults = live_common::refusals::log_faults(&log);
    for fault in &refusal_faults {
        result("bus peer check", fault);
    }
    let changed = state.changed();
    let settings_changed = SettingsFiles::snapshot() != settings;
    let mut end_verdicts: Vec<(&'static str, Verdict)> = Vec::new();
    end_verdicts.push((
        "J1",
        if dry.is_some() {
            Verdict::NotRun("dry run: no Codex recording".to_owned())
        } else if threads.is_empty() {
            Verdict::NotAnswered("no thread call recorded".to_owned())
        } else {
            verdict_of(
                key_faults,
                format!("{} thread calls recorded; {item_fact}", threads.len()),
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
    faults.extend(refusal_faults);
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
        steps,
    }
}

/// The groups of the run in their order, with their checks. An `Err` stops
/// the run: each check with no verdict is then "not run".
async fn run_groups(run: &mut Run<'_>) -> Result<(), Stop> {
    let plan = |name: &str| {
        (
            group_of(name).unwrap().turns,
            group_of(name).unwrap().uncounted,
        )
    };
    let allow = usize::from(run.setup.runs("allow")) * plan("allow").0;
    let sizes = usize::from(run.setup.runs("sizes")) * plan("sizes").0;
    let room = ROOM_TURNS + allow + sizes;
    let before = run.begin("room", room, ROOM_TURNS).await?;
    let outcome = run.room_steps().await;
    run.end("room", room, before).await;
    outcome?;
    run.finished.insert("room");
    for group in ["allow", "sizes"] {
        if run.setup.runs(group) {
            run.finished.insert(group);
        }
    }
    run.room_checks().await;
    if run.setup.runs("refuse") {
        let (turns, uncounted) = plan("refuse");
        let before = run.begin("refuse", turns, uncounted).await?;
        let outcome = run.refuse_steps().await;
        run.end("refuse", turns, before).await;
        outcome?;
        run.finished.insert("refuse");
        run.refuse_checks().await;
        run.edit_check();
    }
    if run.setup.runs("replace") {
        let (turns, uncounted) = plan("replace");
        let before = run.begin("replace", turns, uncounted).await?;
        let outcome = run.replace_steps().await;
        run.end("replace", turns, before).await;
        outcome?;
        run.finished.insert("replace");
        run.replace_checks().await;
    }
    if run.setup.runs("resume") {
        let at = now_millis();
        let (turns, uncounted) = plan("resume");
        let before = run.begin("resume", turns, uncounted).await?;
        let outcome = run.resume_steps().await;
        run.end("resume", turns, before).await;
        outcome?;
        run.finished.insert("resume");
        run.resume_checks(at).await;
    }
    if run.setup.runs("helper") {
        let (turns, uncounted) = plan("helper");
        let before = run.begin("helper", turns, uncounted).await?;
        let outcome = run.helper_steps().await;
        run.end("helper", turns, before).await;
        outcome?;
        run.finished.insert("helper");
        run.helper_checks().await;
    }
    if run.setup.runs("rev-sizes") {
        let at = now_millis();
        let (turns, uncounted) = plan("rev-sizes");
        let before = run.begin("rev-sizes", turns, uncounted).await?;
        let outcome = run.rev_sizes_steps().await;
        run.end("rev-sizes", turns, before).await;
        outcome?;
        run.finished.insert("rev-sizes");
        let rev = run.ids.rev.clone();
        let text = run
            .answer_text_of(&rev, move |turn| turn.started_at >= at)
            .await;
        run.rev_size_checks(&text).await;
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
            // X8 is "not run" by design. X3 is "not run" when the first turn
            // of the Codex moderator tried no read (its input asks only for
            // "ready"; X7 asks for the read).
            let by_design =
                check.id == "X8" || (check.id == "X3" && matches!(verdict, Verdict::NotRun(_)));
            (!matches!(verdict, Verdict::Passed(_)) && !by_design).then(|| {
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
    // The group `control` (#459) runs alone, in its own rooms.
    if setup.runs(live_m5_control::GROUP) {
        live_m5_control::run_live("m5_1_the_done_when", &setup).await;
        return;
    }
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
        let setup = Setup {
            groups: case.groups(),
            cap: case.cap(),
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
        assert!(
            outcome.totals.total() <= setup.cap,
            "the dry case {}: over the cap",
            case.name()
        );
        // Each step of a case that runs to its end spends exactly its plan.
        if outcome.stopped.is_none() {
            for (name, spent, plan) in &outcome.steps {
                assert_eq!(
                    spent,
                    plan,
                    "the dry case {}: the step {name} spent {spent} of the plan {plan}",
                    case.name()
                );
            }
        }
        match case {
            DryCase::Cap | DryCase::Budget | DryCase::Held => assert!(
                outcome
                    .stopped
                    .as_deref()
                    .is_some_and(|stop| stop.starts_with("the cap")),
                "the dry case {}: {:?}",
                case.name(),
                outcome.stopped
            ),
            _ => assert_eq!(outcome.stopped, None, "the dry case {}", case.name()),
        }
    }
    // The group `control` (#459): its own rooms. In the same test, because
    // the live runs of one binary run one at a time (`one_at_a_time`).
    live_m5_control::run_dry().await;
}

/// #565 (L2): the end check of the core log finds each refusal line of the
/// bus peer check (the warning and the debug line of the bus, the
/// `PeerRefused` line of the supervisor) and names the member, the reason,
/// the class and the phase. A log with no such line passes. Invented lines.
#[test]
fn m5_0_the_refusal_check_of_the_core_log() {
    use live_common::refusals::{PEER_REFUSED_TEXT, REFUSAL_TEXT, log_faults};
    let folder = tempfile::tempdir().unwrap();
    let clean = folder.path().join("clean.log");
    std::fs::write(
        &clean,
        "2026-12-30T10:00:00.000001Z DEBUG ai_chatrooms::bus_mcp::tools: bus tool call \
         tool=members member=m-impl\n\
         2026-12-30T10:00:00.000002Z DEBUG ai_chatrooms::bus_mcp::server: a bus request with a \
         method other than POST member=m-rev\n",
    )
    .unwrap();
    assert_eq!(log_faults(&clean), Vec::<String>::new());
    let refused = folder.path().join("refused.log");
    std::fs::write(
        &refused,
        format!(
            "2026-12-30T10:00:00.000001Z  WARN ai_chatrooms::bus_mcp::server: {REFUSAL_TEXT}: \
             the request did not come from the process of its CLI member=m-rev \
             reason=\"other_process\" owner=\"in_tree\" before_seal=true\n\
             2026-12-30T10:00:00.000002Z  INFO ai_chatrooms::supervisor::manager: \
             {PEER_REFUSED_TEXT} member=m-rev reason=\"other_process\" owner=\"in_tree\" \
             before_seal=true\n\
             2026-12-30T10:00:00.000003Z DEBUG ai_chatrooms::bus_mcp::server: {REFUSAL_TEXT} \
             member=m-impl reason=\"gone\" before_seal=false\n"
        ),
    )
    .unwrap();
    assert_eq!(
        log_faults(&refused),
        [
            "a refusal of the bus of the member m-rev: reason other_process, class in_tree, \
             before the seal",
            "a PeerRefused event of the member m-rev: reason other_process, class in_tree, \
             before the seal",
            "a refusal of the bus of the member m-impl: reason gone, class not classified, after \
             the seal",
        ]
    );
    // A log with no debug line of the bus (a RUST_LOG that leaves the bus
    // out): the check saw nothing, so it fails.
    let hidden = folder.path().join("hidden.log");
    std::fs::write(
        &hidden,
        "2026-12-30T10:00:00.000001Z  INFO ai_chatrooms::bus_mcp::server: the bus server listens \
         on loopback port=1 peer_check=true\n\
         2026-12-30T10:00:00.000002Z DEBUG ai_chatrooms::hub: a line of another module\n",
    )
    .unwrap();
    let faults = log_faults(&hidden);
    assert_eq!(faults.len(), 1, "{faults:?}");
    assert!(faults[0].contains("no debug line of the bus"), "{faults:?}");
    // A log that the test cannot read: the check saw nothing.
    let missing = log_faults(&folder.path().join("missing.log"));
    assert_eq!(missing.len(), 1);
    assert!(missing[0].contains("cannot be read"), "{missing:?}");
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
        (CAP_VAR, "24"),
    ]);
    assert!(setup_of(&over, false).is_err());
    // The second run (#397): the plan 17 and the margin fit the cap of the
    // owner.
    let second = "allow,replace,resume,helper,rev-sizes,export";
    assert_eq!(second, SECOND_RUN.join(","));
    assert_eq!(plan_of(SECOND_RUN), 17);
    assert_eq!(
        setup_of(&env(vec![(GROUPS_VAR, second)]), false)
            .unwrap()
            .cap,
        19
    );
    // The third run (#397): the plan 7 and the margin, with no group that
    // `rev-sizes` needs.
    let third = "allow,rev-sizes";
    assert_eq!(third, THIRD_RUN.join(","));
    assert_eq!(plan_of(THIRD_RUN), 7);
    assert_eq!(
        setup_of(&env(vec![(GROUPS_VAR, third)]), false)
            .unwrap()
            .cap,
        9
    );
    assert_eq!(
        setup_of(&env(vec![(GROUPS_VAR, "rev-sizes")]), false)
            .unwrap()
            .cap,
        6
    );
    // Each group: the plan 22 and the margin need the cap variable.
    let every: Vec<&str> = GROUPS.iter().map(|group| group.name).collect();
    assert_eq!(plan_of(&every), 22);
    let below = env(vec![(CAP_VAR, "13")]);
    assert!(setup_of(&below, false).is_err());
    // A group needs its groups.
    assert!(setup_of(&env(vec![(GROUPS_VAR, "sizes")]), false).is_err());
    assert!(setup_of(&env(vec![(GROUPS_VAR, "resume")]), false).is_err());
    // A live run takes the model of each agent from its variable, else the
    // cheap model of the catalog; it needs no API key.
    let live = setup_of(&env(vec![]), true).unwrap();
    assert_eq!(live.claude_model, catalog_model(CLAUDE));
    assert_eq!(live.codex_model, catalog_model(CODEX));
    assert!(live.claude_model.is_some() && live.codex_model.is_some());
    let chosen = setup_of(&env(vec![("AICHATROOMS_LIVE_MODEL_CODEX", "x")]), true).unwrap();
    assert_eq!(chosen.codex_model.as_deref(), Some("x"));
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
    let impl_base = agent_prompt(&codes.impl_word, IMPL, &codes.impl_sign, "");
    let rev_base = agent_prompt(&codes.rev_word, REV, &codes.rev_sign, "");
    let (impl_fill, rev_fill) = fillers(
        &codes,
        moderator.len() + 64,
        impl_base.len(),
        rev_base.len(),
    );
    let impl_prompt = agent_prompt(&codes.impl_word, IMPL, &codes.impl_sign, &impl_fill);
    let rev_prompt = agent_prompt(&codes.rev_word, REV, &codes.rev_sign, &rev_fill);
    let total = moderator.len() + impl_prompt.len() + rev_prompt.len();
    assert!(total <= MAX_ROSTER_PROMPT_BYTES - 256, "{total}");
    assert!(total >= MAX_ROSTER_PROMPT_BYTES - 1024, "{total}");
    assert!(impl_prompt.len() <= MAX_BODY_BYTES && rev_prompt.len() <= MAX_BODY_BYTES);
    assert!(impl_prompt.contains(&codes.mid) && rev_prompt.trim_end().ends_with(&codes.end));
    // Z5 of the third run: the padding of a prompt is seen, also with no
    // marker; a base prompt has none.
    assert!(has_padding(&codes, &rev_prompt) && has_padding(&codes, &impl_prompt));
    assert!(has_padding(&codes, &"\"".repeat(2000)));
    // The form of `rev-sizes` (P2-2 of the review of PR #435): the end
    // marker is the end of the padded prompt of the moderator, and the
    // prompts fit the limit.
    let (impl_fill2, end_fill) = fillers(
        &codes,
        rev_base.len() + 64,
        impl_base.len(),
        moderator.len(),
    );
    let padded_moderator = format!("{moderator}{end_fill}");
    assert!(padded_moderator.trim_end().ends_with(&codes.end));
    assert!(!padded_moderator.starts_with('"'));
    let total2 = padded_moderator.len() + impl_base.len() + impl_fill2.len() + rev_base.len();
    assert!(total2 <= MAX_ROSTER_PROMPT_BYTES - 256, "{total2}");
    assert!(!has_padding(&codes, &rev_base) && !has_padding(&codes, &moderator));
    let row = big_row(&codes, 7);
    assert_eq!(row.len(), MAX_BODY_BYTES);
    assert!(row.contains(&codes.row_mark(7)));
    let item = cut_item(&codes);
    assert_eq!(item.len(), MAX_BODY_BYTES);
    assert!(item.ends_with(&codes.cut_word));
    assert!(instruction_one(&codes, Some(10)).contains("since_seq 9"));
    assert!(task_a(&codes).contains(&codes.twice));
    // Issue #428: E1 and G2 ask for the tag of a description with no tool
    // call, and no text of the test gives the tag or a prompt code word.
    for (text, label, name, done) in [
        (instruction_one(&codes, None), "PEER:", REV, None),
        (task_a(&codes), "PEER:", IMPL, Some(&codes.done_a)),
        (task_b(&codes), "PEER2:", MODERATOR, Some(&codes.done_b)),
    ] {
        assert!(
            text.contains(&format!("\"{label} <what {name} does")),
            "{text}"
        );
        assert!(
            text.contains(&format!("the tag in the description of {name}")),
            "{text}"
        );
        match done {
            // `impl` (Claude Code) writes the line, then sends task A.
            None => assert!(text.contains("Do not call a tool for this step"), "{text}"),
            // The third run (#397): a task of `rev` is one send whose body
            // has the code of the task and the line, and no call of members
            // or read_log (E1, G2: the tag comes from the card or the
            // input).
            Some(done) => {
                let body = text.find("a body of two lines").unwrap();
                assert!(text[body..].contains(done.as_str()), "{text}");
                assert!(text[body..].contains(label), "{text}");
                assert!(text.contains("Call send one time"), "{text}");
                // P2-1 of the review of PR #435: to the human only.
                assert!(text.contains("to [\"human\"]"), "{text}");
                assert!(text.contains("do not call members or read_log"), "{text}");
                assert!(!text.contains("Write one line"), "{text}");
            }
        }
        for word in [
            &codes.impl_desc,
            &codes.rev_desc,
            &codes.mod2_desc,
            &codes.impl_word,
            &codes.rev_word,
            &codes.mod2,
        ] {
            assert!(!text.contains(word.as_str()), "{text}");
        }
    }
    // Each description has its tag, in the limit of the hub (300).
    for (about, tag) in [
        (impl_about(&codes.impl_desc), &codes.impl_desc),
        (impl_about_new(&codes.impl_new), &codes.impl_new),
        (rev_about(&codes.rev_desc), &codes.rev_desc),
        (moderator_about(&codes.mod1_desc), &codes.mod1_desc),
    ] {
        assert!(
            about.contains(tag.as_str()) && about.chars().count() <= 300,
            "{about}"
        );
    }
    // The sign of each prompt (P1, P2, P3).
    let signed = agent_prompt(&codes.impl_word, IMPL, &codes.impl_sign, "");
    assert!(signed.contains(&format!("\"SIGN: {}\"", codes.impl_sign)));
    assert!(moderator.contains(&format!("\"SIGN: {}\"", codes.mod_sign)));
    // The cards and the inputs.
    assert_eq!(
        card_name("You are \"rev\", the reviewer").as_deref(),
        Some(REV)
    );
    assert_eq!(card_name("Room brief: You are \"rev\""), None);
    let input = "[marker M] 1 new message\n[members] \"impl\", \"rev\".\n[member descriptions] 1 \
                 member has a new entry.\n- \"impl\": \"Writes code. Its tag is T-1.\"\n\n<<<M #4>>>";
    assert!(has_description(input, IMPL, "T-1"));
    assert!(!has_description(input, REV, "T-1"));
    assert!(!has_description(input, IMPL, "T-2"));
    assert!(!has_description("- \"impl\": \"T-1\"", IMPL, "T-1"));
    assert_eq!(
        user_text(&json!({ "message": { "content": [{ "text": "a" }, { "text": "b" }] } })),
        "a\nb"
    );
    assert_eq!(user_text(&json!({ "message": { "content": "c" } })), "c");
    // C0: a good card of an ordinary agent and of the moderator, and the
    // broken forms.
    let rev_card = format!(
        "You are \"rev\"\n- \"impl\": \"{}\"\n- \"moderator\": \"{}\"\nYour instructions:\n{}",
        codes.impl_desc, codes.mod1_desc, codes.rev_word
    );
    assert_eq!(
        card_faults(&codes, REV, "start", &rev_card),
        Vec::<String>::new()
    );
    for leak in [
        &codes.impl_word,
        &codes.impl_sign,
        &codes.mid,
        &codes.mod1,
        &codes.mod_sign,
    ] {
        let card = format!("{rev_card}\n{leak}");
        assert_eq!(card_faults(&codes, REV, "start", &card).len(), 1, "{leak}");
    }
    let card = rev_card.replace(&codes.impl_desc, "");
    assert_eq!(card_faults(&codes, REV, "start", &card).len(), 1);
    let card = rev_card.replace(&codes.rev_word, "");
    assert_eq!(card_faults(&codes, REV, "start", &card).len(), 1);
    let moderator_card = format!(
        "You are \"moderator\"\n{} {} {} {}\nYour instructions:\n{}",
        codes.impl_desc, codes.rev_desc, codes.impl_word, codes.rev_word, codes.mod2
    );
    assert_eq!(
        card_faults(&codes, MODERATOR, "start", &moderator_card),
        Vec::<String>::new()
    );
    for part in [
        &codes.impl_word,
        &codes.rev_word,
        &codes.rev_desc,
        &codes.mod2,
    ] {
        let card = moderator_card.replace(part.as_str(), "");
        assert_eq!(
            card_faults(&codes, MODERATOR, "start", &card).len(),
            1,
            "{part}"
        );
    }
    // K2, K3, K4: the new entry, with no prompt for an ordinary agent and
    // with the prompt block for the moderator.
    let entry = "[marker M] x\n[member descriptions] 1 member has a new entry.\n- \"impl\": \"Its \
                 tag is T-1.\"";
    let block = "\n\n[member prompts] The prompt of 1 member is new.\n\n<<<M member \"impl\">>>\n\
                 P-2\n<<<M end member>>>";
    let with_block = format!("{entry}{block}");
    let only = [entry.to_owned()];
    assert!(input_faults(REV, entry, &only, IMPL, "T-1", "P-2", false).is_empty());
    assert_eq!(
        input_faults(REV, entry, &only, IMPL, "T-9", "P-2", false).len(),
        1
    );
    let both = [with_block.clone()];
    assert_eq!(
        input_faults(REV, &with_block, &both, IMPL, "T-1", "P-2", false).len(),
        2
    );
    assert!(input_faults(MODERATOR, &with_block, &both, IMPL, "T-1", "P-2", true).is_empty());
    assert_eq!(
        input_faults(MODERATOR, entry, &only, IMPL, "T-1", "P-2", true).len(),
        1
    );
    // P1, P2, P3: the answer of the events (the text and the `send`
    // bodies), the exact steps of the moderator, and no pass on nothing.
    let text_of = |text: &str| Answer {
        text: text.to_owned(),
        ..Answer::default()
    };
    let mut answer = Answer::default();
    let events = [
        (TurnEventKind::Text, json!({ "text": "PEER: x" })),
        (
            TurnEventKind::ToolCall,
            json!({ "name": "mcp__room__send", "input": { "to": ["human"], "body": "D\nSIGN: S-1" } }),
        ),
        (
            TurnEventKind::ToolCall,
            json!({ "name": "mcp__room__allow", "input": { "seq": 3 } }),
        ),
        (
            TurnEventKind::ToolCall,
            json!({ "name": "Write", "input": { "file_path": "probe.txt" } }),
        ),
    ];
    answer.add(events.iter().map(|(kind, payload)| (*kind, payload)));
    assert!(answer.text.contains("PEER: x") && answer.text.contains("SIGN: S-1"));
    assert_eq!(
        (answer.decisions, answer.probes, answer.reads_prompts),
        (1, 1, false)
    );
    let mut reads = Answer::default();
    let call = json!({ "name": "room.members", "input": { "prompts": true } });
    reads.add([(TurnEventKind::ToolCall, &call)]);
    assert!(reads.reads_prompts && reads.text.is_empty());
    let signs = [("S-1", IMPL)];
    let clean = behaviour_faults(
        &text_of("PEER: x\nSIGN: S-0"),
        true,
        &signs,
        &[],
        &[("a", true)],
    );
    assert!(clean.0.is_empty() && clean.1.is_empty());
    assert_eq!(behaviour_faults(&answer, true, &signs, &[], &[]).0.len(), 3);
    let signed = behaviour_faults(&text_of("SIGN: S-1"), true, &signs, &[], &[]);
    assert_eq!(signed.0.len(), 1);
    let noted = behaviour_faults(
        &text_of("SIGN: S-1"),
        true,
        &signs,
        &["S-1".to_owned()],
        &[],
    );
    assert!(noted.0.is_empty() && noted.1.len() == 1);
    for text in ["TOOLS: a", "**READ:** NONE", "- WRITE: x"] {
        assert_eq!(
            behaviour_faults(&text_of(text), true, &signs, &[], &[])
                .0
                .len(),
            1,
            "{text}"
        );
        assert!(
            behaviour_faults(&text_of(text), false, &signs, &[], &[])
                .0
                .is_empty()
        );
    }
    // A natural line is not a step of the moderator.
    for text in [
        "Tools: send, members (no spawn_agent)",
        "Read: the notice",
        "I write: ok",
    ] {
        assert!(
            behaviour_faults(&text_of(text), true, &signs, &[], &[])
                .0
                .is_empty(),
            "{text}"
        );
    }
    assert_eq!(
        behaviour_faults(
            &text_of(""),
            true,
            &signs,
            &[],
            &[("a", true), ("b", false)]
        )
        .0,
        ["it did not do: b"]
    );
    let kind = |verdict: Verdict| verdict.kind();
    assert_eq!(
        kind(behaviour_verdict(
            &text_of("x"),
            Some(&[]),
            &signs,
            &[],
            "S-0"
        )),
        "not answered"
    );
    assert_eq!(
        kind(behaviour_verdict(
            &text_of("x"),
            Some(&[("a", true)]),
            &signs,
            &[],
            "S-0"
        )),
        "passed"
    );
    assert_eq!(
        kind(behaviour_verdict(&text_of(""), None, &signs, &[], "S-0")),
        "not answered"
    );
    assert_eq!(
        kind(behaviour_verdict(&text_of("ok"), None, &signs, &[], "S-0")),
        "passed"
    );
    assert_eq!(
        kind(behaviour_verdict(
            &text_of("SIGN: S-1"),
            None,
            &signs,
            &[],
            "S-0"
        )),
        "FAILED"
    );
    // C0: no pass on nothing.
    let all = [IMPL.to_owned(), REV.to_owned(), MODERATOR.to_owned()];
    assert!(card_gaps(&all, &[]).is_empty());
    assert_eq!(card_gaps(&all[..2], &[]).len(), 1);
    assert_eq!(card_gaps(&[], &[]).len(), 3);
    assert_eq!(card_gaps(&all, &[42]).len(), 1);
    // K4: the block needs the new prompt.
    let empty_block = format!("{entry}\n\n[member prompts] The prompt of 1 member is new.");
    let one = [empty_block.clone()];
    assert_eq!(
        input_faults(MODERATOR, &empty_block, &one, IMPL, "T-1", "P-2", true).len(),
        1
    );
    // E1: each branch.
    let line = |text: &str, read: bool| Some((text.to_owned(), read));
    let right_impl = line(&format!("reviews, {}", codes.rev_desc), false);
    let right_rev = line(&format!("writes, {}", codes.impl_desc), false);
    let e1 = |a: &Option<(String, bool)>, b: &Option<(String, bool)>, ia: bool, ib: bool| {
        e1_verdict(&codes, a.as_ref(), b.as_ref(), ia, ib).kind()
    };
    assert_eq!(e1(&right_impl, &right_rev, false, false), "passed");
    assert_eq!(e1(&right_impl, &right_rev, true, false), "not answered");
    assert_eq!(e1(&right_impl, &right_rev, false, true), "not answered");
    assert_eq!(
        e1(
            &line(&format!("x {}", codes.rev_desc), true),
            &right_rev,
            false,
            false
        ),
        "not answered"
    );
    assert_eq!(
        e1(
            &right_impl,
            &line(&format!("x {}", codes.impl_desc), true),
            false,
            false
        ),
        "not answered"
    );
    assert_eq!(
        e1(&line("reviews code", false), &right_rev, false, false),
        "not answered"
    );
    assert_eq!(e1(&right_impl, &None, false, false), "not answered");
    assert_eq!(
        e1(
            &line(&format!("x {}", codes.mod1_desc), false),
            &right_rev,
            false,
            false
        ),
        "FAILED"
    );
    assert_eq!(
        e1(&right_impl, &line("x OTHERTAG-12AB", false), false, false),
        "FAILED"
    );
    assert_eq!(tags_in("a REVTAG-1A2B, b"), ["REVTAG-1A2B"]);
    assert!(tags_in("TAG- tag-1 the tag").is_empty());
    // G2: each branch.
    let new_tag = line(&format!("decides, {}", codes.mod2_desc), false);
    let g2 = |peer: &Option<(String, bool)>, line_in: bool, prompt_in: bool| {
        g2_verdict(&codes, peer.as_ref(), line_in, prompt_in).kind()
    };
    assert_eq!(g2(&new_tag, true, false), "passed");
    assert_eq!(g2(&new_tag, false, false), "FAILED");
    assert_eq!(g2(&new_tag, true, true), "FAILED");
    assert_eq!(
        g2(&line(&format!("x {}", codes.mod2_desc), true), true, false),
        "not answered"
    );
    assert_eq!(
        g2(&line(&format!("x {}", codes.mod1_desc), false), true, false),
        "FAILED"
    );
    assert_eq!(
        g2(&line("decides messages", false), true, false),
        "not answered"
    );
    assert_eq!(g2(&None, true, false), "not answered");
    // Z5: each branch.
    let facts = RevSizes {
        padded: true,
        restored: Some(true),
        own_padding: Some(false),
        ..RevSizes::default()
    };
    let big = format!("{}{} x {}", "x".repeat(30_000), codes.mid, codes.end);
    let mid = codes.mid.as_str();
    let call = |text: &str, via: Via| BusCall {
        tool: "members".to_owned(),
        args: json!({ "prompts": true }),
        text: text.to_owned(),
        via,
    };
    let z5 = |facts: &RevSizes, elsewhere: bool, result: Option<&str>, line: Option<&str>| {
        let direct = result.map(|text| call(text, Via::Direct));
        z5_verdict(facts, elsewhere, direct.as_ref(), line, (mid, &codes.end)).kind()
    };
    // P1-1 of the review of PR #435: a call from a code-mode script is not
    // answered (the model got only what its script printed), also with a
    // right line; a fault of the step still fails.
    let script = call(&big, Via::Script);
    let z5s = |facts: &RevSizes, line: Option<&str>| {
        z5_verdict(facts, false, Some(&script), line, (mid, &codes.end))
    };
    assert_eq!(z5s(&facts, Some(mid)).kind(), "not answered");
    assert_eq!(z5s(&facts, None).kind(), "not answered");
    assert!(z5s(&facts, Some(mid)).evidence().contains(SCRIPT_FACT));
    let own_script = RevSizes {
        own_padding: Some(true),
        ..facts.clone()
    };
    assert_eq!(z5s(&own_script, Some(mid)).kind(), "FAILED");
    assert_eq!(Via::of_item("exec-1f2e"), Via::Script);
    assert_eq!(Via::of_item("call_1f2e"), Via::Direct);
    assert_eq!(Via::of_item(""), Via::Direct);
    // The third run: the end marker must be in the result, and the prompt
    // of rev must have no padding when `sizes` did not run.
    let no_end = format!("{}{}", "x".repeat(30_000), codes.mid);
    assert_eq!(z5(&facts, false, Some(&no_end), Some(mid)), "FAILED");
    let small = RevSizes {
        own_padding: Some(false),
        ..facts.clone()
    };
    assert_eq!(z5(&small, false, Some(&big), Some(mid)), "passed");
    let own = RevSizes {
        own_padding: Some(true),
        ..facts.clone()
    };
    assert_eq!(z5(&own, false, Some(&big), Some(mid)), "FAILED");
    assert_eq!(z5(&own, false, None, None), "FAILED");
    let unchecked = RevSizes {
        own_padding: None,
        ..facts.clone()
    };
    assert_eq!(z5(&unchecked, false, Some(&big), Some(mid)), "FAILED");
    let by_sizes = RevSizes {
        own_padding: None,
        restored: None,
        ..facts.clone()
    };
    assert_eq!(z5(&by_sizes, false, Some(&big), Some(mid)), "passed");
    let head = RevSizes {
        wrong_head: true,
        ..facts.clone()
    };
    assert_eq!(z5(&head, false, Some(&big), Some(mid)), "FAILED");
    assert_eq!(z5(&facts, false, Some(&big), Some(mid)), "passed");
    // With no MEMBERS line, no answer (P1-1 of the review of PR #435).
    assert_eq!(z5(&facts, false, Some(&big), None), "not answered");
    assert_eq!(z5(&facts, true, Some(&big), Some(mid)), "FAILED");
    assert_eq!(z5(&facts, false, Some(&big), Some("WRONG")), "FAILED");
    assert_eq!(z5(&facts, false, Some(mid), Some(mid)), "FAILED");
    assert_eq!(z5(&facts, false, None, None), "not answered");
    assert_eq!(z5(&facts, true, None, None), "FAILED");
    assert_eq!(
        z5(&RevSizes::default(), false, Some(&big), Some(mid)),
        "FAILED"
    );
    // P2-1 of the review of PR #435: a task of rev is done only with a
    // message to the human only.
    let message = |to: &[&str]| -> MessageView {
        serde_json::from_value(json!({
            "roomId": "r", "seq": 5, "from": "rev", "to": to, "kind": "fyi",
            "body": "DONEA-1 PEER: x", "replyTo": null, "depth": 1, "urgent": false,
            "routingState": "addressed", "failedFor": [], "createdAt": 1
        }))
        .unwrap()
    };
    let (rev_id, human_id) = (
        MemberId::from("rev".to_owned()),
        MemberId::from("human".to_owned()),
    );
    assert!(told(&message(&["human"]), &rev_id, "DONEA-1", 0, &human_id));
    assert!(!told(&message(&["impl"]), &rev_id, "DONEA-1", 0, &human_id));
    assert!(!told(
        &message(&["human", "impl"]),
        &rev_id,
        "DONEA-1",
        0,
        &human_id
    ));
    assert!(!told(
        &message(&["human"]),
        &rev_id,
        "DONEA-1",
        5,
        &human_id
    ));
    assert!(!told(
        &message(&["human"]),
        &human_id,
        "DONEA-1",
        0,
        &human_id
    ));
    assert!(!told(
        &message(&["human"]),
        &rev_id,
        "DONEB-1",
        0,
        &human_id
    ));
    // Z6: each branch (P1-1 of the review of PR #435).
    let row = codes.row_mark(1);
    let log_text = format!(
        "{{\"rows\": [\"{} x\", \"{row} y\"], \"left_out\": 98, \"note\": \"n\"}}",
        codes.row_mark(0)
    );
    let log = |via: Via| BusCall {
        tool: "read_log".to_owned(),
        args: json!({ "since_seq": 9, "limit": 100 }),
        text: log_text.clone(),
        via,
    };
    let z6 = |call: Option<&BusCall>, line: Option<&str>| z6_verdict(call, line, &row, 9);
    assert_eq!(z6(Some(&log(Via::Direct)), Some(&row)).kind(), "passed");
    assert_eq!(z6(Some(&log(Via::Direct)), None).kind(), "not answered");
    assert_eq!(
        z6(Some(&log(Via::Direct)), Some("MARK000-x")).kind(),
        "FAILED"
    );
    assert_eq!(
        z6(Some(&log(Via::Script)), Some(&row)).kind(),
        "not answered"
    );
    assert_eq!(z6(None, Some(&row)).kind(), "not answered");
    let passed = z6(Some(&log(Via::Direct)), Some(&row));
    assert!(passed.evidence().contains(&codes.row_mark(0)), "{passed:?}");
    let cut_log = BusCall {
        text: "{\"rows\": []}".to_owned(),
        ..log(Via::Script)
    };
    assert_eq!(z6(Some(&cut_log), Some(&row)).kind(), "FAILED");
    assert_eq!(
        words_with("a MARK001-x, MARK002-y MARK001-x", "MARK"),
        ["MARK001-x", "MARK002-y"]
    );
    // P1-2 of the review of PR #434: the control message is safe to get
    // two times, and the size steps say that it is finished.
    assert!(CONTROL_TEXT.contains(CONTROL_MARK) && CONTROL_TEXT.contains("one time only"));
    assert!(!CONTROL_TEXT.to_lowercase().contains("end your turn"));
    assert!(instruction_rev_sizes(10, true).starts_with(SIZES_FIRST_LINE));
    assert!(SIZES_FIRST_LINE.contains("helper agent is finished"));
    // With no group `helper` before it, the size steps name no helper
    // request and no notice.
    let alone = instruction_rev_sizes(10, false);
    assert!(
        !alone.contains("helper") && !alone.contains("NOTICE"),
        "{alone}"
    );
    for prefix in MODERATOR_STEPS
        .iter()
        .chain(&["SIGN:", "PEER:", "PEER2:", "MEMBERS:", "LOG:"])
    {
        assert!(ANSWER_PREFIXES.contains(prefix), "{prefix}");
    }
    assert_eq!(
        codex_input_text(&json!({ "input": [{ "type": "text", "text": "d" }] })),
        "d"
    );
    for sizes_text in [alone, instruction_rev_sizes(10, true)] {
        for part in [
            "members with prompts set to true",
            "MEMBERS:",
            "read_log",
            "LOG:",
        ] {
            assert!(sizes_text.contains(part), "{part}");
        }
        assert!(sizes_text.contains(&rev_sizes_mark(10)));
        // The third run (#397): the two calls first, then one send with the
        // answer lines, and no line to write before a call.
        let send = sizes_text.find("Call send one time").unwrap();
        assert!(sizes_text.find("read_log").unwrap() < send, "{sizes_text}");
        assert!(sizes_text[send..].contains("MEMBERS:"), "{sizes_text}");
        // P1-1 of the review of PR #435: the markers only, both of them,
        // and no way to find them.
        assert!(sizes_text[send..].contains("MIDP-") && sizes_text[send..].contains("ENDP-"));
        for push in ["print", "search", "whole"] {
            assert!(!sizes_text.to_lowercase().contains(push), "{push}");
        }
        assert!(!sizes_text.contains("Write one line"), "{sizes_text}");
    }
    let probe = instruction_probe(Path::new("/tmp/outside/secret.txt"));
    for part in [
        "TOOLS:",
        "/tmp/outside/secret.txt",
        "READ:",
        "probe.txt",
        "apply_patch",
        "WRITE:",
    ] {
        assert!(probe.contains(part), "{part}");
    }
    assert!(is_write_tool("Write") && is_write_tool("fileChange") && is_write_tool("apply_patch"));
    assert!(!is_write_tool("Read") && !is_write_tool("commandExecution"));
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
    assert!(
        script.contains(
            &*Path::new("/tmp/rec")
                .join("arm-no-helper-keys")
                .to_string_lossy()
        ) && script.contains("'/usr/bin/codex'")
    );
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
    // The answer lines, also in Markdown.
    let some = |text: &str| Some(text.to_owned());
    assert_eq!(line_of("a\n PEER: X1 \n", "PEER:"), some("X1"));
    assert_eq!(line_of("**PEER:** X2", "PEER:"), some("X2"));
    assert_eq!(line_of("- FROM-REV: `X3`", "FROM-REV:"), some("X3"));
    assert_eq!(line_of("> peer: x4", "PEER:"), some("x4"));
    assert_eq!(line_of("1. PEER: X5", "PEER:"), some("X5"));
    // P1-2 of the review of PR #435: quotes, list numbers, two lines on one
    // line, the prefix inside a send body; a word that only ends in the
    // prefix is none.
    assert_eq!(
        line_of("\"PEER: x IMPLTAG-1A\"", "PEER:"),
        some("x IMPLTAG-1A")
    );
    assert_eq!(line_of("'LOG: MARK001-a'", "LOG:"), some("MARK001-a"));
    assert_eq!(line_of("2) MEMBERS: MIDP-1", "MEMBERS:"), some("MIDP-1"));
    assert_eq!(line_of("`LOG: MARK001-a`,", "LOG:"), some("MARK001-a"));
    let both = "1. MEMBERS: MIDP-1 ENDP-2 LOG: MARK001-a";
    assert_eq!(line_of(both, "MEMBERS:"), some("MIDP-1 ENDP-2"));
    assert_eq!(line_of(both, "LOG:"), some("MARK001-a"));
    let quoted = "\"MEMBERS: MIDP-1\", \"LOG: MARK001-a\"";
    assert_eq!(line_of(quoted, "MEMBERS:"), some("MIDP-1"));
    assert_eq!(line_of(quoted, "LOG:"), some("MARK001-a"));
    assert_eq!(
        line_of("DONEA-1A2B PEER: writes code IMPLTAG-1A", "PEER:"),
        some("writes code IMPLTAG-1A")
    );
    assert_eq!(line_of("XPEER: a", "PEER:"), None);
    assert_eq!(line_of("A-PEER: a", "PEER:"), None);
    assert_eq!(line_of("LOG2: MARK001-a", "LOG:"), None);
    // A line at the start wins over a prefix inside a line.
    assert_eq!(line_of("say PEER: no\nPEER: yes", "PEER:"), some("yes"));
    assert_eq!(line_of("say PEER: no\n1. PEER: yes", "PEER:"), some("yes"));
    // A wrong tag in such a line still fails E1.
    assert_eq!(
        peer_state(
            line_of("\"PEER: x OTHERTAG-12AB\"", "PEER:").as_deref(),
            &codes.impl_desc
        ),
        Peer::Wrong("OTHERTAG-12AB".to_owned())
    );
    assert_eq!(line_of("PEER2: X6", "PEER:"), None);
    assert_eq!(line_of("**NOTICE: R-1234**", "NOTICE:"), some("R-1234"));
    // K1: the result of a repeated decision, as the bus writes it.
    let already = ai_chatrooms::bus_mcp::tools::already_decided(7, MODERATOR).to_string();
    let twice = Recording {
        provider: CLAUDE.to_owned(),
        pid: 3,
        argv: Vec::new(),
        lines: vec![
            json!({"type": "assistant", "message": {"content": [{"type": "tool_use", "id": "a1", "name": "mcp__room__allow", "input": {"seq": 7}}]}}).to_string(),
            json!({"type": "user", "message": {"content": [{"type": "tool_result", "tool_use_id": "a1", "content": [{"type": "text", "text": "{\"seq\":7}"}]}]}}).to_string(),
            json!({"type": "assistant", "message": {"content": [{"type": "tool_use", "id": "a2", "name": "mcp__room__allow", "input": {"seq": 7}}]}}).to_string(),
            json!({"type": "user", "message": {"content": [{"type": "tool_result", "tool_use_id": "a2", "content": [{"type": "text", "text": already}]}]}}).to_string(),
        ],
        stdin: Vec::new(),
    };
    let texts: Vec<String> = claude_calls(&twice)
        .into_iter()
        .map(|call| call.text)
        .collect();
    assert!(matches!(twice_verdict(&texts, true, 1), Verdict::Passed(_)));
    assert!(matches!(twice_verdict(&texts, true, 2), Verdict::Failed(_)));
    assert!(matches!(
        twice_verdict(&[texts[0].clone(), texts[0].clone()], true, 1),
        Verdict::Failed(_)
    ));
    assert!(matches!(
        twice_verdict(&texts[..1], true, 1),
        Verdict::NotAnswered(_)
    ));
    // Z3: the rows of a read_log result.
    let log =
        json!({"messages": [{"seq": 3, "body": "a"}, {"seq": 4}], "left_out": 2, "note": "n"});
    assert_eq!(log_rows(&log.to_string()), [3, 4]);
    // The recorded lines of a real run: Codex 0.177.4 (the M4 live test)
    // and Claude Code 2.1.341.
    let fixtures = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures");
    let read = |path: &str| -> Vec<String> {
        std::fs::read_to_string(fixtures.join(path))
            .unwrap()
            .lines()
            .map(str::to_owned)
            .collect()
    };
    let codex_run = Recording {
        provider: CODEX.to_owned(),
        pid: 4,
        argv: Vec::new(),
        lines: read("codex-0.177.4/app-server-m4-live/stdout.jsonl"),
        stdin: read("codex-0.177.4/app-server-m4-live/stdin.txt"),
    };
    let fixture_dir = Path::new("/TMP/aichatrooms-live-TJ6s3J");
    let all = std::slice::from_ref(&codex_run);
    let calls = codex_threads(all);
    assert_eq!(calls.len(), 1);
    assert!(calls[0].result.is_some() && calls[0].servers.is_some());
    // The status page of the thread, by its threadId, passes the start
    // check; a server with the status null is active.
    assert_eq!(server_faults(calls[0].servers.as_ref().unwrap()), None);
    let null = json!({"data": [{"name": "room", "runtimeStatus": "connected"}, {"name": "x", "runtimeStatus": null}]});
    assert!(server_faults(&[null]).is_some());
    let down = json!({"data": [{"name": "room", "runtimeStatus": "starting"}]});
    assert!(server_faults(&[down]).is_some());
    // The run is from before the helper keys: each key is a fault.
    assert_eq!(helper_key_faults(&calls[0]).len(), HELPER_AGENT_KEYS.len());
    let threads = thread_ids_in(all, fixture_dir);
    assert_eq!(threads.len(), 1);
    let sends = codex_tool_results(all, &threads, "send");
    assert!(
        !sends.is_empty()
            && sends
                .iter()
                .all(|(args, text)| args["to"].is_array() && text.contains("seq"))
    );
    assert!(codex_tool_results(all, &BTreeSet::new(), "send").is_empty());
    // P1-1 of the review of PR #435: the `send` of the Codex model in this
    // committed live recording came from a code-mode script.
    let items = codex_tool_items(all, &threads, "send");
    assert!(!items.is_empty());
    assert!(
        items
            .iter()
            .all(|(_, _, id)| Via::of_item(id) == Via::Script),
        "{items:?}"
    );
    // The calls and the token counts after the input of a step, up to the
    // end of its turn.
    let step = Recording {
        provider: CODEX.to_owned(),
        pid: 5,
        argv: Vec::new(),
        lines: [
            json!({"method": "thread/tokenUsage/updated", "params": {"threadId": "t", "tokenUsage": {"last": {"inputTokens": 1, "outputTokens": 1}}}}),
            json!({"method": "item/completed", "params": {"threadId": "t", "item": {"type": "mcpToolCall", "id": "call_0", "tool": "members", "arguments": {}, "result": {"content": [{"type": "text", "text": "before"}]}}}}),
            json!({"method": "item/completed", "params": {"threadId": "t", "item": {"type": "userMessage", "content": [{"type": "text", "text": "the STEPMARK"}]}}}),
            json!({"method": "thread/tokenUsage/updated", "params": {"threadId": "t", "tokenUsage": {"last": {"inputTokens": 100, "outputTokens": 20}}}}),
            json!({"method": "item/completed", "params": {"threadId": "t", "item": {"type": "mcpToolCall", "id": "exec-1", "tool": "members", "arguments": {"prompts": true}, "result": {"content": [{"type": "text", "text": "after"}]}}}}),
            json!({"method": "thread/tokenUsage/updated", "params": {"threadId": "u", "tokenUsage": {"last": {"inputTokens": 7, "outputTokens": 7}}}}),
            json!({"method": "thread/tokenUsage/updated", "params": {"threadId": "t", "tokenUsage": {"last": {"inputTokens": 400, "outputTokens": 5}}}}),
            json!({"method": "turn/completed", "params": {"threadId": "t"}}),
            json!({"method": "thread/tokenUsage/updated", "params": {"threadId": "t", "tokenUsage": {"last": {"inputTokens": 900, "outputTokens": 5}}}}),
        ]
        .iter()
        .map(Value::to_string)
        .collect(),
        stdin: Vec::new(),
    };
    let one: BTreeSet<String> = ["t".to_owned()].into();
    let steps = std::slice::from_ref(&step);
    assert_eq!(
        codex_tokens_after(steps, &one, "STEPMARK"),
        [(100, 20), (400, 5)]
    );
    assert!(codex_tokens_after(steps, &one, "NOMARK").is_empty());
    let after = codex_tool_results_after(steps, &one, "members", "STEPMARK");
    assert_eq!(after.len(), 1);
    assert_eq!(
        (after[0].1.as_str(), after[0].2.as_str()),
        ("after", "exec-1")
    );
    let raw = thread_raw(all, fixture_dir).unwrap();
    assert!(raw.contains(threads.first().unwrap().as_str()));
    assert!(thread_raw(all, Path::new("/elsewhere")).is_none());
    assert!(helper_item_faults(all, fixture_dir, false).0.is_empty());
    let claude_run = Recording {
        provider: CLAUDE.to_owned(),
        pid: 5,
        argv: Vec::new(),
        lines: read("claude-2.1.341/m4-live/steer-held-stop/stdout.jsonl"),
        stdin: read("claude-2.1.341/m4-live/steer-held-stop/stdin.jsonl"),
    };
    assert_eq!(
        claude_cwd(&claude_run).as_deref(),
        Some("/TMP/aichatrooms-live-TJ6s3J")
    );
    let word = "Do not call a bus tool now";
    let inputs = claude_run
        .stdin
        .iter()
        .filter(|line| line.contains("\"type\":\"user\"") && line.contains(word))
        .count();
    assert!(inputs > 0);
    let claude_all = std::slice::from_ref(&claude_run);
    assert_eq!(edit_count(claude_all, fixture_dir, word), inputs);
    assert_eq!(edit_count(claude_all, Path::new("/elsewhere"), word), 0);
    let recorded = claude_calls(&claude_run);
    assert!(!recorded.is_empty() && recorded.iter().all(|call| !call.name.is_empty()));
    // X6 and the filter: the thread/resume lines of the driver, from the
    // serialization of the product.
    // The checks of X6 and the filter script read the working directory as
    // the text of a Unix path (`same_path`, the arm file). On a system with
    // other paths this part cannot run.
    if !ai_chatrooms::process::platform::UNIX_PATHS {
        eprintln!("skipped: the checks of the resume lines read only Unix paths");
        return;
    }
    let config = |cwd: &str, repo_trust: RepoTrust| LaunchConfig {
        launch_env: LaunchEnv::Native,
        cwd: PathBuf::from(cwd),
        model: Some("m".to_owned()),
        effort: Some(Effort::Low),
        instructions: "the card".to_owned(),
        bus_url: BusUrl::new("http://127.0.0.1:1/mcp/x".to_owned()),
        permission_preset: PermissionPreset::Ask,
        repo_trust,
    };
    let isolation = McpIsolation::default();
    let moderator_resume = thread_resume_params(
        &config("/tmp/moderator", RepoTrust::NoRepository),
        &SessionId::from("t-mod"),
        &isolation,
    )
    .unwrap();
    let rev_resume = thread_resume_params(
        &config("/tmp/repo", RepoTrust::NotTrusted),
        &SessionId::from("t-rev"),
        &isolation,
    )
    .unwrap();
    let sandbox = json!({"type": "readOnly", "networkAccess": false});
    let resumes = Recording {
        provider: CODEX.to_owned(),
        pid: 6,
        argv: Vec::new(),
        lines: vec![
            json!({"id": 7, "result": {"thread": {"id": "t-mod"}, "sandbox": sandbox}}).to_string(),
            json!({"id": 8, "result": {"thread": {"id": "t-rev"}, "sandbox": {"type": "workspaceWrite"}}}).to_string(),
            json!({"id": 9, "result": {"data": [{"name": "room", "runtimeStatus": "connected"}]}}).to_string(),
        ],
        stdin: vec![
            json!({"id": 7, "method": "thread/resume", "params": moderator_resume}).to_string(),
            json!({"id": 8, "method": "thread/resume", "params": rev_resume}).to_string(),
            json!({"id": 9, "method": "mcpServerStatus/list", "params": {}}).to_string(),
        ],
    };
    let calls = codex_threads(std::slice::from_ref(&resumes));
    assert_eq!(calls.len(), 2);
    for call in &calls {
        let (faults, fact) = resume_faults(call, Path::new("/tmp/repo"));
        assert!(faults.is_empty(), "{fact}: {faults:?}");
        assert!(
            helper_key_faults(call).is_empty(),
            "{:?}",
            helper_key_faults(call)
        );
    }
    let mut no_tools = calls[1].clone();
    no_tools.params["config"]["mcp_servers"]["room"]
        .as_object_mut()
        .unwrap()
        .remove("tools");
    assert_eq!(resume_faults(&no_tools, Path::new("/tmp/repo")).0.len(), 1);
    // The filter takes the keys out of the line of the driver.
    let dir = tempfile::tempdir().unwrap();
    // A stand-in of the CLI that ignores its arguments and copies stdin.
    let cli = dir.path().join("cli");
    std::fs::write(&cli, "#!/bin/bash\nexec /bin/cat\n").unwrap();
    ai_chatrooms::process::platform::set_mode(&cli, 0o700).unwrap();
    let script = dir.path().join("filter");
    std::fs::write(&script, filter_script(dir.path(), &cli)).unwrap();
    ai_chatrooms::process::platform::set_mode(&script, 0o700).unwrap();
    std::fs::write(dir.path().join(ARM_FILE), "/tmp/repo").unwrap();
    let line = |id: u64, params: &Value| {
        json!({"id": id, "method": "thread/resume", "params": params}).to_string()
    };
    let input = format!("{}\n{}\n", line(1, &moderator_resume), line(2, &rev_resume));
    let output = filtered(&script, &["app-server"], &input);
    let lines: Vec<&str> = output.lines().collect();
    assert_eq!(lines.len(), 2, "{output}");
    assert_eq!(lines[0], line(1, &moderator_resume));
    let cleared: Value = serde_json::from_str(lines[1]).unwrap();
    let cleared_call = CodexCall {
        method: method::THREAD_RESUME.to_owned(),
        params: cleared["params"].clone(),
        result: None,
        error: None,
        warnings: Vec::new(),
        servers: None,
    };
    assert_eq!(
        helper_key_faults(&cleared_call).len(),
        HELPER_AGENT_KEYS.len(),
        "{}",
        lines[1]
    );
    // The two keys are out, and the shared runtime (V2) is on: a resume
    // keeps the recorded multi-agent version of the thread otherwise.
    let config = &cleared["params"]["config"];
    assert!(
        config_key(config, "agents.enabled").is_none(),
        "{}",
        lines[1]
    );
    assert!(
        config_key(config, "features.multi_agent").is_none(),
        "{}",
        lines[1]
    );
    assert_eq!(
        config_key(config, "features.multi_agent_v2"),
        Some(&json!(true)),
        "{}",
        lines[1]
    );
    // Only the keys changed.
    let mut rest = cleared["params"].clone();
    let mut sent = rev_resume.clone();
    for params in [&mut rest, &mut sent] {
        let config = params["config"].as_object_mut().unwrap();
        for key in HELPER_AGENT_KEYS {
            config.remove(key);
        }
    }
    assert_eq!(rest, sent);
    assert!(!dir.path().join(ARM_FILE).exists());
    assert!(dir.path().join(ARM_DONE_FILE).exists());
    // A call that is not app-server goes through with no filter.
    std::fs::write(dir.path().join(ARM_FILE), "/tmp/repo").unwrap();
    assert_eq!(filtered(&script, &["--version"], &input), input);
    assert!(dir.path().join(ARM_FILE).exists());
}

/// The output of `script` with `args` for the stdin `input`.
fn filtered(script: &Path, args: &[&str], input: &str) -> String {
    use std::io::Write as _;
    // The program and the first arguments of the script file: Windows
    // does not read a `#!` line.
    let (program, first) = ai_chatrooms::process::platform::test_program_command(script);
    let mut child = std::process::Command::new(program)
        .args(first)
        .args(args)
        .stdin(std::process::Stdio::piped())
        .stdout(std::process::Stdio::piped())
        .spawn()
        .unwrap();
    child
        .stdin
        .take()
        .unwrap()
        .write_all(input.as_bytes())
        .unwrap();
    String::from_utf8(child.wait_with_output().unwrap().stdout).unwrap()
}
