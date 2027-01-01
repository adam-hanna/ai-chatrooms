//! `FakeDriver`: a scripted driver with no process (`docs/design.md`,
//! section 9).
//!
//! A test makes a [`FakeProvider`] (a `DriverFactory`) and keeps its
//! [`FakeControl`]. The control gives each member a [`FakeScript`], lets a
//! [`FakeStep::Wait`] continue, simulates a crash, lists each call of the
//! supervisor, and lists each break of the driver contract. No sleep is
//! necessary: a `Wait` step and the control make each interleaving exact.
//!
//! The driver keeps the contract of `drivers/mod.rs`:
//!
//! - `start` and `resume` send `SessionReady` before they return.
//! - `prompt` sends `TurnStarted` before it returns. A task then runs the
//!   steps of the turn and sends `TurnCompleted` one time, or `Exited`.
//! - No event follows `Exited`. No event of a turn follows its `TurnCompleted`,
//!   except the events of the steps after `End` in the script (a late
//!   `ToolResult`, PRD 6.1). Each event goes through one lock that also
//!   guards the end of a turn, so this holds on a multi-thread runtime too.
//! - After `shutdown` returns, the driver sends no event.
//!
//! - [`FakeControl::cli_turn`] runs a turn that the CLI starts by itself
//!   (issue #195): `TurnStarted`, the steps, and `TurnCompleted` with no
//!   input. While it runs, `prompt` returns `DriverError::TurnRunning`, and
//!   its `TurnStarted` is in the channel before that return.
//!
//! # M3 (`docs/design-m3.md`, sections 5.1 and 14)
//!
//! - A [`FakeStep::PermissionRequest`] sends the request and waits for its
//!   answer. `Allow` and `Deny` continue the turn. `DenyAndStop` ends the
//!   turn as `Interrupted`. An answer to a request that is not open returns
//!   `Ok` and changes nothing. When the turn ends with a request still open
//!   (an interrupt, a `DenyAndStop` of another request, or the end of the
//!   steps), the fake sends `PermissionClosed` for it before
//!   `TurnCompleted`. At an exit it sends `PermissionClosed` for each open
//!   request before `Exited`.
//! - The calls that are not turns (`compact`, `set_model`,
//!   `set_permission_preset`, `list_sessions`, `describe_session`) take
//!   their results from [`FakeScript::calls`].
//! - [`FakeControl::calls`] records each answer with its decision, each
//!   `compact` with its keep text, each `interrupt`, each `set_model` with
//!   the model and the effort, and each `set_permission_preset`.
//!   [`FakeControl::launches`] records the `LaunchConfig` of each `start`
//!   and `resume`.
//! - [`FakeControl::set_capabilities`] changes the capabilities of the
//!   provider and of its drivers.
//! - `set_model`, `set_permission_preset` and `compact` while a turn runs
//!   are violations: the supervisor calls them only while no turn runs.
//! - Each call checks its capability ([`Capabilities`]) and returns
//!   `DriverError::Unsupported` when it is off, as a real driver does:
//!   `resume`, `steer`, `interrupt`, `compact` (and its keep text with
//!   `compact_keep`), `answer_permission` (`permission_requests`),
//!   `set_model` (`set_model_live`), `list_sessions` and
//!   `describe_session` (`list_sessions`). Where the design says that the
//!   supervisor checks the capability first, the call is also a violation:
//!   `compact` with `compact` off and a keep text with `compact_keep` off
//!   (section 8.2, 8.3), `list_sessions` with `list_sessions` off (section
//!   9.1). A `PermissionRequest` step with `permission_requests` off is a
//!   script error.
//! - Event steps in [`FakeScript::calls`] that no `compact` can take, and
//!   turn steps there, are script errors (violations) at the start of the
//!   script.
//!
//! # M4 (`docs/design-m4.md`, sections 5.4, 6.3 and 15)
//!
//! - The descriptor has no data facts: [`FakeProvider::entry`] is the
//!   catalog entry of a fake provider. `ProviderOptions::for_fake_providers`
//!   puts it in the catalog of the test.
//! - [`FakeControl::script_credential_states`] scripts the result of each
//!   credential check, and [`FakeControl::credential_envs`] gives the
//!   environment of each check.
//! - [`FakeControl::set_ready_route`] scripts the route of each
//!   `SessionReady`. The fake has no start check of the route: the scripted
//!   route decides, also when it differs from `DriverContext::route`.
//! - [`FakeControl::creates`] gives the environment and the route of the
//!   `DriverContext` of each `create`.
//! - [`FakeScript::steers`] scripts each `steer` (issue 3.1; section 7.3):
//!   [`FakeSteer::Take`] (the running turn takes the input, as Codex and a
//!   Claude steer at a tool boundary do), [`FakeSteer::Hold`] (the CLI holds
//!   the input as its next turn, as Claude does with no later tool
//!   boundary), [`FakeSteer::HoldPastInterrupt`] (as `Hold`, but the held
//!   turn starts also after an interrupt: a late held turn, issue #352),
//!   [`FakeSteer::Cancel`] (`InputsCancelled` at once, as an
//!   error result of Codex), and [`FakeSteer::Fail`] (`steer` returns an
//!   error and writes nothing). `steer` with no running turn, in a turn of
//!   the CLI, or while a steer is held returns `NotSteerable`.
//!   `interrupt` cancels each held input that did not start
//!   (`InputsCancelled` before the `TurnCompleted` of the stopped turn, or
//!   alone after it); a taken input is in the `inputs` of the stopped turn.
//!   While a steer is held, `prompt` returns `TurnRunning`, and `compact`,
//!   `set_model` and `set_permission_preset` are violations.
//!
//! # M5 (`docs/design-m5.md`, section 19.2)
//!
//! - A scripted moderator calls `allow`, `redirect` and `refuse` with
//!   [`FakeStep::Tool`], as each bus tool.
//! - [`FakeStep::DecideEach`] calls one decision tool for each gate item of
//!   the turn input, in the order of the input, so a script needs no `seq`.
//!   The fake finds the gate items with [`gate_items`]: a header line of the
//!   marker of the input that ends with `waits for your decision` (and
//!   `, second time`). Only the moderator gets such a header.
//! - [`FakeControl::set_decision`]: the default decision of a member whose
//!   turn has no `DecideEach` step. The fake adds the decision calls before
//!   the `End` step of the turn (at the end when it has none), and leaves
//!   out each item that a `Tool` step of the turn decides. A turn input with
//!   no gate item gets no call. A member with no `set_decision` allows each
//!   gate item ([`FakeDecision::Allow`]), so a test of another subject does
//!   not script the gate (`docs/design-m5.md`, section 19.2).
//!
//! A break of the contract by the supervisor is a **violation**: `prompt`
//! while a turn of a prompt runs (it also panics, as design 9 says), a call after a call
//! returned `DriverError::Exited`, a call after `shutdown`, and a call other
//! than `shutdown` after the future of an earlier call was dropped. A call
//! after the exit and before the supervisor can read `Exited` is correct: it
//! gets `DriverError::Exited` and is no violation. [`FakeControl::violations`]
//! lists them, so that a test sees a panic in a task that it does not join.
//!
//! # Scripts and member IDs
//!
//! The hub makes the member IDs in `create_room` and the supervisor starts the
//! actors at once, so a test cannot always give a script by member ID before
//! the member starts. Three ways work:
//!
//! 1. One `FakeProvider` for each agent, with [`FakeControl::default_script`].
//! 2. [`FakeControl::script_for_text`]: the member whose instruction text (the
//!    protocol card, the brief and the agent prompt) holds a text, for example
//!    a unique agent prompt, takes the script at its first start or resume.
//!    The blocks of the other agents in the card (M5) do not count.
//! 3. [`FakeControl::script`] by member ID, when the test makes the room before
//!    the supervisor runs.
//!
//! This module is public and is not behind `cfg(test)`, because integration
//! tests use it.

use std::collections::{HashMap, VecDeque};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError, Weak};
use std::thread::{self, ThreadId};
use std::time::Duration;

use async_trait::async_trait;
use serde_json::json;
use tokio::sync::{Notify, mpsc, oneshot};
use tokio::task::AbortHandle;

use super::{
    AgentDriver, BusUrl, Capabilities, CompactionCause, CredentialState, Decision, DriverContext,
    DriverError, DriverEvent, DriverFactory, DriverResult, ErrorKind, LaunchConfig, ModelInfo,
    ModelList, PermissionRequest, PlanStep, ProviderDescriptor, SessionSummary, ShellRequest,
    StartCheck, StopReason, TurnInput,
};
use crate::bus_mcp::{SERVER_NAME, ToolOutcome};
use crate::catalog::ProviderEntry;
use crate::cli_env::AgentEnv;
use crate::model::{
    Effort, InputId, MemberId, MessageKind, PermissionId, PermissionPreset, ProjectFile,
    ProviderId, Route, Seq, SessionId, TurnId,
};
use crate::process::ProcessSpawner;
use crate::state::{CoreToken, WeakCoreToken};

/// New (#431): the one `PeerProcess` of the test process, sealed at once
/// with nothing learned, so that only the test process itself passes the
/// peer check of the bus (`docs/design-agent-identity.md`, section 7.2). One
/// value for each test binary, so that each bind of it is the same `Arc` and
/// a second bind of a slot changes nothing.
#[cfg(any(test, feature = "test-support"))]
pub fn test_process_peer() -> Arc<super::PeerProcess> {
    static ONE: std::sync::OnceLock<Arc<super::PeerProcess>> = std::sync::OnceLock::new();
    Arc::clone(ONE.get_or_init(|| {
        let process = super::PeerProcess::own_process();
        process.seal();
        process
    }))
}

/// New (#431): binds the token of `url` to the test process
/// ([`test_process_peer`]). The `FakeDriver` calls it at each `start` and
/// `resume`. A test that calls the bus over HTTP with a token from `issue`
/// calls it too.
///
/// # Errors
///
/// `DriverError::Protocol` when the slot holds another live process.
#[cfg(any(test, feature = "test-support"))]
pub fn bind_test_process(url: &BusUrl) -> DriverResult<()> {
    url.peer().bind(test_process_peer())
}

/// The one model of the fake driver. `start` and `resume` refuse any other
/// model with `DriverError::InvalidConfig`, as a real driver does for a model
/// that is not in `list_models`.
pub const FAKE_MODEL: &str = "fake-model";

/// What `start` does.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum FakeStart {
    /// Sends `SessionReady` with this route and returns a new session ID.
    Ok { route: Route },
    /// Returns `DriverError::LoginNeeded`.
    LoginNeeded,
    /// Returns `DriverError::StartCheck` with this check.
    StartCheck(StartCheck),
    /// Never returns. The supervisor must drop the future (its time limit).
    Hang,
}

/// What `resume` does.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum FakeResume {
    /// Sends `SessionReady` and returns. The route is the route of
    /// `FakeStart::Ok`, else `Subscription`.
    Ok,
    /// Returns `DriverError::UnknownSession`.
    UnknownSession,
    /// Returns `DriverError::Protocol`.
    Fail,
    /// Returns `DriverError::SessionBusy`: another process of the CLI holds
    /// the session (#308). Sends no event.
    SessionBusy,
    /// The process exits during the resume: sends `Exited` and returns
    /// `DriverError::Exited`.
    Exited(Option<i32>),
}

/// The script of one member.
#[derive(Debug, Clone, PartialEq)]
pub struct FakeScript {
    /// What each `start` does after `starts` is used up.
    pub start: FakeStart,
    /// Used in order, one for each `start`, before `start`.
    pub starts: Vec<FakeStart>,
    /// What each `resume` does after `resumes` is used up.
    pub resume: FakeResume,
    /// Used in order, one for each `resume`, before `resume`.
    pub resumes: Vec<FakeResume>,
    /// `start` and `resume` send this many recoverable `Error` events before
    /// `SessionReady`. With more than the capacity of the event channel (256),
    /// a supervisor that does not read events while the call is pending
    /// blocks (`docs/design.md`, section 2.2).
    pub errors_before_ready: usize,
    /// The first prompt after a successful `start` runs this turn.
    pub first_turn: FakeTurn,
    /// Used in order, one for each later prompt. The order continues over a
    /// new driver of the same member (after `Exited`).
    pub turns: Vec<FakeTurn>,
    /// Used when `turns` is used up.
    pub then: FakeTurn,
    /// M3: the results of the calls that are not turns. Each call takes the
    /// first step of its own kind from the list: `compact` a
    /// [`FakeStep::CompactResult`], `set_model` a
    /// [`FakeStep::SetModelResult`], `set_permission_preset` a
    /// [`FakeStep::SetPresetResult`], `list_sessions` a
    /// [`FakeStep::Sessions`], `describe_session` a [`FakeStep::Describe`].
    /// `compact` also takes the event steps (`Compacted`, `Usage`, `Event`)
    /// directly before its `CompactResult`, and sends them before it
    /// returns. A call with no step of its kind left gives the default:
    /// `compact` sends `Compacted { Requested }` and returns `Ok`,
    /// `set_model` and `set_permission_preset` return `Ok`, `list_sessions`
    /// returns no session, `describe_session` returns
    /// `DriverError::UnknownSession`. The order continues over a new driver
    /// of the same member.
    pub calls: Vec<FakeStep>,
    /// M4: used in order, one for each `steer` that reaches a running turn
    /// of a prompt. The order continues over a new driver of the same
    /// member.
    pub steers: Vec<FakeSteer>,
    /// M4: what each `steer` does when `steers` is used up.
    pub steer: FakeSteer,
}

/// M4: what the fake does with one `steer` (`docs/design-m4.md`, sections
/// 7.3 and 15). The design calls these the steps `TakeSteer`, `HoldSteer`,
/// `CancelSteer` and `SteerResult`.
#[derive(Debug, Clone, PartialEq)]
pub enum FakeSteer {
    /// The running turn takes the input: its `TurnCompleted` lists it, also
    /// when an interrupt stops it (the input started).
    Take,
    /// The CLI holds the input as its next turn (Claude, row 15 of 7.6): the
    /// running turn ends with no such input, then a new turn with a new ID
    /// starts, runs `steps`, and lists the held input. With `gate`, the new
    /// turn waits for [`FakeControl::release`] of that gate before its
    /// `TurnStarted` (a CLI that does not start it: rows 21 and 22). An
    /// interrupt before that start cancels the input (`InputsCancelled`).
    /// Two held inputs share one turn, with the steps of the first.
    Hold {
        gate: Option<String>,
        steps: Vec<FakeStep>,
    },
    /// As [`FakeSteer::Hold`], but the held turn starts after the interrupt
    /// (issue #352): an interrupt after the end of the running turn does not
    /// cancel the held input. The new turn still waits for `gate`, then
    /// starts and runs `steps` (a CLI that started the input before it read
    /// the interrupt: rows 21 and 16 of section 7.6, a "late held turn"). An
    /// interrupt while the running turn still runs cancels it, as `Hold`.
    HoldPastInterrupt {
        gate: Option<String>,
        steps: Vec<FakeStep>,
    },
    /// The CLI refuses the input after the write: `InputsCancelled` at once
    /// (an error result of Codex).
    Cancel,
    /// `steer` returns this error. `Exited` and `Timeout` also end the
    /// process (`Exited`), as the drivers do.
    Fail(FakeSteerError),
}

/// M4: an error of [`FakeSteer::Fail`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FakeSteerError {
    /// `DriverError::NotSteerable`: nothing was written.
    NotSteerable,
    /// `DriverError::Protocol`.
    Protocol,
    /// `DriverError::Timeout`: the line waits in the write queue; the
    /// driver stops the process (`Exited`).
    Timeout,
    /// `DriverError::Exited`: the write failed; the process exits.
    Exited,
}

impl Default for FakeScript {
    /// Starts on the subscription route, resumes, and completes each turn
    /// with no other step.
    fn default() -> Self {
        Self {
            start: FakeStart::Ok {
                route: Route::Subscription,
            },
            starts: Vec::new(),
            resume: FakeResume::Ok,
            resumes: Vec::new(),
            errors_before_ready: 0,
            first_turn: FakeTurn::default(),
            turns: Vec::new(),
            then: FakeTurn::default(),
            calls: Vec::new(),
            steers: Vec::new(),
            steer: FakeSteer::Take,
        }
    }
}

/// One turn.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct FakeTurn {
    pub steps: Vec<FakeStep>,
    /// `prompt` sends this many `TextDelta` events after `TurnStarted` and
    /// before it returns. With more than 256, a supervisor that does not read
    /// events while `prompt` is pending blocks. Each event of the driver goes
    /// out under one lock, so `interrupt` and `shutdown` then block too: a
    /// test that hangs in these calls has a supervisor that does not read
    /// its events.
    pub deltas_before_return: usize,
    /// `prompt` returns `DriverError::Protocol` and starts no turn
    /// (`docs/design.md`, section 7, "`prompt` returns an error").
    pub reject: bool,
}

impl FakeTurn {
    /// A turn with these steps.
    pub fn new(steps: Vec<FakeStep>) -> Self {
        Self {
            steps,
            ..Self::default()
        }
    }

    /// A prompt that fails.
    pub fn rejected() -> Self {
        Self {
            reject: true,
            ..Self::default()
        }
    }
}

/// One step of a turn.
#[derive(Debug, Clone, PartialEq)]
pub enum FakeStep {
    /// Sends `TextDelta`.
    Text(String),
    /// #490: sends `ThinkingDelta`.
    Thinking { text: String, new_part: bool },
    /// #459, issue 5 (b): sends `Plan`, the whole plan of the agent.
    Plan {
        explanation: Option<String>,
        steps: Vec<PlanStep>,
    },
    /// #459, issue 5 (c): sends `SubagentText`: text of the subagent that
    /// the tool call `parent` started.
    SubagentText { parent: String, text: String },
    /// Calls the bus tool `send` through the [`FakeBus`], with `ToolCall` and
    /// `ToolResult` events. The tool call ID is `<turn id>-<step index>`.
    Send {
        to: Vec<String>,
        body: String,
        kind: Option<MessageKind>,
    },
    /// Calls a different bus tool.
    Tool {
        tool: String,
        args: serde_json::Value,
    },
    /// Sends `Usage`.
    Usage {
        context_tokens: u64,
        context_window: Option<u64>,
        input: u64,
        output: u64,
    },
    /// Sends this event as it is, for example a `ToolCall` with an ID of the
    /// test, or a `Compacted { cause: Provider }`. It is the only kind of step
    /// that runs after `End`.
    Event(DriverEvent),
    /// Waits for [`FakeControl::release`] with this gate.
    Wait(String),
    /// Sends `DriverEvent::Error`.
    Error {
        message: String,
        kind: ErrorKind,
        recoverable: bool,
    },
    /// The process exits in the turn: `Exited` and no `TurnCompleted`.
    Exit(Option<i32>),
    /// M5 (`docs/design-m5.md`, section 18): the app stops the process in
    /// the turn for a cause in another member. As [`FakeStep::Exit`], but
    /// the last event is `StoppedByApp` and not `Exited`.
    StoppedByApp,
    /// Ends the turn with this stop reason. A turn with no `End` step ends
    /// with `Completed`. Each `Event` step after `End` sends its event after
    /// `TurnCompleted`, for example a late `ToolResult` (PRD 6.1). Another
    /// kind of step after `End` is a script error: it is a violation, and it
    /// does not run.
    End(StopReason),
    /// M3. Sends `PermissionRequest` and waits for its answer: `Allow` and
    /// `Deny` continue the turn, `DenyAndStop` ends it as `Interrupted`. An
    /// `Event` step with a `PermissionRequest` sends a request that the
    /// turn does not wait for (for two open requests, or a request that a
    /// `PermissionClosed` step ends). The fake counts it as open too.
    PermissionRequest {
        id: PermissionId,
        tool: String,
        input: serde_json::Value,
        key: String,
        note: Option<String>,
        /// #499: the shell facts of a command request.
        shell: Option<ShellRequest>,
    },
    /// M3. Sends `PermissionClosed`: the request ends with no answer (for
    /// example its tool call ended, or the CLI cancelled it).
    PermissionClosed(PermissionId),
    /// M3. Sends `Compacted`. In a turn or in [`FakeControl::send_event`]: a
    /// compaction of the provider. In [`FakeScript::calls`], before a
    /// `CompactResult`: the confirmation of `compact`.
    Compacted {
        cause: CompactionCause,
        before: Option<u64>,
    },
    /// M3. The result of one `compact` ([`FakeScript::calls`]).
    CompactResult(Result<(), FakeFailure>),
    /// M3. The result of one `set_model` ([`FakeScript::calls`]).
    SetModelResult(Result<(), FakeFailure>),
    /// M3. The result of one `set_permission_preset`
    /// ([`FakeScript::calls`]), for example
    /// `Err(FakeFailure::RestartNeeded)`.
    SetPresetResult(Result<(), FakeFailure>),
    /// M3. The sessions of one `list_sessions` ([`FakeScript::calls`]). The
    /// call gives the sessions whose `cwd` is its `cwd`, newest first, at
    /// most 50 (`docs/design-m3.md`, section 5.1).
    Sessions(Vec<SessionSummary>),
    /// M3. The result of one `describe_session` ([`FakeScript::calls`]).
    Describe(Result<SessionSummary, FakeFailure>),
    /// M5 (`docs/design-m5.md`, section 19.2). For each gate item of the
    /// turn input, in its order, calls one decision tool with this
    /// decision, as a [`FakeStep::Tool`] step: `allow`, `redirect` or
    /// `refuse`. [`FakeDecision::Nothing`] calls none. A turn input with no
    /// gate item calls none. The tool call IDs of the later steps of the
    /// turn count the added calls.
    DecideEach(FakeDecision),
}

/// M5: one gate decision of a fake moderator (`docs/design-m5.md`, section
/// 19.2), for [`FakeStep::DecideEach`] and [`FakeControl::set_decision`].
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub enum FakeDecision {
    /// `allow(seq)`. The default of each member.
    #[default]
    Allow,
    /// `redirect(seq, to, reason)`.
    Redirect { to: Vec<String>, reason: String },
    /// `refuse(seq, reason)`.
    Refuse { reason: String },
    /// No call: the gate item stays undecided.
    Nothing,
}

impl FakeDecision {
    /// The bus tool and its arguments for the gate item `seq`. `None` for
    /// [`Self::Nothing`].
    fn tool_step(&self, seq: Seq) -> Option<FakeStep> {
        let (tool, args) = match self {
            Self::Allow => ("allow", json!({ "seq": seq })),
            Self::Redirect { to, reason } => (
                "redirect",
                json!({ "seq": seq, "to": to, "reason": reason }),
            ),
            Self::Refuse { reason } => ("refuse", json!({ "seq": seq, "reason": reason })),
            Self::Nothing => return None,
        };
        Some(FakeStep::Tool {
            tool: tool.to_owned(),
            args,
        })
    }
}

/// M5: the names of the decision tools of the moderator
/// (`docs/design-m5.md`, section 7.2).
const DECISION_TOOLS: [&str; 3] = ["allow", "redirect", "refuse"];

/// M5 (issue 1.3): the instruction text with no block of the roster of the
/// card (`docs/design-m5.md`, section 11.1). Each card holds the prompt of
/// each other agent, so [`FakeControl::script_for_text`] matches a text only
/// in the own part of the card, the brief and the agent prompt. The card
/// marker grows past each text of the card, so the last end line with the
/// marker is the end of the last block.
fn without_member_blocks(instructions: &str) -> std::borrow::Cow<'_, str> {
    const START: &str = "The other agents of the room:\n";
    let Some(start) = instructions.find(START) else {
        return instructions.into();
    };
    let Some((_, rest)) = instructions[start..].split_once("where C is ") else {
        return instructions.into();
    };
    let marker: String = rest
        .chars()
        .take_while(|c| c.is_ascii_hexdigit() && !c.is_ascii_uppercase())
        .collect();
    let end_line = format!("<<<{marker} end member>>>");
    match instructions.rfind(end_line.as_str()) {
        Some(end) if !marker.is_empty() && end > start => format!(
            "{}{}",
            &instructions[..start],
            &instructions[end + end_line.len()..]
        )
        .into(),
        _ => instructions.into(),
    }
}

/// M5: the `seq` of each gate item of a turn input, in the order of the
/// input (`docs/design-m5.md`, section 11.3). A gate item has a header line
/// `<<<M #<seq> from ..., waits for your decision>>>`, or with
/// `, second time` at the end, where `M` is the marker of the first line
/// `[marker M] ...`. A body cannot hold the marker (PRD 7.4), so each line
/// that starts with `<<<M #` is a header that the renderer wrote. The header
/// text alone decides: names in a header are `[a-z0-9-]` and cannot hold
/// the text. An input with no marker line has no gate item.
pub fn gate_items(text: &str) -> Vec<Seq> {
    let Some(marker) = text
        .lines()
        .next()
        .and_then(|first| first.strip_prefix("[marker "))
        .and_then(|rest| rest.split_once(']'))
        .map(|(marker, _)| marker)
        .filter(|marker| !marker.is_empty())
    else {
        return Vec::new();
    };
    let start = format!("<<<{marker} #");
    text.lines()
        .filter_map(|line| line.strip_prefix(start.as_str()))
        .filter(|header| {
            header.ends_with(", waits for your decision>>>")
                || header.ends_with(", waits for your decision, second time>>>")
        })
        .filter_map(|header| {
            let digits: String = header.chars().take_while(char::is_ascii_digit).collect();
            digits.parse::<Seq>().ok()
        })
        .collect()
}

/// M5: the steps of a turn with the gate decisions of its input
/// (`docs/design-m5.md`, section 19.2). Each [`FakeStep::DecideEach`]
/// becomes one decision call for each gate item. With no such step, the
/// calls of `default` for each gate item that no `Tool` step of the turn
/// decides go before the first `End` step, or at the end.
fn with_gate_decisions(steps: Vec<FakeStep>, input: &str, default: &FakeDecision) -> Vec<FakeStep> {
    let items = gate_items(input);
    if steps
        .iter()
        .any(|step| matches!(step, FakeStep::DecideEach(_)))
    {
        return steps
            .into_iter()
            .flat_map(|step| match step {
                FakeStep::DecideEach(decision) => items
                    .iter()
                    .filter_map(|seq| decision.tool_step(*seq))
                    .collect(),
                other => vec![other],
            })
            .collect();
    }
    if items.is_empty() {
        return steps;
    }
    let scripted: Vec<Seq> = steps
        .iter()
        .filter_map(|step| match step {
            FakeStep::Tool { tool, args } if DECISION_TOOLS.contains(&tool.as_str()) => {
                args.get("seq").and_then(serde_json::Value::as_i64)
            }
            _ => None,
        })
        .collect();
    let calls: Vec<FakeStep> = items
        .iter()
        .filter(|seq| !scripted.contains(seq))
        .filter_map(|seq| default.tool_step(*seq))
        .collect();
    let at = steps
        .iter()
        .position(|step| matches!(step, FakeStep::End(_)))
        .unwrap_or(steps.len());
    let mut steps = steps;
    steps.splice(at..at, calls);
    steps
}

impl FakeStep {
    /// The kind of call that takes this step from [`FakeScript::calls`].
    fn call_kind(&self) -> Option<CallKind> {
        match self {
            Self::CompactResult(_) => Some(CallKind::Compact),
            Self::SetModelResult(_) => Some(CallKind::SetModel),
            Self::SetPresetResult(_) => Some(CallKind::SetPreset),
            Self::Sessions(_) => Some(CallKind::Sessions),
            Self::Describe(_) => Some(CallKind::Describe),
            _ => None,
        }
    }

    /// An event step that `compact` sends before it returns.
    fn is_compact_event(&self) -> bool {
        matches!(
            self,
            Self::Compacted { .. } | Self::Usage { .. } | Self::Event(_)
        )
    }
}

/// The steps of [`FakeScript::calls`] that no call can take: a turn step,
/// and an event step that is not directly before a `CompactResult` (with
/// only event steps between them).
fn call_script_errors(calls: &[FakeStep]) -> Vec<String> {
    let mut errors = Vec::new();
    let mut events: Vec<usize> = Vec::new();
    let stray = |events: &mut Vec<usize>, errors: &mut Vec<String>| {
        for index in events.drain(..) {
            errors.push(format!(
                "script error: calls step {index} is an event step that no compact takes; put it directly before a CompactResult"
            ));
        }
    };
    for (index, step) in calls.iter().enumerate() {
        match step.call_kind() {
            Some(CallKind::Compact) => events.clear(),
            Some(_) => stray(&mut events, &mut errors),
            None if step.is_compact_event() => events.push(index),
            None => {
                stray(&mut events, &mut errors);
                errors.push(format!(
                    "script error: calls step {index} ({step:?}) is a turn step; put it in a turn"
                ));
            }
        }
    }
    stray(&mut events, &mut errors);
    errors
}

/// The kind of a call that is not a turn.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum CallKind {
    Compact,
    SetModel,
    SetPreset,
    Sessions,
    Describe,
}

/// A failure of a call that is not a turn, in a script. It is not a
/// [`DriverError`], because that type is not `Clone`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FakeFailure {
    /// `DriverError::Unsupported`.
    Unsupported,
    /// `DriverError::RestartNeeded`: the supervisor resumes the session in
    /// a new process (`docs/design-m3.md`, section 10.1).
    RestartNeeded,
    /// `DriverError::UnknownSession`.
    UnknownSession,
    /// `DriverError::Protocol`.
    Protocol,
    /// `DriverError::Timeout`.
    Timeout,
}

impl FakeFailure {
    /// The error of the call `what`. `detail` is the session ID of
    /// `UnknownSession`.
    fn error(self, what: &'static str, detail: &str) -> DriverError {
        match self {
            Self::Unsupported => DriverError::Unsupported(what),
            Self::RestartNeeded => DriverError::RestartNeeded(what),
            Self::UnknownSession => DriverError::UnknownSession(detail.to_owned()),
            Self::Protocol => DriverError::Protocol(format!("the fake {what} failed")),
            Self::Timeout => DriverError::Timeout(Duration::from_secs(2)),
        }
    }
}

/// The bus that a fake agent calls. A test can give a fake bus, the tool
/// logic of the real bus, or an MCP client over HTTP.
///
/// The fake makes the first poll of a call under its start lock (see
/// `Drop`). A bus must not drop or shut down the driver in that first poll.
/// `FakeControl::exit` and `FakeControl::release` from a bus are safe.
#[async_trait]
pub trait FakeBus: Send + Sync {
    async fn call(&self, url: &BusUrl, tool: &str, args: serde_json::Value) -> ToolOutcome;
}

/// One call of the supervisor to a fake driver.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum FakeCall {
    Start,
    Resume(SessionId),
    /// The text of the turn input.
    Prompt(String),
    Steer(String),
    Interrupt,
    /// The keep text.
    Compact(Option<String>),
    ListModels,
    /// The `cwd` of the call.
    ListSessions(PathBuf),
    /// M3: each answer, also `DenyAndStop`, with its decision.
    AnswerPermission(PermissionId, Decision),
    /// M3: the model and the effort. `None` is the default of the CLI.
    SetModel(Option<String>, Option<Effort>),
    SetPermissionPreset(PermissionPreset),
    Shutdown,
    /// M3 (`docs/design-m3.md`, section 5.1).
    DescribeSession(SessionId),
}

/// The factory of fake drivers, for one fake provider.
pub struct FakeProvider {
    descriptor: ProviderDescriptor,
    shared: Arc<Shared>,
}

/// The control of a [`FakeProvider`] and of each driver that it made.
#[derive(Clone)]
pub struct FakeControl {
    shared: Arc<Shared>,
}

/// Issue #370: the files of a repository that the fake CLI "loads only when
/// the repository is trusted", for the tests of the trust scan.
pub const FAKE_PROJECT_FILES: &[ProjectFile] = &[
    ProjectFile::settings(".fake/settings.json"),
    ProjectFile::instructions("FAKE.md"),
];

impl FakeProvider {
    /// A fake provider with the ID `id` and the default descriptor.
    pub fn new(id: &str) -> (Arc<Self>, FakeControl) {
        Self::with_descriptor(ProviderDescriptor {
            id: ProviderId::from(id),
            version_args: &["--version"],
            help_args: &["--help"],
            required_flags: &[],
            undeclared_flags: &[],
            route_variables: &["AICHATROOMS_FAKE_API_KEY"],
            key_variables: &[],
            project_files: FAKE_PROJECT_FILES,
        })
    }

    /// The catalog entry of a fake provider (`docs/design-m4.md`, section
    /// 5.2): the names and the login command of the fake CLI, no tested
    /// version, no fallback model and no text.
    pub fn entry() -> ProviderEntry {
        ProviderEntry {
            display_name: "Fake".to_owned(),
            executable_name: "aichatrooms-fake-cli".to_owned(),
            login_command: "aichatrooms-fake-cli login".to_owned(),
            tested_versions: Vec::new(),
            fallback_models: Vec::new(),
            texts: Default::default(),
            moderator_default: None,
            remote_note: None,
        }
    }

    /// A fake provider with this descriptor, for tests of `cli_env` that need
    /// other flags or another executable name.
    pub fn with_descriptor(descriptor: ProviderDescriptor) -> (Arc<Self>, FakeControl) {
        let shared = Arc::new(Shared::default());
        let provider = Arc::new(Self {
            descriptor,
            shared: Arc::clone(&shared),
        });
        (provider, FakeControl { shared })
    }
}

impl FakeControl {
    /// Gives the member this script. It replaces the script that the member
    /// has, and the progress of that script.
    pub fn script(&self, member: &MemberId, script: FakeScript) {
        let mut state = self.shared.lock();
        let run = state.start_script(member, script);
        state.member(member).script = Some(run);
    }

    /// The first member with no script whose instruction text holds `text`
    /// takes this script at its first `start` or `resume`. Use a text that
    /// only one agent has, for example its prompt.
    pub fn script_for_text(&self, text: &str, script: FakeScript) {
        self.shared
            .lock()
            .text_scripts
            .push((text.to_owned(), script));
    }

    /// The script of each member with no other script. A member takes a copy
    /// at its first `start` or `resume`.
    pub fn default_script(&self, script: FakeScript) {
        self.shared.lock().default_script = script;
    }

    /// M5 (`docs/design-m5.md`, section 19.2): the decision that the member
    /// gives each gate item of a turn with no [`FakeStep::DecideEach`] step,
    /// from its next prompt on. With no call, the member allows each gate
    /// item ([`FakeDecision::Allow`]).
    pub fn set_decision(&self, member: &MemberId, decision: FakeDecision) {
        self.shared.lock().member(member).decision = Some(decision);
    }

    /// The result of `credential_state` from now on. The default is
    /// `Subscription`.
    pub fn set_credential_state(&self, state: CredentialState) {
        self.shared.lock().credential = state;
    }

    /// M4: the results of the next credential checks, one for each check, in
    /// order. When the list is used up, the checks give the state of
    /// [`Self::set_credential_state`]. A new list replaces the rest of the
    /// old one.
    pub fn script_credential_states(&self, states: Vec<CredentialState>) {
        self.shared.lock().credential_script = states.into();
    }

    /// M4: the environment of each credential check so far, in order.
    pub fn credential_envs(&self) -> Vec<AgentEnv> {
        self.shared.lock().credential_envs.clone()
    }

    /// M4: the route of each `SessionReady` from now on, for each driver of
    /// the provider. `None`: the route of the script (`FakeStart::Ok`). The
    /// fake does not compare it with `DriverContext::route`.
    pub fn set_ready_route(&self, route: Option<Route>) {
        self.shared.lock().ready_route = route;
    }

    /// M4: the environment and the route of the `DriverContext` of each
    /// `create` for the member, in order.
    pub fn creates(&self, member: &MemberId) -> Vec<FakeCreate> {
        self.shared
            .lock()
            .members
            .get(member)
            .map(|fake| fake.creates.clone())
            .unwrap_or_default()
    }

    /// The capabilities of the provider and of each of its drivers from
    /// now on. The default has each M3 capability and `steer`.
    pub fn set_capabilities(&self, capabilities: Capabilities) {
        self.shared.lock().capabilities = capabilities;
    }

    /// The requests of the member that wait for an answer, in the order of
    /// their requests.
    pub fn open_permissions(&self, member: &MemberId) -> Vec<PermissionId> {
        let live = self
            .shared
            .lock()
            .members
            .get(member)
            .and_then(|fake| fake.live.upgrade());
        live.map(|live| {
            live.lock()
                .permissions
                .iter()
                .map(|open| open.id.clone())
                .collect()
        })
        .unwrap_or_default()
    }

    /// Sends one event from the live driver of the member, in a turn or
    /// not, for example a `Compacted { cause: Provider }` while the member
    /// is idle (`docs/design-m3.md`, section 8.4). Returns `false` when the
    /// member has no live driver. A `PermissionRequest` or a
    /// `PermissionClosed` here is a script error (a violation), and it is not
    /// sent: a request comes only while its turn runs (section 5.1). Use the
    /// steps of a turn for them.
    pub async fn send_event(&self, member: &MemberId, event: DriverEvent) -> bool {
        if matches!(
            event,
            DriverEvent::PermissionRequest(_) | DriverEvent::PermissionClosed { .. }
        ) {
            self.shared.violation(
                member,
                "script error: send_event with a permission event; use the steps of a turn"
                    .to_owned(),
            );
            return false;
        }
        let live = self
            .shared
            .lock()
            .members
            .get(member)
            .and_then(|fake| fake.live.upgrade());
        match live {
            Some(live) => live.send(SendGate::Driver, event).await,
            None => false,
        }
    }

    /// The bus that `Send` and `Tool` steps call.
    pub fn bus(&self, bus: Arc<dyn FakeBus>) {
        self.shared.lock().bus = Some(bus);
    }

    /// Each call to the drivers of the member, in order.
    pub fn calls(&self, member: &MemberId) -> Vec<FakeCall> {
        self.shared
            .lock()
            .members
            .get(member)
            .map(|fake| fake.calls.clone())
            .unwrap_or_default()
    }

    /// The members that made a driver, in the order of their first `create`.
    pub fn members(&self) -> Vec<MemberId> {
        self.shared.lock().order.clone()
    }

    /// The `LaunchConfig` of each `start` and `resume` of the member, in
    /// order.
    pub fn launches(&self, member: &MemberId) -> Vec<LaunchConfig> {
        self.shared
            .lock()
            .members
            .get(member)
            .map(|fake| fake.launches.clone())
            .unwrap_or_default()
    }

    /// Each break of the driver contract so far, as a text that names the
    /// member. A test checks that the list is empty at its end.
    pub fn violations(&self) -> Vec<String> {
        self.shared.lock().violations.clone()
    }

    /// The count of tasks of the drivers of this provider that run now: the
    /// turn tasks, and the tasks that send `Exited` for [`Self::exit`]. A
    /// dropped driver aborts its turn task, so the count goes to 0 when no
    /// driver of a member lives.
    pub fn live_tasks(&self) -> usize {
        self.shared.tasks.load(Ordering::SeqCst)
    }

    /// Each task of a driver of this provider holds a token of the core of
    /// `token`, so that `Core::abort` of that core also waits for them. A weak
    /// token does not keep the core alive: a task gets a token while the core
    /// runs. Use `core.weak_token()` (also for a core from
    /// `Core::start_with`), or `parts.token().downgrade()`. Give it before the
    /// first driver starts a turn.
    pub fn hold_core_token(&self, token: WeakCoreToken) {
        *self
            .shared
            .core_token
            .lock()
            .unwrap_or_else(PoisonError::into_inner) = Some(token);
    }

    /// Lets one `Wait` step with this gate continue. A release before the
    /// `Wait` is kept: the next `Wait` with this gate then does not stop.
    pub fn release(&self, gate: &str) {
        *self
            .shared
            .lock()
            .permits
            .entry(gate.to_owned())
            .or_default() += 1;
        self.shared.notify.notify_waiters();
    }

    /// Simulates a crash of the process of the member: the running turn
    /// stops with no `TurnCompleted`, and the driver sends `Exited`. Returns
    /// `false` when the member has no live driver (no driver, or its driver
    /// already exited or was shut down). Call it in a tokio runtime.
    pub fn exit(&self, member: &MemberId, code: Option<i32>) -> bool {
        let live = self
            .shared
            .lock()
            .members
            .get(member)
            .and_then(|fake| fake.live.upgrade());
        live.is_some_and(|live| live.exit_from_outside(code, TaskGuard::new(&self.shared)))
    }

    /// Simulates a turn that the CLI starts by itself, with no input of the
    /// supervisor (issue #195), for example when a background task of the
    /// agent ends. A task of the driver sends `TurnStarted`, runs the steps of
    /// `turn` (also bus calls, with the bus URL of the last launch), and
    /// sends `TurnCompleted` with no input, or `Exited` for an `Exit` step.
    /// The start of the turn and its `TurnStarted` are one step: when no turn
    /// runs then, the turn starts, else nothing occurs. While the turn runs,
    /// `prompt` returns `DriverError::TurnRunning` (design 2.2). Returns when
    /// `TurnStarted` is in the event channel: `true`. Returns `false` when the
    /// member has no live driver, or a turn runs.
    pub async fn cli_turn(&self, member: &MemberId, turn: FakeTurn) -> bool {
        let live = self
            .shared
            .lock()
            .members
            .get(member)
            .and_then(|fake| fake.live.upgrade());
        let Some(live) = live.filter(|live| live.lock().alive()) else {
            return false;
        };
        let Ok(runtime) = tokio::runtime::Handle::try_current() else {
            tracing::warn!("FakeControl::cli_turn with no tokio runtime: no turn");
            return false;
        };
        let guard = TaskGuard::new(&self.shared);
        let (handle_tx, handle_rx) = tokio::sync::oneshot::channel::<AbortHandle>();
        let (started_tx, started_rx) = tokio::sync::oneshot::channel();
        let run = cli_turn_task(
            handle_rx,
            started_tx,
            Arc::clone(&self.shared),
            Arc::clone(&live),
            member.clone(),
            turn.steps,
        );
        let task = runtime.spawn(async move {
            let _guard = guard;
            run.await;
        });
        live.lock().keep(task.abort_handle());
        let _ = handle_tx.send(task.abort_handle());
        started_rx.await.unwrap_or(false)
    }
}

/// The task of [`FakeControl::cli_turn`]. It waits for its own abort handle,
/// so that an exit can stop it, then starts the turn and sends `TurnStarted`
/// in one step, then runs the steps as a turn of `prompt` does.
async fn cli_turn_task(
    handle: tokio::sync::oneshot::Receiver<AbortHandle>,
    started_tx: tokio::sync::oneshot::Sender<bool>,
    shared: Arc<Shared>,
    live: Arc<Live>,
    member: MemberId,
    steps: Vec<FakeStep>,
) {
    let Ok(handle) = handle.await else {
        return;
    };
    let turn_id = TurnId::new_v7();
    let started = live
        .send_with(|state| {
            // M4: a held steer is the next turn of the CLI.
            if !state.alive() || state.turn.is_some() || !state.held_waiting.is_empty() {
                return None;
            }
            state.turn = Some(RunningTurn {
                id: turn_id.clone(),
                inputs: Vec::new(),
                task: Some(handle),
                cli: true,
                held: Vec::new(),
            });
            Some(DriverEvent::TurnStarted {
                turn_id: turn_id.clone(),
            })
        })
        .await;
    let _ = started_tx.send(started);
    if !started {
        tracing::debug!(%member, "FakeControl::cli_turn: a turn runs or the driver ended; no turn");
        return;
    }
    let bus_url = live
        .bus_url
        .lock()
        .unwrap_or_else(PoisonError::into_inner)
        .clone();
    let (go, wait_for_go) = tokio::sync::oneshot::channel();
    let _ = go.send(());
    run_turn(wait_for_go, shared, live, member, bus_url, turn_id, steps).await;
}

#[async_trait]
impl DriverFactory for FakeProvider {
    fn descriptor(&self) -> &ProviderDescriptor {
        &self.descriptor
    }

    fn capabilities(&self) -> Capabilities {
        self.shared.lock().capabilities.clone()
    }

    async fn credential_state(
        &self,
        _executable: &Path,
        env: &AgentEnv,
        _spawner: &dyn ProcessSpawner,
    ) -> CredentialState {
        let mut state = self.shared.lock();
        state.credential_envs.push(env.clone());
        match state.credential_script.pop_front() {
            Some(scripted) => scripted,
            None => state.credential,
        }
    }

    async fn create(&self, ctx: DriverContext) -> DriverResult<Box<dyn AgentDriver>> {
        let live = Arc::new(Live {
            events: ctx.events,
            state: Mutex::new(LiveState::default()),
            start_lock: Mutex::new(()),
            start_holder: Mutex::new(None),
            bus_url: Mutex::new(None),
        });
        {
            let mut state = self.shared.lock();
            if !state.order.contains(&ctx.member) {
                state.order.push(ctx.member.clone());
            }
            let member = state.member(&ctx.member);
            member.live = Arc::downgrade(&live);
            member.creates.push(FakeCreate {
                env: Arc::clone(&ctx.env),
                route: ctx.route,
            });
        }
        Ok(Box::new(FakeDriver {
            member: ctx.member,
            shared: Arc::clone(&self.shared),
            live,
            bus_url: None,
            session: None,
            first_turn_due: false,
            in_call: false,
            abandoned: false,
            saw_exited: false,
        }))
    }
}

/// The state that the provider, the control and the drivers share.
#[derive(Default)]
struct Shared {
    state: Mutex<SharedState>,
    /// Wakes each `Wait` step after a release.
    notify: Notify,
    /// The count of tasks of the drivers that did not stop yet.
    tasks: AtomicUsize,
    /// The core under test. Each task of a driver holds a token of it.
    core_token: Mutex<Option<WeakCoreToken>>,
}

/// Each task of a driver holds one, from its creation to its drop.
struct TaskGuard {
    shared: Arc<Shared>,
    _token: Option<CoreToken>,
}

impl TaskGuard {
    fn new(shared: &Arc<Shared>) -> Self {
        shared.tasks.fetch_add(1, Ordering::SeqCst);
        let token = shared
            .core_token
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .as_ref()
            .and_then(WeakCoreToken::upgrade);
        Self {
            shared: Arc::clone(shared),
            _token: token,
        }
    }
}

impl Drop for TaskGuard {
    fn drop(&mut self) {
        self.shared.tasks.fetch_sub(1, Ordering::SeqCst);
    }
}

impl Shared {
    fn lock(&self) -> MutexGuard<'_, SharedState> {
        self.state.lock().unwrap_or_else(PoisonError::into_inner)
    }

    fn violation(&self, member: &MemberId, text: String) {
        tracing::warn!(%member, violation = %text, "FakeDriver: contract violation");
        self.lock().violations.push(format!("{member}: {text}"));
    }
}

struct SharedState {
    default_script: FakeScript,
    text_scripts: Vec<(String, FakeScript)>,
    credential: CredentialState,
    credential_script: VecDeque<CredentialState>,
    credential_envs: Vec<AgentEnv>,
    ready_route: Option<Route>,
    bus: Option<Arc<dyn FakeBus>>,
    permits: HashMap<String, u32>,
    members: HashMap<MemberId, MemberFake>,
    order: Vec<MemberId>,
    violations: Vec<String>,
    capabilities: Capabilities,
}

impl Default for SharedState {
    fn default() -> Self {
        Self {
            default_script: FakeScript::default(),
            text_scripts: Vec::new(),
            credential: CredentialState::Subscription,
            credential_script: VecDeque::new(),
            credential_envs: Vec::new(),
            ready_route: None,
            bus: None,
            permits: HashMap::new(),
            members: HashMap::new(),
            order: Vec::new(),
            violations: Vec::new(),
            capabilities: fake_capabilities(),
        }
    }
}

impl SharedState {
    fn member(&mut self, member: &MemberId) -> &mut MemberFake {
        self.members.entry(member.clone()).or_default()
    }

    /// A new run of `script` for the member. Each step of
    /// [`FakeScript::calls`] that no call can take is a violation.
    fn start_script(&mut self, member: &MemberId, script: FakeScript) -> ScriptRun {
        for error in call_script_errors(&script.calls) {
            tracing::warn!(%member, violation = %error, "FakeDriver: contract violation");
            self.violations.push(format!("{member}: {error}"));
        }
        ScriptRun::new(script)
    }

    /// The script run of the member. A member with no script takes the first
    /// text script that matches its instructions, else the default script.
    fn script_run(&mut self, member: &MemberId, instructions: &str) -> &mut ScriptRun {
        let has_script = self
            .members
            .get(member)
            .is_some_and(|fake| fake.script.is_some());
        if !has_script {
            let own = without_member_blocks(instructions);
            let script = match self
                .text_scripts
                .iter()
                .position(|(text, _)| own.contains(text.as_str()))
            {
                Some(index) => self.text_scripts.remove(index).1,
                None => self.default_script.clone(),
            };
            let run = self.start_script(member, script);
            self.member(member).script = Some(run);
        }
        self.member(member)
            .script
            .get_or_insert_with(|| ScriptRun::new(FakeScript::default()))
    }
}

/// The facts of the `DriverContext` of one `create` (M4).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FakeCreate {
    pub env: Arc<AgentEnv>,
    pub route: Route,
}

/// What the fake knows about one member.
#[derive(Default)]
struct MemberFake {
    script: Option<ScriptRun>,
    /// M5: the decision of [`FakeControl::set_decision`]. `None`: the
    /// default, [`FakeDecision::Allow`].
    decision: Option<FakeDecision>,
    calls: Vec<FakeCall>,
    launches: Vec<LaunchConfig>,
    creates: Vec<FakeCreate>,
    /// The last driver of the member.
    live: Weak<Live>,
}

/// A script and its progress.
struct ScriptRun {
    script: FakeScript,
    next_start: usize,
    next_resume: usize,
    next_turn: usize,
    next_steer: usize,
    /// The steps of [`FakeScript::calls`] that no call took yet.
    calls: Vec<FakeStep>,
}

impl ScriptRun {
    fn new(script: FakeScript) -> Self {
        let calls = script.calls.clone();
        Self {
            script,
            next_start: 0,
            next_resume: 0,
            next_turn: 0,
            next_steer: 0,
            calls,
        }
    }

    /// Takes the first step of the kind `kind` from the calls, and for
    /// `compact` the event steps directly before it. `None` when no step of
    /// the kind is left.
    fn take_call(&mut self, kind: CallKind) -> Option<Vec<FakeStep>> {
        let index = self
            .calls
            .iter()
            .position(|step| step.call_kind() == Some(kind))?;
        let mut first = index;
        if kind == CallKind::Compact {
            while first > 0 && self.calls[first - 1].is_compact_event() {
                first -= 1;
            }
        }
        Some(self.calls.drain(first..=index).collect())
    }

    fn next_start(&mut self) -> FakeStart {
        next_of(
            &self.script.starts,
            &mut self.next_start,
            &self.script.start,
        )
    }

    fn next_resume(&mut self) -> FakeResume {
        next_of(
            &self.script.resumes,
            &mut self.next_resume,
            &self.script.resume,
        )
    }

    fn next_turn(&mut self) -> FakeTurn {
        next_of(&self.script.turns, &mut self.next_turn, &self.script.then)
    }

    fn next_steer(&mut self) -> FakeSteer {
        next_of(
            &self.script.steers,
            &mut self.next_steer,
            &self.script.steer,
        )
    }

    /// The route of `SessionReady` after a resume.
    fn route(&self) -> Route {
        match self.script.start {
            FakeStart::Ok { route } => route,
            _ => Route::Subscription,
        }
    }
}

/// The item at `*next` of `list` (and moves `next`), else `rest`.
fn next_of<T: Clone>(list: &[T], next: &mut usize, rest: &T) -> T {
    match list.get(*next) {
        Some(item) => {
            *next += 1;
            item.clone()
        }
        None => rest.clone(),
    }
}

/// The part of one driver that its turn task and the control also use.
///
/// Each event goes out in one step under the `state` lock: the sender first
/// waits for room in the channel with no lock held, then takes the lock,
/// checks the state, puts the event in the channel (`Permit::send`, which
/// does not wait), and releases the lock. The end of a turn, an interrupt, an
/// exit, `shutdown` and the drop of the driver change the state under the same
/// lock. Thus no event passes the event that ends a turn or the driver, and
/// none goes out after `shutdown` or the drop returned.
struct Live {
    events: mpsc::Sender<DriverEvent>,
    state: Mutex<LiveState>,
    /// Held while a turn task checks the state and makes the first poll of a
    /// bus call, and while `Drop` and `shutdown` close the driver. Thus a bus
    /// call starts before the close, or never. Take it before `state`.
    start_lock: Mutex<()>,
    /// The thread that holds `start_lock` for the first poll of a bus call.
    /// `close` reads it: a bus that closes the driver in that poll gets a
    /// panic with a clear text, not a hang.
    start_holder: Mutex<Option<ThreadId>>,
    /// The bus URL of the last `start` or `resume`, for a turn that the CLI
    /// starts by itself.
    bus_url: Mutex<Option<BusUrl>>,
}

/// The start lock, held for the first poll of a bus call. Its drop clears
/// the holder before the lock is released.
struct StartHold<'a> {
    live: &'a Live,
    _lock: MutexGuard<'a, ()>,
}

impl Drop for StartHold<'_> {
    fn drop(&mut self) {
        *self.live.start_holder() = None;
    }
}

#[derive(Default)]
struct LiveState {
    turn: Option<RunningTurn>,
    /// `Some(code)` after the exit.
    exited: Option<Option<i32>>,
    /// The `Exited` event is in the channel.
    exited_sent: bool,
    /// After `shutdown` or a drop of the driver.
    closed: bool,
    /// Each task of the driver that may still run: the turn tasks (also one
    /// that sends the `Event` steps after `End`) and the exit task.
    tasks: Vec<AbortHandle>,
    /// M3: the requests that wait for an answer, in order.
    permissions: Vec<OpenPermission>,
    /// M4: the held steered inputs whose turn did not start yet, and the
    /// task that starts it.
    held_waiting: Vec<InputId>,
    held_task: Option<AbortHandle>,
    /// M4 (issue #352): the held turn that waits starts also after an
    /// interrupt ([`FakeSteer::HoldPastInterrupt`]).
    held_past_interrupt: bool,
}

/// A permission request that waits for its answer.
struct OpenPermission {
    id: PermissionId,
    turn: TurnId,
    /// The waiting `PermissionRequest` step. `None` for a request of an
    /// `Event` step. A drop of the sender (a close, an exit, the end of the
    /// turn) stops the step.
    answer: Option<oneshot::Sender<Decision>>,
}

impl LiveState {
    fn alive(&self) -> bool {
        self.exited.is_none() && !self.closed
    }

    /// Keeps the abort handle of a task of the driver. When the driver is
    /// already closed (a drop that raced the start of the task), it aborts the
    /// task at once.
    fn keep(&mut self, task: AbortHandle) {
        if self.closed {
            task.abort();
            return;
        }
        self.tasks.retain(|task| !task.is_finished());
        self.tasks.push(task);
    }

    /// Marks the driver as exited and stops the running turn. Returns `false`
    /// when it already ended. `own_turn` is the turn of the caller when the
    /// caller is that turn task, which must not abort itself.
    fn mark_exited(&mut self, code: Option<i32>, own_turn: Option<&TurnId>) -> bool {
        if !self.alive() {
            return false;
        }
        self.exited = Some(code);
        self.permissions.clear();
        // M4: `Exited` ends each held input; no turn starts for them.
        self.held_waiting.clear();
        self.held_past_interrupt = false;
        if let Some(task) = self.held_task.take() {
            task.abort();
        }
        if let Some(running) = self.turn.take()
            && Some(&running.id) != own_turn
            && let Some(task) = running.task
        {
            task.abort();
        }
        true
    }

    /// Closes the driver: no event goes out after this, and each task stops
    /// at its next await.
    fn close(&mut self) {
        self.closed = true;
        self.turn = None;
        self.permissions.clear();
        self.held_waiting.clear();
        self.held_task = None;
        self.held_past_interrupt = false;
        for task in self.tasks.drain(..) {
            task.abort();
        }
    }
}

impl LiveState {
    /// Removes an open request. `None` when it is not open.
    fn take_permission(&mut self, id: &PermissionId) -> Option<OpenPermission> {
        let index = self.permissions.iter().position(|open| &open.id == id)?;
        Some(self.permissions.remove(index))
    }

    /// Removes the first open request of the running turn, for a
    /// `PermissionClosed` at the end of that turn.
    fn take_open_of_running_turn(&mut self) -> Option<PermissionId> {
        let turn = &self.turn.as_ref()?.id;
        let index = self
            .permissions
            .iter()
            .position(|open| &open.turn == turn)?;
        Some(self.permissions.remove(index).id)
    }
}

struct RunningTurn {
    id: TurnId,
    inputs: Vec<InputId>,
    task: Option<AbortHandle>,
    /// A turn that the CLI started by itself ([`FakeControl::cli_turn`]).
    cli: bool,
    /// M4: the steered inputs that the CLI holds as its next turn, with the
    /// gate and the steps of that turn ([`FakeSteer::Hold`]), and whether
    /// that turn starts also after an interrupt
    /// ([`FakeSteer::HoldPastInterrupt`]).
    held: Vec<(InputId, Option<String>, Vec<FakeStep>, bool)>,
}

/// M4: the turn of held steered inputs that starts after the turn that
/// held them ([`FakeSteer::Hold`]).
struct HeldTurn {
    gate: Option<String>,
    steps: Vec<FakeStep>,
}

/// Which events a send permits.
#[derive(Clone, Copy)]
enum SendGate<'a> {
    /// The driver is alive.
    Driver,
    /// The driver is alive and this turn runs.
    Turn(&'a TurnId),
}

impl SendGate<'_> {
    fn permits(self, state: &LiveState) -> bool {
        state.alive()
            && match self {
                Self::Driver => true,
                Self::Turn(turn) => state
                    .turn
                    .as_ref()
                    .is_some_and(|running| &running.id == turn),
            }
    }
}

impl Live {
    fn lock(&self) -> MutexGuard<'_, LiveState> {
        self.state.lock().unwrap_or_else(PoisonError::into_inner)
    }

    fn start_lock(&self) -> MutexGuard<'_, ()> {
        self.start_lock
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
    }

    fn start_holder(&self) -> MutexGuard<'_, Option<ThreadId>> {
        self.start_holder
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
    }

    /// Takes the start lock for the first poll of a bus call, and records
    /// the thread that holds it.
    fn hold_start(&self) -> StartHold<'_> {
        let lock = self.start_lock();
        *self.start_holder() = Some(thread::current().id());
        StartHold {
            live: self,
            _lock: lock,
        }
    }

    /// Closes the driver for `Drop` and `shutdown`: after this returns, no
    /// task of the driver sends an event or starts a bus call.
    ///
    /// # Panics
    ///
    /// When a `FakeBus` drops or shuts down the driver in the first poll of
    /// its call. This thread then holds the start lock, which is not
    /// reentrant, so the close would wait without end.
    #[allow(
        clippy::panic,
        reason = "docs/design.md, section 9: a FakeBus that closes the driver in the first poll of its call breaks a rule of the fake; a panic with a text is better than a hang."
    )]
    fn close(&self) {
        if *self.start_holder() == Some(thread::current().id()) {
            panic!(
                "FakeDriver: a FakeBus dropped or shut down the driver in the first poll of its \
                 call. The start lock is held then, and the close would wait without end. Close \
                 the driver from another task (design 9)."
            );
        }
        let _start = self.start_lock();
        self.lock().close();
    }

    /// The one way to send: wait for room, then under the state lock let
    /// `decide` change the state and return the event, and send it before the
    /// lock is released. Returns `false` when `decide` sends nothing, or when
    /// the supervisor dropped the channel: the caller then stops.
    async fn send_with(&self, decide: impl FnOnce(&mut LiveState) -> Option<DriverEvent>) -> bool {
        let Ok(permit) = self.events.reserve().await else {
            tracing::debug!("the supervisor dropped the event channel");
            return false;
        };
        let mut state = self.lock();
        match decide(&mut state) {
            Some(event) => {
                permit.send(event);
                true
            }
            // The unused permit gives its room back.
            None => false,
        }
    }

    /// Sends the event if the gate permits it.
    async fn send(&self, gate: SendGate<'_>, event: DriverEvent) -> bool {
        self.send_with(|state| gate.permits(state).then_some(event))
            .await
    }

    /// Sends `PermissionClosed` for each open request of the running turn
    /// (`gate` must permit it): the turn ends, so they end with no answer.
    async fn close_permissions(&self, gate: SendGate<'_>) {
        while self
            .send_with(|state| {
                if !gate.permits(state) {
                    return None;
                }
                let id = state.take_open_of_running_turn()?;
                Some(DriverEvent::PermissionClosed { id })
            })
            .await
        {}
    }

    /// Ends the turn `turn` with `stop`, if it still runs. Returns `None`
    /// when an interrupt, an exit or the drop ended it first, else the turn
    /// of the held steered inputs that starts next (M4), if any.
    async fn complete(&self, turn: &TurnId, stop: StopReason) -> Option<Option<HeldTurn>> {
        self.close_permissions(SendGate::Turn(turn)).await;
        let mut next = None;
        let sent = self
            .send_with(|state| {
                if !SendGate::Turn(turn).permits(state) {
                    return None;
                }
                let running = state.turn.take()?;
                // M4: the held inputs wait for their own turn, which the
                // same task starts.
                let mut held = running.held.into_iter();
                if let Some((input, gate, steps, past_interrupt)) = held.next() {
                    state.held_waiting.push(input);
                    state.held_waiting.extend(held.map(|(input, ..)| input));
                    state.held_task.clone_from(&running.task);
                    state.held_past_interrupt = past_interrupt;
                    next = Some(HeldTurn { gate, steps });
                }
                Some(DriverEvent::TurnCompleted {
                    turn_id: running.id,
                    stop,
                    inputs: running.inputs,
                })
            })
            .await;
        sent.then_some(next)
    }

    /// M4: starts the turn of the held steered inputs, when they still wait
    /// (no interrupt cancelled them) and no turn runs: `TurnStarted` with a
    /// new ID. Returns its ID.
    async fn start_held(&self) -> Option<TurnId> {
        let turn_id = TurnId::new_v7();
        let started = self
            .send_with(|state| {
                if !state.alive() || state.turn.is_some() || state.held_waiting.is_empty() {
                    return None;
                }
                let inputs = std::mem::take(&mut state.held_waiting);
                let task = state.held_task.take();
                state.held_past_interrupt = false;
                state.turn = Some(RunningTurn {
                    id: turn_id.clone(),
                    inputs,
                    task,
                    cli: false,
                    held: Vec::new(),
                });
                Some(DriverEvent::TurnStarted {
                    turn_id: turn_id.clone(),
                })
            })
            .await;
        started.then_some(turn_id)
    }

    /// Ends the running turn with `Interrupted`. Nothing occurs with no turn.
    /// Each open request of the turn gets `PermissionClosed` first.
    ///
    /// M4: each held steered input that did not start is cancelled
    /// (`InputsCancelled`) first, as the interrupt with `cancel_queued` of
    /// the Claude driver does: the held inputs of the running turn, and the
    /// held inputs whose turn did not start yet (then with no running
    /// turn). Issue #352: the held inputs of a
    /// [`FakeSteer::HoldPastInterrupt`] turn that waits stay, and their
    /// turn starts after the interrupt.
    async fn interrupt(&self) {
        self.close_permissions(SendGate::Driver).await;
        self.send_with(|state| {
            if !state.alive() {
                return None;
            }
            let mut inputs: Vec<InputId> = Vec::new();
            if !state.held_past_interrupt {
                inputs = std::mem::take(&mut state.held_waiting);
                if let Some(task) = state.held_task.take() {
                    task.abort();
                }
            }
            if let Some(running) = state.turn.as_mut() {
                inputs.extend(running.held.drain(..).map(|(input, ..)| input));
            }
            (!inputs.is_empty()).then_some(DriverEvent::InputsCancelled { inputs })
        })
        .await;
        self.send_with(|state| {
            if !state.alive() {
                return None;
            }
            let running = state.turn.take()?;
            if let Some(task) = running.task {
                task.abort();
            }
            Some(DriverEvent::TurnCompleted {
                turn_id: running.id,
                stop: StopReason::Interrupted,
                inputs: running.inputs,
            })
        })
        .await;
    }

    /// The answer to a request. `DenyAndStop` ends the turn of the request
    /// as `Interrupted`; another answer lets the waiting step continue. An
    /// answer to a request that is not open changes nothing.
    async fn answer(&self, id: &PermissionId, decision: Decision) {
        let Some(open) = self.lock().take_permission(id) else {
            return;
        };
        if decision == Decision::DenyAndStop {
            // The drop of the sender stops the waiting step.
            drop(open);
            self.interrupt().await;
        } else if let Some(answer) = open.answer {
            let _ = answer.send(decision);
        }
    }

    /// Marks the driver as exited at once, so that no later event of a turn
    /// passes, and takes the open requests. `None` when the driver already
    /// ended.
    fn begin_exit(
        &self,
        code: Option<i32>,
        own_turn: Option<&TurnId>,
    ) -> Option<Vec<PermissionId>> {
        let mut state = self.lock();
        let open: Vec<PermissionId> = state
            .permissions
            .iter()
            .map(|open| open.id.clone())
            .collect();
        state.mark_exited(code, own_turn).then_some(open)
    }

    /// The end of an exit: `PermissionClosed` for each request that was open
    /// (`docs/design-m3.md`, section 5.1: the process exits), then `Exited`.
    /// Only a close of the driver stops it. The driver is not alive, so no
    /// other event comes between them.
    async fn send_exit(&self, open: Vec<PermissionId>, code: Option<i32>) {
        self.send_end(open, DriverEvent::Exited { code }).await;
    }

    /// The end of an exit with `last` as its last event: `Exited`, or M5
    /// `StoppedByApp` (`docs/design-m5.md`, section 18).
    async fn send_end(&self, open: Vec<PermissionId>, last: DriverEvent) {
        for id in open {
            let sent = self
                .send_with(|state| (!state.closed).then_some(DriverEvent::PermissionClosed { id }))
                .await;
            if !sent {
                return;
            }
        }
        self.send_with(|state| {
            if state.closed {
                return None;
            }
            state.exited_sent = true;
            Some(last)
        })
        .await;
    }

    /// The exit of the process in a turn or in a resume: marks the driver as
    /// exited, then sends `PermissionClosed` for each open request and
    /// `Exited`.
    async fn exit_now(&self, code: Option<i32>, own_turn: Option<&TurnId>) {
        if let Some(open) = self.begin_exit(code, own_turn) {
            self.send_exit(open, code).await;
        }
    }

    /// `FakeControl::exit`: a sync caller. The state changes at once, so that
    /// no later event passes. The closes of the open requests and `Exited`
    /// go out from a task, unless the driver is closed first.
    fn exit_from_outside(self: Arc<Self>, code: Option<i32>, guard: TaskGuard) -> bool {
        let Some(open) = self.begin_exit(code, None) else {
            return false;
        };
        let Ok(runtime) = tokio::runtime::Handle::try_current() else {
            tracing::warn!("FakeControl::exit with no tokio runtime: no Exited event");
            return true;
        };
        let live = Arc::clone(&self);
        let task = runtime.spawn(async move {
            let _guard = guard;
            live.send_exit(open, code).await;
        });
        self.lock().keep(task.abort_handle());
        true
    }
}

/// The fake driver of one member.
struct FakeDriver {
    member: MemberId,
    shared: Arc<Shared>,
    live: Arc<Live>,
    bus_url: Option<BusUrl>,
    session: Option<SessionId>,
    first_turn_due: bool,
    /// A call runs. Still `true` at the next call: its future was dropped.
    in_call: bool,
    /// The future of a call was dropped. Only `shutdown` is valid now.
    abandoned: bool,
    /// A call returned `DriverError::Exited`: the supervisor knows of the
    /// exit. A call after that, other than `shutdown`, is a violation.
    saw_exited: bool,
}

impl FakeDriver {
    /// Records the call and checks the order of calls. Each method calls it
    /// first, and [`Self::leave`] last.
    fn enter(&mut self, call: FakeCall) {
        if self.in_call {
            self.abandoned = true;
        }
        self.in_call = true;
        let name = format!("{call:?}");
        let is_shutdown = call == FakeCall::Shutdown;
        self.shared.lock().member(&self.member).calls.push(call);
        if is_shutdown {
            return;
        }
        let (exited, exited_read, closed) = {
            let state = self.live.lock();
            // `Exited` is the last event. When it went into the channel and
            // the channel is now empty, the supervisor has read it.
            let empty = self.live.events.capacity() == self.live.events.max_capacity();
            (
                state.exited.is_some(),
                state.exited_sent && empty,
                state.closed,
            )
        };
        // A call after the exit and before the supervisor can know of it (the
        // `Exited` event is not sent yet, or is still in the channel) is
        // correct: it gets `DriverError::Exited`. A call after the supervisor
        // read `Exited`, or after a call returned that error, is wrong.
        let problem = if self.abandoned {
            Some("after a dropped call future (only shutdown is valid)")
        } else if exited && (self.saw_exited || exited_read) {
            Some("after the supervisor knew of Exited (drop the driver)")
        } else if closed {
            Some("after shutdown")
        } else {
            None
        };
        if let Some(problem) = problem {
            self.shared
                .violation(&self.member, format!("{name} {problem}"));
        }
    }

    fn leave(&mut self) {
        self.in_call = false;
    }

    /// Fails after `Exited` and after `shutdown`.
    fn check_alive(&mut self) -> DriverResult<()> {
        let state = self.live.lock();
        if let Some(code) = state.exited {
            self.saw_exited = true;
            return Err(DriverError::Exited { code });
        }
        if state.closed {
            return Err(DriverError::NoSession);
        }
        Ok(())
    }

    /// Records the launch, resolves the script and checks the model.
    fn launch(&mut self, cfg: &LaunchConfig) -> DriverResult<()> {
        {
            let mut state = self.shared.lock();
            state.member(&self.member).launches.push(cfg.clone());
            state.script_run(&self.member, &cfg.instructions);
        }
        self.check_alive()?;
        if let Some(model) = &cfg.model
            && model != FAKE_MODEL
        {
            return Err(DriverError::InvalidConfig(format!(
                "the model {model} is not in the model list"
            )));
        }
        self.bus_url = Some(cfg.bus_url.clone());
        *self
            .live
            .bus_url
            .lock()
            .unwrap_or_else(PoisonError::into_inner) = Some(cfg.bus_url.clone());
        // #431: a fake bus over HTTP runs in the test process, so the token
        // is bound to the test process (`docs/design-agent-identity.md`,
        // section 7.2, "FakeDriver"). A slot that a test bound to another
        // live process keeps it: the bind then fails, and the test decides.
        #[cfg(any(test, feature = "test-support"))]
        let _ = bind_test_process(&cfg.bus_url);
        Ok(())
    }

    /// The recoverable errors before `SessionReady`, then `SessionReady`.
    /// The route of [`FakeControl::set_ready_route`] wins over `route`.
    async fn ready(&self, session: &SessionId, route: Route) {
        let (noise, route) = {
            let mut state = self.shared.lock();
            let route = state.ready_route.unwrap_or(route);
            let noise = state
                .member(&self.member)
                .script
                .as_ref()
                .map_or(0, |run| run.script.errors_before_ready);
            (noise, route)
        };
        for index in 0..noise {
            let error = DriverEvent::Error {
                message: format!("fake start event {index}"),
                kind: ErrorKind::Other,
                recoverable: true,
            };
            if !self.live.send(SendGate::Driver, error).await {
                return;
            }
        }
        self.live
            .send(
                SendGate::Driver,
                DriverEvent::SessionReady {
                    session_id: session.clone(),
                    route,
                },
            )
            .await;
    }

    async fn do_start(&mut self, cfg: &LaunchConfig) -> DriverResult<SessionId> {
        self.launch(cfg)?;
        let start = {
            let mut state = self.shared.lock();
            state
                .script_run(&self.member, &cfg.instructions)
                .next_start()
        };
        match start {
            FakeStart::Ok { route } => {
                let session = SessionId::new_v7();
                self.ready(&session, route).await;
                self.session = Some(session.clone());
                self.first_turn_due = true;
                Ok(session)
            }
            FakeStart::LoginNeeded => Err(DriverError::LoginNeeded(
                "the fake provider needs a login".to_owned(),
            )),
            FakeStart::StartCheck(check) => Err(DriverError::StartCheck {
                check,
                message: "the fake start check failed".to_owned(),
            }),
            FakeStart::Hang => std::future::pending().await,
        }
    }

    async fn do_resume(&mut self, cfg: &LaunchConfig, id: &SessionId) -> DriverResult<()> {
        self.launch(cfg)?;
        self.check_capability(|caps| caps.resume, "resume", false)?;
        let (resume, route) = {
            let mut state = self.shared.lock();
            let run = state.script_run(&self.member, &cfg.instructions);
            (run.next_resume(), run.route())
        };
        match resume {
            FakeResume::Ok => {
                self.ready(id, route).await;
                self.session = Some(id.clone());
                self.first_turn_due = false;
                Ok(())
            }
            FakeResume::UnknownSession => Err(DriverError::UnknownSession(id.to_string())),
            FakeResume::Fail => Err(DriverError::Protocol("the fake resume failed".to_owned())),
            FakeResume::SessionBusy => Err(DriverError::SessionBusy(
                "another process of the fake CLI has the session open".to_owned(),
            )),
            FakeResume::Exited(code) => {
                self.live.exit_now(code, None).await;
                self.saw_exited = true;
                Err(DriverError::Exited { code })
            }
        }
    }

    #[allow(
        clippy::panic,
        reason = "docs/design.md, section 9: the fake driver panics on a second turn, so that each test checks one turn at a time."
    )]
    async fn do_prompt(&mut self, input: TurnInput) -> DriverResult<TurnId> {
        self.check_alive()?;
        if self.session.is_none() {
            return Err(DriverError::NoSession);
        }
        if self.live.lock().turn.as_ref().is_some_and(|turn| turn.cli) {
            // A turn that the CLI started by itself runs, and its
            // `TurnStarted` is in the channel already (design 2.2, #195). The
            // input does not take a turn of the script.
            return Err(DriverError::TurnRunning);
        }
        if !self.live.lock().held_waiting.is_empty() {
            // M4 (`docs/design-m4.md`, section 7.6): a held steer is the
            // next turn of the CLI. The Claude driver refuses a prompt then.
            self.shared.violation(
                &self.member,
                "prompt while a steer is held (the supervisor waits for its turn)".to_owned(),
            );
            return Err(DriverError::TurnRunning);
        }
        let (turn, decision) = {
            let mut state = self.shared.lock();
            let run = state.script_run(&self.member, "");
            let turn = if std::mem::take(&mut self.first_turn_due) {
                run.script.first_turn.clone()
            } else {
                run.next_turn()
            };
            let decision = state.member(&self.member).decision.clone();
            let decision = decision.unwrap_or(FakeDecision::Allow);
            (turn, decision)
        };
        if turn.reject {
            return Err(DriverError::Protocol("the fake prompt failed".to_owned()));
        }
        let turn_id = TurnId::new_v7();
        let running = self
            .live
            .lock()
            .turn
            .as_ref()
            .map(|running| running.id.clone());
        if let Some(running) = running {
            let text = format!("prompt while the turn {running} runs (one turn at a time)");
            self.shared.violation(&self.member, text.clone());
            panic!("FakeDriver: {text}");
        }
        self.live.lock().turn = Some(RunningTurn {
            id: turn_id.clone(),
            inputs: vec![input.id],
            task: None,
            cli: false,
            held: Vec::new(),
        });
        let gate = SendGate::Turn(&turn_id);
        self.live
            .send(
                gate,
                DriverEvent::TurnStarted {
                    turn_id: turn_id.clone(),
                },
            )
            .await;
        for _ in 0..turn.deltas_before_return {
            let delta = DriverEvent::TextDelta {
                text: ".".to_owned(),
            };
            if !self.live.send(gate, delta).await {
                break;
            }
        }
        // The task waits for `go`, so that it cannot end its turn before its
        // abort handle is stored. Thus a turn that is not ours here was ended
        // by an exit, and only then is the task aborted (it has sent nothing).
        let (go, wait_for_go) = tokio::sync::oneshot::channel();
        let guard = TaskGuard::new(&self.shared);
        let turn_run = run_turn(
            wait_for_go,
            Arc::clone(&self.shared),
            Arc::clone(&self.live),
            self.member.clone(),
            self.bus_url.clone(),
            turn_id.clone(),
            // M5: the gate decisions of the input (section 19.2).
            with_gate_decisions(turn.steps, &input.text, &decision),
        );
        let task = tokio::spawn(async move {
            let _guard = guard;
            turn_run.await;
        });
        let ours = {
            let mut state = self.live.lock();
            match state.turn.as_mut() {
                Some(running) if running.id == turn_id => {
                    running.task = Some(task.abort_handle());
                    state.keep(task.abort_handle());
                    true
                }
                _ => false,
            }
        };
        if ours {
            let _ = go.send(());
        } else {
            task.abort();
        }
        Ok(turn_id)
    }
}

/// M4: `steer` (`docs/design-m4.md`, sections 7.2 and 7.3).
impl FakeDriver {
    async fn do_steer(&mut self, input: TurnInput) -> DriverResult<()> {
        self.check_alive()?;
        self.check_capability(|caps| caps.steer, "steer", false)?;
        {
            let state = self.live.lock();
            match state.turn.as_ref() {
                None => return Err(DriverError::NotSteerable("no turn runs")),
                Some(running) if running.cli => {
                    return Err(DriverError::NotSteerable("a turn of the CLI runs"));
                }
                Some(_) => {}
            }
        }
        let plan = self.shared.lock().script_run(&self.member, "").next_steer();
        match plan {
            FakeSteer::Take | FakeSteer::Hold { .. } | FakeSteer::HoldPastInterrupt { .. } => {
                let mut state = self.live.lock();
                let Some(running) = state.turn.as_mut() else {
                    return Err(DriverError::NotSteerable("no turn runs"));
                };
                match plan {
                    FakeSteer::Hold { gate, steps } => {
                        running.held.push((input.id, gate, steps, false));
                    }
                    FakeSteer::HoldPastInterrupt { gate, steps } => {
                        running.held.push((input.id, gate, steps, true));
                    }
                    _ => running.inputs.push(input.id),
                }
                Ok(())
            }
            FakeSteer::Cancel => {
                self.live
                    .send(
                        SendGate::Driver,
                        DriverEvent::InputsCancelled {
                            inputs: vec![input.id],
                        },
                    )
                    .await;
                Ok(())
            }
            FakeSteer::Fail(error) => Err(self.steer_failure(error).await),
        }
    }

    /// The error of [`FakeSteer::Fail`]. `Exited` and `Timeout` end the
    /// process, as the drivers do.
    async fn steer_failure(&mut self, error: FakeSteerError) -> DriverError {
        match error {
            FakeSteerError::NotSteerable => DriverError::NotSteerable("the fake refuses the steer"),
            FakeSteerError::Protocol => DriverError::Protocol("the fake steer failed".to_owned()),
            FakeSteerError::Timeout => {
                self.live.exit_now(None, None).await;
                DriverError::Timeout(Duration::from_secs(2))
            }
            FakeSteerError::Exited => {
                self.live.exit_now(None, None).await;
                self.saw_exited = true;
                DriverError::Exited { code: None }
            }
        }
    }
}

/// The M3 calls that are not turns (`docs/design-m3.md`, section 5.1).
impl FakeDriver {
    /// A violation when a turn runs: the supervisor calls `what` only while
    /// no turn runs.
    /// `DriverError::Unsupported(what)` when the capability is off, as a
    /// real driver does. With `checked_first`, the design says that the
    /// supervisor checks the capability before the call, so the call is
    /// also a violation.
    fn check_capability(
        &self,
        on: impl FnOnce(&Capabilities) -> bool,
        what: &'static str,
        checked_first: bool,
    ) -> DriverResult<()> {
        if on(&self.shared.lock().capabilities) {
            return Ok(());
        }
        if checked_first {
            self.shared.violation(
                &self.member,
                format!("{what} while its capability is off (the supervisor checks it first)"),
            );
        }
        Err(DriverError::Unsupported(what))
    }

    fn check_no_turn(&self, what: &str) {
        let (running, held) = {
            let state = self.live.lock();
            (state.turn.is_some(), !state.held_waiting.is_empty())
        };
        if running {
            self.shared
                .violation(&self.member, format!("{what} while a turn runs"));
        }
        if held {
            // M4: a held steer is the next turn of the CLI.
            self.shared
                .violation(&self.member, format!("{what} while a steer is held"));
        }
    }

    /// The steps of the next call of the kind `kind`, from the script.
    fn take_call(&self, kind: CallKind) -> Option<Vec<FakeStep>> {
        self.shared
            .lock()
            .script_run(&self.member, "")
            .take_call(kind)
    }

    /// The one result step of a call of `kind`. A step list of another
    /// shape cannot occur: `take_call` takes one step for each kind but
    /// `Compact`.
    fn take_result(&self, kind: CallKind) -> Option<FakeStep> {
        self.take_call(kind).and_then(|mut steps| steps.pop())
    }

    async fn do_compact(&mut self, keep: Option<&str>) -> DriverResult<()> {
        self.check_alive()?;
        // Sections 8.2 and 8.3: the machine restarts with no `compact`, and
        // sends no keep text with no `compact_keep`.
        self.check_capability(|caps| caps.compact, "compact", true)?;
        if keep.is_some() {
            self.check_capability(|caps| caps.compact_keep, "compact keep text", true)?;
        }
        self.check_no_turn("compact");
        let mut steps = self.take_call(CallKind::Compact).unwrap_or_default();
        let result = match steps.pop() {
            Some(FakeStep::CompactResult(result)) => result,
            _ => Ok(()),
        };
        let mut confirmed = false;
        for step in steps {
            let event = match step {
                FakeStep::Compacted { cause, before } => DriverEvent::Compacted {
                    cause,
                    before_tokens: before,
                },
                FakeStep::Usage {
                    context_tokens,
                    context_window,
                    input,
                    output,
                } => DriverEvent::Usage {
                    context_tokens,
                    context_window,
                    input,
                    output,
                },
                FakeStep::Event(event) => event,
                // `take_call` takes only the event steps above.
                _ => continue,
            };
            confirmed |= matches!(
                event,
                DriverEvent::Compacted {
                    cause: CompactionCause::Requested,
                    ..
                }
            );
            self.live.send(SendGate::Driver, event).await;
        }
        // The contract: the confirmation comes before an `Ok` return.
        if result.is_ok() && !confirmed {
            let event = DriverEvent::Compacted {
                cause: CompactionCause::Requested,
                before_tokens: None,
            };
            self.live.send(SendGate::Driver, event).await;
        }
        result.map_err(|failure| failure.error("compact", ""))
    }

    fn do_set_model(&mut self, model: Option<&str>) -> DriverResult<()> {
        self.check_alive()?;
        // Section 10.1: `Unsupported` gives the reload, as `RestartNeeded`.
        self.check_capability(|caps| caps.set_model_live, "set_model", false)?;
        self.check_no_turn("set_model");
        if let Some(model) = model
            && model != FAKE_MODEL
        {
            return Err(DriverError::InvalidConfig(format!(
                "the model {model} is not in the model list"
            )));
        }
        match self.take_result(CallKind::SetModel) {
            Some(FakeStep::SetModelResult(result)) => {
                result.map_err(|failure| failure.error("set_model", ""))
            }
            _ => Ok(()),
        }
    }

    fn do_set_permission_preset(&mut self) -> DriverResult<()> {
        self.check_alive()?;
        self.check_no_turn("set_permission_preset");
        match self.take_result(CallKind::SetPreset) {
            Some(FakeStep::SetPresetResult(result)) => {
                result.map_err(|failure| failure.error("set_permission_preset", ""))
            }
            _ => Ok(()),
        }
    }

    fn do_list_sessions(&mut self, cwd: &Path) -> DriverResult<Vec<SessionSummary>> {
        self.check_alive()?;
        // Section 9.1: the command checks `listSessions` first.
        self.check_capability(|caps| caps.list_sessions, "list_sessions", true)?;
        let mut sessions = match self.take_result(CallKind::Sessions) {
            Some(FakeStep::Sessions(sessions)) => sessions,
            _ => Vec::new(),
        };
        sessions.retain(|session| session.cwd == cwd);
        sessions.sort_by_key(|session| std::cmp::Reverse(session.last_active));
        sessions.truncate(MAX_LISTED_SESSIONS);
        Ok(sessions)
    }

    fn do_describe_session(&mut self, id: &SessionId) -> DriverResult<SessionSummary> {
        self.check_alive()?;
        self.check_capability(|caps| caps.list_sessions, "describe_session", false)?;
        match self.take_result(CallKind::Describe) {
            Some(FakeStep::Describe(result)) => {
                result.map_err(|failure| failure.error("describe_session", id.as_str()))
            }
            _ => Err(DriverError::UnknownSession(id.to_string())),
        }
    }
}

/// The most sessions that `list_sessions` gives (`docs/design-m3.md`,
/// section 5.1).
const MAX_LISTED_SESSIONS: usize = 50;

/// The default capabilities of each fake driver: each capability of PRD
/// 6.1 and M3, and `steer`. [`FakeControl::set_capabilities`] changes them.
fn fake_capabilities() -> Capabilities {
    Capabilities {
        resume: true,
        list_sessions: true,
        steer: true,
        compact: true,
        compact_keep: true,
        set_model_live: true,
        effort_levels: Effort::ALL.to_vec(),
        reports_context_usage: true,
        permission_requests: true,
        interrupt: true,
    }
}

#[async_trait]
impl AgentDriver for FakeDriver {
    fn capabilities(&self) -> Capabilities {
        self.shared.lock().capabilities.clone()
    }

    async fn list_models(&mut self) -> DriverResult<ModelList> {
        self.enter(FakeCall::ListModels);
        let result = self.check_alive().map(|()| ModelList {
            models: vec![ModelInfo {
                id: FAKE_MODEL.to_owned(),
                display_name: "Fake model".to_owned(),
                is_default: true,
                effort_levels: Effort::ALL.to_vec(),
            }],
            from_fallback: false,
        });
        self.leave();
        result
    }

    async fn start(&mut self, cfg: &LaunchConfig) -> DriverResult<SessionId> {
        self.enter(FakeCall::Start);
        let result = self.do_start(cfg).await;
        self.leave();
        result
    }

    async fn resume(&mut self, cfg: &LaunchConfig, id: &SessionId) -> DriverResult<()> {
        self.enter(FakeCall::Resume(id.clone()));
        let result = self.do_resume(cfg, id).await;
        self.leave();
        result
    }

    async fn list_sessions(&mut self, cwd: &Path) -> DriverResult<Vec<SessionSummary>> {
        self.enter(FakeCall::ListSessions(cwd.to_path_buf()));
        let result = self.do_list_sessions(cwd);
        self.leave();
        result
    }

    async fn prompt(&mut self, input: TurnInput) -> DriverResult<TurnId> {
        self.enter(FakeCall::Prompt(input.text.clone()));
        let result = self.do_prompt(input).await;
        self.leave();
        result
    }

    async fn steer(&mut self, input: TurnInput) -> DriverResult<()> {
        self.enter(FakeCall::Steer(input.text.clone()));
        let result = self.do_steer(input).await;
        self.leave();
        result
    }

    async fn interrupt(&mut self) -> DriverResult<()> {
        self.enter(FakeCall::Interrupt);
        let result = self
            .check_alive()
            .and_then(|()| self.check_capability(|caps| caps.interrupt, "interrupt", false));
        if result.is_ok() {
            self.live.interrupt().await;
        }
        self.leave();
        result
    }

    async fn compact(&mut self, keep: Option<String>) -> DriverResult<()> {
        self.enter(FakeCall::Compact(keep.clone()));
        let result = self.do_compact(keep.as_deref()).await;
        self.leave();
        result
    }

    async fn answer_permission(&mut self, id: PermissionId, d: Decision) -> DriverResult<()> {
        self.enter(FakeCall::AnswerPermission(id.clone(), d.clone()));
        let result = self.check_alive().and_then(|()| {
            self.check_capability(|caps| caps.permission_requests, "answer_permission", false)
        });
        if result.is_ok() {
            self.live.answer(&id, d).await;
        }
        self.leave();
        result
    }

    async fn set_model(&mut self, model: Option<&str>, effort: Option<Effort>) -> DriverResult<()> {
        self.enter(FakeCall::SetModel(model.map(str::to_owned), effort));
        let result = self.do_set_model(model);
        self.leave();
        result
    }

    async fn set_permission_preset(&mut self, preset: PermissionPreset) -> DriverResult<()> {
        self.enter(FakeCall::SetPermissionPreset(preset));
        let result = self.do_set_permission_preset();
        self.leave();
        result
    }

    async fn describe_session(&mut self, id: &SessionId) -> DriverResult<SessionSummary> {
        self.enter(FakeCall::DescribeSession(id.clone()));
        let result = self.do_describe_session(id);
        self.leave();
        result
    }

    async fn shutdown(&mut self) -> DriverResult<()> {
        self.enter(FakeCall::Shutdown);
        // Each send and each start of a bus call happens under these locks,
        // so none is in progress after the close.
        self.live.close();
        self.abandoned = false;
        self.leave();
        Ok(())
    }
}

impl Drop for FakeDriver {
    /// The owner of the driver (the member actor) is gone. The invariant of
    /// `docs/design.md`, section 2.2: when `drop` returns, no task of the
    /// driver sends an event or starts a bus call after that point, and each
    /// task ends with no help of the receiver. Each send and each start of a
    /// bus call is one step under the locks that the close takes, and the
    /// close aborts each task of the driver. A bus call that started before
    /// the close stops at its next await and gives no `ToolResult`.
    /// `FakeControl::live_tasks` shows when each task has stopped.
    fn drop(&mut self) {
        self.live.close();
    }
}

/// Runs the steps of one turn. The task ends the turn one time: with
/// `TurnCompleted`, or with `Exited` for an `Exit` step. It stops when an
/// interrupt, an exit or a shutdown ended the turn first.
async fn run_turn(
    go: tokio::sync::oneshot::Receiver<()>,
    shared: Arc<Shared>,
    live: Arc<Live>,
    member: MemberId,
    bus_url: Option<BusUrl>,
    turn_id: TurnId,
    steps: Vec<FakeStep>,
) {
    if go.await.is_err() {
        return;
    }
    let mut turn_id = turn_id;
    let mut steps = steps;
    // M4: a turn that held steered inputs runs their turn next, in this task.
    while let Some(held) =
        run_turn_steps(&shared, &live, &member, bus_url.as_ref(), &turn_id, steps).await
    {
        if let Some(gate) = &held.gate {
            wait_for(&shared, gate).await;
        }
        let Some(next) = live.start_held().await else {
            return;
        };
        turn_id = next;
        steps = held.steps;
    }
}

/// The steps of one turn, its end, and the `Event` steps after `End`.
/// Returns the turn of the held steered inputs that starts next (M4).
async fn run_turn_steps(
    shared: &Arc<Shared>,
    live: &Arc<Live>,
    member: &MemberId,
    bus_url: Option<&BusUrl>,
    turn_id: &TurnId,
    steps: Vec<FakeStep>,
) -> Option<HeldTurn> {
    let shared = Arc::clone(shared);
    let live = Arc::clone(live);
    let member = member.clone();
    let bus_url = bus_url.cloned();
    let turn_id = turn_id.clone();
    let gate = SendGate::Turn(&turn_id);
    let mut steps = steps.into_iter().enumerate();
    let mut stop = StopReason::Completed;
    for (index, step) in steps.by_ref() {
        let sent = match step {
            FakeStep::Text(text) => live.send(gate, DriverEvent::TextDelta { text }).await,
            FakeStep::Thinking { text, new_part } => {
                live.send(gate, DriverEvent::ThinkingDelta { text, new_part })
                    .await
            }
            FakeStep::Plan { explanation, steps } => {
                live.send(gate, DriverEvent::Plan { explanation, steps })
                    .await
            }
            FakeStep::SubagentText { parent, text } => {
                live.send(gate, DriverEvent::SubagentText { parent, text })
                    .await
            }
            FakeStep::Send { to, body, kind } => {
                let mut args = json!({ "to": to, "body": body });
                if let Some(kind) = kind {
                    args["kind"] = json!(kind.as_str());
                }
                let call = ToolStep {
                    shared: &shared,
                    live: &live,
                    bus_url: bus_url.as_ref(),
                    turn_id: &turn_id,
                    index,
                };
                call.run("send", args).await
            }
            FakeStep::Tool { tool, args } => {
                let call = ToolStep {
                    shared: &shared,
                    live: &live,
                    bus_url: bus_url.as_ref(),
                    turn_id: &turn_id,
                    index,
                };
                call.run(&tool, args).await
            }
            FakeStep::Usage {
                context_tokens,
                context_window,
                input,
                output,
            } => {
                let usage = DriverEvent::Usage {
                    context_tokens,
                    context_window,
                    input,
                    output,
                };
                live.send(gate, usage).await
            }
            FakeStep::Event(event) => {
                live.send_with(|state| {
                    if !gate.permits(state) {
                        return None;
                    }
                    match &event {
                        DriverEvent::PermissionRequest(request) => {
                            state.permissions.push(OpenPermission {
                                id: request.id.clone(),
                                turn: turn_id.clone(),
                                answer: None,
                            });
                        }
                        DriverEvent::PermissionClosed { id } => {
                            state.take_permission(id);
                        }
                        _ => {}
                    }
                    Some(event)
                })
                .await
            }
            FakeStep::PermissionRequest { .. }
                if !shared.lock().capabilities.permission_requests =>
            {
                shared.violation(
                    &member,
                    format!("script error: step {index} is a permission request, and the capability permission_requests is off"),
                );
                true
            }
            FakeStep::PermissionRequest {
                id,
                tool,
                input,
                key,
                note,
                shell,
            } => {
                let (answer, answered) = oneshot::channel();
                let request = DriverEvent::PermissionRequest(Box::new(PermissionRequest {
                    id: id.clone(),
                    tool,
                    input,
                    key,
                    note,
                    shell,
                }));
                let sent = live
                    .send_with(|state| {
                        if !gate.permits(state) {
                            return None;
                        }
                        state.permissions.push(OpenPermission {
                            id,
                            turn: turn_id.clone(),
                            answer: Some(answer),
                        });
                        Some(request)
                    })
                    .await;
                // `Allow` and `Deny` continue. `DenyAndStop`, a close, an
                // exit or the end of the turn drop the sender: whoever
                // dropped it ends the turn.
                sent && answered.await.is_ok()
            }
            FakeStep::PermissionClosed(id) => {
                live.send_with(|state| {
                    if !gate.permits(state) {
                        return None;
                    }
                    state.take_permission(&id);
                    Some(DriverEvent::PermissionClosed { id })
                })
                .await
            }
            FakeStep::Compacted { cause, before } => {
                let event = DriverEvent::Compacted {
                    cause,
                    before_tokens: before,
                };
                live.send(gate, event).await
            }
            FakeStep::CompactResult(_)
            | FakeStep::SetModelResult(_)
            | FakeStep::SetPresetResult(_)
            | FakeStep::Sessions(_)
            | FakeStep::Describe(_) => {
                shared.violation(
                    &member,
                    format!("script error: step {index} is the result of a call, not a turn step; put it in FakeScript::calls"),
                );
                true
            }
            FakeStep::Wait(gate_name) => {
                wait_for(&shared, &gate_name).await;
                true
            }
            FakeStep::DecideEach(_) => {
                // `prompt` replaces each such step with its calls. A turn
                // with no turn input (a turn of the CLI, a held steer) has
                // no gate item.
                shared.violation(
                    &member,
                    format!("script error: step {index} decides the gate items of a turn that has no turn input"),
                );
                true
            }
            FakeStep::Error {
                message,
                kind,
                recoverable,
            } => {
                let error = DriverEvent::Error {
                    message,
                    kind,
                    recoverable,
                };
                live.send(gate, error).await
            }
            FakeStep::Exit(code) => {
                live.exit_now(code, Some(&turn_id)).await;
                return None;
            }
            FakeStep::StoppedByApp => {
                // A later call gets `DriverError::Exited`, as after an exit.
                if let Some(open) = live.begin_exit(None, Some(&turn_id)) {
                    live.send_end(open, DriverEvent::StoppedByApp).await;
                }
                return None;
            }
            FakeStep::End(reason) => {
                stop = reason;
                break;
            }
        };
        if !sent {
            return None;
        }
    }
    let held = live.complete(&turn_id, stop).await?;
    // The steps after `End`: only `Event` steps run.
    for (index, step) in steps {
        match step {
            FakeStep::Event(event) => {
                if !live.send(SendGate::Driver, event).await {
                    return None;
                }
            }
            other => shared.violation(
                &member,
                format!("script error: step {index} ({other:?}) after End does not run"),
            ),
        }
    }
    held
}

/// One bus tool call of a turn.
struct ToolStep<'a> {
    shared: &'a Shared,
    live: &'a Live,
    bus_url: Option<&'a BusUrl>,
    turn_id: &'a TurnId,
    index: usize,
}

impl ToolStep<'_> {
    /// Calls the tool with a `ToolCall` and a `ToolResult` event. Returns
    /// `false` when the turn ended first.
    async fn run(&self, tool: &str, args: serde_json::Value) -> bool {
        let gate = SendGate::Turn(self.turn_id);
        let id = format!("{}-{}", self.turn_id, self.index);
        let call = DriverEvent::ToolCall {
            id: id.clone(),
            name: format!("mcp__{SERVER_NAME}__{tool}"),
            input: args.clone(),
        };
        if !self.live.send(gate, call).await {
            return false;
        }
        let bus = self.shared.lock().bus.clone();
        let (ok, summary) = match (bus, self.bus_url) {
            (Some(bus), Some(url)) => {
                // The check of the gate and the first poll of the call (its
                // start) are one step under the start lock, which `Drop` and
                // `shutdown` also take. After the close the call never starts.
                let mut call = std::pin::pin!(bus.call(url, tool, args));
                let mut started = false;
                let outcome = std::future::poll_fn(|cx| {
                    if !started {
                        let _start = self.live.hold_start();
                        if !gate.permits(&self.live.lock()) {
                            return std::task::Poll::Ready(None);
                        }
                        started = true;
                        return call.as_mut().poll(cx).map(Some);
                    }
                    call.as_mut().poll(cx).map(Some)
                })
                .await;
                match outcome {
                    None => return false,
                    Some(Ok(value)) => (true, value.to_string()),
                    Some(Err(error)) => (false, error.message),
                }
            }
            _ => (false, "the fake provider has no bus".to_owned()),
        };
        self.live
            .send(gate, DriverEvent::ToolResult { id, ok, summary })
            .await
    }
}

/// Waits until a release of `gate` is available, and takes it.
async fn wait_for(shared: &Shared, gate: &str) {
    loop {
        let notified = shared.notify.notified();
        tokio::pin!(notified);
        // Register before the check, so that a release between the check and
        // the wait is not lost.
        notified.as_mut().enable();
        {
            let mut state = shared.lock();
            if let Some(permits) = state.permits.get_mut(gate)
                && *permits > 0
            {
                *permits -= 1;
                return;
            }
        }
        notified.await;
    }
}

#[cfg(test)]
mod tests;
