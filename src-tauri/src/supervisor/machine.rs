//! The state machine of one member (`docs/design.md`, section 4.2; PRD 8.1,
//! 8.6).
//!
//! `step` is a pure function: it does no I/O and reads no clock. The member
//! actor (`actor.rs`) gives it each input and does each effect, in order,
//! before it gives the next input.
//!
//! - A new `InputId` comes from the source that `Machine::new` gets. The actor
//!   gives `InputId::new_v7`. A test gives a counter.
//! - The inputs hold no channel. For `MemberCommand::Shutdown { reply }` the
//!   actor keeps `reply`, gives [`Input::Shutdown`], does the effects (the last
//!   one is [`Effect::ShutdownDriver`]), and then sends the reply.
//! - The actor calls `ProviderService::ready` for `Start` and `Resume`. A
//!   failure is [`Input::ProviderFailed`].
//!
//! What the actor gives back for each effect (design 4.2, "Effect results"):
//!
//! | Effect | Success | Failure |
//! | --- | --- | --- |
//! | `Start`, `Resume` | `Started(Ok)`, `Resumed(Ok)` | `ProviderFailed`, or `Started(Err)` / `Resumed(Err)` (also a failed `create` and a time limit) |
//! | `PromptFirstTurn`, `Prompt` | `Prompted(id, Ok)` | `Prompted(id, Err)` (also when the turn input cannot be built) |
//! | `Claim` | `Claimed(id, answer)` | `EffectFailed(Claim)` |
//! | `FinishInputs`, `SetStatus`, `OpenSession`, `EndSession`, `BeginTurn`, `EndTurn`, `Transcript` | nothing | `EffectFailed(effect)` |
//! | `DropDriver`, `ShutdownDriver`, `Log` | nothing | nothing: the actor drops the driver in each case |
//!
//! The actor gives `EffectFailed` after a backoff delay (design 4.2), and
//! handles other inputs while it waits. The machine sends the effect again at
//! once, or ends it, so that no member waits for ever and no delivery stays
//! `in_turn`.
//!
//! Rules that the machine keeps, and that the actor can trust:
//!
//! - **One driver call at a time.** `Start`, `Resume`, `PromptFirstTurn`,
//!   `Prompt` and `DropDriver` occur only when no driver call is pending. A
//!   call is pending from its effect until its result input (`Started`,
//!   `Resumed`, `Prompted` or `ProviderFailed`). `ShutdownDriver` is the only
//!   exception: the actor drops a pending call first (design 2.2).
//! - **One turn at a time.** `Claim` and `Prompt` occur only in `idle`, and
//!   the machine leaves `idle` with the `Prompt`.
//! - **A new driver for each start.** `Start` and `Resume` make a new driver.
//!   When a driver exists, `DropDriver` comes first. `SetStatus` comes before
//!   `DropDriver`, because the shutdown of a driver can take its full limit.
//! - **One automatic restart for each exit** (PRD 8.6). The restart fails when
//!   its call fails or the process exits again before the member is `idle`:
//!   then `error` (`ProcessExited`). [`MAX_RESTARTS_WITHOUT_TURN`] restarts in
//!   a row with no completed turn also give `error`, so a restart loop always
//!   ends.
//! - **Events and results in any order.** The actor drains driver events while
//!   a call is pending, so `SessionReady` can come before or after `Started`,
//!   and `TurnStarted`, `TurnCompleted` or `Exited` can come before
//!   `Prompted`. The machine waits for both. An `Exited` that arrives while a
//!   call is pending takes effect at the result of the call.
//! - **Each claimed input is finished one time.** Each input that the hub
//!   answered with a batch gets one `FinishInputs` that succeeds: `Done` for a
//!   turn that ended `Completed` or `Interrupted`, a counted retry for a turn
//!   that failed or whose process exited, and a retry that is not counted for
//!   a login error, a shutdown, or a batch that the machine cannot run. A
//!   failed `FinishInputs` is sent again.
//! - **No message body in a `Log` effect.** The texts name events and IDs
//!   only.

use std::collections::HashMap;
use std::fmt;

use crate::cli_env::ProviderError;
use crate::drivers::{DriverError, DriverEvent, DriverResult, ErrorKind, StopReason};
use crate::hub::TurnBatch;
use crate::model::{
    InputId, MemberError, MemberErrorKind, MemberState, MemberStatus, Route, SessionId, TurnId,
};
use crate::store::InputOutcome;

/// The source of each new `InputId`.
pub type InputIdSource = Box<dyn FnMut() -> InputId + Send>;

/// The number of automatic restarts in a row with no completed turn. One more
/// exit gives `error` (`ProcessExited`).
pub const MAX_RESTARTS_WITHOUT_TURN: u32 = 3;

/// The number of tool calls with no result that the machine keeps for a late
/// `ToolResult`.
pub const MAX_OPEN_TOOL_CALLS: usize = 256;

/// The driver call that is pending.
#[derive(Debug, Clone, PartialEq, Eq)]
enum Call {
    /// `start` (`resume: false`) or `resume`. The actor calls
    /// `ProviderService::ready` and makes the driver first.
    Launch { resume: bool },
    /// `prompt` with this input (the first turn or a batch).
    Prompt(InputId),
}

/// The progress of a `start` or a `resume`.
#[derive(Debug, Clone)]
struct Launch {
    resume: bool,
    /// The route of `SessionReady`, when it arrived.
    ready: Option<Route>,
    /// The result of the call: `Some` when it returned `Ok`. For `start` it
    /// holds the vendor session.
    result: Option<Option<SessionId>>,
}

/// A `TurnCompleted` that arrived before `Prompted` and before `TurnStarted`.
/// It applies when `Prompted` gives the same turn ID.
#[derive(Debug, Clone)]
struct EarlyEnd {
    turn: TurnId,
    stop: StopReason,
    inputs: Vec<InputId>,
}

/// The turn that the machine started and that did not end.
#[derive(Debug, Clone)]
struct Turn {
    /// The input of `Prompt` or `PromptFirstTurn`.
    input: InputId,
    /// The first turn of a new session. Its input carries no delivery.
    first: bool,
    /// From `TurnStarted`, or from `Prompted` before it.
    id: Option<TurnId>,
    /// `BeginTurn` was given.
    begun: bool,
    early_end: Option<EarlyEnd>,
}

/// The state of one member actor.
pub struct Machine {
    state: MemberState,
    /// The open session of the member, from the store, or `None`.
    open_session: Option<SessionId>,
    next_input_id: InputIdSource,
    /// Set only in the state `error`.
    error: Option<MemberError>,
    /// From the last `SessionReady`.
    route: Option<Route>,
    /// `Input::Begin` was given.
    begun: bool,
    /// A driver exists: the actor must drop it before it makes a new one.
    driver: bool,
    call: Option<Call>,
    launch: Option<Launch>,
    /// A new session that is not durable yet: the row is written at its first
    /// `TurnStarted` (PRD 6.1).
    new_session: Option<(SessionId, Route)>,
    /// An automatic restart runs: from its `Start` or `Resume` until the
    /// member is `idle`.
    restarting: bool,
    /// Automatic restarts since the last completed turn, `Begin` or `Retry`.
    restarts: u32,
    /// `Exited` arrived while a call was pending. It takes effect at the result.
    exit_seen: Option<Option<i32>>,
    /// `Retry` arrived in `error` while a call was pending.
    retry_pending: bool,
    turn: Option<Turn>,
    /// The last turn that ended, for a late `Usage` or `ToolResult`.
    last_turn: Option<TurnId>,
    /// The claim that the hub did not answer yet.
    claim: Option<InputId>,
    /// A claim is due: the member became `idle`, or a `Wake` arrived.
    want_claim: bool,
    /// The turn of each tool call with no result yet, of the open turn and the
    /// last turn. A late `ToolResult` goes to the turn of its tool call
    /// (PRD 6.1).
    tools: HashMap<String, TurnId>,
}

impl fmt::Debug for Machine {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Machine")
            .field("state", &self.state)
            .field("open_session", &self.open_session)
            .field("error", &self.error)
            .field("route", &self.route)
            .field("driver", &self.driver)
            .field("call", &self.call)
            .field("restarting", &self.restarting)
            .field("restarts", &self.restarts)
            .field("exit_seen", &self.exit_seen)
            .field("turn", &self.turn)
            .field("claim", &self.claim)
            .field("want_claim", &self.want_claim)
            .finish_non_exhaustive()
    }
}

impl Machine {
    /// A machine for a member whose actor starts. `open_session` is the vendor
    /// session of its open session row. `next_input_id` gives each new
    /// `InputId`. The first `step` with [`Input::Begin`] gives `Start` (no
    /// session) or `Resume`.
    pub fn new(open_session: Option<SessionId>, next_input_id: InputIdSource) -> Self {
        Self {
            state: MemberState::Starting,
            open_session,
            next_input_id,
            error: None,
            route: None,
            begun: false,
            driver: false,
            call: None,
            launch: None,
            new_session: None,
            restarting: false,
            restarts: 0,
            exit_seen: None,
            retry_pending: false,
            turn: None,
            last_turn: None,
            claim: None,
            want_claim: false,
            tools: HashMap::new(),
        }
    }

    /// The current member state.
    pub fn state(&self) -> MemberState {
        self.state
    }

    /// The open session that the machine knows.
    pub fn open_session(&self) -> Option<&SessionId> {
        self.open_session.as_ref()
    }

    /// The current status. Each change of the state or the error gives it in
    /// a `SetStatus`. A new route goes out with the next `SetStatus`.
    pub fn status(&self) -> MemberStatus {
        MemberStatus {
            state: self.state,
            error: self.error.clone(),
            route: self.route,
        }
    }
}

/// An input of the state machine.
#[derive(Debug)]
pub enum Input {
    /// The actor starts: the row "(new) | actor starts" of the table.
    Begin,
    /// `MemberCommand::Wake`.
    Wake,
    /// `MemberCommand::Retry`.
    Retry,
    /// `MemberCommand::Shutdown`. The actor keeps the reply.
    Shutdown,
    /// `ProviderService::ready` failed before `start` or `resume`
    /// (`docs/design.md`, section 7, first row).
    ProviderFailed(ProviderError),
    Driver(DriverEvent),
    /// The result of `start`.
    Started(DriverResult<SessionId>),
    /// The result of `resume`.
    Resumed(DriverResult<()>),
    /// The result of `prompt`.
    Prompted(InputId, DriverResult<TurnId>),
    /// The answer of the hub to a claim.
    Claimed(InputId, Option<TurnBatch>),
    /// A hub or store effect failed (`Claim`, `FinishInputs`, `SetStatus`,
    /// `OpenSession`, `EndSession`, `BeginTurn`, `EndTurn`, `Transcript`). The
    /// actor gives the effect back after its backoff delay. A failed write
    /// changed nothing.
    EffectFailed(Effect),
}

/// One row of the transcript of a turn: a driver event and the turn that it
/// belongs to. The actor joins text deltas and writes the `turn_events` row
/// (`docs/design.md`, section 4.3).
#[derive(Debug, Clone, PartialEq)]
pub struct TranscriptItem {
    pub turn: TurnId,
    pub event: DriverEvent,
}

/// An effect that the actor does.
#[derive(Debug, Clone, PartialEq)]
pub enum Effect {
    /// `ProviderService::ready`, a new bus URL, a new driver, then `start`.
    /// The result is [`Input::Started`] or [`Input::ProviderFailed`].
    Start,
    /// As `Start`, then `resume` with this session. The result is
    /// [`Input::Resumed`] or [`Input::ProviderFailed`].
    Resume(SessionId),
    /// `prompt` with the first turn text. The result is [`Input::Prompted`].
    PromptFirstTurn(InputId),
    /// `HubHandle::claim_deliveries` with this input. The answer is
    /// [`Input::Claimed`], a failure is [`Input::EffectFailed`].
    Claim(InputId),
    /// `prompt` with the turn input of the batch (`render_turn_input` with a
    /// new `TurnMarker`). The result is [`Input::Prompted`].
    Prompt(InputId, TurnBatch),
    FinishInputs {
        inputs: Vec<InputId>,
        turn: Option<TurnId>,
        outcome: InputOutcome,
    },
    SetStatus(MemberStatus),
    OpenSession {
        vendor: SessionId,
        route: Route,
    },
    BeginTurn {
        turn: TurnId,
        input: InputId,
    },
    EndTurn {
        turn: TurnId,
        stop: StopReason,
    },
    Transcript(TranscriptItem),
    /// `shutdown` of the driver with its limit, revoke its bus URL, drop it.
    /// With no driver (a failed `create`) it does nothing.
    DropDriver,
    /// End the open session row of the member (`resume` returned
    /// `UnknownSession`, design 7). With no open row it does nothing.
    EndSession,
    /// Drop a pending driver call, call `shutdown` of the driver with its
    /// limit (with no driver, nothing), then answer the `Shutdown` command.
    ShutdownDriver,
    Log(String),
}

/// Gives one input to the machine. Returns the effects, in the order in which
/// the actor does them.
pub fn step(machine: &mut Machine, input: Input) -> Vec<Effect> {
    let mut out = Vec::new();
    machine.handle(input, &mut out);
    machine.advance(&mut out);
    out
}

/// The member error kind of a failed `start` or `resume` that is not a failure
/// of the process. `None` for a failure of the process.
fn definite_launch_error(error: &DriverError) -> Option<MemberErrorKind> {
    match error {
        DriverError::LoginNeeded(_) => Some(MemberErrorKind::LoginNeeded),
        DriverError::StartCheck { .. } => Some(MemberErrorKind::StartCheckFailed),
        DriverError::Unsupported(_) | DriverError::InvalidConfig(_) => Some(MemberErrorKind::Other),
        DriverError::NoSession
        | DriverError::UnknownSession(_)
        | DriverError::TurnRunning
        | DriverError::Protocol(_)
        | DriverError::Timeout(_)
        | DriverError::Exited { .. }
        | DriverError::Process(_) => None,
    }
}

/// The name of an event for a `Log` text. It holds no body and no tool input.
fn event_name(event: &DriverEvent) -> &'static str {
    match event {
        DriverEvent::SessionReady { .. } => "SessionReady",
        DriverEvent::TurnStarted { .. } => "TurnStarted",
        DriverEvent::TextDelta { .. } => "TextDelta",
        DriverEvent::ToolCall { .. } => "ToolCall",
        DriverEvent::ToolResult { .. } => "ToolResult",
        DriverEvent::PermissionRequest { .. } => "PermissionRequest",
        DriverEvent::PermissionClosed { .. } => "PermissionClosed",
        DriverEvent::Usage { .. } => "Usage",
        DriverEvent::TurnCompleted { .. } => "TurnCompleted",
        DriverEvent::Compacted { .. } => "Compacted",
        DriverEvent::Error { .. } => "Error",
        DriverEvent::Exited { .. } => "Exited",
    }
}

/// The name of an effect for a `Log` text.
fn effect_name(effect: &Effect) -> &'static str {
    match effect {
        Effect::Start => "Start",
        Effect::Resume(_) => "Resume",
        Effect::PromptFirstTurn(_) => "PromptFirstTurn",
        Effect::Claim(_) => "Claim",
        Effect::Prompt(..) => "Prompt",
        Effect::FinishInputs { .. } => "FinishInputs",
        Effect::SetStatus(_) => "SetStatus",
        Effect::OpenSession { .. } => "OpenSession",
        Effect::BeginTurn { .. } => "BeginTurn",
        Effect::EndTurn { .. } => "EndTurn",
        Effect::Transcript(_) => "Transcript",
        Effect::DropDriver => "DropDriver",
        Effect::EndSession => "EndSession",
        Effect::ShutdownDriver => "ShutdownDriver",
        Effect::Log(_) => "Log",
    }
}

fn exit_text(code: Option<i32>) -> String {
    match code {
        Some(code) => format!("the agent process exited with code {code}"),
        None => "the agent process exited".to_owned(),
    }
}

impl Machine {
    fn log(out: &mut Vec<Effect>, text: impl Into<String>) {
        out.push(Effect::Log(text.into()));
    }

    fn set_status(&self, out: &mut Vec<Effect>) {
        out.push(Effect::SetStatus(self.status()));
    }

    fn handle(&mut self, input: Input, out: &mut Vec<Effect>) {
        if self.state == MemberState::Stopped {
            match input {
                // Each `Shutdown` command needs its answer.
                Input::Shutdown => out.push(Effect::ShutdownDriver),
                // The next startup recovers what a stopped actor left.
                _ => Self::log(out, "the member is stopped; the input is ignored"),
            }
            return;
        }
        if !self.begun && !matches!(input, Input::Begin | Input::Shutdown) {
            Self::log(out, "an input before Begin is ignored");
            return;
        }
        match input {
            Input::Begin => self.on_begin(out),
            Input::Wake => {
                if self.state == MemberState::Idle {
                    self.want_claim = true;
                }
            }
            Input::Retry => self.on_retry(out),
            Input::Shutdown => self.on_shutdown(out),
            Input::ProviderFailed(error) => self.on_provider_failed(&error, out),
            Input::Started(result) => self.on_started(result, out),
            Input::Resumed(result) => self.on_resumed(result, out),
            Input::Prompted(input, result) => self.on_prompted(input, result, out),
            Input::Claimed(input, batch) => self.on_claimed(input, batch, out),
            Input::EffectFailed(effect) => self.on_effect_failed(effect, out),
            Input::Driver(event) => self.on_event(event, out),
        }
    }

    /// The work that is due after each input: a claim in `idle`, the drop of
    /// the driver in `error`, a `Retry` that waited for a call.
    fn advance(&mut self, out: &mut Vec<Effect>) {
        if self.state == MemberState::Stopped || self.call.is_some() {
            return;
        }
        match self.state {
            MemberState::Error => {
                self.drop_driver(out);
                if self.retry_pending {
                    self.retry_pending = false;
                    self.retry(out);
                }
            }
            MemberState::Idle if self.want_claim && self.claim.is_none() => {
                let input = (self.next_input_id)();
                self.claim = Some(input.clone());
                self.want_claim = false;
                out.push(Effect::Claim(input));
            }
            _ => {}
        }
    }

    fn drop_driver(&mut self, out: &mut Vec<Effect>) {
        if self.driver {
            self.driver = false;
            self.tools.clear();
            out.push(Effect::DropDriver);
        }
    }

    // ---- start and resume ----

    fn on_begin(&mut self, out: &mut Vec<Effect>) {
        if self.begun {
            Self::log(out, "a second Begin is ignored");
            return;
        }
        self.begun = true;
        self.restarts = 0;
        self.launch(false, out);
    }

    /// `Start` with no open session, else `Resume`. Drops the old driver first.
    fn launch(&mut self, restarting: bool, out: &mut Vec<Effect>) {
        self.drop_driver(out);
        self.restarting = restarting;
        self.exit_seen = None;
        self.new_session = None;
        let resume = self.open_session.is_some();
        self.launch = Some(Launch {
            resume,
            ready: None,
            result: None,
        });
        self.call = Some(Call::Launch { resume });
        self.driver = true;
        out.push(match &self.open_session {
            Some(session) => Effect::Resume(session.clone()),
            None => Effect::Start,
        });
    }

    fn on_retry(&mut self, out: &mut Vec<Effect>) {
        if self.state != MemberState::Error {
            Self::log(
                out,
                format!("Retry in the state {} is ignored", self.state.as_str()),
            );
            return;
        }
        if self.call.is_some() {
            // The call of the failed start returns first. `advance` retries.
            self.retry_pending = true;
        } else {
            self.retry(out);
        }
    }

    fn retry(&mut self, out: &mut Vec<Effect>) {
        self.state = MemberState::Starting;
        self.error = None;
        self.restarts = 0;
        self.set_status(out);
        self.launch(false, out);
    }

    /// Takes the pending call when it is a launch of this kind. A result in
    /// `error` only ends the call.
    fn take_launch_call(&mut self, resume: bool, name: &str, out: &mut Vec<Effect>) -> bool {
        if self.call != (Some(Call::Launch { resume })) {
            Self::log(out, format!("{name} with no such pending call is ignored"));
            return false;
        }
        self.call = None;
        if self.state == MemberState::Error {
            Self::log(out, format!("{name} after the member error is ignored"));
            return false;
        }
        true
    }

    fn on_provider_failed(&mut self, error: &ProviderError, out: &mut Vec<Effect>) {
        if !matches!(self.call, Some(Call::Launch { .. })) {
            Self::log(out, "ProviderFailed with no pending start is ignored");
            return;
        }
        self.call = None;
        // The actor made no driver.
        self.driver = false;
        if self.state == MemberState::Error {
            return;
        }
        self.enter_error(error.member_error_kind(), error.to_string(), false, out);
    }

    fn on_started(&mut self, result: DriverResult<SessionId>, out: &mut Vec<Effect>) {
        if !self.take_launch_call(false, "Started", out) {
            return;
        }
        match result {
            Ok(session) => {
                if let Some(code) = self.exit_seen.take() {
                    self.on_exit(code, out);
                    return;
                }
                if let Some(launch) = &mut self.launch {
                    launch.result = Some(Some(session));
                }
                self.try_ready(out);
            }
            Err(error) => self.launch_failed(error, out),
        }
    }

    fn on_resumed(&mut self, result: DriverResult<()>, out: &mut Vec<Effect>) {
        if !self.take_launch_call(true, "Resumed", out) {
            return;
        }
        match result {
            Ok(()) => {
                if let Some(code) = self.exit_seen.take() {
                    self.on_exit(code, out);
                    return;
                }
                if let Some(launch) = &mut self.launch {
                    launch.result = Some(None);
                }
                self.try_ready(out);
            }
            Err(error) => self.launch_failed(error, out),
        }
    }

    fn on_session_ready(&mut self, session: &SessionId, route: Route, out: &mut Vec<Effect>) {
        let Some(launch) = self.launch.as_mut().filter(|launch| launch.ready.is_none()) else {
            Self::log(out, "SessionReady with no pending start is ignored");
            return;
        };
        launch.ready = Some(route);
        self.route = Some(route);
        if launch.resume && self.open_session.as_ref() != Some(session) {
            Self::log(
                out,
                format!("SessionReady names the session {session}, not the resumed session"),
            );
        }
        self.try_ready(out);
    }

    /// The session is usable when the call returned `Ok` and `SessionReady`
    /// arrived, in either order.
    fn try_ready(&mut self, out: &mut Vec<Effect>) {
        let Some(launch) = &self.launch else {
            return;
        };
        let (Some(route), Some(result)) = (launch.ready, launch.result.clone()) else {
            return;
        };
        self.launch = None;
        match result {
            // A resumed session needs no first turn (design 10, item 9).
            None => self.become_idle(out),
            Some(session) => {
                self.new_session = Some((session, route));
                let input = (self.next_input_id)();
                self.turn = Some(Turn {
                    input: input.clone(),
                    first: true,
                    id: None,
                    begun: false,
                    early_end: None,
                });
                self.call = Some(Call::Prompt(input.clone()));
                out.push(Effect::PromptFirstTurn(input));
            }
        }
    }

    fn launch_failed(&mut self, error: DriverError, out: &mut Vec<Effect>) {
        let resume = self.launch.as_ref().is_some_and(|launch| launch.resume);
        self.launch = None;
        let exit = self.exit_seen.take();
        // A definite error wins over a seen exit: the driver can stop its
        // process after a failed check.
        if let Some(kind) = definite_launch_error(&error) {
            self.enter_error(kind, error.to_string(), false, out);
            return;
        }
        match error {
            DriverError::UnknownSession(_) if resume => {
                // Design 7: end the session row and start a new session. An
                // automatic restart stays automatic.
                out.push(Effect::EndSession);
                self.open_session = None;
                let restarting = self.restarting;
                self.launch(restarting, out);
            }
            DriverError::Exited { code } => self.on_exit(code, out),
            _ if exit.is_some() => self.on_exit(exit.flatten(), out),
            _ if self.restarting => {
                self.enter_error(
                    MemberErrorKind::ProcessExited,
                    format!("the agent process exited, and the automatic restart failed: {error}"),
                    false,
                    out,
                );
            }
            _ => self.enter_error(MemberErrorKind::Other, error.to_string(), false, out),
        }
    }

    // ---- turns ----

    fn become_idle(&mut self, out: &mut Vec<Effect>) {
        self.state = MemberState::Idle;
        self.error = None;
        // The restart is complete.
        self.restarting = false;
        self.want_claim = true;
        self.set_status(out);
    }

    fn on_claimed(&mut self, input: InputId, batch: Option<TurnBatch>, out: &mut Vec<Effect>) {
        let batch = batch.filter(|batch| !batch.items.is_empty());
        if self.claim.as_ref() != Some(&input) {
            if batch.is_some() {
                // Not ours to run: return its deliveries.
                Self::log(
                    out,
                    format!("a batch for the unknown input {input} is returned"),
                );
                out.push(Effect::FinishInputs {
                    inputs: vec![input],
                    turn: None,
                    outcome: InputOutcome::Retry {
                        count_attempt: false,
                    },
                });
            }
            return;
        }
        self.claim = None;
        let Some(batch) = batch else {
            return;
        };
        if self.state == MemberState::Idle && self.call.is_none() && self.driver {
            self.state = MemberState::Running;
            self.want_claim = false;
            self.turn = Some(Turn {
                input: input.clone(),
                first: false,
                id: None,
                begun: false,
                early_end: None,
            });
            self.call = Some(Call::Prompt(input.clone()));
            self.set_status(out);
            out.push(Effect::Prompt(input, batch));
        } else {
            // The member left `idle` while the claim was open. The deliveries
            // did not reach a turn, so no attempt is counted.
            out.push(Effect::FinishInputs {
                inputs: vec![input],
                turn: None,
                outcome: InputOutcome::Retry {
                    count_attempt: false,
                },
            });
        }
    }

    fn on_prompted(&mut self, input: InputId, result: DriverResult<TurnId>, out: &mut Vec<Effect>) {
        if self.call.as_ref() != Some(&Call::Prompt(input.clone())) {
            Self::log(
                out,
                format!("Prompted for {input} with no such pending call is ignored"),
            );
            return;
        }
        self.call = None;
        if self.state == MemberState::Error {
            Self::log(out, "Prompted after the member error is ignored");
            return;
        }
        let exit = self.exit_seen.take();
        let turn_open = self.turn.as_ref().is_some_and(|turn| turn.input == input);
        match result {
            Ok(turn_id) => {
                let mut early_end = None;
                if let Some(turn) = self.turn.as_mut().filter(|_| turn_open) {
                    match &turn.id {
                        None => turn.id = Some(turn_id.clone()),
                        Some(known) if *known != turn_id => {
                            let text = format!(
                                "prompt returned the turn {turn_id}, but the turn {known} started"
                            );
                            Self::log(out, text);
                        }
                        Some(_) => {}
                    }
                    early_end = turn.early_end.take();
                }
                if let Some(end) = early_end {
                    if end.turn == turn_id {
                        self.on_turn_completed(end.turn, end.stop, &end.inputs, out);
                    } else {
                        Self::log(
                            out,
                            format!("TurnCompleted for the unknown turn {} is ignored", end.turn),
                        );
                    }
                }
                if let Some(code) = exit {
                    self.on_exit(code, out);
                }
            }
            Err(error) => {
                if !turn_open {
                    // The turn ended before the call returned.
                    if let Some(code) = exit {
                        self.on_exit(code, out);
                    } else {
                        Self::log(out, format!("prompt failed after its turn ended: {error}"));
                    }
                    return;
                }
                match error {
                    DriverError::LoginNeeded(_) => {
                        self.enter_error(
                            MemberErrorKind::LoginNeeded,
                            error.to_string(),
                            false,
                            out,
                        );
                    }
                    DriverError::Exited { code } => self.on_exit(code, out),
                    _ if exit.is_some() => self.on_exit(exit.flatten(), out),
                    _ => self.enter_error(MemberErrorKind::Other, error.to_string(), true, out),
                }
            }
        }
    }

    /// Opens the new session at the first sign that its first turn ran
    /// (PRD 6.1).
    fn open_new_session(&mut self, out: &mut Vec<Effect>) {
        if let Some((vendor, route)) = self.new_session.take() {
            self.open_session = Some(vendor.clone());
            out.push(Effect::OpenSession { vendor, route });
        }
    }

    fn on_turn_started(&mut self, turn_id: TurnId, out: &mut Vec<Effect>) {
        let Some(turn) = self.turn.as_mut().filter(|turn| !turn.begun) else {
            Self::log(
                out,
                format!("TurnStarted {turn_id} with no prompt that waits is ignored"),
            );
            return;
        };
        if let Some(known) = &turn.id
            && *known != turn_id
        {
            Self::log(
                out,
                format!("TurnStarted {turn_id}, but prompt returned the turn {known}"),
            );
        }
        turn.id = Some(turn_id.clone());
        turn.begun = true;
        let input = turn.input.clone();
        if turn.first {
            self.open_new_session(out);
        }
        // Keep only the tool calls of the last turn for a late result.
        let last = self.last_turn.clone();
        self.tools.retain(|_, turn| Some(&*turn) == last.as_ref());
        out.push(Effect::BeginTurn {
            turn: turn_id,
            input,
        });
    }

    fn on_turn_completed(
        &mut self,
        turn_id: TurnId,
        stop: StopReason,
        inputs: &[InputId],
        out: &mut Vec<Effect>,
    ) {
        // A `TurnCompleted` before `Prompted` and before `TurnStarted`: the
        // turn has no ID yet. Keep it until `Prompted` gives the ID.
        if let Some(turn) = self.turn.as_mut()
            && turn.id.is_none()
            && self.call == Some(Call::Prompt(turn.input.clone()))
        {
            turn.early_end = Some(EarlyEnd {
                turn: turn_id,
                stop,
                inputs: inputs.to_vec(),
            });
            return;
        }
        // Only a turn whose ID the machine knows can end, so that a stray event
        // cannot make the member `idle` while its turn runs.
        let Some(turn) = self.turn.take_if(|turn| turn.id.as_ref() == Some(&turn_id)) else {
            Self::log(
                out,
                format!("TurnCompleted for the unknown turn {turn_id} is ignored"),
            );
            return;
        };
        if turn.begun {
            out.push(Effect::EndTurn {
                turn: turn_id.clone(),
                stop,
            });
        } else {
            Self::log(
                out,
                format!("TurnCompleted for the turn {turn_id} came with no TurnStarted"),
            );
            if turn.first {
                // The turn ran, so the session is durable.
                self.open_new_session(out);
            }
        }
        self.last_turn = Some(turn_id.clone());
        // The process works: a later exit gets its automatic restarts again.
        self.restarts = 0;
        if turn.first {
            // A failed first turn still made the session durable: the member
            // is `idle` (design 4.2).
            if stop == StopReason::Failed {
                Self::log(out, "the first turn failed");
            }
        } else {
            if !inputs.contains(&turn.input) {
                Self::log(
                    out,
                    format!(
                        "TurnCompleted for the turn {turn_id} does not list its input {}",
                        turn.input
                    ),
                );
            }
            let outcome = match stop {
                StopReason::Completed | StopReason::Interrupted => InputOutcome::Done,
                StopReason::Failed => InputOutcome::Retry {
                    count_attempt: true,
                },
            };
            out.push(Effect::FinishInputs {
                inputs: vec![turn.input],
                turn: Some(turn_id),
                outcome,
            });
        }
        self.become_idle(out);
    }

    // ---- effect failures ----

    /// Design 4.2, "Effect results": what a failed hub or store effect does.
    fn on_effect_failed(&mut self, effect: Effect, out: &mut Vec<Effect>) {
        let name = effect_name(&effect);
        match effect {
            Effect::Claim(input) => {
                if self.claim.as_ref() == Some(&input) {
                    // A failed claim changed nothing. Claim again when `idle`.
                    self.claim = None;
                    self.want_claim = true;
                    Self::log(out, format!("the claim {input} failed; claim again"));
                } else {
                    Self::log(
                        out,
                        format!("a failure of the old claim {input} is ignored"),
                    );
                }
            }
            // The deliveries stay `in_turn` until a finish succeeds. A finish
            // is idempotent: send it again.
            Effect::FinishInputs { .. } => {
                Self::log(out, "FinishInputs failed; send it again");
                out.push(effect);
            }
            // The latest status wins.
            Effect::SetStatus(_) => self.set_status(out),
            Effect::OpenSession { ref vendor, .. } => {
                if self.open_session.as_ref() == Some(vendor) {
                    Self::log(out, "OpenSession failed; send it again");
                    out.push(effect);
                } else {
                    Self::log(out, "a failure of an old OpenSession is ignored");
                }
            }
            Effect::EndSession => {
                // The old row must end before the row of a new session can
                // open (`one_open_session`). At most one `EndSession` is open
                // at a time, so this cannot end a newer row.
                Self::log(out, "EndSession failed; send it again");
                out.push(effect);
            }
            Effect::BeginTurn { .. } | Effect::EndTurn { .. } | Effect::Transcript(_) => {
                // A record of the transcript. No member state and no delivery
                // depends on it. The startup closes a turn row that stays open.
                Self::log(out, format!("{name} failed; the record is lost"));
            }
            Effect::Start
            | Effect::Resume(_)
            | Effect::PromptFirstTurn(_)
            | Effect::Prompt(..)
            | Effect::DropDriver
            | Effect::ShutdownDriver
            | Effect::Log(_) => {
                Self::log(
                    out,
                    format!("EffectFailed is not the result of {name}; it is ignored"),
                );
            }
        }
    }

    // ---- events ----

    fn on_event(&mut self, event: DriverEvent, out: &mut Vec<Effect>) {
        if self.state == MemberState::Error {
            // The driver is dropped or is about to be.
            Self::log(
                out,
                format!("{} in the state error is ignored", event_name(&event)),
            );
            return;
        }
        match event {
            DriverEvent::SessionReady { session_id, route } => {
                self.on_session_ready(&session_id, route, out);
            }
            DriverEvent::TurnStarted { turn_id } => self.on_turn_started(turn_id, out),
            DriverEvent::TurnCompleted {
                turn_id,
                stop,
                inputs,
            } => self.on_turn_completed(turn_id, stop, &inputs, out),
            DriverEvent::Exited { code } => {
                if self.call.is_some() {
                    // The call returns an error or a result next. Act then, so
                    // that no driver call is dropped by surprise.
                    self.exit_seen = Some(code);
                } else {
                    self.on_exit(code, out);
                }
            }
            DriverEvent::Error {
                kind: ErrorKind::LoginNeeded,
                ref message,
                ..
            } => {
                let message = message.clone();
                self.transcript(event, out);
                self.enter_error(MemberErrorKind::LoginNeeded, message, false, out);
            }
            DriverEvent::Error { .. }
            | DriverEvent::TextDelta { .. }
            | DriverEvent::ToolCall { .. }
            | DriverEvent::ToolResult { .. }
            | DriverEvent::Usage { .. } => self.transcript(event, out),
            DriverEvent::PermissionRequest { .. }
            | DriverEvent::PermissionClosed { .. }
            | DriverEvent::Compacted { .. } => {
                Self::log(out, format!("{} is not handled in M1", event_name(&event)));
            }
        }
    }

    fn current_turn(&self) -> Option<TurnId> {
        self.turn
            .as_ref()
            .filter(|turn| turn.begun)
            .and_then(|turn| turn.id.clone())
    }

    /// Gives the event to the transcript of its turn.
    fn transcript(&mut self, event: DriverEvent, out: &mut Vec<Effect>) {
        let turn = match &event {
            DriverEvent::ToolResult { id, .. } => {
                self.tools.remove(id).or_else(|| self.current_turn())
            }
            // A late `Usage` belongs to the turn that ended last.
            DriverEvent::Usage { .. } => self.current_turn().or_else(|| self.last_turn.clone()),
            _ => self.current_turn(),
        };
        let Some(turn) = turn else {
            Self::log(
                out,
                format!("{} with no turn is ignored", event_name(&event)),
            );
            return;
        };
        if let DriverEvent::ToolCall { id, .. } = &event {
            if self.tools.len() < MAX_OPEN_TOOL_CALLS {
                self.tools.insert(id.clone(), turn.clone());
            } else {
                Self::log(
                    out,
                    "too many open tool calls; a late result goes to the open turn",
                );
            }
        }
        out.push(Effect::Transcript(TranscriptItem { turn, event }));
    }

    // ---- failures ----

    /// Ends the open turn: `EndTurn` when it began, and the retry of its input.
    fn abort_turn(&mut self, stop: StopReason, count_attempt: bool, out: &mut Vec<Effect>) {
        let Some(turn) = self.turn.take() else {
            return;
        };
        if turn.begun
            && let Some(id) = &turn.id
        {
            out.push(Effect::EndTurn {
                turn: id.clone(),
                stop,
            });
            self.last_turn = Some(id.clone());
        }
        if !turn.first {
            out.push(Effect::FinishInputs {
                inputs: vec![turn.input],
                turn: turn.id,
                outcome: InputOutcome::Retry { count_attempt },
            });
        }
    }

    /// The process of the driver exited (design 7, PRD 8.6).
    fn on_exit(&mut self, code: Option<i32>, out: &mut Vec<Effect>) {
        self.exit_seen = None;
        self.launch = None;
        self.new_session = None;
        self.abort_turn(StopReason::Failed, true, out);
        // `SetStatus` comes before `DropDriver` on each path: the shutdown of a
        // driver can take its full limit. `advance` and `launch` drop it.
        if self.restarting {
            self.enter_error(
                MemberErrorKind::ProcessExited,
                format!(
                    "{} before the automatic restart was complete",
                    exit_text(code)
                ),
                false,
                out,
            );
            return;
        }
        if self.restarts >= MAX_RESTARTS_WITHOUT_TURN {
            self.enter_error(
                MemberErrorKind::ProcessExited,
                format!(
                    "{}; {} automatic restarts in a row gave no completed turn",
                    exit_text(code),
                    self.restarts
                ),
                false,
                out,
            );
            return;
        }
        self.restarts += 1;
        Self::log(out, format!("{}; one automatic restart", exit_text(code)));
        if self.state != MemberState::Starting {
            self.state = MemberState::Starting;
            self.error = None;
            self.set_status(out);
        }
        self.launch(true, out);
    }

    /// Goes to `error`. `advance` drops the driver when no call is pending.
    fn enter_error(
        &mut self,
        kind: MemberErrorKind,
        message: String,
        count_attempt: bool,
        out: &mut Vec<Effect>,
    ) {
        self.abort_turn(StopReason::Failed, count_attempt, out);
        self.launch = None;
        self.new_session = None;
        self.exit_seen = None;
        self.restarting = false;
        self.want_claim = false;
        self.state = MemberState::Error;
        self.error = Some(MemberError { kind, message });
        self.set_status(out);
    }

    /// Design 4.4, "Shutdown": the inputs return to `pending` with no attempt
    /// counted, and the driver stops. The actor does not wait for a turn.
    fn on_shutdown(&mut self, out: &mut Vec<Effect>) {
        let mut inputs = Vec::new();
        let mut turn_id = None;
        if let Some(turn) = self.turn.take() {
            if turn.begun
                && let Some(id) = &turn.id
            {
                out.push(Effect::EndTurn {
                    turn: id.clone(),
                    stop: StopReason::Interrupted,
                });
            }
            if !turn.first {
                inputs.push(turn.input);
            }
            turn_id = turn.id;
        }
        // The hub handles the claim before this finish: one channel, in order.
        if let Some(claim) = self.claim.take() {
            inputs.push(claim);
        }
        if !inputs.is_empty() {
            out.push(Effect::FinishInputs {
                inputs,
                turn: turn_id,
                outcome: InputOutcome::Retry {
                    count_attempt: false,
                },
            });
        }
        self.state = MemberState::Stopped;
        self.error = None;
        self.call = None;
        self.launch = None;
        self.driver = false;
        self.tools.clear();
        out.push(Effect::ShutdownDriver);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::drivers::{CompactionCause, StartCheck};
    use crate::hub::TurnItem;
    use crate::model::{MemberKind, MessageKind, ProviderId};

    // ---- helpers ----

    fn counter() -> InputIdSource {
        let mut n = 0u32;
        Box::new(move || {
            n += 1;
            InputId::from(format!("in-{n}"))
        })
    }

    fn input(n: u32) -> InputId {
        InputId::from(format!("in-{n}"))
    }

    fn session(text: &str) -> SessionId {
        SessionId::from(text)
    }

    fn turn(text: &str) -> TurnId {
        TurnId::from(text)
    }

    const ROUTE: Route = Route::Subscription;

    fn batch() -> TurnBatch {
        TurnBatch {
            room_name: "room".to_owned(),
            recipient_name: "impl".to_owned(),
            items: vec![TurnItem {
                seq: 1,
                from_name: "human".to_owned(),
                from_kind: MemberKind::Human,
                kind: MessageKind::Task,
                reply_to: None,
                body: "Fix the bug.".to_owned(),
            }],
            roster: None,
        }
    }

    fn status(state: MemberState) -> MemberStatus {
        MemberStatus {
            state,
            error: None,
            route: Some(ROUTE),
        }
    }

    fn ready(id: &str) -> Input {
        Input::Driver(DriverEvent::SessionReady {
            session_id: session(id),
            route: ROUTE,
        })
    }

    fn started(id: &str) -> Input {
        Input::Driver(DriverEvent::TurnStarted { turn_id: turn(id) })
    }

    fn completed(id: &str, stop: StopReason, inputs: Vec<InputId>) -> Input {
        Input::Driver(DriverEvent::TurnCompleted {
            turn_id: turn(id),
            stop,
            inputs,
        })
    }

    fn exited() -> Input {
        Input::Driver(DriverEvent::Exited { code: Some(1) })
    }

    fn login_event() -> DriverEvent {
        DriverEvent::Error {
            message: "Not logged in".to_owned(),
            kind: ErrorKind::LoginNeeded,
            recoverable: false,
        }
    }

    fn retry(count_attempt: bool) -> InputOutcome {
        InputOutcome::Retry { count_attempt }
    }

    /// The effects of one step with no `Log` effect.
    fn run(machine: &mut Machine, input: Input) -> Vec<Effect> {
        step(machine, input)
            .into_iter()
            .filter(|effect| !matches!(effect, Effect::Log(_)))
            .collect()
    }

    /// The error kind of the `SetStatus` effect at `index`.
    fn error_status(effects: &[Effect], index: usize) -> MemberErrorKind {
        match &effects[index] {
            Effect::SetStatus(MemberStatus {
                state: MemberState::Error,
                error: Some(error),
                ..
            }) => error.kind,
            other => panic!("no error status at {index}: {other:?} in {effects:?}"),
        }
    }

    /// A new member up to the first turn: `start`, `SessionReady`, and
    /// `PromptFirstTurn(in-1)`.
    fn prompting_first_turn() -> Machine {
        let mut m = Machine::new(None, counter());
        assert_eq!(run(&mut m, Input::Begin), vec![Effect::Start]);
        assert_eq!(run(&mut m, Input::Started(Ok(session("s1")))), vec![]);
        assert_eq!(
            run(&mut m, ready("s1")),
            vec![Effect::PromptFirstTurn(input(1))]
        );
        m
    }

    /// A new member after its first turn: `idle`, and the claim `in-2` is open.
    fn idle_new() -> Machine {
        let mut m = prompting_first_turn();
        assert_eq!(
            run(&mut m, Input::Prompted(input(1), Ok(turn("t1")))),
            vec![]
        );
        run(&mut m, started("t1"));
        let effects = run(
            &mut m,
            completed("t1", StopReason::Completed, vec![input(1)]),
        );
        assert_eq!(effects.last(), Some(&Effect::Claim(input(2))));
        assert_eq!(m.state(), MemberState::Idle);
        m
    }

    /// A resumed member: `idle`, and the claim `in-1` is open.
    fn idle_resumed() -> Machine {
        let mut m = Machine::new(Some(session("s0")), counter());
        assert_eq!(
            run(&mut m, Input::Begin),
            vec![Effect::Resume(session("s0"))]
        );
        assert_eq!(run(&mut m, Input::Resumed(Ok(()))), vec![]);
        assert_eq!(
            run(&mut m, ready("s0")),
            vec![
                Effect::SetStatus(status(MemberState::Idle)),
                Effect::Claim(input(1))
            ]
        );
        m
    }

    /// Answers the open claim `claim` with a batch and starts the turn `id`.
    fn run_turn(m: &mut Machine, claim: InputId, id: &str) {
        assert_eq!(
            run(m, Input::Claimed(claim.clone(), Some(batch()))),
            vec![
                Effect::SetStatus(status(MemberState::Running)),
                Effect::Prompt(claim.clone(), batch())
            ]
        );
        assert_eq!(run(m, Input::Prompted(claim.clone(), Ok(turn(id)))), vec![]);
        assert_eq!(
            run(m, started(id)),
            vec![Effect::BeginTurn {
                turn: turn(id),
                input: claim
            }]
        );
        assert_eq!(m.state(), MemberState::Running);
    }

    fn running_resumed() -> Machine {
        let mut m = idle_resumed();
        run_turn(&mut m, input(1), "t1");
        m
    }

    /// Each input after a shutdown gives only `Log`, and `Shutdown` gives
    /// `ShutdownDriver` again.
    fn assert_quiet(m: &mut Machine) {
        for later in [
            Input::Begin,
            Input::Wake,
            Input::Retry,
            exited(),
            started("tx"),
            completed("t1", StopReason::Completed, vec![]),
            Input::Claimed(input(99), Some(batch())),
            Input::Started(Ok(session("sx"))),
            Input::Prompted(input(1), Ok(turn("t1"))),
        ] {
            assert_eq!(run(m, later), vec![]);
        }
        assert_eq!(run(m, Input::Shutdown), vec![Effect::ShutdownDriver]);
        assert_eq!(m.state(), MemberState::Stopped);
        // An error is set only in the state `error`.
        assert_eq!(m.status().error, None);
    }

    // ---- one test for each row of the table of design 4.2 ----

    #[test]
    fn row_new_with_no_session_row_gives_start() {
        let mut m = Machine::new(None, counter());
        assert_eq!(m.state(), MemberState::Starting);
        assert_eq!(run(&mut m, Input::Begin), vec![Effect::Start]);
        assert_eq!(m.state(), MemberState::Starting);
    }

    #[test]
    fn row_new_with_a_session_row_gives_resume() {
        let mut m = Machine::new(Some(session("s0")), counter());
        assert_eq!(
            run(&mut m, Input::Begin),
            vec![Effect::Resume(session("s0"))]
        );
        assert_eq!(m.state(), MemberState::Starting);
        assert_eq!(m.open_session(), Some(&session("s0")));
    }

    #[test]
    fn row_starting_session_ready_after_start_gives_prompt_first_turn() {
        let m = prompting_first_turn();
        assert_eq!(m.state(), MemberState::Starting);
        // The session is not durable yet (PRD 6.1).
        assert_eq!(m.open_session(), None);
    }

    #[test]
    fn row_starting_session_ready_before_the_start_result_also_gives_one_prompt() {
        let mut m = Machine::new(None, counter());
        run(&mut m, Input::Begin);
        // The actor drains events while `start` is pending.
        assert_eq!(run(&mut m, ready("s1")), vec![]);
        assert_eq!(
            run(&mut m, Input::Started(Ok(session("s1")))),
            vec![Effect::PromptFirstTurn(input(1))]
        );
        // A second `SessionReady` does nothing.
        assert_eq!(run(&mut m, ready("s1")), vec![]);
    }

    #[test]
    fn row_starting_first_turn_started_gives_open_session_and_begin_turn() {
        let mut m = prompting_first_turn();
        assert_eq!(
            run(&mut m, Input::Prompted(input(1), Ok(turn("t1")))),
            vec![]
        );
        assert_eq!(
            run(&mut m, started("t1")),
            vec![
                Effect::OpenSession {
                    vendor: session("s1"),
                    route: ROUTE
                },
                Effect::BeginTurn {
                    turn: turn("t1"),
                    input: input(1)
                }
            ]
        );
        assert_eq!(m.state(), MemberState::Starting);
        assert_eq!(m.open_session(), Some(&session("s1")));
    }

    #[test]
    fn row_starting_first_turn_completed_gives_end_turn_idle_and_claim() {
        let mut m = prompting_first_turn();
        run(&mut m, Input::Prompted(input(1), Ok(turn("t1"))));
        run(&mut m, started("t1"));
        assert_eq!(
            run(
                &mut m,
                completed("t1", StopReason::Completed, vec![input(1)])
            ),
            vec![
                Effect::EndTurn {
                    turn: turn("t1"),
                    stop: StopReason::Completed
                },
                Effect::SetStatus(status(MemberState::Idle)),
                Effect::Claim(input(2))
            ]
        );
        assert_eq!(m.state(), MemberState::Idle);
    }

    #[test]
    fn a_new_session_resumes_after_its_first_turn() {
        let mut m = idle_new();
        assert_eq!(m.open_session(), Some(&session("s1")));
        let effects = run(&mut m, exited());
        assert_eq!(effects.last(), Some(&Effect::Resume(session("s1"))));
    }

    #[test]
    fn row_starting_session_ready_after_resume_gives_idle_and_claim() {
        let m = idle_resumed();
        assert_eq!(m.state(), MemberState::Idle);
        assert_eq!(m.status(), status(MemberState::Idle));
    }

    #[test]
    fn row_idle_wake_gives_claim() {
        let mut m = idle_resumed();
        assert_eq!(run(&mut m, Input::Claimed(input(1), None)), vec![]);
        assert_eq!(run(&mut m, Input::Wake), vec![Effect::Claim(input(2))]);
        assert_eq!(m.state(), MemberState::Idle);
    }

    #[test]
    fn row_idle_claimed_some_gives_running_prompt_then_begin_turn_on_turn_started() {
        let m = running_resumed();
        assert_eq!(m.status(), status(MemberState::Running));
    }

    #[test]
    fn row_idle_claimed_none_gives_nothing() {
        let mut m = idle_resumed();
        assert_eq!(run(&mut m, Input::Claimed(input(1), None)), vec![]);
        assert_eq!(m.state(), MemberState::Idle);
    }

    #[test]
    fn row_running_turn_completed_completed_or_interrupted_gives_done_and_claim() {
        for stop in [StopReason::Completed, StopReason::Interrupted] {
            let mut m = running_resumed();
            assert_eq!(
                run(&mut m, completed("t1", stop, vec![input(1)])),
                vec![
                    Effect::EndTurn {
                        turn: turn("t1"),
                        stop
                    },
                    Effect::FinishInputs {
                        inputs: vec![input(1)],
                        turn: Some(turn("t1")),
                        outcome: InputOutcome::Done
                    },
                    Effect::SetStatus(status(MemberState::Idle)),
                    Effect::Claim(input(2))
                ]
            );
            assert_eq!(m.state(), MemberState::Idle);
        }
    }

    #[test]
    fn row_running_turn_completed_failed_gives_a_counted_retry() {
        let mut m = running_resumed();
        assert_eq!(
            run(&mut m, completed("t1", StopReason::Failed, vec![input(1)])),
            vec![
                Effect::EndTurn {
                    turn: turn("t1"),
                    stop: StopReason::Failed
                },
                Effect::FinishInputs {
                    inputs: vec![input(1)],
                    turn: Some(turn("t1")),
                    outcome: retry(true)
                },
                Effect::SetStatus(status(MemberState::Idle)),
                Effect::Claim(input(2))
            ]
        );
        assert_eq!(m.state(), MemberState::Idle);
    }

    #[test]
    fn row_running_turn_completed_failed_after_a_login_error_counts_nothing() {
        let mut m = running_resumed();
        let effects = run(&mut m, Input::Driver(login_event()));
        assert!(effects.contains(&Effect::FinishInputs {
            inputs: vec![input(1)],
            turn: Some(turn("t1")),
            outcome: retry(false)
        }));
        // The driver is dropped: its `TurnCompleted` counts no attempt.
        assert_eq!(
            run(&mut m, completed("t1", StopReason::Failed, vec![input(1)])),
            vec![]
        );
        assert_eq!(m.state(), MemberState::Error);
    }

    #[test]
    fn row_running_wake_gives_nothing() {
        let mut m = running_resumed();
        assert_eq!(run(&mut m, Input::Wake), vec![]);
        assert_eq!(m.state(), MemberState::Running);
        // The deliveries wait: the claim comes after the turn.
        let effects = run(
            &mut m,
            completed("t1", StopReason::Completed, vec![input(1)]),
        );
        assert_eq!(effects.last(), Some(&Effect::Claim(input(2))));
    }

    #[test]
    fn row_exited_first_time_in_a_turn_gives_a_counted_retry_and_resume() {
        let mut m = running_resumed();
        assert_eq!(
            run(&mut m, exited()),
            vec![
                Effect::EndTurn {
                    turn: turn("t1"),
                    stop: StopReason::Failed
                },
                Effect::FinishInputs {
                    inputs: vec![input(1)],
                    turn: Some(turn("t1")),
                    outcome: retry(true)
                },
                Effect::SetStatus(status(MemberState::Starting)),
                Effect::DropDriver,
                Effect::Resume(session("s0"))
            ]
        );
        assert_eq!(m.state(), MemberState::Starting);
    }

    #[test]
    fn row_exited_first_time_with_no_session_row_gives_start() {
        let mut m = prompting_first_turn();
        // Before the first `TurnStarted` the session is not durable.
        assert_eq!(run(&mut m, exited()), vec![]);
        assert_eq!(
            run(
                &mut m,
                Input::Prompted(input(1), Err(DriverError::Exited { code: Some(1) }))
            ),
            vec![Effect::DropDriver, Effect::Start]
        );
        assert_eq!(m.state(), MemberState::Starting);
    }

    #[test]
    fn row_exited_first_time_in_each_state() {
        // Idle: no input is in a turn.
        let mut m = idle_resumed();
        assert_eq!(
            run(&mut m, exited()),
            vec![
                Effect::SetStatus(status(MemberState::Starting)),
                Effect::DropDriver,
                Effect::Resume(session("s0"))
            ]
        );
        // Starting, in the first turn: the session row is open.
        let mut m = prompting_first_turn();
        run(&mut m, Input::Prompted(input(1), Ok(turn("t1"))));
        run(&mut m, started("t1"));
        assert_eq!(
            run(&mut m, exited()),
            vec![
                Effect::EndTurn {
                    turn: turn("t1"),
                    stop: StopReason::Failed
                },
                Effect::DropDriver,
                Effect::Resume(session("s1"))
            ]
        );
    }

    #[test]
    fn row_exited_directly_after_an_automatic_resume_gives_error() {
        let mut m = running_resumed();
        run(&mut m, exited());
        // The second exit arrives while the automatic `resume` is pending.
        assert_eq!(run(&mut m, exited()), vec![]);
        let effects = run(
            &mut m,
            Input::Resumed(Err(DriverError::Exited { code: None })),
        );
        assert_eq!(effects.len(), 2, "{effects:?}");
        assert_eq!(error_status(&effects, 0), MemberErrorKind::ProcessExited);
        assert_eq!(effects[1], Effect::DropDriver);
        assert_eq!(m.state(), MemberState::Error);

        // The same exit before the resumed member is `idle`.
        let mut m = running_resumed();
        run(&mut m, exited());
        run(&mut m, Input::Resumed(Ok(())));
        let effects = run(&mut m, exited());
        assert_eq!(error_status(&effects, 0), MemberErrorKind::ProcessExited);
        assert_eq!(effects[1], Effect::DropDriver);
    }

    #[test]
    fn an_idle_member_gets_one_restart_for_each_exit_up_to_the_limit() {
        // PRD 8.6: one automatic resume for each unexpected exit. A resume
        // that reached `idle` was a success.
        let mut m = idle_resumed();
        run(&mut m, Input::Claimed(input(1), None));
        for round in 1..=MAX_RESTARTS_WITHOUT_TURN {
            let effects = run(&mut m, exited());
            assert_eq!(
                effects.last(),
                Some(&Effect::Resume(session("s0"))),
                "round {round}"
            );
            run(&mut m, Input::Resumed(Ok(())));
            let effects = run(&mut m, ready("s0"));
            assert_eq!(m.state(), MemberState::Idle);
            let Some(Effect::Claim(claim)) = effects.last().cloned() else {
                panic!("no claim: {effects:?}");
            };
            run(&mut m, Input::Claimed(claim, None));
        }
        // The next exit with no completed turn ends the loop.
        let effects = run(&mut m, exited());
        assert_eq!(error_status(&effects, 0), MemberErrorKind::ProcessExited);
        assert_eq!(effects[1..], [Effect::DropDriver]);
    }

    #[test]
    fn a_completed_turn_resets_the_restart_count() {
        let mut m = idle_resumed();
        for next in 1..=(MAX_RESTARTS_WITHOUT_TURN * 2) {
            run_turn(&mut m, input(next), &format!("t{next}"));
            run(
                &mut m,
                completed(
                    &format!("t{next}"),
                    StopReason::Completed,
                    vec![input(next)],
                ),
            );
            // The claim after the turn is open: the exit keeps it open.
            let effects = run(&mut m, exited());
            assert_eq!(effects.last(), Some(&Effect::Resume(session("s0"))));
            run(&mut m, Input::Resumed(Ok(())));
            run(&mut m, ready("s0"));
        }
        assert_eq!(m.state(), MemberState::Idle);
    }

    #[test]
    fn exits_in_turns_end_the_deliveries_and_then_the_loop() {
        // Design 4.2: each exit in a turn counts one attempt, so the hub sets
        // the delivery `failed` at the third. Then no turn runs, and the
        // restart limit ends the loop.
        let mut m = idle_resumed();
        let mut claim = input(1);
        let mut counted = 0;
        for round in 0..MAX_RESTARTS_WITHOUT_TURN {
            run_turn(&mut m, claim.clone(), &format!("t{round}"));
            let effects = run(&mut m, exited());
            assert!(effects.contains(&Effect::FinishInputs {
                inputs: vec![claim.clone()],
                turn: Some(turn(&format!("t{round}"))),
                outcome: retry(true)
            }));
            counted += 1;
            run(&mut m, Input::Resumed(Ok(())));
            let effects = run(&mut m, ready("s0"));
            let Some(Effect::Claim(next)) = effects.last().cloned() else {
                panic!("no claim: {effects:?}");
            };
            claim = next;
        }
        assert_eq!(counted, 3);
        // The hub has no delivery left: an empty answer, then an exit.
        run(&mut m, Input::Claimed(claim, None));
        let effects = run(&mut m, exited());
        assert_eq!(error_status(&effects, 0), MemberErrorKind::ProcessExited);
    }

    #[test]
    fn row_a_failed_resume_directly_after_an_automatic_resume_gives_error() {
        let mut m = running_resumed();
        run(&mut m, exited());
        let effects = run(
            &mut m,
            Input::Resumed(Err(DriverError::Protocol("broken pipe".to_owned()))),
        );
        assert_eq!(error_status(&effects, 0), MemberErrorKind::ProcessExited);
        assert_eq!(effects[1], Effect::DropDriver);
        assert_eq!(effects.len(), 2);
    }

    #[test]
    fn an_exit_after_a_turn_started_on_the_resumed_driver_resumes_again() {
        let mut m = running_resumed();
        run(&mut m, exited());
        run(&mut m, Input::Resumed(Ok(())));
        run(&mut m, ready("s0"));
        run_turn(&mut m, input(2), "t2");
        let effects = run(&mut m, exited());
        assert_eq!(effects.last(), Some(&Effect::Resume(session("s0"))));
        assert_eq!(m.state(), MemberState::Starting);
    }

    #[test]
    fn row_login_needed_as_an_event_gives_error_and_a_retry_with_no_count() {
        let mut m = running_resumed();
        let event = login_event();
        assert_eq!(
            run(&mut m, Input::Driver(event.clone())),
            vec![
                Effect::Transcript(TranscriptItem {
                    turn: turn("t1"),
                    event
                }),
                Effect::EndTurn {
                    turn: turn("t1"),
                    stop: StopReason::Failed
                },
                Effect::FinishInputs {
                    inputs: vec![input(1)],
                    turn: Some(turn("t1")),
                    outcome: retry(false)
                },
                Effect::SetStatus(MemberStatus {
                    state: MemberState::Error,
                    error: Some(MemberError {
                        kind: MemberErrorKind::LoginNeeded,
                        message: "Not logged in".to_owned()
                    }),
                    route: Some(ROUTE)
                }),
                Effect::DropDriver
            ]
        );
    }

    #[test]
    fn row_login_needed_from_start_gives_error() {
        let mut m = Machine::new(None, counter());
        run(&mut m, Input::Begin);
        let effects = run(
            &mut m,
            Input::Started(Err(DriverError::LoginNeeded("not logged in".to_owned()))),
        );
        assert_eq!(error_status(&effects, 0), MemberErrorKind::LoginNeeded);
        assert_eq!(effects[1..], [Effect::DropDriver]);
    }

    #[test]
    fn row_login_needed_from_resume_gives_error() {
        let mut m = Machine::new(Some(session("s0")), counter());
        run(&mut m, Input::Begin);
        let effects = run(
            &mut m,
            Input::Resumed(Err(DriverError::LoginNeeded("expired".to_owned()))),
        );
        assert_eq!(error_status(&effects, 0), MemberErrorKind::LoginNeeded);
        assert_eq!(effects[1..], [Effect::DropDriver]);
    }

    #[test]
    fn row_login_needed_after_an_automatic_resume_is_still_login_needed() {
        let mut m = running_resumed();
        run(&mut m, exited());
        let effects = run(
            &mut m,
            Input::Resumed(Err(DriverError::LoginNeeded("expired".to_owned()))),
        );
        assert_eq!(error_status(&effects, 0), MemberErrorKind::LoginNeeded);
    }

    #[test]
    fn row_login_needed_from_prompt_gives_a_retry_with_no_count() {
        let mut m = idle_resumed();
        run(&mut m, Input::Claimed(input(1), Some(batch())));
        let effects = run(
            &mut m,
            Input::Prompted(input(1), Err(DriverError::LoginNeeded("x".to_owned()))),
        );
        assert_eq!(
            effects[0],
            Effect::FinishInputs {
                inputs: vec![input(1)],
                turn: None,
                outcome: retry(false)
            }
        );
        assert_eq!(error_status(&effects, 1), MemberErrorKind::LoginNeeded);
        assert_eq!(effects[2..], [Effect::DropDriver]);
    }

    #[test]
    fn row_error_retry_gives_resume_or_start() {
        // With a session row: `Resume`.
        let mut m = running_resumed();
        run(&mut m, exited());
        run(&mut m, exited());
        run(
            &mut m,
            Input::Resumed(Err(DriverError::Exited { code: None })),
        );
        assert_eq!(m.state(), MemberState::Error);
        assert_eq!(
            run(&mut m, Input::Retry),
            vec![
                Effect::SetStatus(status(MemberState::Starting)),
                Effect::Resume(session("s0"))
            ]
        );
        assert_eq!(m.state(), MemberState::Starting);
        assert_eq!(m.status().error, None);

        // With no session row: `Start`.
        let mut m = Machine::new(None, counter());
        run(&mut m, Input::Begin);
        run(
            &mut m,
            Input::Started(Err(DriverError::LoginNeeded("x".to_owned()))),
        );
        let effects = run(&mut m, Input::Retry);
        assert_eq!(effects.last(), Some(&Effect::Start));
        // `Retry` is a new start: an exit gets its automatic restart again.
        run(&mut m, Input::Started(Ok(session("s2"))));
        run(&mut m, ready("s2"));
        let effects = run(
            &mut m,
            Input::Prompted(input(1), Err(DriverError::Exited { code: None })),
        );
        assert_eq!(effects.last(), Some(&Effect::Start));
    }

    #[test]
    fn row_shutdown_in_each_state() {
        // Before `Begin`.
        let mut m = Machine::new(None, counter());
        assert_eq!(run(&mut m, Input::Shutdown), vec![Effect::ShutdownDriver]);
        assert_quiet(&mut m);

        // Starting, with `start` pending: the actor drops the call.
        let mut m = Machine::new(None, counter());
        run(&mut m, Input::Begin);
        assert_eq!(run(&mut m, Input::Shutdown), vec![Effect::ShutdownDriver]);
        assert_quiet(&mut m);

        // Starting, in the first turn: no input carries a delivery.
        let mut m = prompting_first_turn();
        run(&mut m, started("t1"));
        assert_eq!(
            run(&mut m, Input::Shutdown),
            vec![
                Effect::EndTurn {
                    turn: turn("t1"),
                    stop: StopReason::Interrupted
                },
                Effect::ShutdownDriver
            ]
        );
        assert_quiet(&mut m);

        // Idle, with a claim that the hub did not answer.
        let mut m = idle_resumed();
        assert_eq!(
            run(&mut m, Input::Shutdown),
            vec![
                Effect::FinishInputs {
                    inputs: vec![input(1)],
                    turn: None,
                    outcome: retry(false)
                },
                Effect::ShutdownDriver
            ]
        );
        assert_quiet(&mut m);

        // Idle, with no claim.
        let mut m = idle_resumed();
        run(&mut m, Input::Claimed(input(1), None));
        assert_eq!(run(&mut m, Input::Shutdown), vec![Effect::ShutdownDriver]);
        assert_quiet(&mut m);

        // Running.
        let mut m = running_resumed();
        assert_eq!(
            run(&mut m, Input::Shutdown),
            vec![
                Effect::EndTurn {
                    turn: turn("t1"),
                    stop: StopReason::Interrupted
                },
                Effect::FinishInputs {
                    inputs: vec![input(1)],
                    turn: Some(turn("t1")),
                    outcome: retry(false)
                },
                Effect::ShutdownDriver
            ]
        );
        assert_quiet(&mut m);

        // Running, before `prompt` returned.
        let mut m = idle_resumed();
        run(&mut m, Input::Claimed(input(1), Some(batch())));
        assert_eq!(
            run(&mut m, Input::Shutdown),
            vec![
                Effect::FinishInputs {
                    inputs: vec![input(1)],
                    turn: None,
                    outcome: retry(false)
                },
                Effect::ShutdownDriver
            ]
        );
        assert_quiet(&mut m);

        // Error.
        let mut m = Machine::new(None, counter());
        run(&mut m, Input::Begin);
        run(
            &mut m,
            Input::Started(Err(DriverError::LoginNeeded("x".to_owned()))),
        );
        assert_eq!(run(&mut m, Input::Shutdown), vec![Effect::ShutdownDriver]);
        assert_quiet(&mut m);
    }

    // ---- the rows of design 7 ----

    #[test]
    fn provider_failed_gives_error_with_its_kind_and_no_driver_effect() {
        let provider = ProviderId::from("p");
        let cases = [
            (
                ProviderError::NotFound {
                    provider: provider.clone(),
                },
                MemberErrorKind::ProviderNotFound,
            ),
            (
                ProviderError::LoginNeeded {
                    provider: provider.clone(),
                    login_command: "p login".to_owned(),
                },
                MemberErrorKind::LoginNeeded,
            ),
            (
                ProviderError::MissingFlags {
                    provider,
                    flags: vec!["--x".to_owned()],
                },
                MemberErrorKind::StartCheckFailed,
            ),
        ];
        for (error, kind) in cases {
            let mut m = Machine::new(None, counter());
            run(&mut m, Input::Begin);
            let effects = run(&mut m, Input::ProviderFailed(error.clone()));
            assert_eq!(effects.len(), 1, "{effects:?}");
            assert_eq!(error_status(&effects, 0), kind);
            assert_eq!(m.status().error.map(|e| e.message), Some(error.to_string()));
            // No driver was made: `Retry` needs no `DropDriver`.
            assert_eq!(
                run(&mut m, Input::Retry),
                vec![
                    Effect::SetStatus(MemberStatus::new(MemberState::Starting)),
                    Effect::Start
                ]
            );
        }
    }

    #[test]
    fn a_start_check_failure_gives_start_check_failed() {
        let mut m = Machine::new(None, counter());
        run(&mut m, Input::Begin);
        let effects = run(
            &mut m,
            Input::Started(Err(DriverError::StartCheck {
                check: StartCheck::BusConnection,
                message: "no bus".to_owned(),
            })),
        );
        assert_eq!(error_status(&effects, 0), MemberErrorKind::StartCheckFailed);
        assert_eq!(effects[1..], [Effect::DropDriver]);
    }

    #[test]
    fn resume_with_an_unknown_session_ends_the_session_and_starts() {
        let mut m = Machine::new(Some(session("s0")), counter());
        run(&mut m, Input::Begin);
        assert_eq!(
            run(
                &mut m,
                Input::Resumed(Err(DriverError::UnknownSession("s0".to_owned())))
            ),
            vec![Effect::EndSession, Effect::DropDriver, Effect::Start]
        );
        assert_eq!(m.state(), MemberState::Starting);
        assert_eq!(m.open_session(), None);
        // The new session is a new member session: first turn, then idle.
        run(&mut m, Input::Started(Ok(session("s1"))));
        assert_eq!(
            run(&mut m, ready("s1")),
            vec![Effect::PromptFirstTurn(input(1))]
        );
    }

    #[test]
    fn a_recoverable_or_other_error_event_changes_nothing() {
        for recoverable in [true, false] {
            let mut m = running_resumed();
            let event = DriverEvent::Error {
                message: "slow".to_owned(),
                kind: ErrorKind::Other,
                recoverable,
            };
            assert_eq!(
                run(&mut m, Input::Driver(event.clone())),
                vec![Effect::Transcript(TranscriptItem {
                    turn: turn("t1"),
                    event
                })]
            );
            assert_eq!(m.state(), MemberState::Running);
        }
    }

    #[test]
    fn a_prompt_error_gives_error_other_and_a_counted_retry() {
        let mut m = idle_resumed();
        run(&mut m, Input::Claimed(input(1), Some(batch())));
        let effects = run(
            &mut m,
            Input::Prompted(input(1), Err(DriverError::Protocol("bad".to_owned()))),
        );
        assert_eq!(
            effects[0],
            Effect::FinishInputs {
                inputs: vec![input(1)],
                turn: None,
                outcome: retry(true)
            }
        );
        assert_eq!(error_status(&effects, 1), MemberErrorKind::Other);
        assert_eq!(effects[2..], [Effect::DropDriver]);
    }

    #[test]
    fn unsupported_and_invalid_config_give_error_other() {
        for error in [
            DriverError::Unsupported("preset"),
            DriverError::InvalidConfig("model".to_owned()),
        ] {
            let mut m = Machine::new(None, counter());
            run(&mut m, Input::Begin);
            let effects = run(&mut m, Input::Started(Err(error)));
            assert_eq!(error_status(&effects, 0), MemberErrorKind::Other);
        }
        // Also after an automatic restart: the configuration is wrong, not the
        // process.
        let mut m = running_resumed();
        run(&mut m, exited());
        let effects = run(
            &mut m,
            Input::Resumed(Err(DriverError::InvalidConfig("model".to_owned()))),
        );
        assert_eq!(error_status(&effects, 0), MemberErrorKind::Other);
    }

    // ---- other acceptance criteria and edge cases ----

    #[test]
    fn no_open_session_before_the_first_turn_started() {
        let mut m = Machine::new(None, counter());
        let mut all = Vec::new();
        all.extend(step(&mut m, Input::Begin));
        all.extend(step(&mut m, Input::Started(Ok(session("s1")))));
        all.extend(step(&mut m, ready("s1")));
        all.extend(step(&mut m, Input::Prompted(input(1), Ok(turn("t1")))));
        all.extend(step(
            &mut m,
            Input::Driver(DriverEvent::TextDelta {
                text: "x".to_owned(),
            }),
        ));
        all.extend(step(&mut m, Input::Wake));
        assert!(
            !all.iter()
                .any(|effect| matches!(effect, Effect::OpenSession { .. })),
            "{all:?}"
        );
        assert!(matches!(
            run(&mut m, started("t1"))[0],
            Effect::OpenSession { .. }
        ));
    }

    #[test]
    fn a_first_turn_with_no_turn_started_opens_the_session_at_its_end() {
        // P2-2 of review 1: the turn ran, so the session is durable, and the
        // next turn has a session row.
        let mut m = prompting_first_turn();
        run(&mut m, Input::Prompted(input(1), Ok(turn("t1"))));
        assert_eq!(
            run(
                &mut m,
                completed("t1", StopReason::Completed, vec![input(1)])
            ),
            vec![
                Effect::OpenSession {
                    vendor: session("s1"),
                    route: ROUTE
                },
                Effect::SetStatus(status(MemberState::Idle)),
                Effect::Claim(input(2))
            ]
        );
        assert_eq!(m.open_session(), Some(&session("s1")));
    }

    #[test]
    fn a_turn_completed_before_prompted_and_turn_started_ends_at_prompted() {
        // P2-3 of review 1.
        let mut m = idle_resumed();
        run(&mut m, Input::Claimed(input(1), Some(batch())));
        assert_eq!(
            run(
                &mut m,
                completed("t1", StopReason::Completed, vec![input(1)])
            ),
            vec![]
        );
        assert_eq!(m.state(), MemberState::Running);
        assert_eq!(
            run(&mut m, Input::Prompted(input(1), Ok(turn("t1")))),
            vec![
                Effect::FinishInputs {
                    inputs: vec![input(1)],
                    turn: Some(turn("t1")),
                    outcome: InputOutcome::Done
                },
                Effect::SetStatus(status(MemberState::Idle)),
                Effect::Claim(input(2))
            ]
        );

        // A completion of another turn ID is a stray: the turn keeps running.
        let mut m = idle_resumed();
        run(&mut m, Input::Claimed(input(1), Some(batch())));
        run(
            &mut m,
            completed("t9", StopReason::Completed, vec![input(1)]),
        );
        assert_eq!(
            run(&mut m, Input::Prompted(input(1), Ok(turn("t1")))),
            vec![]
        );
        assert_eq!(m.state(), MemberState::Running);
        let effects = run(&mut m, completed("t1", StopReason::Failed, vec![input(1)]));
        assert_eq!(
            effects[0],
            Effect::FinishInputs {
                inputs: vec![input(1)],
                turn: Some(turn("t1")),
                outcome: retry(true)
            }
        );
    }

    #[test]
    fn a_definite_start_error_wins_over_a_seen_exit() {
        // P2-1 of review 1.
        for (error, kind) in [
            (
                DriverError::StartCheck {
                    check: StartCheck::Route,
                    message: "x".to_owned(),
                },
                MemberErrorKind::StartCheckFailed,
            ),
            (
                DriverError::InvalidConfig("model".to_owned()),
                MemberErrorKind::Other,
            ),
            (DriverError::Unsupported("preset"), MemberErrorKind::Other),
            (
                DriverError::LoginNeeded("x".to_owned()),
                MemberErrorKind::LoginNeeded,
            ),
        ] {
            let mut m = Machine::new(None, counter());
            run(&mut m, Input::Begin);
            assert_eq!(run(&mut m, exited()), vec![]);
            let effects = run(&mut m, Input::Started(Err(error)));
            assert_eq!(error_status(&effects, 0), kind);
            assert_eq!(effects[1..], [Effect::DropDriver]);
        }
    }

    #[test]
    fn a_restart_loop_through_unknown_session_ends() {
        // P2-4 of review 1: the session of an automatic `Start` exits in its
        // first turn. The restart is not complete, so the member stops trying.
        let mut m = Machine::new(Some(session("s0")), counter());
        run(&mut m, Input::Begin);
        run(&mut m, Input::Resumed(Ok(())));
        run(&mut m, ready("s0"));
        run(&mut m, Input::Claimed(input(1), None));
        // The exit: an automatic resume, which finds no session.
        assert_eq!(
            run(&mut m, exited()).last(),
            Some(&Effect::Resume(session("s0")))
        );
        assert_eq!(
            run(
                &mut m,
                Input::Resumed(Err(DriverError::UnknownSession("s0".to_owned())))
            ),
            vec![Effect::EndSession, Effect::DropDriver, Effect::Start]
        );
        run(&mut m, Input::Started(Ok(session("s1"))));
        run(&mut m, ready("s1"));
        run(&mut m, Input::Prompted(input(2), Ok(turn("t1"))));
        run(&mut m, started("t1"));
        let effects = run(&mut m, exited());
        assert_eq!(
            effects[0],
            Effect::EndTurn {
                turn: turn("t1"),
                stop: StopReason::Failed
            }
        );
        assert_eq!(error_status(&effects, 1), MemberErrorKind::ProcessExited);
    }

    // ---- effect failures (P1 of review 1) ----

    #[test]
    fn a_failed_claim_claims_again() {
        let mut m = idle_resumed();
        assert_eq!(
            run(&mut m, Input::EffectFailed(Effect::Claim(input(1)))),
            vec![Effect::Claim(input(2))]
        );
        // A failure of an old claim does nothing.
        assert_eq!(
            run(&mut m, Input::EffectFailed(Effect::Claim(input(1)))),
            vec![]
        );
        // In `running` the claim waits for the end of the turn.
        let mut m = running_resumed();
        run(&mut m, Input::Wake);
        let effects = run(
            &mut m,
            completed("t1", StopReason::Completed, vec![input(1)]),
        );
        assert_eq!(effects.last(), Some(&Effect::Claim(input(2))));
        run(&mut m, exited());
        assert_eq!(
            run(&mut m, Input::EffectFailed(Effect::Claim(input(2)))),
            vec![]
        );
        run(&mut m, Input::Resumed(Ok(())));
        let effects = run(&mut m, ready("s0"));
        assert_eq!(effects.last(), Some(&Effect::Claim(input(3))));
    }

    #[test]
    fn a_failed_finish_is_sent_again() {
        let mut m = running_resumed();
        let effects = run(
            &mut m,
            completed("t1", StopReason::Completed, vec![input(1)]),
        );
        let finish = effects[1].clone();
        assert!(matches!(finish, Effect::FinishInputs { .. }));
        assert_eq!(
            run(&mut m, Input::EffectFailed(finish.clone())),
            vec![finish.clone()]
        );
        // Also in `error`.
        run(&mut m, Input::Driver(login_event()));
        assert_eq!(
            run(&mut m, Input::EffectFailed(finish.clone())),
            vec![finish]
        );
    }

    #[test]
    fn a_failed_status_sends_the_current_status() {
        let mut m = running_resumed();
        let old = Effect::SetStatus(status(MemberState::Idle));
        assert_eq!(
            run(&mut m, Input::EffectFailed(old)),
            vec![Effect::SetStatus(status(MemberState::Running))]
        );
    }

    #[test]
    fn a_failed_session_write_is_sent_again_while_it_is_current() {
        let mut m = idle_new();
        let open = Effect::OpenSession {
            vendor: session("s1"),
            route: ROUTE,
        };
        assert_eq!(run(&mut m, Input::EffectFailed(open.clone())), vec![open]);
        let old = Effect::OpenSession {
            vendor: session("s0"),
            route: ROUTE,
        };
        assert_eq!(run(&mut m, Input::EffectFailed(old)), vec![]);
        assert_eq!(
            run(&mut m, Input::EffectFailed(Effect::EndSession)),
            vec![Effect::EndSession]
        );
    }

    #[test]
    fn a_failed_record_or_driver_effect_changes_nothing() {
        let mut m = running_resumed();
        let before = format!("{m:?}");
        for effect in [
            Effect::BeginTurn {
                turn: turn("t1"),
                input: input(1),
            },
            Effect::EndTurn {
                turn: turn("t1"),
                stop: StopReason::Completed,
            },
            Effect::Transcript(TranscriptItem {
                turn: turn("t1"),
                event: DriverEvent::TextDelta {
                    text: "x".to_owned(),
                },
            }),
            Effect::Start,
            Effect::Resume(session("s0")),
            Effect::Prompt(input(1), batch()),
            Effect::PromptFirstTurn(input(1)),
            Effect::DropDriver,
            Effect::ShutdownDriver,
            Effect::Log("x".to_owned()),
        ] {
            assert_eq!(run(&mut m, Input::EffectFailed(effect)), vec![]);
        }
        assert_eq!(format!("{m:?}"), before);
    }

    #[test]
    fn the_tool_calls_of_old_turns_are_dropped() {
        let mut m = running_resumed();
        for n in 0..(MAX_OPEN_TOOL_CALLS + 5) {
            run(
                &mut m,
                Input::Driver(DriverEvent::ToolCall {
                    id: format!("c{n}"),
                    name: "Bash".to_owned(),
                    input: serde_json::json!({}),
                }),
            );
        }
        assert_eq!(m.tools.len(), MAX_OPEN_TOOL_CALLS);
        run(
            &mut m,
            completed("t1", StopReason::Completed, vec![input(1)]),
        );
        run_turn(&mut m, input(2), "t2");
        // The calls of t1 stay for a late result while t2 runs.
        assert_eq!(m.tools.len(), MAX_OPEN_TOOL_CALLS);
        run(
            &mut m,
            completed("t2", StopReason::Completed, vec![input(2)]),
        );
        run_turn(&mut m, input(3), "t3");
        assert!(m.tools.is_empty());
    }

    #[test]
    fn a_tool_result_after_turn_completed_goes_to_the_turn_of_its_tool_call() {
        let mut m = running_resumed();
        let call = DriverEvent::ToolCall {
            id: "c1".to_owned(),
            name: "mcp__room__send".to_owned(),
            input: serde_json::json!({}),
        };
        assert_eq!(
            run(&mut m, Input::Driver(call.clone())),
            vec![Effect::Transcript(TranscriptItem {
                turn: turn("t1"),
                event: call
            })]
        );
        run(
            &mut m,
            completed("t1", StopReason::Interrupted, vec![input(1)]),
        );
        let before = m.status();
        let result = DriverEvent::ToolResult {
            id: "c1".to_owned(),
            ok: true,
            summary: "done".to_owned(),
        };
        assert_eq!(
            run(&mut m, Input::Driver(result.clone())),
            vec![Effect::Transcript(TranscriptItem {
                turn: turn("t1"),
                event: result.clone()
            })]
        );
        assert_eq!(m.status(), before);
        assert_eq!(m.state(), MemberState::Idle);

        // Also in the next turn: the result goes to the turn of its call.
        let mut m = running_resumed();
        run(
            &mut m,
            Input::Driver(DriverEvent::ToolCall {
                id: "c1".to_owned(),
                name: "Bash".to_owned(),
                input: serde_json::json!({}),
            }),
        );
        run(
            &mut m,
            completed("t1", StopReason::Interrupted, vec![input(1)]),
        );
        run_turn(&mut m, input(2), "t2");
        assert_eq!(
            run(&mut m, Input::Driver(result.clone())),
            vec![Effect::Transcript(TranscriptItem {
                turn: turn("t1"),
                event: result
            })]
        );
        assert_eq!(m.state(), MemberState::Running);
    }

    #[test]
    fn a_late_usage_goes_to_the_last_turn_and_other_late_events_are_ignored() {
        let mut m = running_resumed();
        run(
            &mut m,
            completed("t1", StopReason::Completed, vec![input(1)]),
        );
        let usage = DriverEvent::Usage {
            context_tokens: 10,
            context_window: Some(100),
            input: 1,
            output: 2,
        };
        assert_eq!(
            run(&mut m, Input::Driver(usage.clone())),
            vec![Effect::Transcript(TranscriptItem {
                turn: turn("t1"),
                event: usage
            })]
        );
        for late in [
            DriverEvent::TextDelta {
                text: "late".to_owned(),
            },
            DriverEvent::Compacted {
                cause: CompactionCause::Provider,
                before_tokens: None,
            },
        ] {
            let effects = step(&mut m, Input::Driver(late));
            assert!(
                effects.iter().all(|e| matches!(e, Effect::Log(_))),
                "{effects:?}"
            );
        }
        assert_eq!(m.state(), MemberState::Idle);
    }

    #[test]
    fn events_and_results_in_any_order_give_the_same_turn() {
        // The whole turn arrives before `prompt` returns.
        let mut m = idle_resumed();
        run(&mut m, Input::Claimed(input(1), Some(batch())));
        assert_eq!(
            run(&mut m, started("t1")),
            vec![Effect::BeginTurn {
                turn: turn("t1"),
                input: input(1)
            }]
        );
        assert_eq!(
            run(
                &mut m,
                completed("t1", StopReason::Completed, vec![input(1)])
            ),
            vec![
                Effect::EndTurn {
                    turn: turn("t1"),
                    stop: StopReason::Completed
                },
                Effect::FinishInputs {
                    inputs: vec![input(1)],
                    turn: Some(turn("t1")),
                    outcome: InputOutcome::Done
                },
                Effect::SetStatus(status(MemberState::Idle)),
            ]
        );
        // No claim while the `prompt` call is pending.
        assert_eq!(run(&mut m, Input::Wake), vec![]);
        assert_eq!(
            run(&mut m, Input::Prompted(input(1), Ok(turn("t1")))),
            vec![Effect::Claim(input(2))]
        );
    }

    #[test]
    fn an_exit_while_a_call_is_pending_waits_for_the_result() {
        for (result, turn_id) in [
            (Ok(turn("t1")), Some(turn("t1"))),
            (Err(DriverError::Exited { code: None }), None),
            (Err(DriverError::Protocol("pipe".to_owned())), None),
        ] {
            let mut m = idle_resumed();
            run(&mut m, Input::Claimed(input(1), Some(batch())));
            assert_eq!(run(&mut m, exited()), vec![]);
            assert_eq!(m.state(), MemberState::Running);
            assert_eq!(
                run(&mut m, Input::Prompted(input(1), result)),
                vec![
                    Effect::FinishInputs {
                        inputs: vec![input(1)],
                        turn: turn_id,
                        outcome: retry(true)
                    },
                    Effect::SetStatus(status(MemberState::Starting)),
                    Effect::DropDriver,
                    Effect::Resume(session("s0"))
                ]
            );
        }
    }

    #[test]
    fn an_exit_during_start_takes_effect_at_the_start_result() {
        let mut m = Machine::new(None, counter());
        run(&mut m, Input::Begin);
        run(&mut m, ready("s1"));
        assert_eq!(run(&mut m, exited()), vec![]);
        assert_eq!(
            run(&mut m, Input::Started(Ok(session("s1")))),
            vec![Effect::DropDriver, Effect::Start]
        );
        // The restart is automatic: a second failure gives `error`.
        let effects = run(
            &mut m,
            Input::Started(Err(DriverError::Exited { code: Some(2) })),
        );
        assert_eq!(error_status(&effects, 0), MemberErrorKind::ProcessExited);
        assert_eq!(effects[1], Effect::DropDriver);
    }

    #[test]
    fn a_wake_during_a_claim_claims_again_after_an_empty_answer() {
        let mut m = idle_resumed();
        assert_eq!(run(&mut m, Input::Wake), vec![]);
        assert_eq!(
            run(&mut m, Input::Claimed(input(1), None)),
            vec![Effect::Claim(input(2))]
        );
        assert_eq!(run(&mut m, Input::Claimed(input(2), None)), vec![]);
    }

    #[test]
    fn a_batch_that_cannot_run_returns_with_no_count() {
        // The member left `idle` while the claim was open.
        let mut m = idle_resumed();
        run(&mut m, exited());
        assert_eq!(
            run(&mut m, Input::Claimed(input(1), Some(batch()))),
            vec![Effect::FinishInputs {
                inputs: vec![input(1)],
                turn: None,
                outcome: retry(false)
            }]
        );
        // A batch for an input that the machine did not claim.
        let mut m = idle_resumed();
        assert_eq!(
            run(&mut m, Input::Claimed(input(7), Some(batch()))),
            vec![Effect::FinishInputs {
                inputs: vec![input(7)],
                turn: None,
                outcome: retry(false)
            }]
        );
        assert_eq!(m.state(), MemberState::Idle);
    }

    #[test]
    fn an_open_claim_survives_a_restart_and_can_run_after_it() {
        let mut m = idle_resumed();
        run(&mut m, exited());
        run(&mut m, Input::Resumed(Ok(())));
        // Idle again: the open claim `in-1` blocks a second claim.
        assert_eq!(
            run(&mut m, ready("s0")),
            vec![Effect::SetStatus(status(MemberState::Idle))]
        );
        run_turn(&mut m, input(1), "t1");
    }

    #[test]
    fn an_empty_batch_is_an_empty_answer() {
        let mut m = idle_resumed();
        let mut empty = batch();
        empty.items.clear();
        assert_eq!(run(&mut m, Input::Claimed(input(1), Some(empty))), vec![]);
        assert_eq!(m.state(), MemberState::Idle);
    }

    #[test]
    fn a_retry_while_the_failed_call_is_pending_waits_for_it() {
        let mut m = Machine::new(None, counter());
        run(&mut m, Input::Begin);
        let effects = run(&mut m, Input::Driver(login_event()));
        assert_eq!(effects.len(), 1);
        assert_eq!(error_status(&effects, 0), MemberErrorKind::LoginNeeded);
        assert_eq!(run(&mut m, Input::Retry), vec![]);
        assert_eq!(
            run(
                &mut m,
                Input::Started(Err(DriverError::LoginNeeded("x".to_owned())))
            ),
            vec![
                Effect::DropDriver,
                Effect::SetStatus(MemberStatus::new(MemberState::Starting)),
                Effect::Start
            ]
        );
    }

    #[test]
    fn stray_inputs_are_ignored() {
        let mut m = running_resumed();
        let before = format!("{m:?}");
        for stray in [
            Input::Begin,
            Input::Retry,
            Input::Started(Ok(session("x"))),
            Input::Resumed(Ok(())),
            Input::Prompted(input(1), Ok(turn("t1"))),
            Input::Prompted(input(9), Ok(turn("t9"))),
            Input::ProviderFailed(ProviderError::UnknownProvider(ProviderId::from("p"))),
            Input::Claimed(input(9), None),
            ready("s0"),
            started("t9"),
            completed("t9", StopReason::Completed, vec![input(1)]),
            Input::Driver(DriverEvent::PermissionClosed {
                id: crate::model::PermissionId::from("p1"),
            }),
        ] {
            assert_eq!(run(&mut m, stray), vec![]);
        }
        assert_eq!(format!("{m:?}"), before);
        assert_eq!(m.state(), MemberState::Running);
    }

    #[test]
    fn inputs_before_begin_are_ignored() {
        let mut m = Machine::new(None, counter());
        assert_eq!(run(&mut m, Input::Wake), vec![]);
        assert_eq!(run(&mut m, exited()), vec![]);
        assert_eq!(run(&mut m, Input::Begin), vec![Effect::Start]);
    }

    #[test]
    fn a_log_effect_holds_no_body() {
        let secret = "SECRET-BODY-TEXT";
        let mut m = idle_resumed();
        let mut effects = Vec::new();
        effects.extend(step(
            &mut m,
            Input::Driver(DriverEvent::TextDelta {
                text: secret.to_owned(),
            }),
        ));
        effects.extend(step(
            &mut m,
            Input::Driver(DriverEvent::ToolCall {
                id: "c".to_owned(),
                name: "t".to_owned(),
                input: serde_json::json!({ "body": secret }),
            }),
        ));
        let mut hostile = batch();
        hostile.items[0].body = secret.to_owned();
        effects.extend(step(&mut m, Input::Claimed(input(5), Some(hostile))));
        effects.extend(step(&mut m, Input::Shutdown));
        effects.extend(step(
            &mut m,
            Input::Driver(DriverEvent::TextDelta {
                text: secret.to_owned(),
            }),
        ));
        for effect in effects {
            if let Effect::Log(text) = effect {
                assert!(!text.contains(secret), "{text}");
            }
        }
    }

    // ---- property test ----

    mod property {
        use std::collections::{HashMap, HashSet, VecDeque};

        use proptest::prelude::*;

        use super::*;

        /// A driver call that the actor runs.
        #[derive(Debug, Clone, PartialEq)]
        enum Pending {
            Launch { resume: bool },
            Prompt(InputId),
        }

        /// What the input of a step was, for the outcome checks.
        #[derive(Debug, Clone, Copy, PartialEq)]
        enum Cause {
            Completed(StopReason),
            Exited,
            CallResult,
            LoginEvent,
            Claimed,
            Shutdown,
            /// `EffectFailed`: the machine sends the effect again.
            Failure,
            Other,
        }

        /// The actor, the driver, the hub and the store, as far as the checks
        /// need them.
        struct World {
            m: Machine,
            pending: Option<Pending>,
            driver_live: bool,
            driver_ready: bool,
            /// The turn that the CLI runs: its input and turn ID.
            cli_turn: Option<(InputId, TurnId)>,
            queue: VecDeque<DriverEvent>,
            claims: Vec<InputId>,
            claimed: HashSet<InputId>,
            prompted: HashSet<InputId>,
            finished: HashMap<InputId, u32>,
            begun: HashSet<TurnId>,
            ended: HashSet<TurnId>,
            store_session: Option<SessionId>,
            started_session: Option<SessionId>,
            /// A `TurnStarted` or `TurnCompleted` was given since the last
            /// `Start` or `Resume`.
            turn_event_since_launch: bool,
            /// Hub and store effects that the world can make fail.
            failable: Vec<Effect>,
            stopped: bool,
            counter: u32,
        }

        impl World {
            fn new(with_session: bool) -> Self {
                let store_session = with_session.then(|| session("s0"));
                Self {
                    m: Machine::new(store_session.clone(), counter()),
                    pending: None,
                    driver_live: false,
                    driver_ready: false,
                    cli_turn: None,
                    queue: VecDeque::new(),
                    claims: Vec::new(),
                    claimed: HashSet::new(),
                    prompted: HashSet::new(),
                    finished: HashMap::new(),
                    begun: HashSet::new(),
                    ended: HashSet::new(),
                    store_session,
                    started_session: None,
                    turn_event_since_launch: false,
                    failable: Vec::new(),
                    stopped: false,
                    counter: 0,
                }
            }

            fn next(&mut self, prefix: &str) -> String {
                self.counter += 1;
                format!("{prefix}-{}", self.counter)
            }

            fn give(&mut self, input: Input) {
                let cause = match &input {
                    Input::Driver(DriverEvent::TurnCompleted { stop, .. }) => {
                        Cause::Completed(*stop)
                    }
                    Input::Driver(DriverEvent::Exited { .. }) => Cause::Exited,
                    Input::Driver(DriverEvent::Error {
                        kind: ErrorKind::LoginNeeded,
                        ..
                    }) => Cause::LoginEvent,
                    Input::Started(_)
                    | Input::Resumed(_)
                    | Input::Prompted(..)
                    | Input::ProviderFailed(_) => Cause::CallResult,
                    Input::Claimed(..) => Cause::Claimed,
                    Input::Shutdown => Cause::Shutdown,
                    Input::EffectFailed(_) => Cause::Failure,
                    _ => Cause::Other,
                };
                if matches!(
                    input,
                    Input::Driver(
                        DriverEvent::TurnStarted { .. } | DriverEvent::TurnCompleted { .. }
                    )
                ) {
                    self.turn_event_since_launch = true;
                }
                let is_turn_started =
                    matches!(input, Input::Driver(DriverEvent::TurnStarted { .. }));
                if let Input::Claimed(id, Some(batch)) = &input
                    && !batch.items.is_empty()
                    && !self.stopped
                {
                    self.claimed.insert(id.clone());
                }
                // A result ends the pending call only when it is the result of
                // that call. A stray result changes nothing.
                let ends_call = match (&input, &self.pending) {
                    (Input::Started(_), Some(Pending::Launch { resume: false }))
                    | (Input::Resumed(_), Some(Pending::Launch { resume: true }))
                    | (Input::ProviderFailed(_), Some(Pending::Launch { .. })) => true,
                    (Input::Prompted(id, _), Some(Pending::Prompt(pending))) => id == pending,
                    _ => false,
                };
                if ends_call && !self.stopped {
                    self.pending = None;
                    match &input {
                        Input::ProviderFailed(_) => self.driver_live = false,
                        Input::Started(Ok(id)) => {
                            self.driver_ready = true;
                            self.started_session = Some(id.clone());
                        }
                        Input::Resumed(Ok(())) => self.driver_ready = true,
                        _ => {}
                    }
                }
                let was_stopped = self.stopped;
                let effects = step(&mut self.m, input);
                if was_stopped {
                    for effect in &effects {
                        assert!(
                            matches!(effect, Effect::Log(_))
                                || (cause == Cause::Shutdown && *effect == Effect::ShutdownDriver),
                            "an effect after the shutdown: {effect:?}"
                        );
                    }
                    return;
                }
                let count = effects.len();
                for (index, effect) in effects.iter().enumerate() {
                    self.check(effect, cause, is_turn_started, index + 1 == count);
                }
                // The machine and its last status agree.
                if let Some(Effect::SetStatus(status)) = effects
                    .iter()
                    .rev()
                    .find(|effect| matches!(effect, Effect::SetStatus(_)))
                {
                    assert_eq!(*status, self.m.status());
                }
                let status = self.m.status();
                assert_eq!(status.error.is_some(), status.state == MemberState::Error);
                assert!(!matches!(
                    status.state,
                    MemberState::NeedsApproval | MemberState::Compacting | MemberState::Held
                ));
                if cause == Cause::Shutdown {
                    assert_eq!(self.m.state(), MemberState::Stopped);
                    assert_eq!(effects.last(), Some(&Effect::ShutdownDriver));
                }
            }

            fn check(&mut self, effect: &Effect, cause: Cause, turn_started: bool, last: bool) {
                let is_call = matches!(
                    effect,
                    Effect::Start
                        | Effect::Resume(_)
                        | Effect::PromptFirstTurn(_)
                        | Effect::Prompt(..)
                        | Effect::DropDriver
                );
                if is_call {
                    assert!(
                        self.pending.is_none(),
                        "{effect:?} while {:?} is pending",
                        self.pending
                    );
                }
                match effect {
                    Effect::Start | Effect::Resume(_) => {
                        assert!(!self.driver_live, "{effect:?} with a live driver");
                        if let Effect::Resume(id) = effect {
                            assert_eq!(Some(id), self.store_session.as_ref());
                        }
                        self.pending = Some(Pending::Launch {
                            resume: matches!(effect, Effect::Resume(_)),
                        });
                        self.turn_event_since_launch = false;
                        self.driver_live = true;
                        self.driver_ready = false;
                        self.cli_turn = None;
                        self.queue.clear();
                    }
                    Effect::PromptFirstTurn(id) | Effect::Prompt(id, _) => {
                        assert!(self.driver_live && self.driver_ready, "{effect:?}");
                        // One turn at a time.
                        assert!(
                            self.cli_turn.is_none(),
                            "{effect:?} while {:?} runs",
                            self.cli_turn
                        );
                        if let Effect::Prompt(..) = effect {
                            assert!(self.claimed.contains(id), "{id} was not claimed");
                            assert!(!self.finished.contains_key(id), "{id} is finished");
                            assert!(self.prompted.insert(id.clone()));
                        }
                        self.pending = Some(Pending::Prompt(id.clone()));
                    }
                    Effect::Claim(id) => {
                        assert!(
                            !self.claims.contains(id) && !self.claimed.contains(id),
                            "a claim ID was used again"
                        );
                        self.claims.push(id.clone());
                    }
                    Effect::FinishInputs {
                        inputs, outcome, ..
                    } => {
                        assert!(!inputs.is_empty());
                        for id in inputs {
                            let n = self.finished.entry(id.clone()).or_default();
                            *n += 1;
                            assert_eq!(*n, 1, "{id} is finished two times");
                            if cause == Cause::Failure {
                                // The same finish again, after a failure.
                                continue;
                            }
                            match outcome {
                                InputOutcome::Done => {
                                    assert!(self.prompted.contains(id));
                                    assert!(matches!(
                                        cause,
                                        Cause::Completed(
                                            StopReason::Completed | StopReason::Interrupted
                                        )
                                    ));
                                }
                                InputOutcome::Retry {
                                    count_attempt: true,
                                } => {
                                    assert!(self.prompted.contains(id));
                                    assert!(
                                        matches!(
                                            cause,
                                            Cause::Completed(StopReason::Failed)
                                                | Cause::Exited
                                                | Cause::CallResult
                                        ),
                                        "a counted retry from {cause:?}"
                                    );
                                }
                                InputOutcome::Retry {
                                    count_attempt: false,
                                } => {
                                    assert!(
                                        matches!(
                                            cause,
                                            Cause::Shutdown
                                                | Cause::LoginEvent
                                                | Cause::CallResult
                                                | Cause::Claimed
                                        ),
                                        "a retry with no count from {cause:?}"
                                    );
                                }
                            }
                        }
                    }
                    Effect::OpenSession { vendor, .. } => {
                        // PRD 6.1: only a session whose first turn ran.
                        assert!(
                            self.turn_event_since_launch,
                            "OpenSession before the first turn ran"
                        );
                        assert!(self.store_session.is_none());
                        assert_eq!(Some(vendor), self.started_session.as_ref());
                        self.store_session = Some(vendor.clone());
                    }
                    Effect::BeginTurn { turn, .. } => {
                        assert!(turn_started);
                        assert!(self.begun.insert(turn.clone()), "{turn} began two times");
                    }
                    Effect::EndTurn { turn, .. } => {
                        assert!(self.begun.contains(turn));
                        assert!(self.ended.insert(turn.clone()), "{turn} ended two times");
                    }
                    Effect::Transcript(item) => assert!(self.begun.contains(&item.turn)),
                    Effect::DropDriver => {
                        self.driver_live = false;
                        self.driver_ready = false;
                        self.cli_turn = None;
                        self.queue.clear();
                    }
                    Effect::EndSession => {
                        assert!(self.store_session.take().is_some());
                    }
                    Effect::ShutdownDriver => {
                        assert!(last, "ShutdownDriver is not the last effect");
                        self.stopped = true;
                        self.pending = None;
                        self.driver_live = false;
                        self.cli_turn = None;
                        self.queue.clear();
                    }
                    Effect::SetStatus(_) | Effect::Log(_) => {}
                }
                if matches!(
                    effect,
                    Effect::Claim(_)
                        | Effect::FinishInputs { .. }
                        | Effect::SetStatus(_)
                        | Effect::BeginTurn { .. }
                        | Effect::EndTurn { .. }
                        | Effect::Transcript(_)
                ) {
                    if self.failable.len() >= 16 {
                        self.failable.remove(0);
                    }
                    self.failable.push(effect.clone());
                }
            }

            /// The actor reports that one hub or store effect failed.
            fn fail_effect(&mut self, choice: u8) {
                if self.stopped || self.failable.is_empty() {
                    return;
                }
                let effect = self
                    .failable
                    .remove(usize::from(choice) % self.failable.len());
                match &effect {
                    Effect::Claim(id) => {
                        // Only a claim that the hub did not answer can fail.
                        let Some(at) = self.claims.iter().position(|claim| claim == id) else {
                            return;
                        };
                        self.claims.remove(at);
                    }
                    Effect::FinishInputs { inputs, .. } => {
                        for id in inputs {
                            if let Some(n) = self.finished.get_mut(id) {
                                *n -= 1;
                            }
                        }
                    }
                    _ => {}
                }
                self.give(Input::EffectFailed(effect));
            }

            /// Liveness: with a driver and a hub that work, a finite sequence
            /// of inputs brings the member back to `idle`.
            fn settle(&mut self) {
                for _ in 0..1000 {
                    if self.stopped {
                        return;
                    }
                    if self.pending.is_some() {
                        // An odd choice: the event comes after the result.
                        self.call_ok(1);
                        continue;
                    }
                    if let Some(event) = self.queue.pop_front() {
                        self.give(Input::Driver(event));
                        continue;
                    }
                    if let Some((id, turn_id)) = self.cli_turn.take() {
                        self.queue.push_back(DriverEvent::TurnCompleted {
                            turn_id,
                            stop: StopReason::Completed,
                            inputs: vec![id],
                        });
                        continue;
                    }
                    if let Some(id) = self.claims.pop() {
                        self.give(Input::Claimed(id, None));
                        continue;
                    }
                    match self.m.state() {
                        MemberState::Error => self.give(Input::Retry),
                        // An open claim that nobody answers is a stuck member.
                        MemberState::Idle if self.m.claim.is_none() => return,
                        state => panic!("stuck in {state:?}: {:?}", self.m),
                    }
                }
                panic!("no rest after 1000 inputs: {:?}", self.m);
            }

            /// The final shutdown, then a batch for each claim that the hub
            /// answers late: the shutdown already returned it.
            fn finish(&mut self) {
                self.give(Input::Shutdown);
                for id in std::mem::take(&mut self.claims) {
                    self.claimed.insert(id.clone());
                    self.give(Input::Claimed(id, Some(batch())));
                }
            }

            fn act(&mut self, action: u8, choice: u8) {
                let pick = usize::from(choice);
                match action % 18 {
                    0 => self.give(Input::Wake),
                    1 => self.give(Input::Retry),
                    2 | 3 => {
                        if !self.claims.is_empty() {
                            let id = self.claims.remove(pick % self.claims.len());
                            let batch = (!choice.is_multiple_of(3)).then(batch);
                            self.give(Input::Claimed(id, batch));
                        }
                    }
                    4 | 5 => self.call_ok(choice),
                    6 => self.call_err(choice),
                    7..=9 => {
                        if let Some(event) = self.queue.pop_front() {
                            self.give(Input::Driver(event));
                        }
                    }
                    10 => {
                        if self.driver_live {
                            self.cli_turn = None;
                            self.queue.push_back(DriverEvent::Exited {
                                code: Some(i32::from(choice)),
                            });
                        }
                    }
                    11 => {
                        if let Some((id, turn_id)) = self.cli_turn.take() {
                            let stop = [
                                StopReason::Completed,
                                StopReason::Interrupted,
                                StopReason::Failed,
                            ][pick % 3];
                            self.queue.push_back(DriverEvent::TurnCompleted {
                                turn_id,
                                stop,
                                inputs: vec![id],
                            });
                        }
                    }
                    12 => {
                        if self.driver_live {
                            let event = match choice % 6 {
                                0 => login_event(),
                                1 => DriverEvent::Error {
                                    message: "x".to_owned(),
                                    kind: ErrorKind::Other,
                                    recoverable: choice.is_multiple_of(2),
                                },
                                2 => DriverEvent::TextDelta {
                                    text: "t".to_owned(),
                                },
                                3 => DriverEvent::ToolCall {
                                    id: format!("c{}", choice % 4),
                                    name: "Bash".to_owned(),
                                    input: serde_json::json!({}),
                                },
                                4 => DriverEvent::ToolResult {
                                    id: format!("c{}", choice % 4),
                                    ok: true,
                                    summary: String::new(),
                                },
                                _ => DriverEvent::Usage {
                                    context_tokens: 1,
                                    context_window: None,
                                    input: 1,
                                    output: 1,
                                },
                            };
                            self.queue.push_back(event);
                        }
                    }
                    13 => self.chaos(choice),
                    16 => self.fail_effect(choice),
                    14 => {
                        // Rare: a shutdown in the middle of the run.
                        if choice.is_multiple_of(8) {
                            self.give(Input::Shutdown);
                        }
                    }
                    _ => {
                        // The queue drains while a call is pending.
                        if self.pending.is_some()
                            && let Some(event) = self.queue.pop_front()
                        {
                            self.give(Input::Driver(event));
                        }
                    }
                }
            }

            fn call_ok(&mut self, choice: u8) {
                let event_first = choice.is_multiple_of(2);
                match self.pending.clone() {
                    Some(Pending::Launch { resume }) => {
                        if choice % 7 == 6 {
                            self.give(Input::ProviderFailed(ProviderError::NotFound {
                                provider: ProviderId::from("p"),
                            }));
                            return;
                        }
                        let id = if resume {
                            self.store_session
                                .clone()
                                .unwrap_or_else(|| session("gone"))
                        } else {
                            session(&self.next("s"))
                        };
                        let ready = DriverEvent::SessionReady {
                            session_id: id.clone(),
                            route: ROUTE,
                        };
                        if event_first {
                            self.give(Input::Driver(ready));
                        } else {
                            self.queue.push_back(ready);
                        }
                        if resume {
                            self.give(Input::Resumed(Ok(())));
                        } else {
                            self.give(Input::Started(Ok(id)));
                        }
                    }
                    Some(Pending::Prompt(input)) => {
                        let turn_id = turn(&self.next("t"));
                        self.cli_turn = Some((input.clone(), turn_id.clone()));
                        let begin = DriverEvent::TurnStarted {
                            turn_id: turn_id.clone(),
                        };
                        if event_first {
                            self.give(Input::Driver(begin));
                        } else {
                            self.queue.push_back(begin);
                        }
                        self.give(Input::Prompted(input, Ok(turn_id)));
                    }
                    None => {}
                }
            }

            fn call_err(&mut self, choice: u8) {
                let error = match choice % 6 {
                    0 => DriverError::LoginNeeded("x".to_owned()),
                    1 => DriverError::Exited { code: None },
                    2 => DriverError::Protocol("x".to_owned()),
                    3 => DriverError::StartCheck {
                        check: StartCheck::McpIsolation,
                        message: "x".to_owned(),
                    },
                    4 => DriverError::UnknownSession("x".to_owned()),
                    _ => DriverError::Timeout(std::time::Duration::from_secs(1)),
                };
                if matches!(error, DriverError::Exited { .. }) {
                    self.queue.push_back(DriverEvent::Exited { code: None });
                }
                match self.pending.clone() {
                    Some(Pending::Launch { resume: true }) => self.give(Input::Resumed(Err(error))),
                    Some(Pending::Launch { resume: false }) => {
                        self.give(Input::Started(Err(error)));
                    }
                    Some(Pending::Prompt(input)) => self.give(Input::Prompted(input, Err(error))),
                    None => {}
                }
            }

            /// Inputs that break the driver contract or arrive late.
            fn chaos(&mut self, choice: u8) {
                // Unique IDs: a driver never gives one turn ID two times.
                let id = self.next("x");
                let stray = match choice % 7 {
                    0 => completed(&id, StopReason::Completed, vec![]),
                    1 => started(&id),
                    2 => Input::Claimed(InputId::from(id), Some(batch())),
                    3 => Input::Started(Ok(session("stray"))),
                    4 => Input::Prompted(input(200), Ok(turn("stray"))),
                    5 => ready("stray"),
                    _ => Input::Begin,
                };
                self.give(stray);
            }
        }

        proptest! {
            #![proptest_config(ProptestConfig::with_cases(2000))]

            /// One turn at a time, one driver call at a time, each claimed
            /// input finished exactly one time with the outcome of PRD 7.4,
            /// and a clean shutdown from any state.
            #[test]
            fn the_machine_keeps_its_rules_for_each_sequence(
                with_session in any::<bool>(),
                actions in proptest::collection::vec((any::<u8>(), any::<u8>()), 0..120),
            ) {
                let mut world = World::new(with_session);
                world.give(Input::Begin);
                for (action, choice) in actions {
                    world.act(action, choice);
                }
                world.finish();
                // Each input that the hub answered with a batch is finished
                // exactly one time.
                for id in &world.claimed {
                    prop_assert_eq!(world.finished.get(id).copied(), Some(1), "{} is lost", id);
                }
                prop_assert_eq!(world.m.state(), MemberState::Stopped);
            }

            /// Without the inputs that break the driver contract: from each
            /// reached state, a driver and a hub that work bring the member
            /// back to `idle` (liveness), and each turn that began also ends.
            #[test]
            fn a_good_driver_brings_the_member_back_to_idle(
                with_session in any::<bool>(),
                actions in proptest::collection::vec((any::<u8>(), any::<u8>()), 0..120),
            ) {
                let mut world = World::new(with_session);
                world.give(Input::Begin);
                for (action, choice) in actions {
                    if action % 18 != 13 && action % 18 != 14 {
                        world.act(action, choice);
                    }
                }
                world.settle();
                prop_assert_eq!(world.m.state(), MemberState::Idle);
                prop_assert!(world.pending.is_none() && world.claims.is_empty());
                world.finish();
                for turn in &world.begun {
                    prop_assert!(world.ended.contains(turn), "{} did not end", turn);
                }
                for id in &world.claimed {
                    prop_assert_eq!(world.finished.get(id).copied(), Some(1), "{} is lost", id);
                }
            }
        }
    }
}
