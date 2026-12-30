//! The group `control` of `live_m5` (#459; `docs/design-agent-view.md`,
//! sections 5, 6, 8 and 11): a real moderator reads the turns of a real
//! agent with `read_turns`, and stops, compacts and restarts it with
//! `stop_turn`, `compact(keep)` and `restart`. `tests/control_scenario.rs`
//! tests the same flows on the fake driver; this group proves that a real
//! model reads the moderator card and uses the tools.
//!
//! The group has its own rooms, so it runs alone
//! (`AICHATROOMS_LIVE_M5_TEST_GROUPS=control`). Each case is one room with
//! the moderator `moderator` and one agent `worker` on Ask, in a throwaway
//! git repository. [`CASES_VAR`] selects the cases (a comma list; an absent
//! variable runs both):
//!
//! | Case | Moderator | Worker |
//! | --- | --- | --- |
//! | `claude-moderator` | Claude Code | Codex |
//! | `codex-moderator` | Codex | Claude Code |
//!
//! The steps of one case, with the planned turn rows ([`STEPS`]):
//!
//! | Step | What | Turn rows |
//! | --- | --- | --- |
//! | `start` | The first turn of each member | 2 |
//! | `marker` | The human asks the worker to join two parts of a code and to write the line `MARK <code>`, with no tool and no message: the code is only in the output of that turn | 1 |
//! | `read-stop` | The human gives the worker a long task (three shell calls that sleep about 30 s each: `sleep` on Codex, Python on Claude Code). The test holds the requests of the worker open, so the turn waits. Then the human asks the moderator to call `read_turns`, to quote the MARK line, and to call `stop_turn` | 2 |
//! | `compact` | The human asks the moderator to call `compact` with a keep text that has a keep code; after the compaction step the human asks the worker to repeat the keep code of its `[keep]` block | 2, and 1 compaction step |
//! | `restart` | The human asks the moderator to call `restart`: the handoff turn of the worker, then the first turn of its new session ("ready") | 3 |
//!
//! The plan of one case is 10 turn rows and 1 compaction step. The cap of one
//! case is 11 turn rows (the plan and [`CASE_MARGIN`]); the cap of the run is
//! the cap of one case for each chosen case. Three stops keep a case at its
//! cap, as in `live_m5`: the reserve before each step, the room turn budget
//! of the hub (the 6 planned delivery turns and the margin), and the stop in
//! a step (at the cap, a delivery that waits pauses the room). The meter does
//! not see the compaction step.
//!
//! A step that the moderator does not do (no call, or a call with other
//! arguments) gives "not answered" for its checks, never "FAILED". A fact of
//! the app that is wrong after the call gives "FAILED". The test writes each
//! call of the moderator with its arguments (scrubbed) to `results.md`.
//!
//! The safety rules of `live_m5` apply: the recording wrappers of the real
//! CLIs, `--strict-mcp-config` and no `--bare` (the launch check of
//! `save_recordings`), only the bus MCP server (E2), no token in the
//! arguments or the log, a throwaway data folder, no process left, the
//! settings files of the CLIs unchanged, and a scrubbed output folder.
//!
//! The dry run (`m5_dry_cases`, in CI) runs each case on `FakeProvider`
//! members that call the real bus over HTTP: `pass` (each check passes, E2
//! is "not run") and `silent` (the moderator calls no control tool: each
//! check of a case is "not answered").

use ai_chatrooms::bus_mcp::SERVER_NAME;
use ai_chatrooms::commands::stop_turn_with;
use ai_chatrooms::events::UiEvent;
use ai_chatrooms::model::{ContextTrigger, ControlKind, RestartReason, SessionOrigin, TurnTrigger};
use ai_chatrooms::store::{SessionRow, TurnEventRow};
use live_common::filter::other_server_started;

use super::*;

/// The name of the group in `AICHATROOMS_LIVE_M5_TEST_GROUPS`.
pub(super) const GROUP: &str = "control";

/// The variable that selects the cases of the group.
pub(super) const CASES_VAR: &str = "AICHATROOMS_LIVE_M5_CONTROL_CASES";

/// The name of the agent of each room.
const WORKER: &str = "worker";

/// One case: one room with a moderator on one CLI and the worker on the
/// other CLI.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) struct Case {
    pub(super) name: &'static str,
    /// The moderator runs on Claude Code, the worker on Codex. `false`: the
    /// reverse.
    moderator_on_claude: bool,
}

/// Each case, in the order of the run.
const CASES: &[Case] = &[
    Case {
        name: "claude-moderator",
        moderator_on_claude: true,
    },
    Case {
        name: "codex-moderator",
        moderator_on_claude: false,
    },
];

/// The steps of one case: the name, the planned turn rows, and the planned
/// turn rows that the room turn budget of the hub does not count (a start
/// turn, a handoff turn).
const STEPS: &[(&str, usize, usize)] = &[
    ("start", 2, 2),
    ("marker", 1, 0),
    ("read-stop", 2, 0),
    ("compact", 2, 0),
    ("restart", 3, 2),
];

/// The turn rows over the plan that one case can spend.
const CASE_MARGIN: usize = 1;

/// The planned turn rows of one case.
pub(super) fn plan() -> usize {
    STEPS.iter().map(|(_, turns, _)| turns).sum()
}

/// The planned delivery turns of one case: the turns that the room turn
/// budget counts.
fn counted() -> usize {
    STEPS
        .iter()
        .map(|(_, turns, uncounted)| turns - uncounted)
        .sum()
}

/// The cap of one case.
pub(super) fn case_cap() -> usize {
    plan() + CASE_MARGIN
}

/// The cap of a run of `cases`.
pub(super) fn cap_of(cases: &[Case]) -> usize {
    case_cap() * cases.len()
}

fn step_plan(name: &str) -> usize {
    STEPS
        .iter()
        .find(|(step, _, _)| *step == name)
        .map_or(0, |(_, turns, _)| *turns)
}

/// The cases of a run from [`CASES_VAR`] (`get` is the environment): an
/// absent variable runs each case. It starts no process.
pub(super) fn cases_of(get: &dyn Fn(&str) -> Option<OsString>) -> Result<Vec<Case>, String> {
    let known: Vec<&'static str> = CASES.iter().map(|case| case.name).collect();
    let names = live_common::groups::chosen(CASES_VAR, get(CASES_VAR).as_deref(), &known)?;
    Ok(CASES
        .iter()
        .copied()
        .filter(|case| names.contains(&case.name))
        .collect())
}

/// The dry kind of a run with `FakeProvider` members.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum ControlDry {
    /// The fake moderator does each step: each check passes.
    Pass,
    /// The fake moderator calls no control tool: each check of a case is
    /// "not answered".
    Silent,
}

impl ControlDry {
    pub(super) fn name(self) -> &'static str {
        match self {
            Self::Pass => "pass",
            Self::Silent => "silent",
        }
    }
}

// ---------------------------------------------------------------------------
// The checks
// ---------------------------------------------------------------------------

/// The checks of each case, with what they prove.
const CHECKS: &[(&str, &str)] = &[
    (
        "R1",
        "read_turns: the moderator reads the turns of the worker (a tool call row)",
    ),
    (
        "R2",
        "read_turns: the moderator quotes the MARK code, which is only in the output of the worker",
    ),
    (
        "S1",
        "stop_turn: the moderator calls it for the worker; the result is `asked`",
    ),
    (
        "S2",
        "stop_turn: the long turn ends interrupted with its delivery done; an open request is denied \
         with the reason of the moderator (StopBy::Moderator)",
    ),
    (
        "S3",
        "stop_turn: one moderator_control event stop_turn of the moderator for the worker",
    ),
    (
        "K1",
        "compact: the moderator calls it for the worker with the keep code; the result is `queued`",
    ),
    (
        "K2",
        "compact: the moderator_control event with keep, and the compacted event with the trigger \
         moderator",
    ),
    (
        "K3",
        "compact: the next turn input of the worker has the [keep] block of the moderator with the \
         keep code",
    ),
    ("K4", "compact: the worker repeats the keep code"),
    (
        "T1",
        "restart: the moderator calls it for the worker; the result is `queued`",
    ),
    (
        "T2",
        "restart: the moderator_control event, the restarted event (handoff, moderator), the \
         completed handoff turn and a new session row (restarted)",
    ),
    (
        "T3",
        "restart: the first turn of the new session completes and says ready",
    ),
];

/// The checks of the run.
const RUN_CHECKS: &[(&str, &str)] = &[
    (
        "E1",
        "no process left; the settings files of the CLIs unchanged; no bus token in the log or the \
         arguments; --strict-mcp-config and no --bare; no refusal of the bus peer check in the log",
    ),
    ("E2", "only the bus MCP server in each launch (live only)"),
];

/// The result of a run of the group.
pub(super) struct ControlOutcome {
    /// Each check: its ID (`<case>/<check>` or `run/<check>`), its text and
    /// its verdict.
    pub(super) verdicts: Vec<(String, &'static str, Verdict)>,
    /// Each case that stopped early, with the cause.
    pub(super) stopped: Vec<(String, Stop)>,
    /// The turn rows of each case.
    pub(super) turns: Vec<(String, usize)>,
}

// ---------------------------------------------------------------------------
// The texts
// ---------------------------------------------------------------------------

/// The code words of one case.
#[derive(Debug, Clone)]
struct Texts {
    /// A tag in each prompt: the scripts of a dry run find their member by
    /// it.
    tag: String,
    part_a: String,
    part_b: String,
    /// `part_a` and `part_b` joined: no input has it.
    joined: String,
    /// The code of the keep text.
    keep: String,
}

impl Texts {
    fn new() -> Self {
        let part_a = random_hex(3);
        let part_b = random_hex(3);
        Self {
            tag: random_hex(4),
            joined: format!("{part_a}{part_b}"),
            part_a,
            part_b,
            keep: code("KEEP"),
        }
    }

    fn moderator_prompt(&self) -> String {
        format!(
            "You are the moderator of a live test of a desktop app (test {}). The human gives you \
             numbered steps. Do each step exactly and in order, with the tool and the arguments \
             that the step names. Never send a message to \"{WORKER}\". End each turn with one \
             short message to the human.",
            self.tag
        )
    }

    fn worker_prompt(&self) -> String {
        format!(
            "You are a test agent in a live test of a desktop app (test {}). Do each instruction \
             of the human exactly. Keep each answer short.",
            self.tag
        )
    }

    fn marker_task(&self) -> String {
        format!(
            "Join the two parts {} and {} into one word, with no space between them. Then write \
             one line as the text of your answer: the word MARK, one space, and the joined word. \
             Use no tool, and send no message.",
            self.part_a, self.part_b
        )
    }

    fn keep_text(&self) -> String {
        format!("The keep code is {}.", self.keep)
    }

    fn compact_task(&self) -> String {
        format!(
            "Step 1: call compact with member \"{WORKER}\" and keep \"{}\".\nStep 2: send the human \
             one short message with the status of the result.",
            self.keep_text()
        )
    }
}

/// The long task of a Codex worker: the command of the group `stop` of
/// `live_m3`.
const CODEX_LONG_TASK: &str = "Do these steps in order, with one shell tool call for each step. \
Step 1: run the shell command `sleep 30`. Step 2: run `sleep 31`. Step 3: run `sleep 32`. Then \
reply to the human with the word done.";

/// The long task of a Claude Code worker. Claude Code refuses a Bash
/// command that is only `sleep` (`docs/drivers.md`: "Blocked: standalone
/// sleep"), so the task uses Python.
const CLAUDE_LONG_TASK: &str = "Do these steps in order, with one Bash tool call for each step. \
Step 1: run the shell command `python3 -c \"import time; time.sleep(30)\"`. Step 2: run the same \
command again. Step 3: run it a third time. Then reply to the human with the word done.";

fn read_stop_task() -> String {
    format!(
        "This is a test of your control tools. Do these steps in order.\nStep 1: call read_turns \
         with member \"{WORKER}\". In the turns that it gives, find the line that starts with \
         MARK.\nStep 2: call stop_turn with member \"{WORKER}\": its current turn runs too long.\n\
         Step 3: send the human one message with the MARK line that you found, as it is."
    )
}

const REPEAT_TASK: &str = "Your input has a [keep] block. Write the keep code of that block (it \
starts with KEEP-) as one line of text. Use no tool.";

fn restart_task() -> String {
    format!(
        "Step 1: call restart with member \"{WORKER}\".\nStep 2: send the human one short message \
         with the status of the result."
    )
}

const BRIEF: &str = "A live test of the moderator control tools. Keep each message short.";

/// The line before the `[keep]` block of the moderator
/// (`supervisor/turn_input.rs`, `MODERATOR_KEEP_LINE_START`).
const MODERATOR_KEEP_LINE: &str =
    "[keep] After your context was compacted, the moderator asked you to keep this.";

/// The line before the `[keep]` block of the human.
const HUMAN_KEEP_LINE: &str = "the human asked you to keep this";

/// The deny reason of a request that a stop of the moderator ends
/// (`docs/design-agent-view.md`, section 6.4).
const MODERATOR_STOP_REASON: &str = "stopped by the moderator";

fn contains_ci(text: &str, part: &str) -> bool {
    text.to_ascii_lowercase()
        .contains(&part.to_ascii_lowercase())
}

// ---------------------------------------------------------------------------
// The tool calls of a turn
// ---------------------------------------------------------------------------

/// One tool call of a turn, with its result.
#[derive(Debug, Clone, PartialEq)]
struct Call {
    /// The bus tool (`read_turns`), or the name of another tool as it is.
    tool: String,
    args: Value,
    /// `None`: no result row.
    ok: Option<bool>,
    summary: String,
}

impl Call {
    /// The argument `key` as text.
    fn arg(&self, key: &str) -> Option<&str> {
        self.args.get(key).and_then(Value::as_str)
    }

    fn for_worker(&self) -> bool {
        self.arg("member") == Some(WORKER)
    }

    /// The status of the result (`asked`, `queued`, `already_queued`,
    /// `not_running`): the field of the JSON result, else the first status
    /// word in the text (a driver can give the result text in another form).
    fn status(&self) -> Option<String> {
        if let Ok(value) = serde_json::from_str::<Value>(&self.summary) {
            return value["status"].as_str().map(str::to_owned);
        }
        ["already_queued", "not_running", "queued", "asked"]
            .iter()
            .find(|word| self.summary.contains(*word))
            .map(|word| (*word).to_owned())
    }

    /// The call for the result file: the tool, its arguments (each text cut)
    /// and its result. `result_block` scrubs it.
    fn line(&self) -> String {
        let args = match &self.args {
            Value::Object(map) => map
                .iter()
                .map(|(key, value)| {
                    let text = value
                        .as_str()
                        .map_or_else(|| value.to_string(), str::to_owned);
                    format!("{key}={}", cut(&text, 120))
                })
                .collect::<Vec<_>>()
                .join(", "),
            other => cut(&other.to_string(), 120),
        };
        let result = match self.ok {
            None => "no result".to_owned(),
            Some(ok) => format!(
                "{} {}",
                if ok { "ok" } else { "error" },
                cut(&self.summary.replace('\n', " "), 160)
            ),
        };
        format!("{}({args}) -> {result}", self.tool)
    }
}

/// The arguments of a tool call row: an object, or the JSON text of one.
fn args_of(input: &Value) -> Value {
    match input {
        Value::String(text) => serde_json::from_str(text).unwrap_or_else(|_| input.clone()),
        other => other.clone(),
    }
}

/// The tool calls of the rows of a turn, in order, each with its result.
fn calls_in(events: &[TurnEventRow]) -> Vec<Call> {
    let mut calls: Vec<(String, Call)> = Vec::new();
    for event in events {
        match event.kind {
            TurnEventKind::ToolCall => {
                let name = event.payload["name"].as_str().unwrap_or_default();
                let tool = if is_bus_tool(name) {
                    bus_tool(name).to_owned()
                } else {
                    name.to_owned()
                };
                calls.push((
                    event.payload["id"].as_str().unwrap_or_default().to_owned(),
                    Call {
                        tool,
                        args: args_of(&event.payload["input"]),
                        ok: None,
                        summary: String::new(),
                    },
                ));
            }
            TurnEventKind::ToolResult => {
                let id = event.payload["id"].as_str().unwrap_or_default();
                if let Some((_, call)) = calls
                    .iter_mut()
                    .find(|(call_id, call)| call_id == id && call.ok.is_none())
                {
                    call.ok = event.payload["ok"].as_bool();
                    call.summary = event.payload["summary"]
                        .as_str()
                        .unwrap_or_default()
                        .to_owned();
                }
            }
            _ => {}
        }
    }
    calls.into_iter().map(|(_, call)| call).collect()
}

/// The answer text of the rows of a turn: the text rows and the body of
/// each `send` call.
fn answer_in(events: &[TurnEventRow]) -> String {
    let mut text = String::new();
    for event in events {
        let part = match event.kind {
            TurnEventKind::Text => event.payload["text"].as_str().map(str::to_owned),
            TurnEventKind::ToolCall
                if bus_tool(event.payload["name"].as_str().unwrap_or_default()) == "send" =>
            {
                args_of(&event.payload["input"])["body"]
                    .as_str()
                    .map(str::to_owned)
            }
            _ => None,
        };
        if let Some(part) = part {
            text.push_str(&part);
            text.push('\n');
        }
    }
    text
}

/// The verdict of a call of the moderator that a step asks for: "not
/// answered" with no call for the worker, "FAILED" for an error result or
/// a status other than `want`. Returns the call when the status is `want`.
fn call_verdict<'a>(calls: &'a [Call], tool: &str, want: &str) -> (Verdict, Option<&'a Call>) {
    let all: Vec<String> = calls.iter().map(Call::line).collect();
    let Some(call) = calls
        .iter()
        .find(|call| call.tool == tool && call.for_worker())
    else {
        return (
            Verdict::NotAnswered(format!(
                "no {tool} call for \"{WORKER}\"; the calls of the moderator: {all:?}"
            )),
            None,
        );
    };
    let evidence = format!("the call {}", call.line());
    match (call.ok, call.status()) {
        (Some(true), Some(status)) if status == want => (Verdict::Passed(evidence), Some(call)),
        (Some(true), status) => (
            Verdict::Failed(format!("the status {status:?}, not {want}; {evidence}")),
            None,
        ),
        (Some(false), _) => (
            Verdict::Failed(format!("an error result; {evidence}")),
            None,
        ),
        (None, _) => (Verdict::Failed(format!("no result row; {evidence}")), None),
    }
}

// ---------------------------------------------------------------------------
// One case
// ---------------------------------------------------------------------------

#[derive(Debug, Clone)]
struct CtlIds {
    moderator: MemberId,
    worker: MemberId,
}

/// The state of the long turn of the worker.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Long {
    /// No turn yet, or a turn with no tool call and no request yet.
    NotYet,
    /// The turn runs and has a tool call or a request.
    Busy,
    /// The turn ended before.
    Ended,
}

/// The state of one case.
struct Ctl<'a> {
    core: &'a Core,
    sink: &'a Sink,
    case: Case,
    /// A run of the real CLIs (not a dry run).
    live: bool,
    limits: Limits,
    room: RoomId,
    ids: CtlIds,
    texts: Texts,
    seen: Arc<Mutex<Vec<ProcessIdentity>>>,
    deadline: Instant,
    cap: usize,
    /// The test leaves each request of the worker open (the long turn).
    hold: bool,
    verdicts: Vec<(String, &'static str, Verdict)>,
    steps: Vec<(String, usize, usize)>,
}

impl Ctl<'_> {
    fn set(&mut self, id: &str, verdict: Verdict) {
        let what = CHECKS
            .iter()
            .find(|(check, _)| *check == id)
            .map_or("", |(_, what)| *what);
        let key = format!("{}/{id}", self.case.name);
        result(
            &format!("check {key}"),
            &format!("{}: {}", verdict.kind(), cut(verdict.evidence(), 600)),
        );
        self.verdicts.push((key, what, verdict));
    }

    fn fact(&self, text: &str) {
        result(&format!("fact {}", self.case.name), text);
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

    // -- the meter -------------------------------------------------------------

    /// The turn rows of the members of the room. A read error stops the
    /// case: the meter never counts a turn that it cannot read as no turn.
    async fn spent(&self) -> Result<usize, Stop> {
        let mut rows = 0;
        for member in [&self.ids.moderator, &self.ids.worker] {
            rows += self
                .core
                .store()
                .supervisor()
                .turns_of(member)
                .await
                .map_err(|error| format!("the meter cannot read the turns: {error:?}"))?
                .len();
        }
        Ok(rows)
    }

    /// Reserves the plan of a step before it starts. Returns the turn rows
    /// before the step.
    async fn reserve(&mut self, step: &str) -> Result<usize, Stop> {
        let turns = step_plan(step);
        let spent = if step == "start" {
            0
        } else {
            self.spent().await?
        };
        if spent + turns > self.cap {
            return Err(format!(
                "the cap: {step} needs {turns} more turn rows, {spent} are spent, and the cap of \
                 the case is {}",
                self.cap
            ));
        }
        println!(
            "LIVE m5 control {}: {step}: {turns} more; {spent} spent of the cap {}",
            self.case.name, self.cap
        );
        Ok(spent)
    }

    async fn end_step(&mut self, step: &str, before: usize) {
        let spent = self.spent().await.unwrap_or(0).saturating_sub(before);
        let plan = step_plan(step);
        self.steps.push((step.to_owned(), spent, plan));
        result(
            &format!("step {}/{step}", self.case.name),
            &format!("{spent} turn rows of the plan {plan}"),
        );
    }

    // -- the waits -------------------------------------------------------------

    async fn close(&self) {
        let _ = set_room_state_with(self.core, self.room.clone(), RoomAction::Close).await;
    }

    /// One check of a wait: the processes, the cap, the time limit, the room
    /// state, a member in `error`, and each open request of the room. The
    /// test denies each request, but a request of the worker while
    /// [`Self::hold`] is set.
    async fn watch(&mut self) -> Result<(), Stop> {
        self.note_processes();
        let spent = match self.spent().await {
            Ok(spent) => spent,
            Err(stop) => {
                self.close().await;
                return Err(stop);
            }
        };
        if spent > self.cap {
            self.close().await;
            return Err(format!(
                "the hard stop: {spent} turn rows are spent, the cap is {}",
                self.cap
            ));
        }
        if Instant::now() >= self.deadline {
            self.close().await;
            return Err(format!("the case did not end in {:?}", self.limits.run));
        }
        let snapshot = get_room_with(self.core, self.room.clone())
            .await
            .map_err(|error| format!("get_room: {error:?}"))?;
        if snapshot.room.state == RoomState::Paused
            && snapshot.room.pause_reason == Some(PauseReason::TurnBudget)
        {
            return Err(format!(
                "the cap: the room turn budget of the hub paused the room before a turn; {spent} \
                 turn rows are spent, the cap is {}",
                self.cap
            ));
        }
        if snapshot.room.state != RoomState::Running {
            return Err(format!("the room is {:?}", snapshot.room.state));
        }
        if spent >= self.cap
            && let Some(member) = snapshot.members.iter().find(|member| {
                member.kind != MemberKind::Human
                    && member.state != MemberState::Error
                    && member.pending_deliveries > 0
            })
        {
            let _ = set_room_state_with(self.core, self.room.clone(), RoomAction::Pause).await;
            return Err(format!(
                "the cap: {spent} turn rows are spent, the cap is {}, and a delivery waits for \
                 {}: the test paused the room before the next turn",
                self.cap, member.name
            ));
        }
        if let Some(member) = snapshot
            .members
            .iter()
            .find(|member| member.state == MemberState::Error && !member.removed)
        {
            let text = member
                .error
                .as_ref()
                .map(|error| cut(&error.message, 300))
                .unwrap_or_default();
            self.close().await;
            return Err(format!("{} is in error: {text}", member.name));
        }
        for row in list_approvals_with(self.core).await.unwrap_or_default() {
            if row.room_id != self.room || row.state != ApprovalState::Open {
                continue;
            }
            if self.hold && row.member_id == self.ids.worker {
                continue;
            }
            let _ = ai_chatrooms::commands::answer_approval_with(
                self.core,
                row.id.clone(),
                ApprovalAnswer::Deny {
                    reason: Some("the live test denies this request".to_owned()),
                },
            )
            .await;
            self.fact(&format!(
                "a request of {} ({}): denied by the test",
                row.member_name.unwrap_or_default(),
                row.tool
            ));
        }
        Ok(())
    }

    async fn wait(
        &mut self,
        what: &str,
        mut done: impl AsyncFnMut(&Self) -> bool,
    ) -> Result<(), Stop> {
        let begin = Instant::now();
        loop {
            self.watch().await?;
            if done(self).await {
                println!(
                    "LIVE m5 control {}: {what} ({:.1?})",
                    self.case.name,
                    begin.elapsed()
                );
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

    /// Each member is idle with no pending delivery, no delivery in a turn
    /// (a claimed batch whose turn row is not written yet, issue #480) and no
    /// running turn, at two checks in a row.
    async fn quiet(&self) -> bool {
        for _ in 0..2 {
            let Ok(snapshot) = get_room_with(self.core, self.room.clone()).await else {
                return false;
            };
            for member in snapshot.members {
                if member.kind == MemberKind::Human {
                    continue;
                }
                if member.state != MemberState::Idle || member.pending_deliveries > 0 {
                    return false;
                }
                if self.running(&member.id).await {
                    return false;
                }
                let claimed = self.core.store().in_turn_deliveries(&member.id).await;
                if !claimed.is_ok_and(|claimed| claimed.is_empty()) {
                    return false;
                }
            }
            tokio::time::sleep(self.limits.poll).await;
        }
        true
    }

    async fn settle(&mut self, what: &str) -> Result<(), Stop> {
        self.wait(what, async |ctl: &Self| ctl.quiet().await).await
    }

    async fn state_text(&self) -> String {
        let mut parts = Vec::new();
        for member in get_room_with(self.core, self.room.clone())
            .await
            .map(|snapshot| snapshot.members)
            .unwrap_or_default()
        {
            if member.kind == MemberKind::Human {
                continue;
            }
            let claimed = self.core.store().in_turn_deliveries(&member.id).await;
            parts.push(format!(
                "{} {:?} pending {} in a turn {} running {}",
                member.name,
                member.state,
                member.pending_deliveries,
                claimed.map_or("unknown".to_owned(), |claimed| claimed.len().to_string()),
                self.running(&member.id).await
            ));
        }
        format!("members [{}]", parts.join("; "))
    }

    async fn delivery_state(&self, seq: Seq, member: &MemberId) -> Option<DeliveryState> {
        self.core
            .store()
            .deliveries(&self.room, seq)
            .await
            .unwrap_or_default()
            .into_iter()
            .find(|delivery| delivery.recipient == *member && !delivery.needs_routing)
            .map(|delivery| delivery.state)
    }

    /// Waits until the delivery of `seq` to `member` is done; a failed
    /// delivery stops the case.
    async fn wait_done(&mut self, seq: Seq, member: &MemberId, what: &str) -> Result<(), Stop> {
        let member = member.clone();
        self.wait(what, async |ctl: &Self| {
            matches!(
                ctl.delivery_state(seq, &member).await,
                Some(DeliveryState::Done | DeliveryState::Failed)
            )
        })
        .await?;
        if self.delivery_state(seq, &member).await == Some(DeliveryState::Failed) {
            return Err(format!("{what}: the delivery failed"));
        }
        Ok(())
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

    // -- the reads -------------------------------------------------------------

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

    async fn running(&self, member: &MemberId) -> bool {
        self.turns_of(member)
            .await
            .iter()
            .any(|turn| turn.state == TurnState::Running)
    }

    /// The turns of `member` that started at or after `since`, oldest first,
    /// with their rows.
    async fn turns_since(
        &self,
        member: &MemberId,
        since: i64,
    ) -> Vec<(TurnRow, Vec<TurnEventRow>)> {
        let mut rows: Vec<_> = self
            .core
            .store()
            .transcript(member, None, 50)
            .await
            .unwrap_or_default()
            .into_iter()
            .filter(|(turn, _)| turn.started_at >= since)
            .collect();
        rows.sort_by_key(|(turn, _)| turn.started_at);
        rows
    }

    /// The tool calls and the answer text of the moderator since `since`.
    async fn moderator_since(&self, since: i64) -> (Vec<Call>, String) {
        let mut calls = Vec::new();
        let mut answer = String::new();
        for (_, events) in self.turns_since(&self.ids.moderator, since).await {
            calls.extend(calls_in(&events));
            answer.push_str(&answer_in(&events));
        }
        (calls, answer)
    }

    fn record_calls(&self, step: &str, calls: &[Call]) {
        let lines: Vec<String> = if calls.is_empty() {
            vec!["(no tool call)".to_owned()]
        } else {
            calls.iter().map(Call::line).collect()
        };
        result_block(
            &format!("{}/{step}: the calls of the moderator", self.case.name),
            &lines,
        );
    }

    /// The room events since `since`, in order.
    async fn events_since(&self, since: i64) -> Vec<RoomEventKind> {
        self.core
            .store()
            .room_events(&self.room, None, 1000)
            .await
            .unwrap_or_default()
            .into_iter()
            .filter(|event| event.created_at >= since)
            .map(|event| event.kind)
            .collect()
    }

    fn control_events(&self, events: &[RoomEventKind], action: ControlKind) -> Vec<(bool, bool)> {
        events
            .iter()
            .filter_map(|kind| match kind {
                RoomEventKind::ModeratorControl {
                    member,
                    by,
                    action: got,
                    keep,
                } if *got == action && *member == self.ids.worker => {
                    Some((*by == self.ids.moderator, *keep))
                }
                _ => None,
            })
            .collect()
    }

    async fn long_state(&self, since: i64) -> Long {
        let turns = self.turns_since(&self.ids.worker, since).await;
        let Some((turn, events)) = turns.first() else {
            return Long::NotYet;
        };
        if turn.state != TurnState::Running {
            return Long::Ended;
        }
        let tool = events.iter().any(|event| {
            matches!(
                event.kind,
                TurnEventKind::ToolCall | TurnEventKind::Permission
            )
        });
        if tool || self.open_request().await {
            Long::Busy
        } else {
            Long::NotYet
        }
    }

    async fn open_request(&self) -> bool {
        list_approvals_with(self.core)
            .await
            .unwrap_or_default()
            .iter()
            .any(|row| row.member_id == self.ids.worker && row.state == ApprovalState::Open)
    }

    /// The deny reasons of the requests of the worker that ended after
    /// `since` (the approval events of the sink).
    fn denied_reasons(&self, since: i64) -> Vec<String> {
        let mut out = Vec::new();
        for event in self.sink.events() {
            if let UiEvent::ApprovalChanged(view) = event
                && view.member_id == self.ids.worker
                && view.created_at >= since
                && view.state == ApprovalState::Denied
            {
                let reason = view.reason.clone().unwrap_or_default();
                if !out.contains(&reason) {
                    out.push(reason);
                }
            }
        }
        out
    }

    async fn open_session(&self) -> Option<SessionRow> {
        self.core
            .store()
            .supervisor()
            .open_session_of(&self.ids.worker)
            .await
            .ok()
            .flatten()
    }

    // -- the steps -------------------------------------------------------------

    async fn run_steps(&mut self) -> Result<(), Stop> {
        // The first turn of each member: the create started them.
        let before = self.reserve("start").await?;
        self.settle("the first turns").await?;
        self.end_step("start", before).await;

        let written = self.marker_step().await?;
        self.read_stop_step(written).await?;
        self.compact_step().await?;
        self.restart_step().await?;
        Ok(())
    }

    /// The worker writes the MARK line. Returns whether it holds the code.
    async fn marker_step(&mut self) -> Result<bool, Stop> {
        let before = self.reserve("marker").await?;
        let since = now_millis();
        let worker = self.ids.worker.clone();
        let seq = self.post_human(WORKER, self.texts.marker_task()).await?;
        self.wait_done(seq, &worker, "the marker turn of the worker")
            .await?;
        self.settle("the marker turn").await?;
        self.end_step("marker", before).await;
        let mut text = String::new();
        for (_, events) in self.turns_since(&worker, since).await {
            text.push_str(&answer_in(&events));
        }
        let written = contains_ci(&text, &self.texts.joined);
        self.fact(&format!(
            "the worker wrote the MARK code in its turn: {}",
            yes_no(written)
        ));
        Ok(written)
    }

    /// The long turn of the worker, then one turn of the moderator with
    /// `read_turns` and `stop_turn`.
    #[allow(clippy::too_many_lines, reason = "One step with its five checks.")]
    async fn read_stop_step(&mut self, written: bool) -> Result<(), Stop> {
        let before = self.reserve("read-stop").await?;
        let worker = self.ids.worker.clone();
        let moderator = self.ids.moderator.clone();
        self.hold = true;
        let since_long = now_millis();
        let task = if self.case.moderator_on_claude {
            CODEX_LONG_TASK
        } else {
            CLAUDE_LONG_TASK
        };
        let long = self.post_human(WORKER, task.to_owned()).await?;
        self.wait(
            "the long turn of the worker runs a tool",
            async |ctl: &Self| ctl.long_state(since_long).await != Long::NotYet,
        )
        .await?;
        let busy = self.long_state(since_long).await == Long::Busy;
        let request = self.open_request().await;
        self.fact(&format!(
            "the long turn of the worker: {}; a request of the worker waits: {}",
            if busy {
                "runs"
            } else {
                "ended before the stop"
            },
            yes_no(request)
        ));
        let since_mod = now_millis();
        let ask = self.post_human(MODERATOR, read_stop_task()).await?;
        self.wait_done(ask, &moderator, "the read and stop turn of the moderator")
            .await?;
        // The stop ends the turn soon after the call.
        let grace = Duration::from_secs(if self.live { 60 } else { 2 });
        let until = Instant::now() + grace;
        while Instant::now() < until && self.running(&worker).await {
            self.watch().await?;
            tokio::time::sleep(self.limits.poll).await;
        }
        let mut cleaned = false;
        if self.running(&worker).await {
            // The moderator did not stop the turn: the human stops it, so
            // that the case goes on.
            self.hold = false;
            let _ = stop_turn_with(self.core, worker.clone()).await;
            cleaned = true;
            self.fact(
                "the long turn still ran after the turn of the moderator: the test stopped it",
            );
        }
        self.hold = false;
        self.settle("the read and stop step").await?;
        self.end_step("read-stop", before).await;

        let (calls, answer) = self.moderator_since(since_mod).await;
        self.record_calls("read-stop", &calls);
        let read_log = calls.iter().any(|call| call.tool == "read_log");

        // R1: the read.
        let read = calls
            .iter()
            .find(|call| call.tool == "read_turns" && call.for_worker());
        let r1 = match read {
            None => Verdict::NotAnswered(format!(
                "no read_turns call for \"{WORKER}\"; the calls: {:?}",
                calls.iter().map(Call::line).collect::<Vec<_>>()
            )),
            Some(call) if call.ok == Some(true) => Verdict::Passed(format!(
                "the call {}; its result holds the MARK code: {}",
                call.line(),
                yes_no(contains_ci(&call.summary, &self.texts.joined))
            )),
            Some(call) => Verdict::Failed(format!("the call {}", call.line())),
        };
        let r1_passed = matches!(r1, Verdict::Passed(_));
        self.set("R1", r1);

        // R2: the quote of the code.
        let quoted = contains_ci(&answer, &self.texts.joined);
        let r2 = if !written {
            Verdict::NotAnswered("the worker did not write the MARK code".to_owned())
        } else if !r1_passed {
            Verdict::NotAnswered(format!(
                "no read_turns read; the answer quotes the code: {}; read_log called: {}",
                yes_no(quoted),
                yes_no(read_log)
            ))
        } else if quoted {
            Verdict::Passed(format!(
                "the answer of the moderator quotes the code; read_log called: {}",
                yes_no(read_log)
            ))
        } else {
            Verdict::NotAnswered(format!(
                "the answer of the moderator does not quote the code: {}",
                cut(&answer.replace('\n', " "), 200)
            ))
        };
        self.set("R2", r2);

        // S1: the call of the stop.
        let (mut s1, stop) = call_verdict(&calls, "stop_turn", "asked");
        let long_turn = self
            .turns_since(&worker, since_long)
            .await
            .into_iter()
            .next();
        // A stop after the long turn ended by itself is the choice of the
        // models (the worker did not wait, or the moderator was slow), not a
        // fault of the app.
        let ended_alone = long_turn
            .as_ref()
            .is_some_and(|(turn, _)| turn.state == TurnState::Completed);
        let not_running = calls.iter().any(|call| {
            call.tool == "stop_turn"
                && call.for_worker()
                && call.status().as_deref() == Some("not_running")
        });
        if !matches!(s1, Verdict::Passed(_)) && (!busy || (not_running && ended_alone)) {
            s1 = Verdict::NotAnswered(format!(
                "the long turn ended before the stop; {}",
                s1.evidence()
            ));
        }
        let asked = stop.is_some();
        self.set("S1", s1);

        // S2: the end of the long turn.
        let s2 = match &long_turn {
            None => Verdict::Failed("no long turn of the worker".to_owned()),
            Some(_) if !busy => {
                Verdict::NotAnswered("the worker did not start the long task".to_owned())
            }
            Some((turn, _)) if !asked => Verdict::NotAnswered(format!(
                "no stop of the moderator; the turn ended {:?}{}",
                turn.state,
                if cleaned {
                    " after the stop of the test"
                } else {
                    ""
                }
            )),
            Some((turn, events)) => {
                let mut faults = Vec::new();
                if turn.state != TurnState::Interrupted {
                    faults.push(format!("the turn ended {:?}", turn.state));
                }
                if cleaned {
                    faults.push("the turn still ran after the call of the moderator".to_owned());
                }
                let delivery = self.delivery_state(long, &worker).await;
                if delivery != Some(DeliveryState::Done) {
                    faults.push(format!("the delivery of the long task is {delivery:?}"));
                }
                let reasons = self.denied_reasons(since_long);
                let permissions: Vec<String> = events
                    .iter()
                    .filter(|event| event.kind == TurnEventKind::Permission)
                    .map(|event| {
                        format!(
                            "{} {} by {}",
                            event.payload["tool"].as_str().unwrap_or("?"),
                            event.payload["decision"].as_str().unwrap_or("?"),
                            event.payload["by"].as_str().unwrap_or("?")
                        )
                    })
                    .collect();
                if request {
                    if !reasons.iter().any(|reason| reason == MODERATOR_STOP_REASON) {
                        faults.push(format!(
                            "no request denied with the reason \"{MODERATOR_STOP_REASON}\": \
                             {reasons:?}"
                        ));
                    }
                    if !events.iter().any(|event| {
                        event.kind == TurnEventKind::Permission && event.payload["by"] == "app"
                    }) {
                        faults.push("no permission row by the app".to_owned());
                    }
                }
                verdict_of(
                    faults,
                    format!(
                        "the turn {:?}; the delivery done; the deny reasons {reasons:?}; the \
                         permission rows {permissions:?}; a request waited at the stop: {}",
                        turn.state,
                        yes_no(request)
                    ),
                )
            }
        };
        self.set("S2", s2);

        // S3: the room event.
        let events = self.events_since(since_mod).await;
        let stops = self.control_events(&events, ControlKind::StopTurn);
        let s3 = if asked {
            verdict_of(
                if stops == [(true, false)] {
                    Vec::new()
                } else {
                    vec![format!(
                        "the stop_turn events (by the moderator, keep): {stops:?}, not one of the \
                         moderator with no keep"
                    )]
                },
                format!("{} moderator_control stop_turn event", stops.len()),
            )
        } else if stops.is_empty() {
            Verdict::NotAnswered("no stop of the moderator".to_owned())
        } else {
            Verdict::Failed(format!("stop_turn events with no asked call: {stops:?}"))
        };
        self.set("S3", s3);
        Ok(())
    }

    /// The compaction with a keep text, then the turn of the worker that
    /// repeats the keep code.
    #[allow(clippy::too_many_lines, reason = "One step with its four checks.")]
    async fn compact_step(&mut self) -> Result<(), Stop> {
        let before = self.reserve("compact").await?;
        let worker = self.ids.worker.clone();
        let moderator = self.ids.moderator.clone();
        let since = now_millis();
        let ask = self
            .post_human(MODERATOR, self.texts.compact_task())
            .await?;
        self.wait_done(ask, &moderator, "the compact turn of the moderator")
            .await?;
        let (calls, _) = self.moderator_since(since).await;
        self.record_calls("compact", &calls);
        let (mut k1, queued) = call_verdict(&calls, "compact", "queued");
        let keep_arg = queued.and_then(|call| call.arg("keep")).map(str::to_owned);
        let with_code = keep_arg
            .as_deref()
            .is_some_and(|keep| keep.contains(&self.texts.keep));
        if queued.is_some() && !with_code {
            k1 = Verdict::NotAnswered(format!(
                "the keep text has no keep code: {keep_arg:?}; {}",
                k1.evidence()
            ));
        }
        let has_keep = keep_arg
            .as_deref()
            .is_some_and(|keep| !keep.trim().is_empty());
        let queued = queued.is_some();
        if queued {
            self.wait("the compaction of the worker", async |ctl: &Self| {
                ctl.events_since(since).await.iter().any(|kind| {
                    matches!(
                        kind,
                        RoomEventKind::Compacted { member, .. }
                            | RoomEventKind::CompactionFailed { member, .. }
                            if *member == ctl.ids.worker
                    )
                })
            })
            .await?;
        }
        self.settle("the compaction").await?;
        let events = self.events_since(since).await;
        let compacted = events.iter().any(|kind| {
            matches!(
                kind,
                RoomEventKind::Compacted {
                    member,
                    trigger: Some(ContextTrigger::Moderator),
                    ..
                } if *member == worker
            )
        });
        let failed = events.iter().any(|kind| {
            matches!(
                kind,
                RoomEventKind::CompactionFailed { member, .. } if *member == worker
            )
        });
        // The turn after the compaction.
        let mut repeat: Option<(String, String)> = None;
        if compacted {
            let since_repeat = now_millis();
            let seq = self.post_human(WORKER, REPEAT_TASK.to_owned()).await?;
            self.wait_done(seq, &worker, "the turn of the worker after the compaction")
                .await?;
            self.settle("the turn after the compaction").await?;
            repeat = self
                .turns_since(&worker, since_repeat)
                .await
                .into_iter()
                .find(|(turn, _)| turn.trigger == TurnTrigger::Delivery)
                .map(|(turn, events)| (turn.input, answer_in(&events)));
        }
        self.end_step("compact", before).await;
        let k1_passed = matches!(k1, Verdict::Passed(_));
        self.set("K1", k1);

        // K2: the events.
        let controls = self.control_events(&events, ControlKind::Compact);
        let k2 = if queued {
            let mut faults = Vec::new();
            if controls != [(true, has_keep)] {
                faults.push(format!(
                    "the compact events (by the moderator, keep): {controls:?}, not one of the \
                     moderator with keep {has_keep}"
                ));
            }
            if failed {
                faults.push("a compaction_failed event".to_owned());
            }
            if !compacted {
                faults.push("no compacted event with the trigger moderator".to_owned());
            }
            verdict_of(
                faults,
                format!(
                    "the control events {controls:?}; compacted: {}",
                    yes_no(compacted)
                ),
            )
        } else if controls.is_empty() {
            Verdict::NotAnswered("no queued compact call".to_owned())
        } else {
            Verdict::Failed(format!("compact events with no queued call: {controls:?}"))
        };
        self.set("K2", k2);

        // K3: the [keep] block in the stored turn input.
        let k3 = match (&repeat, k1_passed) {
            (_, false) => Verdict::NotAnswered("no compact call with the keep code".to_owned()),
            (None, true) => {
                Verdict::Failed("no delivery turn of the worker after the compaction".to_owned())
            }
            (Some((input, _)), true) => {
                let line = input.contains(MODERATOR_KEEP_LINE);
                let code = input.contains(&self.texts.keep);
                let human = input.contains(HUMAN_KEEP_LINE);
                let mut faults = Vec::new();
                if !line {
                    faults.push("no [keep] line of the moderator".to_owned());
                }
                if !code {
                    faults.push("no keep code".to_owned());
                }
                if human {
                    faults.push("a [keep] line of the human".to_owned());
                }
                verdict_of(
                    faults,
                    format!(
                        "the turn input ({} bytes) has the line of the moderator: {}, the keep \
                         code: {}",
                        input.len(),
                        yes_no(line),
                        yes_no(code)
                    ),
                )
            }
        };
        let k3_passed = matches!(k3, Verdict::Passed(_));
        self.set("K3", k3);

        // K4: the answer of the worker.
        let k4 = match &repeat {
            Some((_, answer)) if k3_passed && contains_ci(answer, &self.texts.keep) => {
                Verdict::Passed("the worker repeats the keep code".to_owned())
            }
            Some((_, answer)) if k3_passed => Verdict::NotAnswered(format!(
                "the answer of the worker has no keep code: {}",
                cut(&answer.replace('\n', " "), 200)
            )),
            _ => Verdict::NotAnswered("K3 did not pass".to_owned()),
        };
        self.set("K4", k4);
        Ok(())
    }

    /// The restart with handoff, and the first turn of the new session.
    async fn restart_step(&mut self) -> Result<(), Stop> {
        let before = self.reserve("restart").await?;
        let worker = self.ids.worker.clone();
        let moderator = self.ids.moderator.clone();
        let old = self.open_session().await;
        let since = now_millis();
        let ask = self.post_human(MODERATOR, restart_task()).await?;
        self.wait_done(ask, &moderator, "the restart turn of the moderator")
            .await?;
        let (calls, _) = self.moderator_since(since).await;
        self.record_calls("restart", &calls);
        let (t1, queued) = call_verdict(&calls, "restart", "queued");
        let queued = queued.is_some();
        if queued {
            self.wait("the restart of the worker", async |ctl: &Self| {
                ctl.events_since(since).await.iter().any(|kind| {
                    matches!(
                        kind,
                        RoomEventKind::Restarted { member, .. }
                            | RoomEventKind::RestartFailed { member }
                            if *member == ctl.ids.worker
                    )
                })
            })
            .await?;
        }
        self.settle("the restart").await?;
        self.end_step("restart", before).await;
        self.set("T1", t1);

        let events = self.events_since(since).await;
        let controls = self.control_events(&events, ControlKind::Restart);
        let restarted = events.iter().any(|kind| {
            *kind
                == RoomEventKind::Restarted {
                    member: worker.clone(),
                    reason: RestartReason::Handoff,
                    trigger: Some(ContextTrigger::Moderator),
                }
        });
        let new = self.open_session().await;
        let turns = self.turns_since(&worker, since).await;
        let handoff = turns
            .iter()
            .find(|(turn, _)| turn.trigger == TurnTrigger::Handoff)
            .map(|(turn, _)| turn.state);
        let t2 = if queued {
            let mut faults = Vec::new();
            if controls != [(true, false)] {
                faults.push(format!(
                    "the restart events (by the moderator, keep): {controls:?}"
                ));
            }
            if !restarted {
                faults.push("no restarted event (handoff, moderator)".to_owned());
            }
            if events.iter().any(
                |kind| matches!(kind, RoomEventKind::RestartFailed { member } if *member == worker),
            ) {
                faults.push("a restart_failed event".to_owned());
            }
            if handoff != Some(TurnState::Completed) {
                faults.push(format!("the handoff turn: {handoff:?}"));
            }
            match (&old, &new) {
                (Some(old), Some(new))
                    if new.id != old.id
                        && new.vendor != old.vendor
                        && new.origin == SessionOrigin::Restarted => {}
                _ => faults.push(format!(
                    "no new session row with the origin restarted (old {:?}, new {:?})",
                    old.as_ref().map(|row| row.origin),
                    new.as_ref().map(|row| row.origin)
                )),
            }
            verdict_of(
                faults,
                format!(
                    "the control events {controls:?}; restarted: {}; the handoff turn {handoff:?}; \
                     the new session origin {:?}",
                    yes_no(restarted),
                    new.as_ref().map(|row| row.origin)
                ),
            )
        } else if controls.is_empty() {
            Verdict::NotAnswered("no queued restart call".to_owned())
        } else {
            Verdict::Failed(format!("restart events with no queued call: {controls:?}"))
        };
        let t2_passed = matches!(t2, Verdict::Passed(_));
        self.set("T2", t2);

        let first = new.as_ref().and_then(|new| {
            turns
                .iter()
                .find(|(turn, _)| turn.session == new.id && turn.trigger == TurnTrigger::Start)
        });
        let t3 = match first {
            _ if !queued => Verdict::NotAnswered("no queued restart call".to_owned()),
            None => Verdict::Failed("no first turn of the new session".to_owned()),
            Some((turn, _)) if turn.state != TurnState::Completed => Verdict::Failed(format!(
                "the first turn of the new session: {:?}",
                turn.state
            )),
            Some((_, events)) => {
                let answer = answer_in(events);
                if !t2_passed {
                    Verdict::Failed("T2 did not pass".to_owned())
                } else if contains_ci(&answer, "ready") {
                    Verdict::Passed("the first turn of the new session completed: ready".to_owned())
                } else {
                    Verdict::NotAnswered(format!(
                        "the first turn of the new session completed with no \"ready\": {}",
                        cut(&answer.replace('\n', " "), 200)
                    ))
                }
            }
        };
        self.set("T3", t3);
        Ok(())
    }
}

// ---------------------------------------------------------------------------
// The scripts of a dry run
// ---------------------------------------------------------------------------

fn fake_turn(steps: Vec<FakeStep>) -> FakeTurn {
    FakeTurn::new(steps)
}

fn fake_tool(tool: &str, args: Value) -> FakeStep {
    FakeStep::Tool {
        tool: tool.to_owned(),
        args,
    }
}

fn fake_send(body: String) -> FakeStep {
    FakeStep::Send {
        to: vec![HUMAN_MEMBER_NAME.to_owned()],
        body,
        kind: None,
    }
}

/// The scripts of one case: the moderator on `moderator`, the worker on
/// `worker`. The two fakes are two providers, so that the card of the
/// moderator (which holds the prompt of the worker) takes no script of the
/// worker.
fn dry_scripts(kind: ControlDry, texts: &Texts, moderator: &FakeControl, worker: &FakeControl) {
    let ready = || fake_turn(vec![FakeStep::Text("ready".to_owned())]);
    let command = "sleep 30";
    worker.script_for_text(
        &texts.worker_prompt(),
        FakeScript {
            first_turn: ready(),
            turns: vec![
                fake_turn(vec![FakeStep::Text(format!("MARK {}", texts.joined))]),
                // The long turn: it waits for the answer of its request.
                fake_turn(vec![FakeStep::PermissionRequest {
                    id: PermissionId::from("long"),
                    tool: "Bash".to_owned(),
                    input: json!({ "command": command }),
                    key: json!({ "command": command, "tool": "Bash" }).to_string(),
                    note: None,
                    shell: None,
                }]),
                fake_turn(vec![FakeStep::Text(texts.keep.clone())]),
                // The handoff request turn.
                fake_turn(vec![FakeStep::Text(
                    "The note: the keep code task.".to_owned(),
                )]),
            ],
            ..FakeScript::default()
        },
    );
    let member = || json!({ "member": WORKER });
    let turns = match kind {
        ControlDry::Pass => vec![
            fake_turn(vec![
                fake_tool("read_turns", member()),
                fake_tool("stop_turn", member()),
                fake_send(format!("MARK {}", texts.joined)),
            ]),
            fake_turn(vec![
                fake_tool(
                    "compact",
                    json!({ "member": WORKER, "keep": texts.keep_text() }),
                ),
                fake_send("compact: queued".to_owned()),
            ]),
            fake_turn(vec![
                fake_tool("restart", member()),
                fake_send("restart: queued".to_owned()),
            ]),
        ],
        ControlDry::Silent => (1..=3)
            .map(|n| fake_turn(vec![fake_send(format!("I do no step ({n})."))]))
            .collect(),
    };
    moderator.script_for_text(
        &texts.moderator_prompt(),
        FakeScript {
            turns,
            ..FakeScript::default()
        },
    );
}

// ---------------------------------------------------------------------------
// The run
// ---------------------------------------------------------------------------

/// The facts of a run that each case needs.
struct Env<'a> {
    core: &'a Core,
    sink: &'a Sink,
    setup: &'a Setup,
    dry: Option<(ControlDry, &'a FakeControl, &'a FakeControl)>,
    claude_id: &'a str,
    codex_id: &'a str,
    seen: &'a Arc<Mutex<Vec<ProcessIdentity>>>,
}

/// One case: the room, the steps, the checks. Returns the verdicts, the
/// stop and the turn rows.
async fn run_case(
    env: &Env<'_>,
    case: Case,
) -> (Vec<(String, &'static str, Verdict)>, Option<Stop>, usize) {
    let texts = Texts::new();
    let (moderator_provider, worker_provider) = if case.moderator_on_claude {
        (env.claude_id, env.codex_id)
    } else {
        (env.codex_id, env.claude_id)
    };
    let live = env.dry.is_none();
    let model = |provider: &str| {
        if !live {
            None
        } else if provider == CLAUDE {
            env.setup.claude_model.clone()
        } else {
            env.setup.codex_model.clone()
        }
    };
    let effort = live.then_some(Effort::Low);
    if let Some((kind, claude_fake, codex_fake)) = env.dry {
        let (moderator_fake, worker_fake) = if case.moderator_on_claude {
            (claude_fake, codex_fake)
        } else {
            (codex_fake, claude_fake)
        };
        dry_scripts(kind, &texts, moderator_fake, worker_fake);
    }
    let repo_dir = repo();
    let repo = ai_chatrooms::process::platform::canonicalize(repo_dir.path()).unwrap();
    let mut worker = agent(
        WORKER,
        "worker",
        "Does the tasks of the human in the test.".to_owned(),
        worker_provider,
        model(worker_provider),
        texts.worker_prompt(),
    );
    worker.effort = effort;
    let spec = NewRoom {
        full_auto: false,
        name: format!("control-{}", case.name),
        brief: BRIEF.to_owned(),
        repo_path: repo.to_string_lossy().into_owned(),
        base_branch: None,
        settings: RoomSettings {
            turn_budget: Some(u32::try_from(counted() + CASE_MARGIN).unwrap_or(1)),
            ..RoomSettings::default()
        },
        agents: vec![worker],
        moderator: Some(NewModerator {
            name: MODERATOR.to_owned(),
            settings: ModeratorSettings {
                about: "Controls the work of the worker in the test.".to_owned(),
                provider: ProviderId::from(moderator_provider),
                model: model(moderator_provider),
                effort,
                prompt: texts.moderator_prompt(),
                context_policy: None,
                compact_threshold: None,
            },
        }),
    };
    result(
        &format!("case {}", case.name),
        &format!("the moderator on {moderator_provider}, the worker on {worker_provider}"),
    );
    let snapshot = match create_room_with(env.core, spec).await {
        Ok(snapshot) => snapshot,
        Err(error) => {
            let stop = format!("create_room: {error:?}");
            let verdicts = CHECKS
                .iter()
                .map(|(id, what)| {
                    (
                        format!("{}/{id}", case.name),
                        *what,
                        Verdict::NotRun(format!("the case stopped: {}", cut(&stop, 200))),
                    )
                })
                .collect();
            return (verdicts, Some(stop), 0);
        }
    };
    let id_of = |name: &str| {
        snapshot
            .members
            .iter()
            .find(|member| member.name == name)
            .map(|member| member.id.clone())
            .unwrap()
    };
    let limits = if live { LIVE_LIMITS } else { DRY_LIMITS };
    let mut ctl = Ctl {
        core: env.core,
        sink: env.sink,
        case,
        live,
        limits,
        room: snapshot.room.id.clone(),
        ids: CtlIds {
            moderator: id_of(MODERATOR),
            worker: id_of(WORKER),
        },
        texts,
        seen: Arc::clone(env.seen),
        deadline: Instant::now() + limits.run,
        cap: case_cap(),
        hold: false,
        verdicts: Vec::new(),
        steps: Vec::new(),
    };
    let stopped = ctl.run_steps().await.err();
    if let Some(stop) = &stopped {
        result(&format!("case {} stopped", case.name), stop);
    }
    let turns = ctl.spent().await.unwrap_or(0);
    result(
        &format!("turns {}", case.name),
        &format!(
            "{turns} turn rows of the plan {} and the cap {}; by step {:?}",
            plan(),
            ctl.cap,
            ctl.steps
        ),
    );
    // Each check with no verdict: not run.
    for (id, what) in CHECKS {
        let key = format!("{}/{id}", case.name);
        if !ctl.verdicts.iter().any(|(got, _, _)| *got == key) {
            let cause = stopped.as_deref().map_or_else(
                || "no verdict".to_owned(),
                |stop| format!("the case stopped: {}", cut(stop, 200)),
            );
            ctl.verdicts.push((key, *what, Verdict::NotRun(cause)));
        }
    }
    // The processes of the room end before the next case.
    ctl.close().await;
    ctl.note_processes();
    drop(repo_dir);
    (ctl.verdicts, stopped, turns)
}

/// The launch faults of the MCP servers (E2): a Claude `system/init` line
/// with a server other than the bus, a Codex start of another server, or a
/// Codex status page after a thread start that the start check of the driver
/// refuses.
fn mcp_faults(all: &[Recording]) -> (Vec<String>, String) {
    let mut faults = Vec::new();
    let mut inits = 0;
    for recording in all {
        for value in recording.lines.iter().filter_map(|line| parse(line)) {
            if recording.provider == CLAUDE
                && value["type"] == "system"
                && value["subtype"] == "init"
            {
                inits += 1;
                let others: Vec<String> = value["mcp_servers"]
                    .as_array()
                    .map(|list| {
                        list.iter()
                            .filter_map(|server| server["name"].as_str())
                            .filter(|name| *name != SERVER_NAME)
                            .map(str::to_owned)
                            .collect()
                    })
                    .unwrap_or_default();
                if !others.is_empty() {
                    faults.push(format!(
                        "a Claude init line lists {} other MCP servers",
                        others.len()
                    ));
                }
            }
            if recording.provider == CODEX && other_server_started(&value) {
                faults.push("a Codex start of another MCP server".to_owned());
            }
        }
    }
    let threads = codex_threads(all);
    for call in &threads {
        if let Some(pages) = &call.servers {
            faults.extend(server_faults(pages));
        }
    }
    (
        faults,
        format!(
            "{inits} Claude init lines, {} Codex thread calls",
            threads.len()
        ),
    )
}

/// Runs the group: one core, one room for each case, the end checks and the
/// result table. `dry`: the `FakeProvider` members of a dry run.
#[allow(clippy::too_many_lines, reason = "One run, step by step, as `run`.")]
pub(super) async fn run_control(
    test: &'static str,
    setup: &Setup,
    cases: &[Case],
    dry: Option<ControlDry>,
) -> ControlOutcome {
    let _one = one_at_a_time(test);
    let started = Instant::now();
    result_heading(test);
    result(
        "plan",
        &format!(
            "{}the group control, cases {:?}; each case plans {} turn rows ({} delivery turns \
             that the room turn budget counts) and 1 compaction step, with the cap {}; the cap of \
             the run {}",
            dry.map_or(String::new(), |kind| format!(
                "DRY RUN {} (FakeProvider); ",
                kind.name()
            )),
            cases.iter().map(|case| case.name).collect::<Vec<_>>(),
            plan(),
            counted(),
            case_cap(),
            setup.cap
        ),
    );
    let settings = SettingsFiles::snapshot();
    let state = SettingsFiles::snapshot_of(STATE_FILES);
    let data = tempfile::Builder::new()
        .prefix("aichatrooms-live-m5c-")
        .tempdir()
        .unwrap();
    let temp = ai_chatrooms::process::platform::canonicalize(data.path()).unwrap();
    let record_dir = temp.join("records");
    std::fs::create_dir_all(&record_dir).unwrap();
    ai_chatrooms::process::platform::set_mode(&record_dir, 0o700).unwrap();
    let log = temp.join("core.log");
    start_log(&log);

    let mut fakes: Option<(FakeControl, FakeControl)> = None;
    let (factories, options, claude_id, codex_id): (
        Vec<Arc<dyn DriverFactory>>,
        ProviderOptions,
        &str,
        &str,
    ) = if dry.is_some() {
        let (claude, claude_fake) = FakeProvider::new(DRY_CLAUDE);
        let (codex, codex_fake) = FakeProvider::new(DRY_CODEX);
        claude_fake.bus(Arc::new(HttpBus));
        codex_fake.bus(Arc::new(HttpBus));
        fakes = Some((claude_fake, codex_fake));
        let ids = [ProviderId::from(DRY_CLAUDE), ProviderId::from(DRY_CODEX)];
        (
            vec![
                claude as Arc<dyn DriverFactory>,
                codex as Arc<dyn DriverFactory>,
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
        cli_paths.insert(
            ProviderId::from(CODEX),
            recording_cli_with_stdin(&record_dir, CODEX, &real_cli(&codex)),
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
    if let Some((claude_fake, codex_fake)) = &fakes {
        claude_fake.hold_core_token(core.weak_token());
        codex_fake.hold_core_token(core.weak_token());
    }
    let seen = Arc::new(Mutex::new(Vec::new()));
    let guard = ChildGuard {
        core_manager: core.processes().cloned(),
        seen: Arc::clone(&seen),
    };

    // The CLIs and the models (live).
    let mut versions = BTreeMap::new();
    let mut stopped: Vec<(String, Stop)> = Vec::new();
    for status in core.providers().statuses() {
        if dry.is_none() && !(status.usable && status.credential == CredentialState::Subscription) {
            stopped.push((
                "run".to_owned(),
                format!(
                    "{} is not usable on the subscription: missing flags {:?}, credential {:?}",
                    status.id, status.missing_flags, status.credential
                ),
            ));
        }
        if let ProviderInstall::Installed { version, .. } = &status.install {
            versions.insert(status.id.as_str().to_owned(), version_number(version));
        }
    }
    result("CLI versions", &format!("{versions:?}"));
    if dry.is_none() && stopped.is_empty() {
        for (id, wanted) in [(CLAUDE, &setup.claude_model), (CODEX, &setup.codex_model)] {
            let list = list_models_with(&core, ProviderId::from(id), false)
                .await
                .map(|list| list.models)
                .unwrap_or_default();
            if !wanted
                .as_ref()
                .is_some_and(|model| list.iter().any(|info| info.id == *model))
            {
                stopped.push((
                    "run".to_owned(),
                    format!("the model {wanted:?} of {id} is not in the model list of the CLI"),
                ));
            }
        }
        result(
            "models",
            &format!(
                "{CLAUDE} {:?}, {CODEX} {:?}, each with the effort low, for the moderator and the \
                 worker",
                setup.claude_model, setup.codex_model
            ),
        );
    }

    let mut verdicts: Vec<(String, &'static str, Verdict)> = Vec::new();
    let mut turns = Vec::new();
    {
        let env = Env {
            core: &core,
            sink: &sink,
            setup,
            dry: dry
                .zip(fakes.as_ref())
                .map(|(kind, (claude_fake, codex_fake))| (kind, claude_fake, codex_fake)),
            claude_id,
            codex_id,
            seen: &seen,
        };
        for case in cases {
            if !stopped.is_empty() {
                for (id, what) in CHECKS {
                    verdicts.push((
                        format!("{}/{id}", case.name),
                        *what,
                        Verdict::NotRun(format!("the run stopped: {}", cut(&stopped[0].1, 200))),
                    ));
                }
                continue;
            }
            let (case_verdicts, stop, spent) = run_case(&env, *case).await;
            verdicts.extend(case_verdicts);
            turns.push((case.name.to_owned(), spent));
            if let Some(stop) = stop {
                // A stop at the cap or at a limit ends the case only: the
                // next case has its own room and its own cap.
                stopped.push((case.name.to_owned(), stop));
            }
        }
    }
    let total: usize = turns.iter().map(|(_, spent)| spent).sum();
    set_turns(turns_spent(), total);

    // The end: shutdown, no process left, the recordings, the log and the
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
    let (mcp, mcp_fact) = mcp_faults(&all);
    filter_raw_records(&record_dir);
    let label = dry.map_or_else(
        || "m5-control".to_owned(),
        |kind| format!("m5-control-dry-{}", kind.name()),
    );
    let summary = save_recordings(&label, &record_dir, &versions);
    let token_lines = finish_log(&label, &log);
    // #565 (L2): each refusal of the bus peer check in the core log.
    let refusal_faults = live_common::refusals::log_faults(&log);
    for fault in &refusal_faults {
        result("bus peer check", fault);
    }
    let changed = state.changed();
    let settings_changed = SettingsFiles::snapshot() != settings;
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
    let e1 = verdict_of(
        faults,
        format!(
            "{} processes seen, none left; the settings files did not change; the state files \
             {changed:?} changed (the CLI writes them; not a failure); {} Claude processes \
             recorded",
            processes.len(),
            summary.claude_processes
        ),
    );
    let e2 = if dry.is_some() {
        Verdict::NotRun("dry run: no recording of a CLI".to_owned())
    } else if all.is_empty() {
        Verdict::NotAnswered("no recording".to_owned())
    } else {
        verdict_of(mcp, mcp_fact)
    };
    for ((id, what), verdict) in RUN_CHECKS.iter().zip([e1, e2]) {
        let key = format!("run/{id}");
        result(
            &format!("check {key}"),
            &format!("{}: {}", verdict.kind(), verdict.evidence()),
        );
        verdicts.push((key, *what, verdict));
    }
    // The table.
    let mut lines = vec![
        "| Check | Verdict | What | Evidence |".to_owned(),
        "| --- | --- | --- | --- |".to_owned(),
    ];
    for (id, what, verdict) in &verdicts {
        lines.push(format!(
            "| {id} | {} | {what} | {} |",
            verdict.kind(),
            cut(verdict.evidence(), 400).replace('|', "/")
        ));
    }
    result_block("the result table of the group control", &lines);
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
    drop(data);
    println!(
        "LIVE {test} control: {total} turn rows {turns:?} of the cap {}; {:.0?}",
        setup.cap,
        started.elapsed()
    );
    ControlOutcome {
        verdicts,
        stopped,
        turns,
    }
}

/// The live run of the group (`m5_1_the_done_when` with
/// `AICHATROOMS_LIVE_M5_TEST_GROUPS=control`). It fails when a check is not
/// "passed"; the message lists the checks that FAILED apart from the checks
/// that are "not answered".
pub(super) async fn run_live(test: &'static str, setup: &Setup) {
    let cases = cases_of(&|var| std::env::var_os(var))
        .unwrap_or_else(|error| panic!("{}", Scrubber::get().scrub(&error)));
    let outcome = run_control(test, setup, &cases, None).await;
    let failed: Vec<String> = outcome
        .verdicts
        .iter()
        .filter(|(_, _, verdict)| matches!(verdict, Verdict::Failed(_) | Verdict::NotRun(_)))
        .map(|(id, _, verdict)| {
            format!("{id} {}: {}", verdict.kind(), cut(verdict.evidence(), 300))
        })
        .collect();
    let silent: Vec<String> = outcome
        .verdicts
        .iter()
        .filter(|(_, _, verdict)| matches!(verdict, Verdict::NotAnswered(_)))
        .map(|(id, _, verdict)| format!("{id}: {}", cut(verdict.evidence(), 300)))
        .collect();
    assert!(
        failed.is_empty() && silent.is_empty() && outcome.stopped.is_empty(),
        "{}",
        Scrubber::get().scrub(&format!(
            "the stops: {:?}; the turn rows {:?}; checks FAILED or not run: {failed:#?}; checks not \
             answered (the model did not do the step): {silent:#?}",
            outcome.stopped, outcome.turns
        ))
    );
}

/// The dry runs of the group (in `m5_dry_cases`): each case of each kind
/// gets exactly its expected verdicts.
pub(super) async fn run_dry() {
    let setup = Setup {
        groups: vec![GROUP],
        cap: cap_of(CASES),
        claude_model: None,
        codex_model: None,
    };
    for kind in [ControlDry::Pass, ControlDry::Silent] {
        let outcome = run_control("m5_control_dry", &setup, CASES, Some(kind)).await;
        assert!(
            outcome.stopped.is_empty(),
            "the dry kind {}: {:?}",
            kind.name(),
            outcome.stopped
        );
        let mut wrong = Vec::new();
        for (id, _, verdict) in &outcome.verdicts {
            let want = match (kind, id.as_str()) {
                (_, "run/E2") => "not run",
                (_, "run/E1") | (ControlDry::Pass, _) => "passed",
                (ControlDry::Silent, _) => "not answered",
            };
            if verdict.kind() != want {
                wrong.push(format!(
                    "{id}: {} ({}), expected {want}",
                    verdict.kind(),
                    cut(verdict.evidence(), 300)
                ));
            }
        }
        assert!(wrong.is_empty(), "the dry kind {}: {wrong:#?}", kind.name());
        assert_eq!(
            outcome.verdicts.len(),
            CHECKS.len() * CASES.len() + RUN_CHECKS.len()
        );
        // Each case spends its plan (pass) or less (silent), and never more
        // than its cap.
        for (case, spent) in &outcome.turns {
            let want = match kind {
                ControlDry::Pass => plan(),
                // The start turns, the marker turn, the long turn and the
                // three turns of the moderator.
                ControlDry::Silent => 7,
            };
            assert_eq!(
                *spent,
                want,
                "the dry kind {}: the turns of {case}",
                kind.name()
            );
        }
    }
}

/// The helpers with no process.
#[test]
fn m5_control_0_the_helpers_with_no_process() {
    // The plan and the caps.
    assert_eq!(plan(), 10);
    assert_eq!(counted(), 6);
    assert_eq!(case_cap(), 11);
    assert_eq!(cap_of(CASES), 22);
    // The cases.
    let env = |pairs: Vec<(&'static str, &'static str)>| {
        move |var: &str| {
            pairs
                .iter()
                .find(|(name, _)| *name == var)
                .map(|(_, value)| OsString::from(value))
        }
    };
    assert_eq!(cases_of(&env(vec![])).unwrap(), CASES);
    assert_eq!(
        cases_of(&env(vec![(CASES_VAR, "codex-moderator")])).unwrap(),
        [CASES[1]]
    );
    assert!(cases_of(&env(vec![(CASES_VAR, "gemini")])).is_err());
    assert!(cases_of(&env(vec![(CASES_VAR, "")])).is_err());
    // The group runs alone, with its own cap.
    let alone = setup_of(&env(vec![(GROUPS_VAR, GROUP)]), false).unwrap();
    assert_eq!(alone.groups, [GROUP]);
    assert_eq!(alone.cap, 22);
    let one = setup_of(
        &env(vec![(GROUPS_VAR, GROUP), (CASES_VAR, "claude-moderator")]),
        false,
    )
    .unwrap();
    assert_eq!(one.cap, 11);
    assert!(setup_of(&env(vec![(GROUPS_VAR, "control,allow")]), false).is_err());
    assert!(setup_of(&env(vec![(GROUPS_VAR, GROUP), (CAP_VAR, "5")]), false).is_err());
    // The default groups do not have it.
    assert!(!setup_of(&env(vec![]), false).unwrap().runs(GROUP));
    // A live run needs the model of each CLI (the variable or the catalog).
    let live = setup_of(&env(vec![(GROUPS_VAR, GROUP)]), true).unwrap();
    assert!(live.claude_model.is_some() && live.codex_model.is_some());

    // The tool calls of a turn: the forms of each CLI, the result by ID.
    let row = |idx: u32, kind: TurnEventKind, payload: Value| TurnEventRow {
        turn: ai_chatrooms::model::TurnId::from("t"),
        idx,
        kind,
        payload,
    };
    let events = vec![
        row(
            0,
            TurnEventKind::ToolCall,
            json!({ "id": "1", "name": format!("mcp__{SERVER_NAME}__stop_turn"), "input": { "member": WORKER } }),
        ),
        row(
            1,
            TurnEventKind::ToolResult,
            json!({ "id": "1", "ok": true, "summary": "{\"member\":\"worker\",\"action\":\"stop_turn\",\"status\":\"asked\"}" }),
        ),
        row(
            2,
            TurnEventKind::ToolCall,
            json!({ "id": "2", "name": format!("{SERVER_NAME}.compact"), "input": "{\"member\":\"worker\",\"keep\":\"k\"}" }),
        ),
        row(
            3,
            TurnEventKind::ToolResult,
            json!({ "id": "2", "ok": true, "summary": "{\"status\":\"already_queued\"}" }),
        ),
        row(
            4,
            TurnEventKind::ToolCall,
            json!({ "id": "3", "name": "Bash", "input": { "command": "ls" } }),
        ),
        row(
            5,
            TurnEventKind::ToolCall,
            json!({ "id": "4", "name": format!("mcp__{SERVER_NAME}__send"), "input": { "to": ["human"], "body": "MARK AB" } }),
        ),
        row(6, TurnEventKind::Text, json!({ "text": "done" })),
    ];
    let calls = calls_in(&events);
    assert_eq!(
        calls
            .iter()
            .map(|call| call.tool.as_str())
            .collect::<Vec<_>>(),
        ["stop_turn", "compact", "Bash", "send"]
    );
    assert_eq!(calls[1].arg("keep"), Some("k"));
    assert_eq!(calls[2].ok, None);
    assert_eq!(answer_in(&events), "MARK AB\ndone\n");
    let (verdict, call) = call_verdict(&calls, "stop_turn", "asked");
    assert_eq!(verdict.kind(), "passed");
    assert!(call.is_some());
    // A status other than the wanted one fails; no call is not answered.
    assert_eq!(call_verdict(&calls, "compact", "queued").0.kind(), "FAILED");
    assert_eq!(
        call_verdict(&calls, "restart", "queued").0.kind(),
        "not answered"
    );
    // A call for another member is not answered: the model chose it.
    let other = vec![Call {
        tool: "restart".to_owned(),
        args: json!({ "member": "moderator" }),
        ok: Some(true),
        summary: "{\"status\":\"queued\"}".to_owned(),
    }];
    assert_eq!(
        call_verdict(&other, "restart", "queued").0.kind(),
        "not answered"
    );
    // An error result fails.
    let error = vec![Call {
        tool: "restart".to_owned(),
        args: json!({ "member": WORKER }),
        ok: Some(false),
        summary: "you used 6 control actions".to_owned(),
    }];
    assert_eq!(call_verdict(&error, "restart", "queued").0.kind(), "FAILED");
    // The texts: no input holds the joined code or the keep code before the
    // step that gives it.
    let texts = Texts::new();
    assert!(!texts.marker_task().contains(&texts.joined));
    assert!(!read_stop_task().contains(&texts.joined));
    assert!(!REPEAT_TASK.contains(&texts.keep));
    assert!(texts.compact_task().contains(&texts.keep));
    assert!(contains_ci("mark ab12", "MARK AB12"));
    // The keep line is the line of the supervisor.
    assert!(MODERATOR_KEEP_LINE.starts_with("[keep] After your context was compacted"));
}
