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
//!   the machine leaves `idle` with the `Prompt`. A `TurnStarted` in `idle`
//!   with no turn open is a turn that the CLI started by itself (issue #195):
//!   the machine leaves `idle` until its end. It has no input, so it finishes
//!   no delivery and counts no attempt.
//! - **A new driver for each start.** `Start` and `Resume` make a new driver.
//!   When a driver exists, `DropDriver` comes first. `SetStatus` comes before
//!   `DropDriver`, because the shutdown of a driver can take its full limit.
//! - **One automatic restart for each exit** (PRD 8.6), and for each
//!   `TurnRunning` from `prompt` (issue #161). The restart fails when
//!   its call fails or the process exits again before the member is `idle`:
//!   then `error` (`ProcessExited`; `Other` for `TurnRunning`, because no
//!   process stopped). [`MAX_RESTARTS_WITHOUT_PROGRESS`]
//!   restarts with no progress also give `error`, so a restart loop always
//!   ends. Progress is a delivery turn (from `Prompt`) that ends `Completed`
//!   or `Interrupted`; a first turn and a failed turn are not progress.
//! - **No call after `Exited`** (design 2.2). An `Exited` event, or a call
//!   that returned `Exited`, also after its turn ended, drops the driver
//!   before the next call.
//! - **Events and results in any order.** The actor drains driver events while
//!   a call is pending, so `SessionReady` can come before or after `Started`,
//!   and `TurnStarted`, `TurnCompleted` or `Exited` can come before
//!   `Prompted`. The machine waits for both. An `Exited` that arrives while a
//!   call is pending takes effect at the result of the call.
//! - **Each claimed input is finished one time.** Each input that the hub
//!   answered with a batch gets one `FinishInputs` that succeeds: `Done` for a
//!   turn that ended `Completed` or `Interrupted`, a counted retry for a turn
//!   that failed or whose process exited after the turn began (`TurnStarted`),
//!   and a retry that is not counted for a login error, a shutdown, an exit
//!   before the turn began (issue #150), `TurnRunning` from `prompt` (issue
//!   #161), or a batch that the machine cannot run. A failed `FinishInputs`
//!   is sent again.
//! - **No secret in a `Log` text or a `Debug` output** (design 4.2, issue
//!   #127). They hold no message body, no agent text, no tool input and no
//!   error text of a driver or a provider. IDs go through [`SafeId`], errors
//!   through [`RedactedDriverError`] and [`RedactedProviderError`], a status
//!   through [`RedactedStatus`].
//!
//! M2 (`docs/design-m2.md`, section 6.2):
//!
//! - **`held`.** A claim that the hub holds (`Input::ClaimHeld`) makes the
//!   member `held`, with the hold in its status. The hub reads that hold, so
//!   a later claim of the same hold adds no second room event. A `Wake`, a
//!   `Retry` or a `Timer` of a held member gives one claim; a hold with a
//!   time gives `WakeAt`. A rate-limited hold claims only at its `Timer` or
//!   at a `Retry` of the user: a `Wake` does not end it.
//! - **Rate limits.** A driver `Error { RateLimited }` marks the open turn.
//!   When that turn ends `Failed`, its input returns with no attempt, and
//!   the member is `held` until the reset time and at least the backoff
//!   ([`rate_limit_backoff`]). After [`RATE_LIMITS_BEFORE_ERROR`] holds in
//!   a row, the next rate-limited turn puts the member in `error`
//!   (`RateLimited`), and its input stays `pending`. Such a turn is no
//!   progress and uses no automatic restart. An exit during a rate-limited
//!   hold restarts the agent, and the member goes back to `held` until the
//!   `Timer` of the hold (review of PR #247, issue #248).
//! - **`Stop`.** One member stops while the app runs (a closed room, a
//!   removed member). Unlike `Shutdown`, the machine keeps sending each
//!   failed finish, status and session end, so the actor ends only when
//!   they succeeded.
//!
//! M3 (`docs/design-m3.md`, section 6):
//!
//! - **Hook files.** `approval.rs`, `context.rs`, `session.rs` and
//!   `control.rs` hold the M3 rows (section 6.3). This file calls them, and
//!   each one keeps its own state in its part of the machine
//!   ([`approval::ApprovalPart`] and the others). No M3 issue after wave 0
//!   edits this file.
//! - **The start of a session** is one rule here (section 6.5): the start
//!   facts choose `Start` or `Resume` and the kind of the first turn. A
//!   session of the kind `Adopted`, `Handoff` or `StartFresh` is ready only
//!   when its first turn completed (`MarkReady`); until then each resume
//!   runs that first turn again.
//! - **Replies.** A command with a reply (`Answer`, `Context`, `StopTurn`,
//!   `StartFresh`) gives at most one [`Effect::Reply`]. The actor answers
//!   `Ok(())` when the step gave none.
//! - **New driver calls.** `Compact` and `Apply` are pending calls, as
//!   `Prompt`: their results are `CompactDone` and `Applied`. `Interrupt` is
//!   not a pending call: the actor sends it next to the pending call
//!   (section 10.2).
//!
//! M4 (`docs/design-m4.md`, sections 6.3, 7.6 and 13.1):
//!
//! - **Hook files.** `steer.rs` holds the steer rows ([`steer::SteerPart`]),
//!   and `session.rs` the release of the API-key route and `RouteChanged`.
//!   This file calls each hook of the table "The hook points" of section 7.6:
//!   `steer::on_input` (the inputs `Urgent`, `UrgentClaimed`, `Steered`, the
//!   failures of `ClaimUrgent` and `Steer`, and `InputsCancelled`),
//!   `steer::on_turn_completed`, `steer::on_turn_started`, `steer::on_timer`,
//!   `steer::after_step` (after `advance`), `steer::on_turn_aborted` (it
//!   returns the steered inputs of an aborted turn itself), `session::release_gate`
//!   (the first line of `advance`, `try_ready` when a launch is complete,
//!   the `Claimed` arm), `session::on_release_key_route`, `session::on_session_ready` and
//!   `session::on_effect_failed` (`DropHandoffNote`). No M4 issue after wave
//!   0 edits this file, except the parts that `docs/design-m4-issues.md`
//!   names.
//! - **The route of the last session.** [`MachineSetup::last_route`] (the
//!   `route` of the stored member status) is the first value of the route
//!   of the machine, so that a restart of the actor gives no `RouteChanged`.

use std::collections::HashMap;
use std::fmt;
use std::time::Duration;

use super::SupervisorError;
pub use super::turn_input::{KeepNote, TurnExtras};
use crate::cli_env::ProviderError;
use crate::drivers::{
    Capabilities, Decision, DriverError, DriverEvent, DriverResult, ErrorKind, StopReason,
};
use crate::hub::TurnBatch;
use crate::model::{
    AgentSettings, ApprovalAnswer, ApprovalId, ApprovalRule, ApprovalState, ContextRequest,
    ContextTrigger, Effort, FirstTurnKind, Hold, HoldReason, InputId, MemberError, MemberErrorKind,
    MemberState, MemberStatus, NewApproval, NewRule, PermissionId, PermissionLog, PermissionPreset,
    RoomEventKind, Route, Seq, SessionId, SessionOrigin, StopBy, TurnId, UnixMillis,
};
use crate::store::{InputOutcome, StartFacts, StoreError};

pub mod approval;
pub mod context;
pub mod control;
pub mod session;
#[cfg(test)]
mod start_tests;
pub mod steer;

/// The most text that the machine joins for a handoff note
/// (`docs/design-m3.md`, section 8.6). More text is cut.
pub const MAX_HANDOFF_NOTE_BYTES: usize = 32 * 1024;

/// The source of each new `InputId`.
pub type InputIdSource = Box<dyn FnMut() -> InputId + Send>;

/// The number of automatic restarts with no progress. One more exit gives
/// `error` (`ProcessExited`). Progress is a delivery turn (from `Prompt`) that
/// ends `Completed` or `Interrupted`; `Begin` and `Retry` also reset the count.
pub const MAX_RESTARTS_WITHOUT_PROGRESS: u32 = 3;

/// The old name of [`MAX_RESTARTS_WITHOUT_PROGRESS`]. "Turn" means a delivery
/// turn that ends `Completed` or `Interrupted`, not any completed turn.
pub const MAX_RESTARTS_WITHOUT_TURN: u32 = MAX_RESTARTS_WITHOUT_PROGRESS;

/// M5 (`docs/design-m5.md`, section 18): the number of stops of the app
/// (`DriverEvent::StoppedByApp`) with no progress. One more gives `error`
/// (`Other`). A stop of the app uses no automatic restart, so this bound is
/// separate from [`MAX_RESTARTS_WITHOUT_PROGRESS`]. Each stop of the app needs
/// a helper agent of another member, and that member then waits in `error`.
/// So a correct driver never reaches the bound. It stops a driver that sends
/// `StoppedByApp` at each start, which would else start the member again with
/// no delay and no end. Progress, `Begin` and `Retry` reset the count, as
/// for the restarts.
pub const MAX_APP_STOPS_WITHOUT_PROGRESS: u32 = 16;

/// The number of tool calls with no result that the machine keeps for a late
/// `ToolResult`.
pub const MAX_OPEN_TOOL_CALLS: usize = 256;

/// The first wait after a rate-limited turn (`docs/design-m2.md`, section
/// 6.2). It doubles at each rate-limited turn in a row.
pub const RATE_LIMIT_BACKOFF_FIRST: Duration = Duration::from_secs(60);
/// The longest wait after a rate-limited turn.
pub const RATE_LIMIT_BACKOFF_MAX: Duration = Duration::from_secs(15 * 60);
/// The count of rate-limited turns in a row that make the member `held`.
/// The next one puts the member in `error` with a rate-limit text, and
/// Retry tries again. So an error that a driver takes for a rate limit by
/// mistake cannot hold the member for ever (review of PR #235), and no
/// delivery loses an attempt or fails (review of PR #247): the input of
/// each rate-limited turn returns with no attempt. A delivery turn that
/// completes and a Retry in `error` reset the count. A Retry in `held` only
/// claims at once: the count stays (issue #248).
pub const RATE_LIMITS_BEFORE_ERROR: u32 = 5;

/// The least wait after `in_row` rate-limited turns in a row (from 1): 60 s,
/// doubled each time, at most 15 min. The member also waits for the reset
/// time of the CLI when it is later.
pub fn rate_limit_backoff(in_row: u32) -> Duration {
    let doublings = in_row.saturating_sub(1).min(8);
    RATE_LIMIT_BACKOFF_FIRST
        .saturating_mul(1 << doublings)
        .min(RATE_LIMIT_BACKOFF_MAX)
}

/// The driver call that is pending.
#[derive(Debug, Clone, PartialEq, Eq)]
enum Call {
    /// `start` (`resume: false`) or `resume`. The actor calls
    /// `ProviderService::ready` and makes the driver first.
    Launch { resume: bool },
    /// `prompt` with this input (the first turn, a batch or the handoff
    /// request).
    Prompt(InputId),
    /// M3: `compact` (`docs/design-m3.md`, section 8.3).
    Compact,
    /// M3: `set_model` or `set_permission_preset` (section 10.1).
    Apply,
    /// M3: the store write of `EndSessionWithNote` (section 8.6). No driver
    /// call; the restart waits for its result.
    EndHandoff,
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
    /// The `seq` of each message of the batch (empty for a first turn).
    seqs: Vec<Seq>,
    /// The driver sent `Error { kind: OutputLost }` for this turn.
    output_lost: bool,
    /// A turn that the CLI started by itself ended while the `prompt` call
    /// of this input was pending (issue #195). At `TurnRunning` the input
    /// returns with no attempt and no restart.
    cli_ended: bool,
    /// The driver sent `Error { RateLimited }` for this turn: `Some` with the
    /// reset time of the CLI, when it gave one (`docs/design-m2.md`, section
    /// 6.2).
    rate_limited: Option<Option<UnixMillis>>,
    /// M3: the kind of a first turn (`Plain` for each other turn).
    kind: FirstTurnKind,
    /// M3: the handoff request turn (`docs/design-m3.md`, section 8.6). Its
    /// input carries no delivery.
    handoff: bool,
    /// M3: the joined `TextDelta` text of a handoff request turn, at most
    /// [`MAX_HANDOFF_NOTE_BYTES`].
    text: String,
}

impl Turn {
    /// A turn of the input `input` that did not start yet.
    fn new(input: InputId, first: bool, seqs: Vec<Seq>) -> Self {
        Self {
            input,
            first,
            id: None,
            begun: false,
            early_end: None,
            seqs,
            output_lost: false,
            cli_ended: false,
            rate_limited: None,
            kind: FirstTurnKind::Plain,
            handoff: false,
            text: String::new(),
        }
    }

    /// Joins the text of a handoff request turn.
    fn join_text(&mut self, text: &str) {
        let room = MAX_HANDOFF_NOTE_BYTES.saturating_sub(self.text.len());
        if room == 0 {
            return;
        }
        let mut end = text.len().min(room);
        while !text.is_char_boundary(end) {
            end -= 1;
        }
        self.text.push_str(&text[..end]);
    }
}

/// What the actor reads at its start for a new machine
/// (`docs/design-m3.md`, section 6.5). No `Debug`: the settings hold the
/// prompt.
#[derive(Clone)]
pub struct MachineSetup {
    /// `SupervisorStore::start_facts`.
    pub facts: StartFacts,
    /// The settings of the member row.
    pub settings: AgentSettings,
    /// The capabilities of the driver of the provider
    /// (`ProviderService::capabilities`).
    pub capabilities: Capabilities,
    /// The "Always allow" rules of the member (section 7.2).
    pub rules: Vec<ApprovalRule>,
    /// M4: the route of the last session of the member, from the stored
    /// member status (`MemberStatus.route`; `docs/design-m4.md`, section
    /// 6.3). `None` for a new member.
    pub last_route: Option<Route>,
    /// M4: `Limits::start` of the supervisor, the time limit of "steer held"
    /// (`docs/design-m4.md`, section 7.6, rows 15, 21 and 22). The machine
    /// has no clock: it gives `WakeAt { at: None, after: start_limit }`.
    pub start_limit: Duration,
    /// M5 (`docs/design-m5.md`, section 10.1): the member is the moderator,
    /// and each permission request is denied at once. The actor sets it
    /// from `is_moderator` (issue 2.2; `false` until then).
    pub deny_requests: bool,
}

impl Default for MachineSetup {
    fn default() -> Self {
        Self {
            facts: StartFacts::default(),
            settings: AgentSettings::default(),
            capabilities: Capabilities::default(),
            rules: Vec::new(),
            last_route: None,
            start_limit: crate::supervisor::actor::Limits::default().start,
            deny_requests: false,
        }
    }
}

impl MachineSetup {
    /// The setup of an M1 or M2 member: an open session that is ready, or
    /// none. Tests use it.
    pub fn with_session(open_session: Option<SessionId>) -> Self {
        Self {
            facts: StartFacts {
                open_session: open_session.map(|vendor| crate::store::OpenSessionFacts {
                    vendor,
                    origin: SessionOrigin::Started,
                    ready: true,
                }),
                adopt: None,
                handoff_note: None,
            },
            ..Self::default()
        }
    }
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
    /// Automatic restarts since the last progress, `Begin` or `Retry`.
    restarts: u32,
    /// M5: stops of the app since the last progress, `Begin` or `Retry`
    /// ([`MAX_APP_STOPS_WITHOUT_PROGRESS`]).
    app_stops: u32,
    /// `Exited` arrived while a call was pending. It takes effect at the result.
    exit_seen: Option<Option<i32>>,
    /// M5: the event of `exit_seen` was `StoppedByApp` (section 18).
    app_stop: bool,
    /// `Retry` arrived in `error` while a call was pending.
    retry_pending: bool,
    turn: Option<Turn>,
    /// The turn that the CLI started by itself and that did not end (issue
    /// #195). It has no input, so it finishes no delivery and counts no
    /// attempt. The member is `running` until its end.
    cli_turn: Option<TurnId>,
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
    /// The messages of the last turn whose output the driver lost
    /// (`ErrorKind::OutputLost`, issue #170). A batch with one of them gets
    /// `TurnExtras::output_lost`. A turn that ends `Completed` or
    /// `Interrupted` removes its messages. A `Start` (a new session) clears
    /// the list: the note is true only in the same session. The list holds
    /// the messages of one batch at most, and lives only in memory: after a
    /// restart of the core the input comes again with no note.
    lost_output: Vec<Seq>,
    /// Why the member is `held`. `Some` only in the state `held`.
    hold: Option<Hold>,
    /// Rate-limited turns in a row. A delivery turn that completes and a
    /// Retry in `error` reset it; a Retry in `held` does not. It sets the
    /// backoff and the limit of [`RATE_LIMITS_BEFORE_ERROR`].
    rate_limits: u32,
    /// A rate-limited turn ended: the member goes to `held` and not to `idle`
    /// at the end of the step. The reset time of the CLI, when it gave one.
    rate_hold_due: Option<Option<UnixMillis>>,
    /// A rate-limited hold that an automatic restart interrupted (issue
    /// #248). When the restart is complete, the member goes back to `held`
    /// with it, and not to `idle`: a claim before the reset would only hit
    /// the limit again. The `Timer` of the hold or a Retry ends it.
    kept_rate_hold: Option<Hold>,
    /// The member stopped by `Stop`, not by `Shutdown`: the machine keeps
    /// sending each failed finish, status and session end.
    stopped_by_stop: bool,
    /// The `Stop` ended the session row (`EndSession` was given).
    session_ended: bool,
    // M3 (`docs/design-m3.md`, sections 6.3 and 6.5).
    /// The settings of the member: the last `Edited`, else the row at the
    /// start.
    settings: AgentSettings,
    capabilities: Capabilities,
    /// The kind of the first turn of the next `Start`. `Plain` unless a
    /// restart with handoff or Start fresh set it. It goes to the new session
    /// when its row opens.
    start_kind: FirstTurnKind,
    /// The open session is not ready: each resume runs this first turn
    /// again, until `MarkReady`.
    resume_kind: Option<FirstTurnKind>,
    /// The vendor session to adopt: the target of the next resume while no
    /// session row is open (section 9.3).
    adopt: Option<SessionId>,
    /// The `Resume` in flight adopts [`Self::adopt`].
    adopting: bool,
    /// The parts of the hook files.
    approval: approval::ApprovalPart,
    context: context::ContextPart,
    session: session::SessionPart,
    control: control::ControlPart,
    /// M4: the part of `steer.rs` (`docs/design-m4.md`, section 7.6).
    steer: steer::SteerPart,
}

impl fmt::Debug for Machine {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        // No error text and only safe IDs (see `SafeId`).
        let turn = self.turn.as_ref().map(|turn| {
            (
                SafeId(turn.input.as_str()),
                turn.first,
                turn.id.as_ref().map(|id| SafeId(id.as_str())),
                turn.begun,
                turn.early_end.is_some(),
            )
        });
        let call = self.call.as_ref().map(|call| match call {
            Call::Launch { resume } => format!("Launch {{ resume: {resume} }}"),
            Call::Prompt(input) => format!("Prompt({})", SafeId(input.as_str())),
            Call::Compact => "Compact".to_owned(),
            Call::Apply => "Apply".to_owned(),
            Call::EndHandoff => "EndHandoff".to_owned(),
        });
        f.debug_struct("Machine")
            .field("state", &self.state)
            .field(
                "open_session",
                &self.open_session.as_ref().map(|id| SafeId(id.as_str())),
            )
            .field("error", &self.error.as_ref().map(|error| error.kind))
            .field("route", &self.route)
            .field("driver", &self.driver)
            .field("call", &call)
            .field("restarting", &self.restarting)
            .field("restarts", &self.restarts)
            .field("exit_seen", &self.exit_seen)
            .field("turn", &turn)
            .field(
                "cli_turn",
                &self.cli_turn.as_ref().map(|id| SafeId(id.as_str())),
            )
            .field("claim", &self.claim.as_ref().map(|id| SafeId(id.as_str())))
            .field("want_claim", &self.want_claim)
            .field("hold", &self.hold)
            .field("rate_limits", &self.rate_limits)
            .field("kept_rate_hold", &self.kept_rate_hold)
            .field("stopped_by_stop", &self.stopped_by_stop)
            .field("start_kind", &self.start_kind)
            .field("resume_kind", &self.resume_kind)
            .field("adopt", &self.adopt.is_some())
            .field("context_policy", &self.settings.context_policy)
            .field("capabilities", &self.capabilities)
            .field("approval", &self.approval)
            .field("context", &self.context)
            .field("session", &self.session)
            .field("control", &self.control)
            .field("steer", &self.steer)
            .finish_non_exhaustive()
    }
}

impl Machine {
    /// A machine for a member whose actor starts. `open_session` is the vendor
    /// session of its open session row, a session that is ready (M1 and M2).
    /// `next_input_id` gives each new `InputId`. The first `step` with
    /// [`Input::Begin`] gives `Start` (no session) or `Resume`.
    pub fn new(open_session: Option<SessionId>, next_input_id: InputIdSource) -> Self {
        Self::with_setup(MachineSetup::with_session(open_session), next_input_id)
    }

    /// A machine for a member whose actor starts, from the facts of the store
    /// (`docs/design-m3.md`, section 6.5).
    pub fn with_setup(setup: MachineSetup, next_input_id: InputIdSource) -> Self {
        let approval = approval::ApprovalPart::new(&setup);
        let context = context::ContextPart::new(&setup);
        let session = session::SessionPart::new(&setup);
        let control = control::ControlPart::new(&setup);
        let steer = steer::SteerPart::new(&setup);
        let MachineSetup {
            facts,
            settings,
            capabilities,
            last_route,
            ..
        } = setup;
        let StartFacts {
            open_session,
            adopt,
            handoff_note,
        } = facts;
        let (open_session, resume_kind) = match open_session {
            None => (None, None),
            Some(open) => {
                // Section 6.5: a session that is not ready runs its first
                // turn again. A started session needs none (M1).
                let kind = match (open.origin, open.ready) {
                    (_, true) | (SessionOrigin::Started, false) => None,
                    (SessionOrigin::Adopted, false) => Some(FirstTurnKind::Adopted),
                    (SessionOrigin::Restarted, false) if handoff_note.is_some() => {
                        Some(FirstTurnKind::Handoff)
                    }
                    // A restarted row with no note is a Start fresh.
                    (SessionOrigin::Restarted, false) => Some(FirstTurnKind::StartFresh),
                };
                (Some(open.vendor), kind)
            }
        };
        let adopt = adopt.filter(|_| open_session.is_none());
        let start_kind = if open_session.is_none() && adopt.is_none() && handoff_note.is_some() {
            FirstTurnKind::Handoff
        } else {
            FirstTurnKind::Plain
        };
        let resume_kind = resume_kind.or(adopt.as_ref().map(|_| FirstTurnKind::Adopted));
        Self {
            state: MemberState::Starting,
            open_session,
            next_input_id,
            error: None,
            // M4 (`docs/design-m4.md`, section 6.3).
            route: last_route,
            begun: false,
            driver: false,
            call: None,
            launch: None,
            new_session: None,
            restarting: false,
            restarts: 0,
            app_stops: 0,
            exit_seen: None,
            app_stop: false,
            retry_pending: false,
            turn: None,
            cli_turn: None,
            last_turn: None,
            claim: None,
            want_claim: false,
            tools: HashMap::new(),
            lost_output: Vec::new(),
            hold: None,
            rate_limits: 0,
            rate_hold_due: None,
            kept_rate_hold: None,
            stopped_by_stop: false,
            session_ended: false,
            settings,
            capabilities,
            start_kind,
            resume_kind,
            adopt,
            adopting: false,
            approval,
            context,
            session,
            control,
            steer,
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

    /// The current status. Each change of the state, the error or the hold
    /// gives it in a `SetStatus`. A new route goes out with the next
    /// `SetStatus`. The hold is `Some` only in the state `held`.
    pub fn status(&self) -> MemberStatus {
        MemberStatus {
            state: self.state,
            error: self.error.clone(),
            route: self.route,
            hold: self.hold.filter(|_| self.state == MemberState::Held),
            // M3: the meter and the queued request of `context.rs`.
            context: self.context.report(),
            queued: self.context.queued(),
            // Issue #500 (`docs/design-m3.md`, section 19.4): the preset of
            // the process, for the UI in the window before an apply.
            process_preset: (!matches!(self.state, MemberState::Stopped | MemberState::Error))
                .then(|| self.session.process_preset()),
        }
    }

    /// The kind of the first turn of the next `Start` (section 6.5).
    pub fn start_kind(&self) -> FirstTurnKind {
        self.start_kind
    }
}

/// An input of the state machine. `Debug` prints no message body, no text of
/// the agent and no tool input (see [`RedactedEvent`]).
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
    // M2 (`docs/design-m2.md`, section 6.2).
    /// The hub answered `Claim::Held`.
    ClaimHeld(InputId, Hold),
    /// `MemberCommand::Stop`.
    Stop {
        end_session: bool,
    },
    /// The wake timer of `WakeAt` fired.
    Timer,
    /// The worktree step of `Start` or `Resume` failed
    /// (`docs/design-m2.md`, section 6.4): the text of the `WorktreeError`,
    /// for the user. The actor made no driver. `Debug` shows only its
    /// length: the text can hold a path or a git message.
    WorkspaceFailed(String),
    // M3 (`docs/design-m3.md`, section 6.4).
    /// `MemberCommand::Answer`. The actor keeps the reply.
    Answer {
        approval: ApprovalId,
        answer: ApprovalAnswer,
    },
    /// The result of `OpenApproval`.
    ApprovalOpened(PermissionId, Result<ApprovalId, StoreError>),
    /// The rules of the member, read again after a revoke.
    RulesChanged(Vec<ApprovalRule>),
    /// `MemberCommand::Context`. The actor keeps the reply.
    Context {
        request: ContextRequest,
        trigger: ContextTrigger,
    },
    /// The result of `compact`.
    CompactDone(DriverResult<()>),
    /// `MemberCommand::StopTurn`, with who stopped the turn (#459,
    /// `docs/design-agent-view.md`, section 6.4). The actor keeps the reply.
    StopTurn(StopBy),
    /// `MemberCommand::StartFresh`. The actor keeps the reply.
    StartFresh,
    /// `MemberCommand::Edited`, with the settings of the row.
    Edited(AgentSettings),
    /// The result of `set_model` or `set_permission_preset`.
    Applied(DriverResult<()>),
    /// The result of `EndSessionWithNote` (section 8.6).
    HandoffEnded(Result<(), StoreError>),
    // M4 (`docs/design-m4.md`, sections 6.3 and 7.6).
    /// `MemberCommand::Urgent`.
    Urgent,
    /// The answer of the hub to `ClaimUrgent`. `None`: nothing to claim, or
    /// held.
    UrgentClaimed(InputId, Option<TurnBatch>),
    /// The result of `steer`.
    Steered(InputId, DriverResult<()>),
    /// `MemberCommand::ReleaseKeyRoute` of the provider of the member: the
    /// actor checked the provider first. The actor answers after the step.
    ReleaseKeyRoute,
}

/// One row of the transcript of a turn: a driver event and the turn that it
/// belongs to. The actor joins text deltas and writes the `turn_events` row
/// (`docs/design.md`, section 4.3). `Debug` prints no text of the event.
#[derive(Clone, PartialEq)]
pub struct TranscriptItem {
    pub turn: TurnId,
    pub event: DriverEvent,
}

/// An effect that the actor does. `Debug` prints no message body and no text
/// of the agent: a batch shows its `seq` values, an event its IDs.
#[derive(Clone, PartialEq)]
pub enum Effect {
    /// `ProviderService::ready`, a new bus URL, a new driver, then `start`.
    /// The result is [`Input::Started`] or [`Input::ProviderFailed`].
    Start,
    /// As `Start`, then `resume` with this session. The result is
    /// [`Input::Resumed`] or [`Input::ProviderFailed`].
    Resume(SessionId),
    /// `prompt` with the first turn text of the kind (section 6.5). The
    /// result is [`Input::Prompted`].
    PromptFirstTurn(InputId, FirstTurnKind),
    /// `HubHandle::claim_deliveries` with this input. The answer is
    /// [`Input::Claimed`], a failure is [`Input::EffectFailed`].
    Claim(InputId),
    /// `prompt` with the turn input of the batch (`render_turn_input_with`
    /// with a new `TurnMarker` and the extras). The result is
    /// [`Input::Prompted`].
    Prompt(InputId, TurnBatch, TurnExtras),
    FinishInputs {
        inputs: Vec<InputId>,
        turn: Option<TurnId>,
        outcome: InputOutcome,
    },
    SetStatus(MemberStatus),
    OpenSession {
        vendor: SessionId,
        route: Route,
        /// M3: `adopted` and `restarted` rows wait for `MarkReady`.
        origin: SessionOrigin,
    },
    /// Write the `turns` row. `input` is the input of `Prompt` or
    /// `PromptFirstTurn`, or `None` for a turn that the CLI started by itself
    /// (issue #195).
    BeginTurn {
        turn: TurnId,
        input: Option<InputId>,
    },
    EndTurn {
        turn: TurnId,
        stop: StopReason,
    },
    /// The turn began as the turn of a prompt, but it is a turn that the CLI
    /// started by itself (issue #195): set its trigger to `cli` and clear its
    /// input text. The agent never got that prompt in this turn.
    MarkCliTurn(TurnId),
    Transcript(TranscriptItem),
    /// A warning on the member with no turn (PRD 8.6, issue #201): the text
    /// of a recoverable `Error` of the driver while the input of a prompt
    /// waits for its turn (for example the silence warning of a written
    /// prompt that the CLI did not start). The actor shows it as activity
    /// with no turn ID. The text can hold driver text: never log it.
    MemberWarning(String),
    /// `shutdown` of the driver with its limit, revoke its bus URL, drop it.
    /// With no driver (a failed `create`) it does nothing.
    DropDriver,
    /// End the open session row of the vendor session `vendor` (`resume`
    /// returned `UnknownSession`, design 7; Start fresh; a removed member).
    /// The effect names its row, so a late or repeated end never ends a
    /// newer row (issue #306). With no open row of `vendor` it does nothing.
    /// `keep_note`: the row takes the handoff note of the newest ended row as
    /// it ends, in the same store statement: the lost session of a handoff
    /// that was not ready (`docs/design-m3.md`, section 6.5).
    EndSession {
        vendor: SessionId,
        keep_note: bool,
    },
    /// Drop a pending driver call, call `shutdown` of the driver with its
    /// limit (with no driver, nothing), then answer the `Shutdown` command.
    ShutdownDriver,
    Log(String),
    // M2 (`docs/design-m2.md`, section 6.2).
    /// One wake timer: `Input::Timer` at the wall time `at` (`None`: now),
    /// and at least `after` after the step. The actor waits at least 1 s. A
    /// new `WakeAt` replaces the timer. For a rate-limited hold the actor
    /// also writes the wall time of the wake into `Hold.until` of the next
    /// `SetStatus`, so the UI shows when the member tries again.
    WakeAt {
        at: Option<UnixMillis>,
        after: Duration,
    },
    /// The shutdown of the driver for a `Stop`, as `DropDriver`, also with a
    /// pending call. The actor ends when each `FinishInputs`, `SetStatus`
    /// and `EndSession` of the stop succeeded.
    StopDriver,
    // M3 (`docs/design-m3.md`, section 6.4).
    /// The first turn of the session `vendor` completed: `ready_at` of its
    /// open row. The effect names its row, so it never marks an older row
    /// that is still open while its end waits for a retry (issue #306).
    MarkReady {
        vendor: SessionId,
    },
    /// Write a new request. The result is [`Input::ApprovalOpened`].
    OpenApproval(NewApproval),
    /// The actor first writes `record` (the store refuses an answer to a
    /// closed request with `Conflict`), then answers the driver. A
    /// `Conflict` sends no driver answer.
    AnswerPermission {
        id: PermissionId,
        decision: Decision,
        /// The row, its new state and the rule of an "Always allow" answer
        /// (#499: exact or prefix).
        record: Option<(ApprovalId, ApprovalState, Option<NewRule>)>,
    },
    /// `open` -> `closed`: one request, or each open request of the member.
    CloseApprovals(Option<PermissionId>),
    /// `interrupt` of the driver, next to a pending call (section 10.2).
    Interrupt,
    /// `compact` with the keep text for the driver. The result is
    /// [`Input::CompactDone`].
    Compact(Option<String>),
    /// A room event of the member, through the hub (section 11.2).
    RoomEvent(RoomEventKind),
    /// `after_tokens` of the last compaction.
    MeasureCompaction(u64),
    /// `ResetSeen` with the revisions of the card of this process (section
    /// 8.5). The actor keeps them.
    ResetSeen,
    /// `prompt` with the handoff request text (section 8.6). The result is
    /// [`Input::Prompted`].
    PromptHandoff(InputId),
    /// Restart with handoff (section 8.6): one store transaction writes the
    /// note into the row of the open session `vendor` and ends that row. The
    /// result is [`Input::HandoffEnded`]. No other effect follows in the same
    /// step: the new session starts only after the success.
    EndSessionWithNote {
        vendor: SessionId,
        note: String,
    },
    /// One `permission` row of the transcript, in the turn of the request
    /// (section 7.5).
    PermissionLog {
        turn: TurnId,
        log: PermissionLog,
    },
    /// `set_model` and `set_permission_preset` with the parts that changed.
    /// The result is [`Input::Applied`].
    Apply {
        model: Option<Option<String>>,
        effort: Option<Option<Effort>>,
        preset: Option<PermissionPreset>,
    },
    /// The answer to the command of this step (`Answer`, `Context`,
    /// `StopTurn`, `StartFresh`).
    Reply(Result<(), SupervisorError>),
    // M4 (`docs/design-m4.md`, sections 7.6 and 13.1).
    /// `HubHandle::claim_urgent` with this input. The answer is
    /// [`Input::UrgentClaimed`].
    ClaimUrgent(InputId),
    /// `steer` of the driver with the batch of the urgent claim: the actor
    /// renders it with a new marker (`render_steer_input`), keeps the stored
    /// copy with no marker, and calls `steer` next to the pending call. The
    /// result is [`Input::Steered`].
    Steer(InputId, TurnBatch),
    /// The `steered` row of the transcript (section 7.7): the stored text of
    /// the steered input `input`, in the turn `turn`.
    SteerTranscript {
        turn: TurnId,
        input: InputId,
    },
    /// #311 (section 13.1): clear the handoff note that waits for the next
    /// start of the member.
    DropHandoffNote,
}

/// An ID or a name from a driver or the hub, for `Debug` and `Log` texts. It
/// shows the text only when all of these are true; else it shows
/// `<hidden N bytes>`:
///
/// - The text has at most [`SAFE_ID_MAX_BYTES`] bytes.
/// - Each character is an ASCII letter, a digit, `_`, `.` or `-` (the form of
///   each ID and tool name). A URL with a member token cannot pass.
/// - No run of [`SECRET_HEX_RUN`] or more hex digits (either case) is in it,
///   at any place in the text. A member token is 32 random bytes as 64 hex
///   characters (design 5.1), and a turn marker and a child marker are 16
///   bytes as 32 hex characters: each is such a run. (A token hash is raw
///   bytes and is never made into text.) A UUID has runs of at most 12 hex
///   digits, and a tool name or a tool call ID has no long run in practice,
///   so the rule hides no normal ID. (A rule on base64 characters would hide
///   long tool names such as `mcp__server__a_long_tool_name`.)
///
/// The rule hides the accidental forms of a secret: a URL, a bare token, a
/// token in a name, a marker. It does not hide a token that is split into
/// short runs by `.`, `-` or `_`. That has no security impact: only an agent
/// that knows the token can make such a text, and that agent can already use
/// the token.
pub struct SafeId<'a>(pub &'a str);

/// The longest text that [`SafeId`] shows.
pub const SAFE_ID_MAX_BYTES: usize = 128;

/// The shortest run of hex digits that [`SafeId`] hides.
pub const SECRET_HEX_RUN: usize = 32;

impl SafeId<'_> {
    fn is_safe(&self) -> bool {
        let mut run = 0;
        for c in self.0.chars() {
            if !(c.is_ascii_alphanumeric() || matches!(c, '_' | '.' | '-')) {
                return false;
            }
            run = if c.is_ascii_hexdigit() { run + 1 } else { 0 };
            if run >= SECRET_HEX_RUN {
                return false;
            }
        }
        self.0.len() <= SAFE_ID_MAX_BYTES
    }
}

impl fmt::Display for SafeId<'_> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        if self.is_safe() {
            f.write_str(self.0)
        } else {
            write!(f, "<hidden {} bytes>", self.0.len())
        }
    }
}

impl fmt::Debug for SafeId<'_> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        if self.is_safe() {
            write!(f, "\"{}\"", self.0)
        } else {
            write!(f, "<hidden {} bytes>", self.0.len())
        }
    }
}

/// A list of input IDs for `Debug`.
struct SafeIds<'a>(&'a [InputId]);

impl fmt::Debug for SafeIds<'_> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_list()
            .entries(self.0.iter().map(|id| SafeId(id.as_str())))
            .finish()
    }
}

/// The name of a `DriverError` variant, with no text of the error.
pub fn driver_error_name(error: &DriverError) -> &'static str {
    error.variant_name()
}

/// A `DriverError` for `Debug` and `Log` texts: the variant and the values
/// that are not text (the check, the time limit, the exit code). It prints no
/// text of the error: a CLI error can hold the bus URL with the member token
/// (`docs/drivers.md`, "Never log").
pub struct RedactedDriverError<'a>(pub &'a DriverError);

impl fmt::Debug for RedactedDriverError<'_> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let name = driver_error_name(self.0);
        match self.0 {
            DriverError::StartCheck { check, .. } => f
                .debug_struct(name)
                .field("check", check)
                .finish_non_exhaustive(),
            DriverError::Timeout(limit) => f.debug_tuple(name).field(limit).finish(),
            DriverError::Exited { code } => f.debug_struct(name).field("code", code).finish(),
            DriverError::NoSession | DriverError::TurnRunning => f.write_str(name),
            DriverError::Unsupported(_)
            | DriverError::LoginNeeded(_)
            | DriverError::InvalidConfig(_)
            | DriverError::UnknownSession(_)
            | DriverError::Protocol(_)
            | DriverError::Process(_)
            | DriverError::RestartNeeded(_)
            | DriverError::SessionBusy(_)
            | DriverError::NotSteerable(_) => write!(f, "{name}(..)"),
        }
    }
}

impl fmt::Display for RedactedDriverError<'_> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        fmt::Debug::fmt(self, f)
    }
}

/// A `ProviderError` for `Debug`: the variant and the credential state, with
/// no path, flag, provider ID or login command.
pub struct RedactedProviderError<'a>(pub &'a ProviderError);

impl fmt::Debug for RedactedProviderError<'_> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self.0 {
            ProviderError::UnknownProvider(_) => f.write_str("UnknownProvider(..)"),
            ProviderError::NotFound { .. } => f.write_str("NotFound { .. }"),
            ProviderError::ConfiguredPathMissing { .. } => {
                f.write_str("ConfiguredPathMissing { .. }")
            }
            ProviderError::MissingFlags { flags, .. } => f
                .debug_struct("MissingFlags")
                .field("count", &flags.len())
                .finish_non_exhaustive(),
            ProviderError::LoginNeeded { .. } => f.write_str("LoginNeeded { .. }"),
            ProviderError::NoSubscription { credential, .. } => f
                .debug_struct("NoSubscription")
                .field("credential", credential)
                .finish_non_exhaustive(),
        }
    }
}

/// A `MemberStatus` for `Debug`: the state, the kind of the error and the
/// route. `MemberError.message` holds the text of a driver error for the user
/// (the driver removes each token first, PRD 12), and a log never shows it.
pub struct RedactedStatus<'a>(pub &'a MemberStatus);

impl fmt::Debug for RedactedStatus<'_> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("MemberStatus")
            .field("state", &self.0.state)
            .field("error", &self.0.error.as_ref().map(|error| error.kind))
            .field("route", &self.0.route)
            .finish()
    }
}

/// A driver event for `Debug`: its kind and IDs, with no text of the agent,
/// no tool input, no tool summary and no error text. Each ID and tool name is
/// a [`SafeId`].
pub struct RedactedEvent<'a>(pub &'a DriverEvent);

impl fmt::Debug for RedactedEvent<'_> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self.0 {
            DriverEvent::SessionReady { session_id, route } => f
                .debug_struct("SessionReady")
                .field("session_id", &SafeId(session_id.as_str()))
                .field("route", route)
                .finish(),
            DriverEvent::TurnStarted { turn_id } => f
                .debug_struct("TurnStarted")
                .field("turn_id", &SafeId(turn_id.as_str()))
                .finish(),
            DriverEvent::TextDelta { text } => f
                .debug_struct("TextDelta")
                .field("bytes", &text.len())
                .finish(),
            DriverEvent::ToolCall { id, name, .. } => f
                .debug_struct("ToolCall")
                .field("id", &SafeId(id))
                .field("name", &SafeId(name))
                .finish_non_exhaustive(),
            DriverEvent::ToolResult { id, ok, .. } => f
                .debug_struct("ToolResult")
                .field("id", &SafeId(id))
                .field("ok", ok)
                .finish_non_exhaustive(),
            DriverEvent::PermissionRequest(request) => f
                .debug_struct("PermissionRequest")
                .field("id", &SafeId(request.id.as_str()))
                .field("tool", &SafeId(&request.tool))
                .finish_non_exhaustive(),
            DriverEvent::PermissionClosed { id } => f
                .debug_struct("PermissionClosed")
                .field("id", &SafeId(id.as_str()))
                .finish(),
            DriverEvent::Usage {
                context_tokens,
                context_window,
                input,
                output,
            } => f
                .debug_struct("Usage")
                .field("context_tokens", context_tokens)
                .field("context_window", context_window)
                .field("input", input)
                .field("output", output)
                .finish(),
            DriverEvent::TurnCompleted {
                turn_id,
                stop,
                inputs,
            } => f
                .debug_struct("TurnCompleted")
                .field("turn_id", &SafeId(turn_id.as_str()))
                .field("stop", stop)
                .field("inputs", &SafeIds(inputs))
                .finish(),
            DriverEvent::Compacted {
                cause,
                before_tokens,
            } => f
                .debug_struct("Compacted")
                .field("cause", cause)
                .field("before_tokens", before_tokens)
                .finish(),
            DriverEvent::Error {
                kind, recoverable, ..
            } => f
                .debug_struct("Error")
                .field("kind", kind)
                .field("recoverable", recoverable)
                .finish_non_exhaustive(),
            DriverEvent::Exited { code } => f.debug_struct("Exited").field("code", code).finish(),
            DriverEvent::InputsCancelled { inputs } => f
                .debug_struct("InputsCancelled")
                .field("inputs", &SafeIds(inputs))
                .finish(),
            DriverEvent::StoppedByApp => f.write_str("StoppedByApp"),
            DriverEvent::Plan { steps, .. } => f
                .debug_struct("Plan")
                .field("steps", &steps.len())
                .finish_non_exhaustive(),
            DriverEvent::ThinkingDelta { text, new_part } => f
                .debug_struct("ThinkingDelta")
                .field("bytes", &text.len())
                .field("new_part", new_part)
                .finish(),
            DriverEvent::SubagentText { parent, text } => f
                .debug_struct("SubagentText")
                .field("parent", &SafeId(parent))
                .field("bytes", &text.len())
                .finish(),
        }
    }
}

/// A batch for `Debug`: the `seq` value of each item, no body and no name.
struct RedactedBatch<'a>(&'a TurnBatch);

impl fmt::Debug for RedactedBatch<'_> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let seqs: Vec<_> = self.0.items.iter().map(|item| item.seq).collect();
        f.debug_struct("TurnBatch")
            .field("seqs", &seqs)
            .finish_non_exhaustive()
    }
}

/// A result of a driver call for `Debug`: the ID (or `()`), or the redacted
/// error.
struct RedactedResult<'a>(Result<Option<&'a str>, &'a DriverError>);

impl fmt::Debug for RedactedResult<'_> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self.0 {
            Ok(Some(value)) => f.debug_tuple("Ok").field(&SafeId(value)).finish(),
            Ok(None) => f.write_str("Ok(())"),
            Err(error) => f
                .debug_tuple("Err")
                .field(&RedactedDriverError(error))
                .finish(),
        }
    }
}

impl fmt::Debug for TranscriptItem {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("TranscriptItem")
            .field("turn", &SafeId(self.turn.as_str()))
            .field("event", &RedactedEvent(&self.event))
            .finish()
    }
}

impl fmt::Debug for Effect {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Effect::Start => f.write_str("Start"),
            Effect::Resume(session) => f
                .debug_tuple("Resume")
                .field(&SafeId(session.as_str()))
                .finish(),
            Effect::PromptFirstTurn(input, kind) => f
                .debug_tuple("PromptFirstTurn")
                .field(&SafeId(input.as_str()))
                .field(kind)
                .finish(),
            Effect::Claim(input) => f
                .debug_tuple("Claim")
                .field(&SafeId(input.as_str()))
                .finish(),
            Effect::Prompt(input, batch, note) => f
                .debug_tuple("Prompt")
                .field(&SafeId(input.as_str()))
                .field(&RedactedBatch(batch))
                .field(note)
                .finish(),
            Effect::FinishInputs {
                inputs,
                turn,
                outcome,
            } => f
                .debug_struct("FinishInputs")
                .field("inputs", &SafeIds(inputs))
                .field("turn", &turn.as_ref().map(|turn| SafeId(turn.as_str())))
                .field("outcome", outcome)
                .finish(),
            Effect::SetStatus(status) => f
                .debug_tuple("SetStatus")
                .field(&RedactedStatus(status))
                .finish(),
            Effect::OpenSession {
                vendor,
                route,
                origin,
            } => f
                .debug_struct("OpenSession")
                .field("vendor", &SafeId(vendor.as_str()))
                .field("route", route)
                .field("origin", origin)
                .finish(),
            Effect::BeginTurn { turn, input } => f
                .debug_struct("BeginTurn")
                .field("turn", &SafeId(turn.as_str()))
                .field("input", &input.as_ref().map(|input| SafeId(input.as_str())))
                .finish(),
            Effect::EndTurn { turn, stop } => f
                .debug_struct("EndTurn")
                .field("turn", &SafeId(turn.as_str()))
                .field("stop", stop)
                .finish(),
            Effect::MarkCliTurn(turn) => f
                .debug_tuple("MarkCliTurn")
                .field(&SafeId(turn.as_str()))
                .finish(),
            Effect::Transcript(item) => f.debug_tuple("Transcript").field(item).finish(),
            Effect::MemberWarning(text) => write!(f, "MemberWarning(<{} bytes>)", text.len()),
            Effect::DropDriver => f.write_str("DropDriver"),
            Effect::EndSession { vendor, keep_note } => f
                .debug_struct("EndSession")
                .field("vendor", &SafeId(vendor.as_str()))
                .field("keep_note", keep_note)
                .finish(),
            Effect::ShutdownDriver => f.write_str("ShutdownDriver"),
            // A `Log` text holds no driver text and no body (the rule of
            // this module, and a test).
            Effect::Log(text) => f.debug_tuple("Log").field(text).finish(),
            Effect::WakeAt { at, after } => f
                .debug_struct("WakeAt")
                .field("at", at)
                .field("after", after)
                .finish(),
            Effect::StopDriver => f.write_str("StopDriver"),
            Effect::MarkReady { vendor } => f
                .debug_struct("MarkReady")
                .field("vendor", &SafeId(vendor.as_str()))
                .finish(),
            // The permission ID comes from the driver: only a safe ID shows
            // (issue #278). The input, the key and the note never show.
            Effect::OpenApproval(approval) => f
                .debug_struct("OpenApproval")
                .field("permission_id", &SafeId(approval.permission_id.as_str()))
                .field("tool", &SafeId(&approval.tool))
                .field("input_bytes", &approval.input_json.len())
                .finish_non_exhaustive(),
            Effect::AnswerPermission {
                id,
                decision,
                record,
            } => f
                .debug_struct("AnswerPermission")
                .field("id", &SafeId(id.as_str()))
                .field("decision", decision)
                .field(
                    "record",
                    &record
                        .as_ref()
                        .map(|(approval, state, rule)| (approval, state, rule)),
                )
                .finish(),
            Effect::CloseApprovals(id) => f
                .debug_tuple("CloseApprovals")
                .field(&id.as_ref().map(|id| SafeId(id.as_str())))
                .finish(),
            Effect::Interrupt => f.write_str("Interrupt"),
            Effect::Compact(keep) => f
                .debug_struct("Compact")
                .field("keep", &keep.as_ref().map(String::len))
                .finish(),
            // A room event of the supervisor holds no text of the agent.
            Effect::RoomEvent(kind) => f.debug_tuple("RoomEvent").field(&kind.type_str()).finish(),
            Effect::MeasureCompaction(after) => {
                f.debug_tuple("MeasureCompaction").field(after).finish()
            }
            Effect::ResetSeen => f.write_str("ResetSeen"),
            Effect::PromptHandoff(input) => f
                .debug_tuple("PromptHandoff")
                .field(&SafeId(input.as_str()))
                .finish(),
            Effect::EndSessionWithNote { vendor, note } => f
                .debug_struct("EndSessionWithNote")
                .field("vendor", &SafeId(vendor.as_str()))
                .field("note", &format_args!("<{} bytes>", note.len()))
                .finish(),
            Effect::PermissionLog { turn, log } => f
                .debug_struct("PermissionLog")
                .field("turn", &SafeId(turn.as_str()))
                .field(
                    "approval",
                    &log.approval.as_ref().map(|id| SafeId(id.as_str())),
                )
                .field("tool", &SafeId(&log.tool))
                .field("decision", &log.decision)
                .field("by", &log.by)
                .finish(),
            Effect::Apply {
                model,
                effort,
                preset,
            } => f
                .debug_struct("Apply")
                .field("model", &model.as_ref().map(|model| model.is_some()))
                .field("effort", effort)
                .field("preset", preset)
                .finish(),
            Effect::Reply(result) => f
                .debug_tuple("Reply")
                .field(&result.as_ref().err())
                .finish(),
            Effect::ClaimUrgent(input) => f
                .debug_tuple("ClaimUrgent")
                .field(&SafeId(input.as_str()))
                .finish(),
            Effect::Steer(input, batch) => f
                .debug_tuple("Steer")
                .field(&SafeId(input.as_str()))
                .field(&RedactedBatch(batch))
                .finish(),
            Effect::SteerTranscript { turn, input } => f
                .debug_struct("SteerTranscript")
                .field("turn", &SafeId(turn.as_str()))
                .field("input", &SafeId(input.as_str()))
                .finish(),
            Effect::DropHandoffNote => f.write_str("DropHandoffNote"),
        }
    }
}

impl fmt::Debug for Input {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Input::Begin => f.write_str("Begin"),
            Input::Wake => f.write_str("Wake"),
            Input::Retry => f.write_str("Retry"),
            Input::Shutdown => f.write_str("Shutdown"),
            Input::ProviderFailed(error) => f
                .debug_tuple("ProviderFailed")
                .field(&RedactedProviderError(error))
                .finish(),
            Input::Driver(event) => f
                .debug_tuple("Driver")
                .field(&RedactedEvent(event))
                .finish(),
            Input::Started(result) => f
                .debug_tuple("Started")
                .field(&RedactedResult(
                    result.as_ref().map(|session| Some(session.as_str())),
                ))
                .finish(),
            Input::Resumed(result) => f
                .debug_tuple("Resumed")
                .field(&RedactedResult(result.as_ref().map(|()| None)))
                .finish(),
            Input::Prompted(input, result) => f
                .debug_tuple("Prompted")
                .field(&SafeId(input.as_str()))
                .field(&RedactedResult(
                    result.as_ref().map(|turn| Some(turn.as_str())),
                ))
                .finish(),
            Input::Claimed(input, batch) => f
                .debug_tuple("Claimed")
                .field(&SafeId(input.as_str()))
                .field(&batch.as_ref().map(RedactedBatch))
                .finish(),
            Input::EffectFailed(effect) => f.debug_tuple("EffectFailed").field(effect).finish(),
            Input::ClaimHeld(input, hold) => f
                .debug_tuple("ClaimHeld")
                .field(&SafeId(input.as_str()))
                .field(hold)
                .finish(),
            Input::Stop { end_session } => f
                .debug_struct("Stop")
                .field("end_session", end_session)
                .finish(),
            Input::Timer => f.write_str("Timer"),
            Input::WorkspaceFailed(text) => write!(f, "WorkspaceFailed(<{} bytes>)", text.len()),
            Input::Answer { approval, answer } => f
                .debug_struct("Answer")
                .field("approval", approval)
                .field("answer", answer)
                .finish(),
            Input::ApprovalOpened(id, result) => f
                .debug_tuple("ApprovalOpened")
                .field(&SafeId(id.as_str()))
                .field(&result.as_ref().map_err(|_| "store error"))
                .finish(),
            Input::RulesChanged(rules) => f.debug_tuple("RulesChanged").field(rules).finish(),
            Input::Context { request, trigger } => f
                .debug_struct("Context")
                .field("request", request)
                .field("trigger", trigger)
                .finish(),
            Input::CompactDone(result) => f
                .debug_tuple("CompactDone")
                .field(&RedactedResult(result.as_ref().map(|()| None)))
                .finish(),
            Input::StopTurn(by) => f.debug_tuple("StopTurn").field(by).finish(),
            Input::StartFresh => f.write_str("StartFresh"),
            Input::Edited(_) => f.write_str("Edited(..)"),
            Input::Applied(result) => f
                .debug_tuple("Applied")
                .field(&RedactedResult(result.as_ref().map(|()| None)))
                .finish(),
            Input::HandoffEnded(result) => f.debug_tuple("HandoffEnded").field(result).finish(),
            Input::Urgent => f.write_str("Urgent"),
            Input::UrgentClaimed(input, batch) => f
                .debug_tuple("UrgentClaimed")
                .field(&SafeId(input.as_str()))
                .field(&batch.as_ref().map(RedactedBatch))
                .finish(),
            Input::Steered(input, result) => f
                .debug_tuple("Steered")
                .field(&SafeId(input.as_str()))
                .field(&RedactedResult(result.as_ref().map(|()| None)))
                .finish(),
            Input::ReleaseKeyRoute => f.write_str("ReleaseKeyRoute"),
        }
    }
}

/// Gives one input to the machine. Returns the effects, in the order in which
/// the actor does them.
pub fn step(machine: &mut Machine, input: Input) -> Vec<Effect> {
    let mut out = Vec::new();
    machine.handle(input, &mut out);
    // A rate-limited turn makes the member `held` only at the end of the
    // turn in this step.
    machine.rate_hold_due = None;
    machine.advance(&mut out);
    // M4 (`docs/design-m4.md`, section 7.6): the claim of a waiting urgent
    // message, when the member can steer again.
    steer::after_step(machine, &mut out);
    out
}

/// The member error kind of a failed `start` or `resume` that is not a failure
/// of the process. `None` for a failure of the process.
fn definite_launch_error(error: &DriverError) -> Option<MemberErrorKind> {
    match error {
        DriverError::LoginNeeded(_) => Some(MemberErrorKind::LoginNeeded),
        DriverError::StartCheck { .. } => Some(MemberErrorKind::StartCheckFailed),
        // M4: a launch never steers, so `NotSteerable` is a bug of a driver.
        DriverError::Unsupported(_)
        | DriverError::InvalidConfig(_)
        | DriverError::NotSteerable(_) => Some(MemberErrorKind::Other),
        // #308: another process of the CLI holds the session. It is not a
        // crash, so no automatic restart uses an attempt on it. Retry
        // resumes the same session again (`docs/design-m3.md`, section 9.3).
        DriverError::SessionBusy(_) => Some(MemberErrorKind::SessionBusy),
        // #471: the working directory of the member cannot be used. A
        // restart cannot help, so no automatic restart uses an attempt on it.
        DriverError::Process(crate::process::ProcessError::WorkingDirectory { .. }) => {
            Some(MemberErrorKind::WorkingDirectoryFailed)
        }
        DriverError::NoSession
        | DriverError::UnknownSession(_)
        | DriverError::TurnRunning
        | DriverError::Protocol(_)
        | DriverError::Timeout(_)
        | DriverError::Exited { .. }
        | DriverError::Process(_)
        | DriverError::RestartNeeded(_) => None,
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
        DriverEvent::PermissionRequest(_) => "PermissionRequest",
        DriverEvent::PermissionClosed { .. } => "PermissionClosed",
        DriverEvent::Usage { .. } => "Usage",
        DriverEvent::TurnCompleted { .. } => "TurnCompleted",
        DriverEvent::Compacted { .. } => "Compacted",
        DriverEvent::Error { .. } => "Error",
        DriverEvent::Exited { .. } => "Exited",
        DriverEvent::InputsCancelled { .. } => "InputsCancelled",
        DriverEvent::StoppedByApp => "StoppedByApp",
        DriverEvent::Plan { .. } => "Plan",
        DriverEvent::SubagentText { .. } => "SubagentText",
        DriverEvent::ThinkingDelta { .. } => "ThinkingDelta",
    }
}

/// The name of an effect for a `Log` text.
fn effect_name(effect: &Effect) -> &'static str {
    match effect {
        Effect::Start => "Start",
        Effect::Resume(_) => "Resume",
        Effect::PromptFirstTurn(..) => "PromptFirstTurn",
        Effect::Claim(_) => "Claim",
        Effect::Prompt(..) => "Prompt",
        Effect::FinishInputs { .. } => "FinishInputs",
        Effect::SetStatus(_) => "SetStatus",
        Effect::OpenSession { .. } => "OpenSession",
        Effect::BeginTurn { .. } => "BeginTurn",
        Effect::MarkCliTurn(_) => "MarkCliTurn",
        Effect::EndTurn { .. } => "EndTurn",
        Effect::Transcript(_) => "Transcript",
        Effect::MemberWarning(_) => "MemberWarning",
        Effect::DropDriver => "DropDriver",
        Effect::EndSession { .. } => "EndSession",
        Effect::ShutdownDriver => "ShutdownDriver",
        Effect::Log(_) => "Log",
        Effect::WakeAt { .. } => "WakeAt",
        Effect::StopDriver => "StopDriver",
        Effect::MarkReady { .. } => "MarkReady",
        Effect::OpenApproval(_) => "OpenApproval",
        Effect::AnswerPermission { .. } => "AnswerPermission",
        Effect::CloseApprovals(_) => "CloseApprovals",
        Effect::Interrupt => "Interrupt",
        Effect::Compact(_) => "Compact",
        Effect::RoomEvent(_) => "RoomEvent",
        Effect::MeasureCompaction(_) => "MeasureCompaction",
        Effect::ResetSeen => "ResetSeen",
        Effect::PromptHandoff(_) => "PromptHandoff",
        Effect::EndSessionWithNote { .. } => "EndSessionWithNote",
        Effect::PermissionLog { .. } => "PermissionLog",
        Effect::Apply { .. } => "Apply",
        Effect::Reply(_) => "Reply",
        Effect::ClaimUrgent(_) => "ClaimUrgent",
        Effect::Steer(..) => "Steer",
        Effect::SteerTranscript { .. } => "SteerTranscript",
        Effect::DropHandoffNote => "DropHandoffNote",
    }
}

/// The start of the error text after `TurnRunning` from `prompt` at the end
/// of the restart bound (issue #161). The user reads it on the member card,
/// with the hint of `Other` ("Click Retry to try again."). It names no part of
/// the app.
const TURN_RUNNING_TEXT: &str = "The agent stayed busy with an earlier turn";

/// Why the machine restarts the driver.
#[derive(Debug, Clone, Copy)]
enum RestartCause {
    /// The process exited, with this code.
    Exit(Option<i32>),
    /// `prompt` returned `TurnRunning` (issue #161).
    TurnRunning,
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
                // `docs/design-m2.md`, section 6.2: after `Stop` the actor
                // ends only when its finishes, its status and its session end
                // succeeded, so the machine sends each failed one again.
                Input::EffectFailed(effect) if self.stopped_by_stop => {
                    self.on_stop_effect_failed(effect, out);
                }
                // A remove after a close, while the actor still stops.
                Input::Stop { end_session: true }
                    if self.stopped_by_stop && !self.session_ended =>
                {
                    self.session_ended = true;
                    self.end_session(false, out);
                }
                // The next startup recovers what a stopped actor left.
                other => {
                    Self::log(out, "the member is stopped; the input is ignored");
                    Self::refuse(&other, out);
                }
            }
            return;
        }
        if !self.begun && !matches!(input, Input::Begin | Input::Shutdown | Input::Stop { .. }) {
            Self::log(out, "an input before Begin is ignored");
            Self::refuse(&input, out);
            return;
        }
        match input {
            Input::Begin => self.on_begin(out),
            Input::Wake => self.on_wake(out),
            Input::Retry => self.on_retry(out),
            Input::Shutdown => self.on_shutdown(out),
            Input::ProviderFailed(error) => self.on_provider_failed(&error, out),
            Input::Started(result) => self.on_started(result, out),
            Input::Resumed(result) => self.on_resumed(result, out),
            Input::Prompted(input, result) => self.on_prompted(input, result, out),
            Input::Claimed(input, batch) => {
                // M4 (`docs/design-m4.md`, section 6.3): a batch of the open
                // claim that comes after the release flag goes back with no
                // attempt, when the gate drops the driver.
                let returned = self.claim.as_ref() == Some(&input)
                    && batch.as_ref().is_some_and(|batch| !batch.items.is_empty())
                    && session::release_gate(self, out);
                if returned {
                    self.claim = None;
                    out.push(Effect::FinishInputs {
                        inputs: vec![input],
                        turn: None,
                        outcome: InputOutcome::Retry {
                            count_attempt: false,
                        },
                    });
                } else {
                    self.on_claimed(input, batch, out);
                }
            }
            Input::EffectFailed(effect) => self.on_effect_failed(effect, out),
            Input::Driver(event) => self.on_event(event, out),
            Input::ClaimHeld(input, hold) => self.on_claim_held(input, hold, out),
            Input::Stop { end_session } => self.on_stop(end_session, out),
            Input::Timer => self.on_timer(out),
            Input::WorkspaceFailed(text) => self.on_workspace_failed(text, out),
            // M3: the hook files (`docs/design-m3.md`, section 6.3).
            Input::Answer { approval, answer } => self.on_answer(approval, answer, out),
            Input::ApprovalOpened(id, result) => self.on_approval_opened(id, result, out),
            Input::RulesChanged(rules) => self.on_rules(rules, out),
            Input::Context { request, trigger } => self.on_context(request, trigger, out),
            Input::CompactDone(result) => {
                match self.take_call(&Call::Compact, "CompactDone", out) {
                    Some(false) => {
                        let exit = self.exit_seen.take();
                        self.on_compact_result(result, out);
                        if let Some(code) = exit {
                            self.on_exit(code, out);
                        }
                    }
                    Some(true) => self.on_compact_result_in_error(result, out),
                    None => {}
                }
            }
            Input::StopTurn(by) => self.on_stop_turn(by, out),
            Input::StartFresh => self.on_start_fresh(out),
            Input::Edited(settings) => self.on_edited(settings, out),
            Input::Applied(result) => match self.take_call(&Call::Apply, "Applied", out) {
                Some(false) => {
                    let exit = self.exit_seen.take();
                    // As `on_prompted`: `Err(Exited)` runs `on_exit` in the
                    // hook, so a seen exit does not run it again (#280).
                    let exited = matches!(result, Err(DriverError::Exited { .. }));
                    self.on_applied(result, out);
                    if let Some(code) = exit.filter(|_| !exited) {
                        self.on_exit(code, out);
                    }
                }
                Some(true) => self.on_applied_in_error(result, out),
                None => {}
            },
            Input::HandoffEnded(result) => self.on_handoff_ended(result, out),
            // M4: the hook files (`docs/design-m4.md`, section 7.6).
            input @ (Input::Urgent | Input::UrgentClaimed(..) | Input::Steered(..)) => {
                steer::on_input(self, input, out);
            }
            Input::ReleaseKeyRoute => session::on_release_key_route(self, out),
        }
    }

    /// The reply to a command that the machine ignores: `NotRunning`. An
    /// input with no reply gives nothing.
    fn refuse(input: &Input, out: &mut Vec<Effect>) {
        if matches!(
            input,
            Input::Answer { .. } | Input::Context { .. } | Input::StopTurn(_) | Input::StartFresh
        ) {
            out.push(Effect::Reply(Err(SupervisorError::NotRunning)));
        }
    }

    /// Takes the pending call when it is `call` (`Compact` or `Apply`).
    /// Returns `None` when no such call is pending, else `Some(true)` when
    /// the member is in `error` (the caller gives the result to the `_in_error`
    /// hook of its file) and `Some(false)` otherwise.
    fn take_call(&mut self, call: &Call, name: &str, out: &mut Vec<Effect>) -> Option<bool> {
        if self.call.as_ref() != Some(call) {
            Self::log(out, format!("{name} with no such pending call is ignored"));
            return None;
        }
        self.call = None;
        Some(self.state == MemberState::Error)
    }

    /// The work that is due after each input: a claim in `idle` or `held`,
    /// the drop of the driver in `error`, a `Retry` that waited for a call.
    fn advance(&mut self, out: &mut Vec<Effect>) {
        // M4 (`docs/design-m4.md`, section 6.3): the release of the API-key
        // route goes first. When it drops the driver, no other effect.
        if session::release_gate(self, out) {
            return;
        }
        if self.state == MemberState::Stopped || self.call.is_some() {
            return;
        }
        let state = self.state;
        match state {
            MemberState::Error => {
                self.drop_driver(out);
                if self.retry_pending {
                    self.retry_pending = false;
                    self.retry(out);
                } else {
                    // A Start fresh that waited for the call (#280).
                    self.due_start_fresh(out);
                }
            }
            // `docs/design-m3.md`, section 6.3: a pending Edit, then a queued
            // compaction or restart, then the claim. A step that started
            // waits for its end.
            MemberState::Idle | MemberState::Held
                if self.claim.is_none()
                    && (self.due_apply_step(out) || self.due_context_step(out)) => {}
            MemberState::Idle | MemberState::Held if self.want_claim && self.claim.is_none() => {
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
        self.app_stops = 0;
        self.launch(false, out);
    }

    /// `Start` with no open session, else `Resume`. Drops the old driver first.
    /// M3: with no open session and a session to adopt, `Resume` of that
    /// session (`docs/design-m3.md`, section 9.3).
    fn launch(&mut self, restarting: bool, out: &mut Vec<Effect>) {
        self.drop_driver(out);
        // The new process reads the member row (#280). Issue #500: the UI
        // shows the preset of the new process.
        if self.on_launch() {
            self.set_status(out);
        }
        self.restarting = restarting;
        self.exit_seen = None;
        self.app_stop = false;
        self.new_session = None;
        self.adopting = self.open_session.is_none() && self.adopt.is_some();
        let resume = self.open_session.is_some() || self.adopting;
        self.launch = Some(Launch {
            resume,
            ready: None,
            result: None,
        });
        self.call = Some(Call::Launch { resume });
        self.driver = true;
        if !resume {
            // The note says that the earlier work is in the session. A new
            // session has none of it, so its turns get no note (#170).
            self.lost_output.clear();
        }
        out.push(match self.open_session.as_ref().or(self.adopt.as_ref()) {
            Some(session) => Effect::Resume(session.clone()),
            None => Effect::Start,
        });
    }

    fn on_retry(&mut self, out: &mut Vec<Effect>) {
        if self.state == MemberState::Held {
            // `docs/design-m2.md`, section 6.2: a Retry of the user claims at
            // once, also in a rate-limited hold. The count of rate limits
            // stays: only a Retry in `error` resets it.
            self.want_claim = true;
            return;
        }
        if self.kept_rate_hold.take().is_some() {
            // A Retry during the restart in a rate-limited hold: the member
            // claims when the restart is complete (issue #248).
            Self::log(out, "Retry ends the rate-limited hold of the restart");
            return;
        }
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
        self.app_stops = 0;
        self.rate_limits = 0;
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

    /// The worktree step of the start failed (`docs/design-m2.md`, section
    /// 6.4): `error` (`WorktreeFailed`). The actor made no driver. Retry runs
    /// the step again. A failed git step is a definite error, also in an
    /// automatic restart.
    fn on_workspace_failed(&mut self, text: String, out: &mut Vec<Effect>) {
        if !matches!(self.call, Some(Call::Launch { .. })) {
            Self::log(out, "WorkspaceFailed with no pending start is ignored");
            return;
        }
        self.call = None;
        self.driver = false;
        if self.state == MemberState::Error {
            return;
        }
        self.enter_error(MemberErrorKind::WorktreeFailed, text, false, out);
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
        let resume = launch.resume;
        // M4 (`docs/design-m4.md`, section 6.3): `RouteChanged`, with the
        // route of the last session still in `self.route`.
        session::on_session_ready(self, route, out);
        self.route = Some(route);
        if resume && self.open_session.as_ref().or(self.adopt.as_ref()) != Some(session) {
            Self::log(
                out,
                format!(
                    "SessionReady names the session {}, not the resumed session",
                    SafeId(session.as_str())
                ),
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
        // M4 (`docs/design-m4.md`, section 6.3): the launch is complete in
        // each order of `SessionReady` and the result of the call (each
        // driver sends `SessionReady` before `start` or `resume` returns).
        // With `release_owed`, the gate drops the driver here, before the
        // first turn and before `idle`. The rows of the session come first.
        match result {
            // A resumed session needs no first turn (design 10, item 9). Its
            // row is open. M3 (`docs/design-m3.md`, sections 6.5 and 9.3): a
            // session that is not ready runs its first turn again, and an
            // adopted session opens its row at once (it is durable).
            None => {
                if std::mem::take(&mut self.adopting)
                    && let Some(vendor) = self.adopt.take()
                {
                    self.open_session = Some(vendor.clone());
                    out.push(Effect::OpenSession {
                        vendor,
                        route,
                        origin: SessionOrigin::Adopted,
                    });
                }
                if session::release_gate(self, out) {
                    return;
                }
                match self.resume_kind {
                    Some(kind) => self.prompt_first_turn(kind, out),
                    None => self.become_idle(out),
                }
            }
            Some(session) => {
                self.new_session = Some((session, route));
                if session::release_gate(self, out) {
                    return;
                }
                let kind = self.start_kind;
                self.prompt_first_turn(kind, out);
            }
        }
    }

    /// The first turn of the session, of this kind.
    fn prompt_first_turn(&mut self, kind: FirstTurnKind, out: &mut Vec<Effect>) {
        let input = (self.next_input_id)();
        let mut turn = Turn::new(input.clone(), true, Vec::new());
        turn.kind = kind;
        self.turn = Some(turn);
        self.call = Some(Call::Prompt(input.clone()));
        out.push(Effect::PromptFirstTurn(input, kind));
    }

    // ---- the M3 sequences of `docs/design-m3.md`, section 6.4 ----

    /// Restart with handoff (section 8.6), step 1: `EndSessionWithNote`, one
    /// store transaction that writes the note into the row of the open
    /// session and ends that row. The new session starts only at the
    /// success ([`Machine::on_handoff_ended`]). The state stays (the
    /// handoff step is `compacting`), and no claim occurs while the write is
    /// pending. The caller checks that no call is pending. With no open
    /// session it calls `on_handoff_end_failed` at once, in the same call
    /// stack: the caller must not change its state after this call.
    #[allow(dead_code, reason = "machine/context.rs calls it (#279)")]
    fn restart_with_handoff(&mut self, note: String, out: &mut Vec<Effect>) {
        let Some(vendor) = self.open_session.clone() else {
            // No durable session: nothing to hand off. The hook decides.
            self.on_handoff_end_failed(
                StoreError::NotFound("the member has no open session".to_owned()),
                out,
            );
            return;
        };
        self.call = Some(Call::EndHandoff);
        out.push(Effect::EndSessionWithNote { vendor, note });
    }

    /// `HandoffEnded`. At the success the old row has ended with the note:
    /// the new session starts with the first turn `Handoff`. A crash from
    /// now on keeps the note: the start facts give it to the next start.
    /// At a failure the old session stays open, and the hook of
    /// `context.rs` decides the next step.
    fn on_handoff_ended(&mut self, result: Result<(), StoreError>, out: &mut Vec<Effect>) {
        if self.call != Some(Call::EndHandoff) {
            Self::log(out, "HandoffEnded with no pending write is ignored");
            return;
        }
        self.call = None;
        match result {
            Ok(()) => {
                // The exit of the old driver does not matter now: the
                // driver is dropped for the new session.
                self.exit_seen = None;
                self.app_stop = false;
                self.on_handoff_done(out);
                if self.state == MemberState::Error {
                    // A `Retry` starts the new session with its kind.
                    self.clear_session(FirstTurnKind::Handoff);
                } else {
                    self.start_new_session(FirstTurnKind::Handoff, out);
                }
            }
            Err(error) => {
                let exit = self.exit_seen.take();
                self.on_handoff_end_failed(error, out);
                if let Some(code) = exit {
                    self.on_exit(code, out);
                }
            }
        }
    }

    /// Start fresh (section 9.4): the open row ends, then a new session whose
    /// first turn is `StartFresh`. The caller checks that no call is pending.
    #[allow(dead_code, reason = "machine/session.rs calls it (#280)")]
    fn start_fresh_session(&mut self, out: &mut Vec<Effect>) {
        self.adopt = None;
        self.restarts = 0;
        self.app_stops = 0;
        // Section 9.4: the row ends with no note, so a crash never brings an
        // old handoff note back.
        self.end_session(false, out);
        self.start_new_session(FirstTurnKind::StartFresh, out);
    }

    /// `EndSession` of the open session, if one is open, and forgets it.
    /// `keep_note`: see [`Effect::EndSession`].
    fn end_session(&mut self, keep_note: bool, out: &mut Vec<Effect>) {
        if let Some(vendor) = self.open_session.take() {
            out.push(Effect::EndSession { vendor, keep_note });
        }
    }

    /// Forgets the open session; the next start is a `Start` with the first
    /// turn `kind`.
    fn clear_session(&mut self, kind: FirstTurnKind) {
        self.open_session = None;
        self.resume_kind = None;
        self.start_kind = kind;
        // #279: the context state of the old session ends with it.
        self.clear_context();
    }

    /// `SetStatus(starting)`, `DropDriver`, `Start` with the first turn
    /// `kind`. The row of the old session ended before.
    fn start_new_session(&mut self, kind: FirstTurnKind, out: &mut Vec<Effect>) {
        self.clear_session(kind);
        self.state = MemberState::Starting;
        self.error = None;
        self.hold = None;
        self.set_status(out);
        self.launch(false, out);
    }

    /// Reload (section 10.1): a new process on the open session, with the
    /// new launch settings. The caller checks that no call is pending.
    #[allow(dead_code, reason = "machine/session.rs calls it (#280)")]
    fn reload(&mut self, out: &mut Vec<Effect>) {
        self.state = MemberState::Starting;
        self.hold = None;
        self.set_status(out);
        self.launch(false, out);
    }

    /// The handoff request turn (section 8.6): state `compacting`, then
    /// `PromptHandoff`. The caller checks that no call is pending.
    #[allow(dead_code, reason = "machine/context.rs calls it (#279)")]
    fn prompt_handoff(&mut self, out: &mut Vec<Effect>) {
        let input = (self.next_input_id)();
        let mut turn = Turn::new(input.clone(), false, Vec::new());
        turn.handoff = true;
        self.turn = Some(turn);
        self.call = Some(Call::Prompt(input.clone()));
        self.state = MemberState::Compacting;
        self.hold = None;
        self.want_claim = false;
        self.set_status(out);
        out.push(Effect::PromptHandoff(input));
    }

    /// The compaction step (section 8.3): state `compacting`, then
    /// `Compact`. The result is `CompactDone`. The caller checks that no
    /// call is pending.
    #[allow(dead_code, reason = "machine/context.rs calls it (#279)")]
    fn issue_compact(&mut self, keep: Option<String>, out: &mut Vec<Effect>) {
        self.call = Some(Call::Compact);
        self.state = MemberState::Compacting;
        self.hold = None;
        self.want_claim = false;
        self.set_status(out);
        out.push(Effect::Compact(keep));
    }

    /// The apply step of an Edit (section 10.1). The state stays; no claim
    /// occurs while the call is pending. The result is `Applied`.
    #[allow(dead_code, reason = "machine/session.rs calls it (#280)")]
    fn issue_apply(
        &mut self,
        model: Option<Option<String>>,
        effort: Option<Option<Effort>>,
        preset: Option<PermissionPreset>,
        out: &mut Vec<Effect>,
    ) {
        self.call = Some(Call::Apply);
        out.push(Effect::Apply {
            model,
            effort,
            preset,
        });
    }

    fn launch_failed(&mut self, error: DriverError, out: &mut Vec<Effect>) {
        let resume = self.launch.as_ref().is_some_and(|launch| launch.resume);
        self.launch = None;
        let adopting = std::mem::take(&mut self.adopting);
        let exit = self.exit_seen.take();
        // A definite error wins over a seen exit: the driver can stop its
        // process after a failed check.
        if let Some(kind) = definite_launch_error(&error) {
            self.enter_error(kind, error.to_string(), false, out);
            return;
        }
        match error {
            // `docs/design-m3.md`, section 9.3: the CLI does not know the
            // session to adopt. No new session: the user chose that one.
            DriverError::UnknownSession(_) if resume && adopting => {
                self.enter_error(
                    MemberErrorKind::SessionNotFound,
                    "the CLI does not know the session to adopt".to_owned(),
                    false,
                    out,
                );
            }
            DriverError::UnknownSession(_) if resume => {
                // Design 7: end the session row and start a new session. An
                // automatic restart stays automatic.
                //
                // A handoff or a Start fresh that was not ready runs in the
                // new session (`docs/design-m3.md`, section 6.5). The row of
                // a handoff ends with the note of the old row (issue #306),
                // so that `start_facts` gives the note to the first turn of
                // the new session, also after a crash.
                let kind = self
                    .resume_kind
                    .take()
                    .filter(|kind| *kind != FirstTurnKind::Adopted);
                self.end_session(kind == Some(FirstTurnKind::Handoff), out);
                // #279: the context state of the old session ends with it.
                self.clear_context();
                if let Some(kind) = kind {
                    self.start_kind = kind;
                }
                let restarting = self.restarting;
                self.launch(restarting, out);
            }
            DriverError::Exited { code } => self.on_exit(code, out),
            _ if exit.is_some() => self.on_exit(exit.flatten(), out),
            _ if self.restarting => {
                self.enter_error(
                    MemberErrorKind::ProcessExited,
                    // `MemberError.message` is for the user, not a log
                    // (design 4.2): it keeps the text of the error.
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
        // The restart is complete.
        self.restarting = false;
        self.error = None;
        if let Some(hold) = self.kept_rate_hold.take() {
            // Issue #248: the restart interrupted a rate-limited hold. The
            // member waits again for the `Timer` of that hold, which the
            // actor keeps.
            self.state = MemberState::Held;
            self.hold = Some(hold);
            self.want_claim = false;
            Self::log(
                out,
                "the restart is complete; the rate-limited hold goes on",
            );
            self.set_status(out);
            return;
        }
        self.state = MemberState::Idle;
        self.hold = None;
        self.want_claim = true;
        self.set_status(out);
    }

    /// The end of a turn: `held` when a rate-limited turn ended in this
    /// step, else `idle` with a claim. After [`RATE_LIMITS_BEFORE_ERROR`]
    /// holds in a row, `error` in place of `held`.
    fn after_turn(&mut self, out: &mut Vec<Effect>) {
        match self.rate_hold_due.take() {
            Some(_) if self.rate_limits > RATE_LIMITS_BEFORE_ERROR => {
                // Review of PR #247: the inputs are `pending` with no
                // attempt; the member waits for a Retry of the user.
                let message = format!(
                    "the provider reported a rate limit {} times in a row; \
                     the messages wait; Retry tries again",
                    self.rate_limits
                );
                self.enter_error(MemberErrorKind::RateLimited, message, false, out);
            }
            Some(resets_at) => self.enter_rate_hold(resets_at, out),
            None => self.become_idle(out),
        }
    }

    // ---- holds (`docs/design-m2.md`, section 6.2) ----

    fn on_wake(&mut self, out: &mut Vec<Effect>) {
        match (self.state, self.hold) {
            (MemberState::Idle, _) => self.want_claim = true,
            // A rate limit ends at its time, not at a new message: a claim
            // now would only hit the limit again.
            (
                MemberState::Held,
                Some(Hold {
                    reason: HoldReason::RateLimited,
                    ..
                }),
            ) => Self::log(out, "a Wake in a rate-limited hold waits for the timer"),
            (MemberState::Held, _) => self.want_claim = true,
            // `docs/design-m3.md`, section 6.2: the claim waits for the end
            // of the turn or of the step.
            (MemberState::NeedsApproval | MemberState::Compacting, _) => self.want_claim = true,
            _ => {}
        }
    }

    fn on_timer(&mut self, out: &mut Vec<Effect>) {
        // M4 (`docs/design-m4.md`, section 7.6, rows 21 and 22): the time
        // limit of a held steer.
        if steer::on_timer(self, out) {
            return;
        }
        if self.state == MemberState::Held {
            self.want_claim = true;
        } else if self.kept_rate_hold.take().is_some() {
            // Issue #248: the time of the hold came during a restart. The
            // member claims when the restart is complete.
            Self::log(out, "the rate-limited hold ended during the restart");
        } else {
            Self::log(
                out,
                format!("a Timer in the state {} is ignored", self.state.as_str()),
            );
        }
    }

    /// The hub held the claim (`docs/design-m2.md`, section 6.2). The member
    /// is `held` with the hold in its status: the hub reads it, so the same
    /// hold adds no second room event. A hold with a time wakes the member
    /// at that time. A `Wake` that came while the claim was open still
    /// gives one claim, as in `idle`.
    fn on_claim_held(&mut self, input: InputId, hold: Hold, out: &mut Vec<Effect>) {
        if self.claim.as_ref() != Some(&input) {
            Self::log(
                out,
                format!(
                    "a hold for the unknown claim {} is ignored",
                    SafeId(input.as_str())
                ),
            );
            return;
        }
        self.claim = None;
        if !matches!(self.state, MemberState::Idle | MemberState::Held) {
            // The member left `idle` while the claim was open (a turn of the
            // CLI, a restart). It claims again when it is `idle`.
            Self::log(
                out,
                format!("a hold in the state {} is ignored", self.state.as_str()),
            );
            return;
        }
        let changed = self.state != MemberState::Held || self.hold != Some(hold);
        self.state = MemberState::Held;
        self.hold = Some(hold);
        if changed {
            self.set_status(out);
        }
        if let Some(until) = hold.until {
            out.push(Effect::WakeAt {
                at: Some(until),
                after: Duration::ZERO,
            });
        }
    }

    /// Counts one more rate-limited turn in a row.
    fn note_rate_limit(&mut self) {
        self.rate_limits = self.rate_limits.saturating_add(1);
    }

    /// A rate-limited turn ended: the member is `held` until the reset time
    /// of the CLI and at least the backoff. The actor computes the later of
    /// the two, so that a reset time in the past cannot make the member try
    /// again at once (#217). `WakeAt` comes before `SetStatus`: the actor
    /// writes the time of the wake into the hold of that status.
    fn enter_rate_hold(&mut self, resets_at: Option<UnixMillis>, out: &mut Vec<Effect>) {
        self.state = MemberState::Held;
        self.error = None;
        // The session works: a restart is complete.
        self.restarting = false;
        self.want_claim = false;
        // A new hold replaces the hold that a restart kept.
        self.kept_rate_hold = None;
        self.hold = Some(Hold {
            reason: HoldReason::RateLimited,
            until: resets_at,
        });
        Self::log(
            out,
            format!(
                "a rate limit; {} in a row, the member waits",
                self.rate_limits
            ),
        );
        out.push(Effect::WakeAt {
            at: resets_at,
            after: rate_limit_backoff(self.rate_limits),
        });
        self.set_status(out);
    }

    fn on_claimed(&mut self, input: InputId, batch: Option<TurnBatch>, out: &mut Vec<Effect>) {
        let batch = batch.filter(|batch| !batch.items.is_empty());
        if self.claim.as_ref() != Some(&input) {
            if batch.is_some() {
                // Not ours to run: return its deliveries.
                Self::log(
                    out,
                    format!(
                        "a batch for the unknown input {} is returned",
                        SafeId(input.as_str())
                    ),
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
            if self.state == MemberState::Held {
                // Nothing waits: the hold is over (`docs/design-m2.md`,
                // section 6.2). No new claim: a `Wake` brings the next one.
                self.state = MemberState::Idle;
                self.hold = None;
                self.set_status(out);
            }
            return;
        };
        let ready = matches!(self.state, MemberState::Idle | MemberState::Held);
        if ready && self.call.is_none() && self.driver && self.apply_due() {
            // `docs/design-m3.md`, section 10.1: an Edit came while the
            // claim was open. The batch returns with no attempt, the apply
            // step runs, and the member claims again (#280).
            self.want_claim = true;
            out.push(Effect::FinishInputs {
                inputs: vec![input],
                turn: None,
                outcome: InputOutcome::Retry {
                    count_attempt: false,
                },
            });
            return;
        }
        if ready && self.call.is_none() && self.driver {
            self.state = MemberState::Running;
            self.hold = None;
            self.want_claim = false;
            let seqs: Vec<Seq> = batch.items.iter().map(|item| item.seq).collect();
            let extras = TurnExtras {
                output_lost: seqs.iter().any(|seq| self.lost_output.contains(seq)),
                keep: self.keep_text(),
            };
            self.turn = Some(Turn::new(input.clone(), false, seqs));
            self.call = Some(Call::Prompt(input.clone()));
            self.set_status(out);
            out.push(Effect::Prompt(input, batch, extras));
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
                format!(
                    "Prompted for {} with no such pending call is ignored",
                    SafeId(input.as_str())
                ),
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
        // Issue #195: `TurnRunning` tells that no `TurnStarted` went out for
        // this input (design 2.2). A turn that began or ended during the call
        // is thus a turn that the CLI started by itself, not the turn of this
        // input. The input returns with no attempt, and the driver stays.
        if matches!(result, Err(DriverError::TurnRunning))
            && let Some(turn) = self.turn.as_ref().filter(|turn| turn_open && !turn.first)
        {
            if turn.begun {
                self.adopt_cli_turn(out);
                if let Some(code) = exit {
                    self.on_exit(code, out);
                }
                return;
            }
            if turn.cli_ended {
                if let Some(code) = exit {
                    // The turn did not begin: no attempt counts.
                    self.on_exit(code, out);
                } else {
                    self.return_refused_input(out);
                }
                return;
            }
        }
        match result {
            Ok(turn_id) => {
                let mut early_end = None;
                let mut cli = None;
                if let Some(turn) = self.turn.as_mut().filter(|_| turn_open) {
                    match &turn.id {
                        None => turn.id = Some(turn_id.clone()),
                        Some(known) if *known != turn_id && turn.begun && !turn.first => {
                            // Issue #195: the turn that began during the call
                            // is not the turn of this input. It is a turn that
                            // the CLI started by itself, and it still runs.
                            // The turn of the input begins at its own
                            // `TurnStarted`.
                            cli = Some(known.clone());
                            turn.id = Some(turn_id.clone());
                            turn.begun = false;
                        }
                        Some(known) if *known != turn_id => {
                            let text = format!(
                                "prompt returned the turn {}, but the turn {} started",
                                SafeId(turn_id.as_str()),
                                SafeId(known.as_str())
                            );
                            Self::log(out, text);
                        }
                        Some(_) => {}
                    }
                    early_end = turn.early_end.take();
                }
                if let Some(known) = cli {
                    Self::log(
                        out,
                        format!(
                            "prompt returned the turn {}: the turn {} is a turn that the CLI started",
                            SafeId(turn_id.as_str()),
                            SafeId(known.as_str())
                        ),
                    );
                    out.push(Effect::MarkCliTurn(known.clone()));
                    self.cli_turn = Some(known);
                }
                // `on_turn_completed` ends the turn only when the ID is the
                // ID of the turn; another ID is a stray and is ignored.
                if let Some(end) = early_end {
                    self.on_turn_completed(end.turn, end.stop, &end.inputs, out);
                }
                if let Some(code) = exit {
                    self.on_exit(code, out);
                }
            }
            Err(error) => {
                if !turn_open {
                    // The events of the turn came before the result of the
                    // call, for example `TurnCompleted { Failed }` of a broken
                    // stdin before its `Exited` (design 5.4). The inputs of
                    // the turn are finished, but the error still tells the
                    // state of the driver: a login error, an exit and
                    // `TurnRunning` keep their rules, so that no call goes to
                    // a driver that exited (design 2.2, "Calls after
                    // `Exited`"). The drop of the driver also drops its later
                    // `Exited` event. Another error only logs: the turn has
                    // its result, and after a `Timeout` the actor poisons the
                    // driver, so its `Exited` restarts it (PR #132).
                    Self::log(
                        out,
                        format!(
                            "prompt failed after its turn ended: {}",
                            RedactedDriverError(&error)
                        ),
                    );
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
                    DriverError::TurnRunning => self.on_turn_running(out),
                    _ if !turn_open => {}
                    _ => self.enter_error(MemberErrorKind::Other, error.to_string(), true, out),
                }
            }
        }
    }

    /// Opens the new session at the first sign that its first turn ran
    /// (PRD 6.1).
    ///
    /// M3 (`docs/design-m3.md`, section 6.5): the origin is `restarted` for
    /// the first turn `Handoff` and `StartFresh`. Such a row is not ready
    /// until its first turn completed, so the kind goes to `resume_kind`.
    fn open_new_session(&mut self, out: &mut Vec<Effect>) {
        if let Some((vendor, route)) = self.new_session.take() {
            let kind = std::mem::replace(&mut self.start_kind, FirstTurnKind::Plain);
            let origin = match kind {
                FirstTurnKind::Handoff | FirstTurnKind::StartFresh => SessionOrigin::Restarted,
                FirstTurnKind::Plain | FirstTurnKind::Adopted => SessionOrigin::Started,
            };
            if kind != FirstTurnKind::Plain {
                self.resume_kind = Some(kind);
            }
            self.open_session = Some(vendor.clone());
            out.push(Effect::OpenSession {
                vendor,
                route,
                origin,
            });
        }
    }

    fn on_turn_started(&mut self, turn_id: TurnId, out: &mut Vec<Effect>) {
        // M4 (`docs/design-m4.md`, section 7.6, row 16): the turn of a held
        // steer.
        if steer::on_turn_started(self, &turn_id, out) {
            return;
        }
        // #307 (`docs/design-m4.md`, section 13.2): a turn of the CLI during
        // a compaction or handoff step (`context.rs`).
        if self.on_step_turn_started(&turn_id, out) {
            return;
        }
        if self.turn.is_none()
            && self.cli_turn.is_none()
            && matches!(self.state, MemberState::Idle | MemberState::Held)
        {
            self.begin_cli_turn(turn_id, out);
            return;
        }
        let Some(turn) = self.turn.as_mut().filter(|turn| !turn.begun) else {
            Self::log(
                out,
                format!(
                    "TurnStarted {} with no prompt that waits is ignored",
                    SafeId(turn_id.as_str())
                ),
            );
            return;
        };
        if let Some(known) = &turn.id
            && *known != turn_id
        {
            // Issue #201 (review round 2 of PR #199, P2-2): `prompt` returned
            // `Ok` with the ID `known`, so this turn is not the turn of the
            // input. It is a turn that the CLI started by itself. The input
            // waits for its own `TurnStarted`, or for a `TurnCompleted` that
            // lists it.
            if !turn.first && self.call.is_none() {
                if self.cli_turn.is_none() {
                    Self::log(
                        out,
                        format!(
                            "TurnStarted {}, but prompt returned the turn {}: a turn that the \
                             CLI started",
                            SafeId(turn_id.as_str()),
                            SafeId(known.as_str())
                        ),
                    );
                    self.open_cli_turn(turn_id, out);
                } else {
                    Self::log(
                        out,
                        format!(
                            "TurnStarted {} while a turn of the CLI runs is ignored",
                            SafeId(turn_id.as_str())
                        ),
                    );
                }
                return;
            }
            Self::log(
                out,
                format!(
                    "TurnStarted {}, but prompt returned the turn {}",
                    SafeId(turn_id.as_str()),
                    SafeId(known.as_str())
                ),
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
            input: Some(input),
        });
    }

    /// Issue #195: a `TurnStarted` in `idle`, with no turn open, is a turn
    /// that the CLI started by itself (for example when a background task of
    /// the agent ended). The member is busy until its end: it leaves `idle`,
    /// so no `Claim` and no `Prompt` occur, and a delivery waits (PRD 7.4).
    /// The turn has no input, so it finishes no delivery.
    fn begin_cli_turn(&mut self, turn_id: TurnId, out: &mut Vec<Effect>) {
        Self::log(
            out,
            format!(
                "TurnStarted {} with no prompt: a turn that the CLI started",
                SafeId(turn_id.as_str())
            ),
        );
        self.state = MemberState::Running;
        // A hold ends: the claim at the end of this turn asks the hub again.
        self.hold = None;
        self.set_status(out);
        self.open_cli_turn(turn_id, out);
    }

    /// Opens a turn that the CLI started by itself: `BeginTurn` with no
    /// input. The caller sets the state.
    fn open_cli_turn(&mut self, turn_id: TurnId, out: &mut Vec<Effect>) {
        self.cli_turn = Some(turn_id.clone());
        let last = self.last_turn.clone();
        self.tools.retain(|_, turn| Some(&*turn) == last.as_ref());
        out.push(Effect::BeginTurn {
            turn: turn_id,
            input: None,
        });
    }

    /// Issue #195: `prompt` returned `TurnRunning`, but a `TurnStarted` came
    /// during the call. The driver sends no `TurnStarted` for a refused input
    /// (design 2.2), so that turn is a turn that the CLI started by itself.
    /// The input never reached the agent: it returns with no attempt counted.
    /// The machine and the driver agree on the turn, so the driver stays, and
    /// the member is busy until the end of that turn.
    fn adopt_cli_turn(&mut self, out: &mut Vec<Effect>) {
        let Some(turn) = self.turn.take() else {
            return;
        };
        Self::log(
            out,
            format!(
                "prompt returned TurnRunning: the turn {} is a turn that the CLI started; \
                 the input {} returns",
                SafeId(turn.id.as_ref().map_or("", TurnId::as_str)),
                SafeId(turn.input.as_str())
            ),
        );
        if let Some(id) = &turn.id {
            out.push(Effect::MarkCliTurn(id.clone()));
        }
        self.cli_turn = turn.id;
        if turn.handoff {
            // #279: the handoff request has no delivery. The restart failed,
            // and the member is busy with the turn of the CLI.
            self.on_handoff_turn_aborted(StopReason::Failed, out);
            self.state = MemberState::Running;
            self.set_status(out);
            return;
        }
        out.push(Effect::FinishInputs {
            inputs: vec![turn.input],
            turn: None,
            outcome: InputOutcome::Retry {
                count_attempt: false,
            },
        });
    }

    /// Issue #195: `prompt` returned `TurnRunning`, and the turn of the CLI
    /// that made the driver refuse the input ended during the call. The input
    /// never reached the agent: it returns with no attempt counted. The
    /// driver stays, and the member is `idle` again.
    fn return_refused_input(&mut self, out: &mut Vec<Effect>) {
        let Some(turn) = self.turn.take() else {
            return;
        };
        Self::log(
            out,
            format!(
                "prompt returned TurnRunning after a turn that the CLI started; the input {} returns",
                SafeId(turn.input.as_str())
            ),
        );
        if turn.handoff {
            // #279: the handoff request has no delivery. The restart failed.
            self.on_handoff_turn_aborted(StopReason::Failed, out);
            if self.state == MemberState::Compacting {
                self.state = MemberState::Running;
                if self.cli_turn.is_some() {
                    self.set_status(out);
                }
            }
        } else {
            out.push(Effect::FinishInputs {
                inputs: vec![turn.input],
                turn: None,
                outcome: InputOutcome::Retry {
                    count_attempt: false,
                },
            });
        }
        if self.cli_turn.is_none() {
            // Issue #278 (review round 1, P1-1): no turn runs now, so its
            // requests and its stop end, before the state check.
            self.close_approvals(out);
            if self.state == MemberState::Running {
                self.become_idle(out);
            }
        }
    }

    /// Issue #195: the `TurnCompleted` of the turn that began while the
    /// `prompt` call of its input was pending does not list that input. The
    /// turn was a turn that the CLI started by itself: it ends with no
    /// finish of the input, and it is no progress. The input waits for the
    /// result of its call and for its own `TurnStarted`.
    fn end_tentative_turn(&mut self, turn_id: TurnId, stop: StopReason, out: &mut Vec<Effect>) {
        let Some(turn) = self.turn.as_mut() else {
            return;
        };
        Self::log(
            out,
            format!(
                "the turn {} ended with no input {} while its prompt was pending: \
                 a turn that the CLI started",
                SafeId(turn_id.as_str()),
                SafeId(turn.input.as_str())
            ),
        );
        turn.id = None;
        turn.begun = false;
        turn.cli_ended = true;
        // #279: the text of that turn is not the handoff note.
        turn.text.clear();
        // A rate limit of that turn is not a rate limit of the input.
        turn.rate_limited = None;
        // Issue #278 (review round 1, P1-1): the turn ended, so its requests
        // and its stop end first. The input waits for its own turn, so no
        // other step sends the status.
        if self.close_approvals(out) {
            self.set_status(out);
        }
        out.push(Effect::MarkCliTurn(turn_id.clone()));
        out.push(Effect::EndTurn {
            turn: turn_id.clone(),
            stop,
        });
        self.last_turn = Some(turn_id);
    }

    /// The end of a turn that the CLI started by itself (issue #195). It ends
    /// no delivery and is no progress (design 4.2, "Automatic restarts").
    ///
    /// One exception (issue #201): the CLI can take the input of a prompt
    /// that waits for its own turn into this turn, as a steered input. Then
    /// the `TurnCompleted` lists that input, and the input finishes with this
    /// turn, as at the end of its own turn.
    fn end_cli_turn(
        &mut self,
        turn_id: TurnId,
        stop: StopReason,
        inputs: &[InputId],
        out: &mut Vec<Effect>,
    ) {
        self.cli_turn = None;
        let stopped = self.stop_asked();
        let changed = self.close_approvals(out);
        out.push(Effect::EndTurn {
            turn: turn_id.clone(),
            stop,
        });
        self.last_turn = Some(turn_id.clone());
        let taken = self
            .turn
            .take_if(|turn| !turn.first && !turn.begun && inputs.contains(&turn.input));
        if let Some(turn) = taken {
            Self::log(
                out,
                format!(
                    "the turn {} that the CLI started took the input {}",
                    SafeId(turn_id.as_str()),
                    SafeId(turn.input.as_str())
                ),
            );
            let finish = Self::stopped_finish(stopped, stop);
            self.finish_turn_inputs(turn, turn_id, finish, Vec::new(), out);
        } else if !inputs.is_empty() {
            Self::log(
                out,
                format!(
                    "the turn {} that the CLI started lists inputs; they are ignored",
                    SafeId(turn_id.as_str())
                ),
            );
        }
        if self.state == MemberState::Running && self.turn.is_none() {
            self.after_turn(out);
        } else if changed {
            // An input waits for its turn: the member stays `running`.
            self.set_status(out);
        }
    }

    /// Finishes the input of a turn that is not a first turn at the end of
    /// a turn that lists it (design 4.2): `Done` for `Completed` and
    /// `Interrupted`, a counted retry for `Failed`. Such a turn is progress
    /// when it did not fail. A rate-limited turn that failed returns its
    /// input with no attempt (`docs/design-m2.md`, section 6.2), and the
    /// member goes to `held` at the end of the step.
    ///
    /// M4 (`docs/design-m4.md`, section 7.4): `steered` are the steered
    /// inputs that ended in this turn. They go into the same `FinishInputs`,
    /// so that the hub counts one turn.
    fn finish_turn_inputs(
        &mut self,
        turn: Turn,
        turn_id: TurnId,
        stop: StopReason,
        steered: Vec<InputId>,
        out: &mut Vec<Effect>,
    ) {
        let mut inputs = vec![turn.input.clone()];
        inputs.extend(steered);
        if stop == StopReason::Failed
            && let Some(resets_at) = turn.rate_limited
        {
            self.note_rate_limit();
            self.keep_lost_output(&turn, stop);
            self.rate_hold_due = Some(resets_at);
            out.push(Effect::FinishInputs {
                inputs,
                turn: Some(turn_id),
                outcome: InputOutcome::Retry {
                    count_attempt: false,
                },
            });
            return;
        }
        if stop != StopReason::Failed {
            self.restarts = 0;
            self.app_stops = 0;
            self.rate_limits = 0;
        }
        self.keep_lost_output(&turn, stop);
        let outcome = match stop {
            StopReason::Completed | StopReason::Interrupted => InputOutcome::Done,
            StopReason::Failed => InputOutcome::Retry {
                count_attempt: true,
            },
        };
        out.push(Effect::FinishInputs {
            inputs,
            turn: Some(turn_id),
            outcome,
        });
    }

    /// `docs/design-m3.md`, section 10.2: after Stop turn the human ended
    /// the work on purpose, so a turn that ends `Failed` finishes its inputs
    /// as `Interrupted` (`done`, no attempt). The `EndTurn` keeps the stop
    /// reason of the CLI.
    fn stopped_finish(stopped: bool, stop: StopReason) -> StopReason {
        if stopped && stop == StopReason::Failed {
            StopReason::Interrupted
        } else {
            stop
        }
    }

    fn on_turn_completed(
        &mut self,
        turn_id: TurnId,
        stop: StopReason,
        inputs: &[InputId],
        out: &mut Vec<Effect>,
    ) {
        if self.cli_turn.as_ref() == Some(&turn_id) {
            self.end_cli_turn(turn_id, stop, inputs, out);
            return;
        }
        // Issue #195: while the `prompt` call is pending, a turn that began
        // can be a turn that the CLI started by itself. Its `TurnCompleted`
        // does not list the input, so it does not finish the input.
        if let Some(turn) = self.turn.as_ref()
            && !turn.first
            && turn.begun
            && turn.id.as_ref() == Some(&turn_id)
            && self.call == Some(Call::Prompt(turn.input.clone()))
            && !inputs.contains(&turn.input)
        {
            self.end_tentative_turn(turn_id, stop, out);
            return;
        }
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
                format!(
                    "TurnCompleted for the unknown turn {} is ignored",
                    SafeId(turn_id.as_str())
                ),
            );
            return;
        };
        // M4 (`docs/design-m4.md`, section 7.6, rows 14, 15 and 15a): the
        // steered inputs of the turn, before the M1 effects.
        let steer_end = steer::on_turn_completed(self, &turn, &turn_id, stop, inputs, out);
        // `docs/design-m3.md`, section 7.3: the requests of the turn end
        // first. Section 10.2: a turn after Stop turn finishes its inputs as
        // `Interrupted`.
        let stopped = self.stop_asked();
        let changed = self.close_approvals(out);
        if turn.begun {
            out.push(Effect::EndTurn {
                turn: turn_id.clone(),
                stop,
            });
        } else {
            Self::log(
                out,
                format!(
                    "TurnCompleted for the turn {} came with no TurnStarted",
                    SafeId(turn_id.as_str())
                ),
            );
            if turn.first {
                // The turn ran, so the session is durable.
                self.open_new_session(out);
            }
        }
        // A turn with no `TurnStarted` has no row: a late event (a `Usage`)
        // must not name it (review round 2 of PR #300).
        if turn.begun {
            self.last_turn = Some(turn_id.clone());
        }
        if turn.handoff {
            // Section 8.6: the hook of `context.rs` decides the next step.
            // The turn has no delivery and is no progress.
            self.on_handoff_turn_end(turn_id, stop, turn.text, out);
            return;
        }
        if turn.first {
            // A failed first turn still made the session durable: the member
            // is `idle` (design 4.2). A first turn is not progress: a loop of
            // first turns and exits must end (design 4.2).
            self.keep_lost_output(&turn, stop);
            // M3 (section 6.5): the session is ready when the first turn
            // completed. An interrupted turn (Stop turn, a shutdown) can end
            // before the agent read its first turn: it runs again.
            if stop == StopReason::Completed && turn.kind != FirstTurnKind::Plain {
                self.resume_kind = None;
                // The first turn ran, so its session is open (PRD 6.1).
                if let Some(vendor) = self.open_session.clone() {
                    out.push(Effect::MarkReady { vendor });
                }
            }
            // Section 10.2: a stopped first turn sets no hold.
            if Self::stopped_finish(stopped, stop) == StopReason::Failed {
                Self::log(out, "the first turn failed");
                // `docs/design-m2.md`, section 6.2: a rate-limited first turn
                // makes the member `held`, not `idle`.
                if let Some(resets_at) = turn.rate_limited {
                    self.note_rate_limit();
                    self.rate_hold_due = Some(resets_at);
                }
            }
        } else if steer_end.returned {
            // M4 (`docs/design-m4.md`, section 7.6, rows 16 and 21): a late
            // held turn ended interrupted or failed by the interrupt of the
            // machine. Its inputs go back with no attempt; the turn ID makes
            // the turn count no turn. It is no progress.
            self.keep_lost_output(&turn, StopReason::Failed);
            let mut back = vec![turn.input];
            back.extend(steer_end.finish);
            out.push(Effect::FinishInputs {
                inputs: back,
                turn: Some(turn_id),
                outcome: InputOutcome::Retry {
                    count_attempt: false,
                },
            });
        } else if inputs.contains(&turn.input) {
            // Progress: a turn with deliveries that the session handled. Only
            // such a turn gives the automatic restarts back.
            let finish = Self::stopped_finish(stopped, stop);
            self.finish_turn_inputs(turn, turn_id, finish, steer_end.finish, out);
            // M3 (section 8.2): the threshold and the keep text.
            self.on_input_turn_end(finish, out);
        } else {
            // Issue #201: only a `TurnCompleted` that lists the input finishes
            // it as done. Both drivers list the input of each turn of a
            // prompt, so this is a fault of the driver. The input returns
            // with a counted attempt: the message can come two times, but it
            // is never lost. Such a turn is no progress.
            Self::log(
                out,
                format!(
                    "TurnCompleted for the turn {} does not list its input {}; it returns",
                    SafeId(turn_id.as_str()),
                    SafeId(turn.input.as_str())
                ),
            );
            self.keep_lost_output(&turn, StopReason::Failed);
            out.push(Effect::FinishInputs {
                inputs: vec![turn.input],
                turn: Some(turn_id),
                outcome: InputOutcome::Retry {
                    count_attempt: true,
                },
            });
            // M4 (P3-4 of the review of PR #338): the steered inputs that the
            // turn listed reached the agent. They are `done`, not sent
            // again. No turn ID, so the hub counts this turn one time.
            if !steer_end.finish.is_empty() {
                out.push(Effect::FinishInputs {
                    inputs: steer_end.finish,
                    turn: None,
                    outcome: InputOutcome::Done,
                });
            }
        }
        if steer_end.held {
            // M4 (section 7.6, row 15): the CLI runs the held steer as its
            // next turn. The member stays `running` and does not claim.
            if changed {
                self.set_status(out);
            }
        } else if self.cli_turn.is_none() {
            self.after_turn(out);
        } else {
            if changed {
                // A turn of the CLI still runs: the member stays `running`.
                self.set_status(out);
            }
            if self.rate_hold_due.take().is_some() {
                // A turn of the CLI still runs: the member is busy until its
                // end, and the claim after it asks again.
                Self::log(out, "a rate limit while a turn of the CLI runs");
            }
        }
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
                    Self::log(
                        out,
                        format!("the claim {} failed; claim again", SafeId(input.as_str())),
                    );
                } else {
                    Self::log(
                        out,
                        format!(
                            "a failure of the old claim {} is ignored",
                            SafeId(input.as_str())
                        ),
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
            Effect::EndSession { .. } => {
                // The old row must end. The effect names its row, so a late
                // end never ends a newer row (issue #306): no other step.
                Self::log(out, "EndSession failed; send it again");
                out.push(effect);
            }
            // M3: `ready_at` is written at most one time; send it again.
            Effect::MarkReady { .. } => {
                Self::log(out, "MarkReady failed; send it again");
                out.push(effect);
            }
            Effect::OpenApproval(_)
            | Effect::AnswerPermission { .. }
            | Effect::CloseApprovals(_)
            | Effect::PermissionLog { .. } => {
                self.on_approval_effect_failed(effect, out);
            }
            Effect::MeasureCompaction(_) | Effect::ResetSeen => {
                self.on_context_effect_failed(effect, out);
            }
            // Section 10.2: the actor could not interrupt the turn.
            Effect::Interrupt => self.on_interrupt_failed(out),
            // A room event is a record for the human. No member state
            // depends on it, and the hub can refuse it for good (a closed
            // room): it is not sent again.
            Effect::RoomEvent(_) => Self::log(out, "RoomEvent failed; the event is lost"),
            // M4 (`docs/design-m4.md`, sections 7.6 and 13.1): the hooks.
            Effect::ClaimUrgent(_) | Effect::Steer(..) => {
                steer::on_input(self, Input::EffectFailed(effect), out);
            }
            Effect::DropHandoffNote => session::on_effect_failed(self, effect, out),
            Effect::BeginTurn { .. }
            | Effect::EndTurn { .. }
            | Effect::MarkCliTurn(_)
            | Effect::Transcript(_)
            | Effect::SteerTranscript { .. }
            | Effect::MemberWarning(_) => {
                // A record of the transcript. No member state and no delivery
                // depends on it. The startup closes a turn row that stays open.
                Self::log(out, format!("{name} failed; the record is lost"));
            }
            Effect::Start
            | Effect::Resume(_)
            | Effect::PromptFirstTurn(..)
            | Effect::Prompt(..)
            | Effect::DropDriver
            | Effect::ShutdownDriver
            | Effect::Log(_)
            | Effect::WakeAt { .. }
            | Effect::StopDriver
            | Effect::Compact(_)
            | Effect::PromptHandoff(_)
            | Effect::Apply { .. }
            | Effect::EndSessionWithNote { .. }
            | Effect::Reply(_) => {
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
            // M5 (`docs/design-m5.md`, section 18): as `Exited`, but no
            // attempt and no automatic restart. A pending call returns
            // first: the flag makes its `on_exit` a stop of the app.
            DriverEvent::StoppedByApp => {
                self.app_stop = true;
                if self.call.is_some() {
                    self.exit_seen = Some(None);
                } else {
                    self.on_exit(None, out);
                }
            }
            DriverEvent::Error {
                kind: kind @ (ErrorKind::LoginNeeded | ErrorKind::ApiKeyRefused),
                ref message,
                ..
            } => {
                // #371: a refused API key stops the member as a login error
                // does, with its own kind. The text comes from the driver.
                let member_kind = if kind == ErrorKind::ApiKeyRefused {
                    MemberErrorKind::ApiKeyRefused
                } else {
                    MemberErrorKind::LoginNeeded
                };
                let message = message.clone();
                self.transcript(event, out);
                self.enter_error(member_kind, message, false, out);
            }
            DriverEvent::Error {
                kind: ErrorKind::HelperAgentStarted,
                ref message,
                ..
            } => {
                // M5 (`docs/design-m5.md`, section 18, the second row): the
                // app stopped the process because of this member. Its inputs
                // return with no attempt, and it waits in `error` for Retry.
                // No `Exited` follows.
                let message = message.clone();
                self.transcript(event, out);
                self.enter_error(MemberErrorKind::Other, message, false, out);
            }
            DriverEvent::Error {
                kind: ErrorKind::OutputLost,
                ..
            } => {
                // The driver stops the process: the turn ends `Failed`, and
                // its messages get the note at their next turn.
                if let Some(turn) = self.turn.as_mut().filter(|turn| !turn.first) {
                    turn.output_lost = true;
                }
                self.transcript(event, out);
            }
            DriverEvent::Error {
                kind: ErrorKind::RateLimited { resets_at },
                ..
            } => {
                // `docs/design-m2.md`, section 6.2: mark the open turn. Its
                // end `Failed` makes the member `held`. The latest reset time
                // wins.
                if let Some(turn) = self.turn.as_mut() {
                    turn.rate_limited = Some(match turn.rate_limited {
                        Some(Some(known)) => Some(resets_at.map_or(known, |at| at.max(known))),
                        _ => resets_at,
                    });
                } else {
                    Self::log(out, "a rate limit with no turn of an input");
                }
                self.transcript(event, out);
            }
            DriverEvent::TextDelta { ref text } => {
                // Section 8.6: the text of the handoff request turn is the
                // note.
                if let Some(turn) = self.turn.as_mut().filter(|turn| turn.handoff) {
                    turn.join_text(text);
                }
                self.transcript(event, out);
            }
            // #459, issue 5: a plan and the text of a subagent are rows. The
            // text of a subagent is never a part of a handoff note. #490: nor
            // is the thinking summary, which is for the user only.
            DriverEvent::Error { .. }
            | DriverEvent::ToolCall { .. }
            | DriverEvent::ToolResult { .. }
            | DriverEvent::Plan { .. }
            | DriverEvent::SubagentText { .. }
            | DriverEvent::ThinkingDelta { .. } => self.transcript(event, out),
            // M3: the hook files (`docs/design-m3.md`, section 6.3).
            DriverEvent::Usage { .. } => self.on_usage(event, out),
            DriverEvent::PermissionRequest(_) | DriverEvent::PermissionClosed { .. } => {
                self.on_permission(event, out);
            }
            DriverEvent::Compacted { .. } => self.on_compacted(event, out),
            // M4 (`docs/design-m4.md`, section 7.6, row 17).
            DriverEvent::InputsCancelled { .. } => {
                steer::on_input(self, Input::Driver(event), out);
            }
        }
    }

    fn current_turn(&self) -> Option<TurnId> {
        self.turn
            .as_ref()
            .filter(|turn| turn.begun)
            .and_then(|turn| turn.id.clone())
            .or_else(|| self.cli_turn.clone())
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
            // Issue #201 (review round 1 of PR #203, P2-1): the input of a
            // prompt waits for its turn, and no turn runs. A recoverable
            // `Error` (the silence warning of PRD 8.6 for a written prompt)
            // is a warning on the member, shown as activity (design 7).
            if let DriverEvent::Error {
                message,
                recoverable: true,
                ..
            } = &event
                && self.turn.as_ref().is_some_and(|turn| !turn.begun)
            {
                Self::log(out, "a warning while the input waits for its turn");
                out.push(Effect::MemberWarning(message.clone()));
                return;
            }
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

    /// Issue #170: the messages of a turn whose output the driver lost get
    /// the note at their next turn. A turn that ends `Completed` or
    /// `Interrupted` handled its messages, so they need no note again.
    fn keep_lost_output(&mut self, turn: &Turn, stop: StopReason) {
        if turn.output_lost && stop == StopReason::Failed {
            self.lost_output.clone_from(&turn.seqs);
        } else if stop != StopReason::Failed {
            self.lost_output.retain(|seq| !turn.seqs.contains(seq));
        }
    }

    /// Ends the open turn: `EndTurn` when it began, and the retry of its input.
    /// A turn that the CLI started by itself gets only its `EndTurn`: it has
    /// no input (issue #195).
    ///
    /// M4 (`docs/design-m4.md`, section 7.6, rows 13 and 19):
    /// `steer::on_turn_aborted` returns the steered inputs that end with the
    /// turn with no attempt and no turn ID itself.
    fn abort_turn(&mut self, stop: StopReason, count_attempt: bool, out: &mut Vec<Effect>) {
        self.abort_turn_as(stop, stop, count_attempt, out);
    }

    /// [`Self::abort_turn`], with the stop that the hook of a handoff request
    /// turn gets in `handoff_stop`. M5: a stop of the app ends the turn row
    /// `Interrupted`, but fails the handoff (`Failed`).
    fn abort_turn_as(
        &mut self,
        stop: StopReason,
        handoff_stop: StopReason,
        count_attempt: bool,
        out: &mut Vec<Effect>,
    ) {
        self.close_approvals(out);
        steer::on_turn_aborted(self, out);
        if let Some(id) = self.cli_turn.take() {
            out.push(Effect::EndTurn {
                turn: id.clone(),
                stop,
            });
            self.last_turn = Some(id);
        }
        let Some(turn) = self.turn.take() else {
            return;
        };
        self.keep_lost_output(&turn, stop);
        if turn.begun
            && let Some(id) = &turn.id
        {
            out.push(Effect::EndTurn {
                turn: id.clone(),
                stop,
            });
            self.last_turn = Some(id.clone());
        }
        // The handoff request turn carries no delivery. Its hook records
        // that the step ended (section 8.6, step 4).
        let mut inputs = Vec::new();
        if turn.handoff {
            self.on_handoff_turn_aborted(handoff_stop, out);
        } else if !turn.first {
            inputs.push(turn.input);
        }
        if !inputs.is_empty() {
            out.push(Effect::FinishInputs {
                inputs,
                turn: turn.id,
                outcome: InputOutcome::Retry { count_attempt },
            });
        }
    }

    /// The process of the driver exited (design 7, PRD 8.6).
    ///
    /// The exit counts one attempt of the inputs of the open turn only when
    /// the turn began (`TurnStarted`): the agent then got the input. A
    /// prompt that the driver accepted just before its process exited never
    /// ran, so its inputs return with no attempt counted (issue #150). The
    /// restart bound still applies: each exit uses one automatic restart.
    fn on_exit(&mut self, code: Option<i32>, out: &mut Vec<Effect>) {
        if std::mem::take(&mut self.app_stop) {
            self.on_app_stop(out);
            return;
        }
        let began = self.turn.as_ref().is_some_and(|turn| turn.begun);
        self.restart(RestartCause::Exit(code), began, out);
    }

    /// M5 (`docs/design-m5.md`, section 18): the app stopped the process of
    /// the driver on purpose, for a cause in another member
    /// (`DriverEvent::StoppedByApp`). It is not the M1 rule of a process
    /// that exited: the open turn ends as stopped, its inputs return with no
    /// attempt (`Retry { count_attempt: false }`), and the member starts
    /// again on the normal path of a start (`Resume`, or `Start` with no
    /// session row) in a new process. It uses no automatic restart, and the
    /// count of restarts with no progress does not change. An automatic
    /// restart that ran stays one.
    ///
    /// A handoff request turn that the stop ends fails as at an exit: the
    /// member keeps its session, and the room gets `RestartFailed` (section
    /// 8.6 of `docs/design-m3.md`). The human asked for the handoff, and the
    /// room and the app do not stop, so the end of the step must show.
    ///
    /// The bound [`MAX_APP_STOPS_WITHOUT_PROGRESS`] ends a loop of stops in
    /// `error` (`Other`).
    fn on_app_stop(&mut self, out: &mut Vec<Effect>) {
        self.exit_seen = None;
        self.app_stop = false;
        self.launch = None;
        self.new_session = None;
        if self.app_stops >= MAX_APP_STOPS_WITHOUT_PROGRESS {
            let message = format!(
                "the app stopped the agent process {} times, and the agent \
                 finished no message in this time",
                self.app_stops + 1
            );
            self.enter_error(MemberErrorKind::Other, message, false, out);
            return;
        }
        self.app_stops += 1;
        self.abort_turn_as(StopReason::Interrupted, StopReason::Failed, false, out);
        Self::log(out, "the app stopped the process; the member starts again");
        // As `restart`: a rate-limited hold stays a hold (issue #248).
        if self.state == MemberState::Held
            && self.claim.is_none()
            && !self.want_claim
            && let Some(hold) = self
                .hold
                .filter(|hold| hold.reason == HoldReason::RateLimited)
        {
            self.kept_rate_hold = Some(hold);
        }
        if self.state != MemberState::Starting {
            self.state = MemberState::Starting;
            self.error = None;
            self.hold = None;
            self.set_status(out);
        }
        let restarting = self.restarting;
        self.launch(restarting, out);
    }

    /// `prompt` returned `TurnRunning` (issue #161) with no `TurnStarted`
    /// during the call: the driver refused the input because it sees a turn
    /// that the machine did not start and that it did not report, for
    /// example a late turn of an earlier driver on the same vendor thread.
    /// The input never reached the agent, so its deliveries return with no
    /// attempt counted. The driver does not agree with the machine on the
    /// turn, so the machine drops it and restarts, as at an exit. (With a
    /// `TurnStarted` during the call, `adopt_cli_turn` applies, issue #195.) The machine adds no delay: a
    /// driver that sees only a late turn waits for it first (design 2.2). The
    /// restart bound ends a driver that always gives `TurnRunning` in `error`
    /// (`Other`: no process stopped).
    fn on_turn_running(&mut self, out: &mut Vec<Effect>) {
        self.restart(RestartCause::TurnRunning, false, out);
    }

    /// Ends the open turn (one attempt counted when `count_attempt`), drops
    /// the driver and restarts it, within the restart bound. `cause` gives
    /// the log text, and the error kind and text at the end of the bound.
    fn restart(&mut self, cause: RestartCause, count_attempt: bool, out: &mut Vec<Effect>) {
        self.exit_seen = None;
        self.app_stop = false;
        self.launch = None;
        self.new_session = None;
        self.abort_turn(StopReason::Failed, count_attempt, out);
        // `SetStatus` comes before `DropDriver` on each path: the shutdown of a
        // driver can take its full limit. `advance` and `launch` drop it.
        if self.restarting {
            let (kind, message) = match cause {
                RestartCause::Exit(code) => (
                    MemberErrorKind::ProcessExited,
                    format!(
                        "{} before the automatic restart was complete",
                        exit_text(code)
                    ),
                ),
                RestartCause::TurnRunning => (
                    MemberErrorKind::Other,
                    format!("{TURN_RUNNING_TEXT} during an automatic restart."),
                ),
            };
            self.enter_error(kind, message, false, out);
            return;
        }
        if self.restarts >= MAX_RESTARTS_WITHOUT_PROGRESS {
            let (kind, message) = match cause {
                RestartCause::Exit(code) => (
                    MemberErrorKind::ProcessExited,
                    format!(
                        "{}; after {} automatic restarts the agent finished no message",
                        exit_text(code),
                        self.restarts
                    ),
                ),
                RestartCause::TurnRunning => (
                    MemberErrorKind::Other,
                    format!(
                        "{TURN_RUNNING_TEXT} after {} automatic restarts.",
                        self.restarts
                    ),
                ),
            };
            self.enter_error(kind, message, false, out);
            return;
        }
        self.restarts += 1;
        let reason = match cause {
            RestartCause::Exit(code) => exit_text(code),
            RestartCause::TurnRunning => "prompt returned TurnRunning".to_owned(),
        };
        Self::log(out, format!("{reason}; one automatic restart"));
        // Issue #248: an exit in a rate-limited hold does not end the hold.
        // The member goes back to `held` when the restart is complete. A
        // hold whose `Timer` or Retry already came (a claim is open or
        // wanted) is over: the actor has no timer for it any more (review
        // of PR #256, P2-1).
        if self.state == MemberState::Held
            && self.claim.is_none()
            && !self.want_claim
            && let Some(hold) = self
                .hold
                .filter(|hold| hold.reason == HoldReason::RateLimited)
        {
            self.kept_rate_hold = Some(hold);
        }
        if self.state != MemberState::Starting {
            self.state = MemberState::Starting;
            self.error = None;
            self.hold = None;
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
        self.app_stop = false;
        self.restarting = false;
        self.want_claim = false;
        self.state = MemberState::Error;
        self.hold = None;
        self.kept_rate_hold = None;
        self.error = Some(MemberError { kind, message });
        self.set_status(out);
    }

    /// Design 4.4, "Shutdown": the inputs return to `pending` with no attempt
    /// counted, and the driver stops. The actor does not wait for a turn.
    fn on_shutdown(&mut self, out: &mut Vec<Effect>) {
        self.end_open_work(out);
        self.become_stopped();
        out.push(Effect::ShutdownDriver);
    }

    /// `docs/design-m2.md`, section 6.2: one member stops while the app runs
    /// (a closed room, a removed member). As `Shutdown`, the open turn ends
    /// `Interrupted` and the open input and claim return with no attempt.
    /// Then `SetStatus(stopped)`, `StopDriver` (it drops a pending start
    /// first), and `EndSession` for a removed member. Unlike `Shutdown`, the
    /// machine sends each failed finish, status and session end again.
    fn on_stop(&mut self, end_session: bool, out: &mut Vec<Effect>) {
        self.end_open_work(out);
        self.become_stopped();
        self.stopped_by_stop = true;
        self.set_status(out);
        out.push(Effect::StopDriver);
        if end_session {
            self.session_ended = true;
            self.end_session(false, out);
        }
    }

    /// A failed effect after `Stop`: send it again, so that the actor ends
    /// only when it succeeded.
    fn on_stop_effect_failed(&mut self, effect: Effect, out: &mut Vec<Effect>) {
        match effect {
            Effect::FinishInputs { .. } | Effect::EndSession { .. } => {
                Self::log(
                    out,
                    format!("{} failed after Stop; send it again", effect_name(&effect)),
                );
                out.push(effect);
            }
            Effect::SetStatus(_) => self.set_status(out),
            other => Self::log(
                out,
                format!("{} failed after Stop; it is ignored", effect_name(&other)),
            ),
        }
    }

    /// The state `stopped`: no call, no driver, no turn.
    fn become_stopped(&mut self) {
        self.state = MemberState::Stopped;
        self.error = None;
        self.hold = None;
        self.kept_rate_hold = None;
        self.call = None;
        self.launch = None;
        self.new_session = None;
        self.exit_seen = None;
        self.app_stop = false;
        self.restarting = false;
        self.retry_pending = false;
        self.want_claim = false;
        self.driver = false;
        self.adopting = false;
        self.tools.clear();
    }

    /// Ends the open turn and the turn of the CLI (`Interrupted`), and
    /// returns the open input and the open claim with no attempt counted.
    fn end_open_work(&mut self, out: &mut Vec<Effect>) {
        self.close_approvals(out);
        // M4 (`docs/design-m4.md`, section 7.6, row 19): the steered inputs
        // return with no attempt and no turn ID (the hook gives the finish).
        steer::on_turn_aborted(self, out);
        let mut inputs = Vec::new();
        let mut turn_id = None;
        if let Some(id) = self.cli_turn.take() {
            out.push(Effect::EndTurn {
                turn: id,
                stop: StopReason::Interrupted,
            });
        }
        if let Some(turn) = self.turn.take() {
            if turn.begun
                && let Some(id) = &turn.id
            {
                out.push(Effect::EndTurn {
                    turn: id.clone(),
                    stop: StopReason::Interrupted,
                });
            }
            if turn.handoff {
                self.on_handoff_turn_aborted(StopReason::Interrupted, out);
            } else if !turn.first {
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
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::drivers::{CompactionCause, StartCheck};
    use crate::hub::TurnItem;
    use crate::model::{MemberId, MemberKind, MessageKind, ProviderId};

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
                routing: Default::default(),
            }],
            roster: None,
            brief: None,
            needs_routing: 0,
            you: None,
        }
    }

    /// Issue #500: the preset of the process in the status of a test
    /// machine (the default settings), with no process in `stopped` and
    /// `error`.
    pub(super) fn test_process_preset(
        state: MemberState,
    ) -> Option<crate::model::PermissionPreset> {
        (!matches!(state, MemberState::Stopped | MemberState::Error))
            .then(|| AgentSettings::default().permission_preset)
    }

    fn status(state: MemberState) -> MemberStatus {
        MemberStatus {
            process_preset: test_process_preset(state),
            state,
            error: None,
            route: Some(ROUTE),
            hold: None,
            context: None,
            queued: None,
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

    /// #371: the driver refused to use the API key (no credit, or a
    /// refused key). The text comes from the driver.
    fn key_refused_event() -> DriverEvent {
        DriverEvent::Error {
            message: "The API refused your API key".to_owned(),
            kind: ErrorKind::ApiKeyRefused,
            recoverable: false,
        }
    }

    fn retry(count_attempt: bool) -> InputOutcome {
        InputOutcome::Retry { count_attempt }
    }

    /// The plain `EndSession` of the session `vendor` (issue #306).
    fn end_session(vendor: &str) -> Effect {
        Effect::EndSession {
            vendor: session(vendor),
            keep_note: false,
        }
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
            vec![Effect::PromptFirstTurn(input(1), FirstTurnKind::Plain)]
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
                Effect::Prompt(claim.clone(), batch(), TurnExtras::default())
            ]
        );
        assert_eq!(run(m, Input::Prompted(claim.clone(), Ok(turn(id)))), vec![]);
        assert_eq!(
            run(m, started(id)),
            vec![Effect::BeginTurn {
                turn: turn(id),
                input: Some(claim)
            }]
        );
        assert_eq!(m.state(), MemberState::Running);
    }

    fn running_resumed() -> Machine {
        let mut m = idle_resumed();
        run_turn(&mut m, input(1), "t1");
        m
    }

    /// The note of the `Prompt` effect in `effects`.
    fn prompt_note(effects: &[Effect]) -> Option<TurnExtras> {
        effects.iter().find_map(|effect| match effect {
            Effect::Prompt(_, _, extras) => Some(extras.clone()),
            _ => None,
        })
    }

    fn output_lost() -> Input {
        Input::Driver(DriverEvent::Error {
            message: "The driver could not read a line of the turn.".to_owned(),
            kind: ErrorKind::OutputLost,
            recoverable: false,
        })
    }

    /// Issue #170: a turn whose output the driver lost ends `Failed` with
    /// one counted attempt, the member resumes the same session, and the
    /// next turn with its messages gets the note. The note stays over a
    /// prompt that the dying driver refuses, and ends with a completed turn.
    /// A turn that failed for another cause gives no note.
    #[test]
    fn a_lost_output_gives_the_note_to_the_retry_of_its_messages() {
        let mut m = running_resumed();
        let effects = run(&mut m, output_lost());
        assert!(
            matches!(effects.as_slice(), [Effect::Transcript(_)]),
            "{effects:?}"
        );
        let effects = run(&mut m, completed("t1", StopReason::Failed, vec![input(1)]));
        assert!(effects.contains(&Effect::FinishInputs {
            inputs: vec![input(1)],
            turn: Some(turn("t1")),
            outcome: retry(true),
        }));
        assert_eq!(effects.last(), Some(&Effect::Claim(input(2))));
        // The hub answers the claim before the `Exited` of the driver: the
        // prompt goes to the dying driver, with the note, and is refused.
        let effects = run(&mut m, Input::Claimed(input(2), Some(batch())));
        assert_eq!(
            prompt_note(&effects),
            Some(TurnExtras {
                output_lost: true,
                keep: None
            })
        );
        let effects = run(
            &mut m,
            Input::Prompted(input(2), Err(DriverError::Exited { code: None })),
        );
        assert!(effects.contains(&Effect::FinishInputs {
            inputs: vec![input(2)],
            turn: None,
            outcome: retry(false),
        }));
        assert_eq!(effects.last(), Some(&Effect::Resume(session("s0"))));
        // The resume of the same session, then the retry with the note.
        run(&mut m, Input::Resumed(Ok(())));
        let effects = run(&mut m, ready("s0"));
        assert_eq!(effects.last(), Some(&Effect::Claim(input(3))));
        let effects = run(&mut m, Input::Claimed(input(3), Some(batch())));
        assert_eq!(
            prompt_note(&effects),
            Some(TurnExtras {
                output_lost: true,
                keep: None
            })
        );
        run(&mut m, Input::Prompted(input(3), Ok(turn("t2"))));
        run(&mut m, started("t2"));
        let effects = run(
            &mut m,
            completed("t2", StopReason::Completed, vec![input(3)]),
        );
        assert_eq!(effects.last(), Some(&Effect::Claim(input(4))));
        // The completed turn handled the messages: no note again.
        let effects = run(&mut m, Input::Claimed(input(4), Some(batch())));
        assert_eq!(prompt_note(&effects), Some(TurnExtras::default()));
        run(&mut m, Input::Prompted(input(4), Ok(turn("t3"))));
        run(&mut m, started("t3"));
        // A turn that fails with no lost output gives no note.
        run(&mut m, completed("t3", StopReason::Failed, vec![input(4)]));
        let effects = run(&mut m, Input::Claimed(input(5), Some(batch())));
        assert_eq!(prompt_note(&effects), Some(TurnExtras::default()));
    }

    /// Review round 1 of PR #180, P2-2: the note is true only in the same
    /// session. A resume that fails with `UnknownSession` starts a new
    /// session, and the retry there gets no note.
    #[test]
    fn a_new_session_drops_the_note() {
        let mut m = running_resumed();
        run(&mut m, output_lost());
        run(&mut m, completed("t1", StopReason::Failed, vec![input(1)]));
        let effects = run(&mut m, exited());
        assert_eq!(effects.last(), Some(&Effect::Resume(session("s0"))));
        let effects = run(
            &mut m,
            Input::Resumed(Err(DriverError::UnknownSession("s0".to_owned()))),
        );
        assert!(effects.contains(&end_session("s0")), "{effects:?}");
        assert_eq!(effects.last(), Some(&Effect::Start));
        run(&mut m, Input::Started(Ok(session("s1"))));
        let effects = run(&mut m, ready("s1"));
        let Some(Effect::PromptFirstTurn(first, _)) = effects.last().cloned() else {
            panic!("{effects:?}");
        };
        run(&mut m, Input::Prompted(first.clone(), Ok(turn("t2"))));
        run(&mut m, started("t2"));
        run(&mut m, completed("t2", StopReason::Completed, vec![first]));
        assert_eq!(m.state(), MemberState::Idle);
        // The claim `in-2` of the failed turn stayed open over the restart.
        let effects = run(&mut m, Input::Claimed(input(2), Some(batch())));
        assert_eq!(prompt_note(&effects), Some(TurnExtras::default()));
    }

    /// Issue #170: the note goes only to a batch with a message of the lost
    /// turn. An `Exited` that ends the lost turn (no `TurnCompleted` first)
    /// keeps the messages too.
    #[test]
    fn the_note_goes_only_to_a_batch_with_a_lost_message() {
        let mut m = running_resumed();
        run(&mut m, output_lost());
        let effects = run(&mut m, exited());
        assert!(effects.contains(&Effect::FinishInputs {
            inputs: vec![input(1)],
            turn: Some(turn("t1")),
            outcome: retry(true),
        }));
        run(&mut m, Input::Resumed(Ok(())));
        let effects = run(&mut m, ready("s0"));
        assert_eq!(effects.last(), Some(&Effect::Claim(input(2))));
        let mut other = batch();
        other.items[0].seq = 7;
        let effects = run(&mut m, Input::Claimed(input(2), Some(other.clone())));
        assert_eq!(prompt_note(&effects), Some(TurnExtras::default()));
        run(&mut m, Input::Prompted(input(2), Ok(turn("t2"))));
        run(&mut m, started("t2"));
        run(
            &mut m,
            completed("t2", StopReason::Completed, vec![input(2)]),
        );
        let mut both = batch();
        both.items.extend(other.items);
        let effects = run(&mut m, Input::Claimed(input(3), Some(both)));
        assert_eq!(
            prompt_note(&effects),
            Some(TurnExtras {
                output_lost: true,
                keep: None
            })
        );
        // A lost output in a first turn gives no note: it has no message.
        let mut m = prompting_first_turn();
        run(&mut m, Input::Prompted(input(1), Ok(turn("t1"))));
        run(&mut m, started("t1"));
        run(&mut m, output_lost());
        run(&mut m, completed("t1", StopReason::Failed, vec![input(1)]));
        let effects = run(&mut m, Input::Claimed(input(2), Some(batch())));
        assert_eq!(prompt_note(&effects), Some(TurnExtras::default()));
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
            vec![Effect::PromptFirstTurn(input(1), FirstTurnKind::Plain)]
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
                    route: ROUTE,
                    origin: crate::model::SessionOrigin::Started,
                },
                Effect::BeginTurn {
                    turn: turn("t1"),
                    input: Some(input(1))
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

    // ---- one test for each new row of `docs/design-m2.md`, section 6.2 ----

    fn hold(reason: HoldReason, until: Option<UnixMillis>) -> Hold {
        Hold { reason, until }
    }

    fn held_status(hold: Hold) -> MemberStatus {
        MemberStatus {
            hold: Some(hold),
            ..status(MemberState::Held)
        }
    }

    fn rate_limited(resets_at: Option<UnixMillis>) -> Input {
        Input::Driver(DriverEvent::Error {
            message: "You hit the usage limit.".to_owned(),
            kind: ErrorKind::RateLimited { resets_at },
            recoverable: false,
        })
    }

    /// A resumed member that the hub held at its first claim `in-1`.
    fn held_resumed(hold: Hold) -> Machine {
        let mut m = idle_resumed();
        run(&mut m, Input::ClaimHeld(input(1), hold));
        assert_eq!(m.state(), MemberState::Held);
        m
    }

    /// Runs the turn `id` of the open claim `claim`: the driver sends a rate
    /// limit, and the turn fails. Returns the effects of the end.
    fn rate_limited_turn(
        m: &mut Machine,
        claim: InputId,
        id: &str,
        resets_at: Option<UnixMillis>,
    ) -> Vec<Effect> {
        run_turn(m, claim.clone(), id);
        run(m, rate_limited(resets_at));
        run(m, completed(id, StopReason::Failed, vec![claim]))
    }

    #[test]
    fn row_idle_claim_held_gives_held_with_the_hold_and_wake_at_its_time() {
        let mut m = idle_resumed();
        let limit = hold(HoldReason::TurnLimit, Some(5_000));
        assert_eq!(
            run(&mut m, Input::ClaimHeld(input(1), limit)),
            vec![
                Effect::SetStatus(held_status(limit)),
                Effect::WakeAt {
                    at: Some(5_000),
                    after: Duration::ZERO
                }
            ]
        );
        assert_eq!(m.state(), MemberState::Held);
        // The hub reads the hold of the status (review of PR #240).
        assert_eq!(m.status().hold, Some(limit));

        // A hold with no time sets no timer: the hub wakes the member.
        let mut m = idle_resumed();
        let busy = hold(HoldReason::RoomBusy, None);
        assert_eq!(
            run(&mut m, Input::ClaimHeld(input(1), busy)),
            vec![Effect::SetStatus(held_status(busy))]
        );
    }

    #[test]
    fn row_held_wake_retry_or_timer_gives_one_claim() {
        for signal in [Input::Wake, Input::Retry, Input::Timer] {
            let mut m = held_resumed(hold(HoldReason::RoomBusy, None));
            assert_eq!(run(&mut m, signal), vec![Effect::Claim(input(2))]);
            assert_eq!(m.state(), MemberState::Held);
            // One claim at a time: a wake while it is open waits for it.
            assert_eq!(run(&mut m, Input::Wake), vec![]);
        }
        // Review of PR #240: a Wake in `held` claims, also with a time.
        let mut m = held_resumed(hold(HoldReason::TurnLimit, Some(5_000)));
        assert_eq!(run(&mut m, Input::Wake), vec![Effect::Claim(input(2))]);
    }

    #[test]
    fn row_held_claimed_some_gives_running_and_the_prompt() {
        let mut m = held_resumed(hold(HoldReason::RoomPaused, None));
        run(&mut m, Input::Wake);
        assert_eq!(
            run(&mut m, Input::Claimed(input(2), Some(batch()))),
            vec![
                Effect::SetStatus(status(MemberState::Running)),
                Effect::Prompt(input(2), batch(), TurnExtras::default())
            ]
        );
        assert_eq!(m.status().hold, None);
    }

    #[test]
    fn row_held_claimed_none_gives_idle() {
        let mut m = held_resumed(hold(HoldReason::RoomPaused, None));
        run(&mut m, Input::Wake);
        assert_eq!(
            run(&mut m, Input::Claimed(input(2), None)),
            vec![Effect::SetStatus(status(MemberState::Idle))]
        );
        assert_eq!(m.state(), MemberState::Idle);
        // A wake that came while the claim was open claims once more.
        let mut m = held_resumed(hold(HoldReason::RoomPaused, None));
        run(&mut m, Input::Wake);
        run(&mut m, Input::Wake);
        assert_eq!(
            run(&mut m, Input::Claimed(input(2), None)),
            vec![
                Effect::SetStatus(status(MemberState::Idle)),
                Effect::Claim(input(3))
            ]
        );
    }

    #[test]
    fn row_held_claim_held_sets_the_status_only_when_the_hold_changed() {
        let first = hold(HoldReason::TurnLimit, Some(5_000));
        let mut m = held_resumed(first);
        run(&mut m, Input::Timer);
        // The same hold: no new status, so the hub adds no second event.
        assert_eq!(
            run(&mut m, Input::ClaimHeld(input(2), first)),
            vec![Effect::WakeAt {
                at: Some(5_000),
                after: Duration::ZERO
            }]
        );
        run(&mut m, Input::Wake);
        let busy = hold(HoldReason::RoomBusy, None);
        assert_eq!(
            run(&mut m, Input::ClaimHeld(input(3), busy)),
            vec![Effect::SetStatus(held_status(busy))]
        );
        // A hold for a claim that is not open changes nothing.
        assert_eq!(run(&mut m, Input::ClaimHeld(input(9), first)), vec![]);
        assert_eq!(m.status().hold, Some(busy));
    }

    #[test]
    fn row_held_turn_started_with_no_turn_is_a_turn_of_the_cli() {
        let mut m = held_resumed(hold(HoldReason::RoomBusy, None));
        assert_eq!(
            run(&mut m, started("c1")),
            vec![
                Effect::SetStatus(status(MemberState::Running)),
                Effect::BeginTurn {
                    turn: turn("c1"),
                    input: None
                }
            ]
        );
        assert_eq!(
            run(&mut m, completed("c1", StopReason::Completed, vec![])),
            vec![
                Effect::EndTurn {
                    turn: turn("c1"),
                    stop: StopReason::Completed
                },
                Effect::SetStatus(status(MemberState::Idle)),
                Effect::Claim(input(2))
            ]
        );
    }

    #[test]
    fn row_held_exit_login_error_and_shutdown_keep_the_m1_rows() {
        let busy = hold(HoldReason::RoomBusy, None);
        let mut m = held_resumed(busy);
        let effects = run(&mut m, exited());
        assert_eq!(
            effects,
            vec![
                Effect::SetStatus(status(MemberState::Starting)),
                Effect::DropDriver,
                Effect::Resume(session("s0"))
            ]
        );
        assert_eq!(m.status().hold, None);

        let mut m = held_resumed(busy);
        let effects = run(&mut m, Input::Driver(login_event()));
        assert_eq!(error_status(&effects, 0), MemberErrorKind::LoginNeeded);
        assert_eq!(m.status().hold, None);

        let mut m = held_resumed(busy);
        assert_eq!(run(&mut m, Input::Shutdown), vec![Effect::ShutdownDriver]);
        assert_eq!(m.status().hold, None);
    }

    #[test]
    fn row_running_rate_limited_error_marks_the_turn_and_gives_its_transcript() {
        let mut m = running_resumed();
        let effects = run(&mut m, rate_limited(Some(9_000)));
        assert!(
            matches!(effects.as_slice(), [Effect::Transcript(item)] if item.turn == turn("t1")),
            "{effects:?}"
        );
        assert_eq!(m.state(), MemberState::Running);
        // A marked turn that completes is a turn as each other.
        let effects = run(
            &mut m,
            completed("t1", StopReason::Completed, vec![input(1)]),
        );
        assert!(effects.contains(&Effect::FinishInputs {
            inputs: vec![input(1)],
            turn: Some(turn("t1")),
            outcome: InputOutcome::Done
        }));
        assert_eq!(m.state(), MemberState::Idle);
    }

    #[test]
    fn row_running_failed_marked_turn_gives_held_with_no_attempt() {
        let mut m = idle_resumed();
        let limit = hold(HoldReason::RateLimited, Some(9_000));
        assert_eq!(
            rate_limited_turn(&mut m, input(1), "t1", Some(9_000)),
            vec![
                Effect::EndTurn {
                    turn: turn("t1"),
                    stop: StopReason::Failed
                },
                Effect::FinishInputs {
                    inputs: vec![input(1)],
                    turn: Some(turn("t1")),
                    outcome: retry(false)
                },
                // The actor waits for the later of the reset time and the
                // backoff, so a reset time in the past cannot loop (#217).
                Effect::WakeAt {
                    at: Some(9_000),
                    after: RATE_LIMIT_BACKOFF_FIRST
                },
                Effect::SetStatus(held_status(limit))
            ]
        );
        // A new message does not end a rate limit; the timer does.
        assert_eq!(run(&mut m, Input::Wake), vec![]);
        assert_eq!(run(&mut m, Input::Timer), vec![Effect::Claim(input(2))]);
        // A Retry of the user claims at once.
        let mut m = idle_resumed();
        rate_limited_turn(&mut m, input(1), "t1", None);
        assert_eq!(run(&mut m, Input::Retry), vec![Effect::Claim(input(2))]);
    }

    #[test]
    fn row_starting_rate_limited_first_turn_gives_held() {
        let mut m = prompting_first_turn();
        run(&mut m, Input::Prompted(input(1), Ok(turn("t1"))));
        run(&mut m, started("t1"));
        run(&mut m, rate_limited(None));
        assert_eq!(
            run(&mut m, completed("t1", StopReason::Failed, vec![input(1)])),
            vec![
                Effect::EndTurn {
                    turn: turn("t1"),
                    stop: StopReason::Failed
                },
                Effect::WakeAt {
                    at: None,
                    after: RATE_LIMIT_BACKOFF_FIRST
                },
                Effect::SetStatus(held_status(hold(HoldReason::RateLimited, None)))
            ]
        );
        // The session is durable: the timer claims, with no new first turn.
        assert_eq!(run(&mut m, Input::Timer), vec![Effect::Claim(input(2))]);
        assert_eq!(m.open_session(), Some(&session("s1")));
    }

    #[test]
    fn the_rate_limit_backoff_doubles_to_fifteen_minutes_and_a_completed_turn_resets_it() {
        let backoffs: Vec<u64> = (1..=7).map(|n| rate_limit_backoff(n).as_secs()).collect();
        assert_eq!(backoffs, [60, 120, 240, 480, 900, 900, 900]);

        let mut m = idle_resumed();
        let mut claim = 1;
        let mut afters = Vec::new();
        for n in 0..3 {
            let effects = rate_limited_turn(&mut m, input(claim), &format!("t{n}"), None);
            for effect in effects {
                if let Effect::WakeAt { after, .. } = effect {
                    afters.push(after.as_secs());
                }
            }
            claim += 1;
            assert_eq!(run(&mut m, Input::Timer), vec![Effect::Claim(input(claim))]);
        }
        assert_eq!(afters, [60, 120, 240]);

        // A completed delivery turn resets the count.
        run_turn(&mut m, input(claim), "ok");
        run(
            &mut m,
            completed("ok", StopReason::Completed, vec![input(claim)]),
        );
        claim += 1;
        let effects = rate_limited_turn(&mut m, input(claim), "again", None);
        assert!(effects.contains(&Effect::WakeAt {
            at: None,
            after: RATE_LIMIT_BACKOFF_FIRST
        }));
        assert!(effects.contains(&Effect::FinishInputs {
            inputs: vec![input(claim)],
            turn: Some(turn("again")),
            outcome: retry(false)
        }));
    }

    /// Review of PR #247: after `RATE_LIMITS_BEFORE_ERROR` holds in a row,
    /// the next rate-limited turn gives `error` (`RateLimited`, issue #248)
    /// with a rate-limit text, and its input returns with no attempt. No turn
    /// counts an attempt. A Retry in `held` claims and keeps the count; a
    /// Retry in `error` starts the count again.
    #[test]
    fn a_rate_limit_after_the_limit_of_holds_gives_error_and_counts_no_attempt() {
        let limit = usize::try_from(RATE_LIMITS_BEFORE_ERROR).unwrap();
        let mut m = idle_resumed();
        let mut claim = 1;
        let mut afters = Vec::new();
        for n in 0..limit {
            let effects = rate_limited_turn(&mut m, input(claim), &format!("t{n}"), None);
            for effect in &effects {
                match effect {
                    Effect::WakeAt { after, .. } => afters.push(after.as_secs()),
                    Effect::FinishInputs { outcome, .. } => assert_eq!(*outcome, retry(false)),
                    _ => {}
                }
            }
            assert_eq!(m.state(), MemberState::Held, "{n}");
            claim += 1;
            // Issue #248: a Retry in `held` claims at once, and the count
            // stays.
            let wake = if n % 2 == 0 {
                Input::Timer
            } else {
                Input::Retry
            };
            assert_eq!(run(&mut m, wake), vec![Effect::Claim(input(claim))]);
        }
        assert_eq!(afters, [60, 120, 240, 480, 900]);

        let effects = rate_limited_turn(&mut m, input(claim), "last", None);
        assert!(effects.contains(&Effect::FinishInputs {
            inputs: vec![input(claim)],
            turn: Some(turn("last")),
            outcome: retry(false)
        }));
        assert!(
            !effects
                .iter()
                .any(|effect| matches!(effect, Effect::WakeAt { .. })),
            "{effects:?}"
        );
        let index = effects
            .iter()
            .position(|effect| matches!(effect, Effect::SetStatus(_)))
            .unwrap();
        assert_eq!(error_status(&effects, index), MemberErrorKind::RateLimited);
        assert_eq!(m.state(), MemberState::Error);
        let message = m.status().error.map(|error| error.message).unwrap();
        assert!(message.contains("rate limit"), "{message}");
        // No claim in `error`: the input stays `pending`.
        assert!(m.claim.is_none());
        assert!(run(&mut m, Input::Wake).is_empty());

        // Retry starts again, and the count starts again.
        run(&mut m, Input::Retry);
        assert_eq!(m.rate_limits, 0);
        assert_eq!(m.state(), MemberState::Starting);
    }

    /// A rate-limited turn is no progress, and it uses no automatic restart:
    /// the restart count after it is the same as before.
    #[test]
    fn a_rate_limited_turn_uses_no_restart_and_is_no_progress() {
        let mut m = idle_resumed();
        // Two exits use two restarts.
        for _ in 0..2 {
            run(&mut m, exited());
            run(&mut m, Input::Resumed(Ok(())));
            run(&mut m, ready("s0"));
        }
        let claim = match m.claim.clone() {
            Some(claim) => claim,
            None => panic!("no open claim: {m:?}"),
        };
        rate_limited_turn(&mut m, claim, "t1", None);
        assert_eq!(m.restarts, 2);
        // The next exit uses the third restart; the one after gives error.
        run(&mut m, exited());
        run(&mut m, Input::Resumed(Ok(())));
        run(&mut m, ready("s0"));
        let effects = run(&mut m, exited());
        assert_eq!(
            error_status(&effects, 0),
            MemberErrorKind::ProcessExited,
            "{effects:?}"
        );
    }

    /// `docs/design-m2.md`, section 6.2: a rate-limited first turn after
    /// `RATE_LIMITS_BEFORE_ERROR` holds in a row also gives `error` (issue
    /// #248).
    #[test]
    fn a_rate_limited_first_turn_after_the_limit_of_holds_gives_error() {
        let mut m = prompting_first_turn();
        m.rate_limits = RATE_LIMITS_BEFORE_ERROR;
        run(&mut m, Input::Prompted(input(1), Ok(turn("t1"))));
        run(&mut m, started("t1"));
        run(&mut m, rate_limited(None));
        let effects = run(&mut m, completed("t1", StopReason::Failed, vec![input(1)]));
        let index = effects
            .iter()
            .position(|effect| matches!(effect, Effect::SetStatus(_)))
            .unwrap();
        assert_eq!(error_status(&effects, index), MemberErrorKind::RateLimited);
        assert!(
            !effects
                .iter()
                .any(|effect| matches!(effect, Effect::WakeAt { .. })),
            "{effects:?}"
        );
    }

    /// Issue #248 (review round 1 of PR #247, P3-1): an exit during a
    /// rate-limited hold restarts the agent, and the member goes back to
    /// `held` with the same hold. Only the `Timer` of the hold claims.
    #[test]
    fn an_exit_in_a_rate_limited_hold_keeps_the_hold_over_the_restart() {
        let limit = hold(HoldReason::RateLimited, Some(9_000));
        let mut m = idle_resumed();
        rate_limited_turn(&mut m, input(1), "t1", Some(9_000));
        assert_eq!(m.status(), held_status(limit));
        assert_eq!(
            run(&mut m, exited()),
            vec![
                Effect::SetStatus(status(MemberState::Starting)),
                Effect::DropDriver,
                Effect::Resume(session("s0"))
            ]
        );
        assert_eq!(run(&mut m, Input::Resumed(Ok(()))), vec![]);
        // The restart is complete: `held` again, with no claim.
        assert_eq!(
            run(&mut m, ready("s0")),
            vec![Effect::SetStatus(held_status(limit))]
        );
        assert_eq!(run(&mut m, Input::Wake), vec![]);
        assert_eq!(run(&mut m, Input::Timer), vec![Effect::Claim(input(2))]);
        assert_eq!(m.restarts, 1);
    }

    /// Issue #248: the `Timer` of a rate-limited hold, or a Retry, during
    /// the restart ends the hold. The member claims when the restart is
    /// complete.
    #[test]
    fn a_timer_or_a_retry_during_the_restart_ends_the_kept_hold() {
        for end in [Input::Timer, Input::Retry] {
            let mut m = idle_resumed();
            rate_limited_turn(&mut m, input(1), "t1", None);
            run(&mut m, exited());
            assert_eq!(run(&mut m, end), vec![]);
            run(&mut m, Input::Resumed(Ok(())));
            assert_eq!(
                run(&mut m, ready("s0")),
                vec![
                    Effect::SetStatus(status(MemberState::Idle)),
                    Effect::Claim(input(2))
                ]
            );
        }
        // A hold of the hub is not kept: the claim asks the hub again.
        let mut m = held_resumed(hold(HoldReason::TurnLimit, Some(9_000)));
        run(&mut m, exited());
        run(&mut m, Input::Resumed(Ok(())));
        let effects = run(&mut m, ready("s0"));
        assert_eq!(effects[0], Effect::SetStatus(status(MemberState::Idle)));
        assert!(matches!(effects[1], Effect::Claim(_)), "{effects:?}");
        // Review of PR #256, P2-1: the `Timer` came and its claim is open
        // when the agent exits. The hold is over, so the restart does not
        // keep it: the member is never `held` with no timer. Both orders of
        // the claim answer and the ready event.
        for answer_first in [true, false] {
            let mut m = idle_resumed();
            rate_limited_turn(&mut m, input(1), "t1", Some(9_000));
            assert_eq!(run(&mut m, Input::Timer), vec![Effect::Claim(input(2))]);
            run(&mut m, exited());
            run(&mut m, Input::Resumed(Ok(())));
            if answer_first {
                run(&mut m, Input::Claimed(input(2), None));
                run(&mut m, ready("s0"));
            } else {
                run(&mut m, ready("s0"));
                run(&mut m, Input::Claimed(input(2), None));
            }
            assert_ne!(m.state(), MemberState::Held, "{m:?}");
            assert!(m.kept_rate_hold.is_none());
        }
        // A failed restart gives `error`, with no hold left.
        let mut m = idle_resumed();
        rate_limited_turn(&mut m, input(1), "t1", None);
        run(&mut m, exited());
        run(&mut m, exited());
        let effects = run(
            &mut m,
            Input::Resumed(Err(DriverError::Exited { code: None })),
        );
        assert_eq!(m.state(), MemberState::Error, "{effects:?}");
        assert!(m.kept_rate_hold.is_none());
    }

    #[test]
    fn a_timer_outside_held_is_ignored() {
        let mut m = idle_resumed();
        run(&mut m, Input::Claimed(input(1), None));
        assert_eq!(run(&mut m, Input::Timer), vec![]);
        let mut m = running_resumed();
        assert_eq!(run(&mut m, Input::Timer), vec![]);
    }

    #[test]
    fn row_stop_in_each_state() {
        let stopped_with = |route| MemberStatus {
            route,
            ..status(MemberState::Stopped)
        };
        for end in [false, true] {
            // Issue #306: the end names the open session; with none, no end.
            let tail = |route: Option<Route>| {
                let mut tail = vec![Effect::SetStatus(stopped_with(route)), Effect::StopDriver];
                if end && route.is_some() {
                    tail.push(end_session("s0"));
                }
                tail
            };
            let stop = || Input::Stop { end_session: end };

            // Starting, with `start` pending: the actor drops the call.
            let mut m = Machine::new(None, counter());
            run(&mut m, Input::Begin);
            assert_eq!(run(&mut m, stop()), tail(None));
            assert_eq!(m.state(), MemberState::Stopped);

            // Idle, with a claim that the hub did not answer.
            let mut m = idle_resumed();
            let mut expected = vec![Effect::FinishInputs {
                inputs: vec![input(1)],
                turn: None,
                outcome: retry(false),
            }];
            expected.extend(tail(Some(ROUTE)));
            assert_eq!(run(&mut m, stop()), expected);

            // Running: the turn ends `Interrupted`, its input returns.
            let mut m = running_resumed();
            let mut expected = vec![
                Effect::EndTurn {
                    turn: turn("t1"),
                    stop: StopReason::Interrupted,
                },
                Effect::FinishInputs {
                    inputs: vec![input(1)],
                    turn: Some(turn("t1")),
                    outcome: retry(false),
                },
            ];
            expected.extend(tail(Some(ROUTE)));
            assert_eq!(run(&mut m, stop()), expected);
            assert_eq!(m.status().hold, None);

            // Held.
            let mut m = held_resumed(hold(HoldReason::RoomBusy, None));
            assert_eq!(run(&mut m, stop()), tail(Some(ROUTE)));
            assert_eq!(m.status(), stopped_with(Some(ROUTE)));

            // Error.
            let mut m = Machine::new(None, counter());
            run(&mut m, Input::Begin);
            run(
                &mut m,
                Input::Started(Err(DriverError::LoginNeeded("x".to_owned()))),
            );
            assert_eq!(run(&mut m, stop()), tail(None));
            assert_eq!(m.status().error, None);
        }
    }

    #[test]
    fn row_stopped_after_stop_sends_each_failed_finish_status_and_session_end_again() {
        let mut m = running_resumed();
        run(&mut m, Input::Stop { end_session: false });
        let finish = Effect::FinishInputs {
            inputs: vec![input(1)],
            turn: Some(turn("t1")),
            outcome: retry(false),
        };
        assert_eq!(
            run(&mut m, Input::EffectFailed(finish.clone())),
            vec![finish]
        );
        assert_eq!(
            run(
                &mut m,
                Input::EffectFailed(Effect::SetStatus(status(MemberState::Running)))
            ),
            vec![Effect::SetStatus(status(MemberState::Stopped))]
        );
        assert_eq!(
            run(&mut m, Input::EffectFailed(end_session("s0"))),
            vec![end_session("s0")]
        );
        // A remove after the close ends the session once.
        assert_eq!(
            run(&mut m, Input::Stop { end_session: true }),
            vec![end_session("s0")]
        );
        // Each other input only logs.
        for other in [
            Input::Wake,
            Input::Retry,
            Input::Timer,
            Input::Stop { end_session: true },
            Input::Stop { end_session: false },
            exited(),
            Input::Claimed(input(2), Some(batch())),
            Input::EffectFailed(Effect::Claim(input(2))),
        ] {
            assert_eq!(run(&mut m, other), vec![]);
        }
        assert_eq!(run(&mut m, Input::Shutdown), vec![Effect::ShutdownDriver]);
    }

    #[test]
    fn after_shutdown_a_failed_finish_is_still_ignored() {
        let mut m = running_resumed();
        run(&mut m, Input::Shutdown);
        let finish = Effect::FinishInputs {
            inputs: vec![input(1)],
            turn: Some(turn("t1")),
            outcome: retry(false),
        };
        assert_eq!(run(&mut m, Input::EffectFailed(finish)), vec![]);
        assert_eq!(run(&mut m, Input::Stop { end_session: true }), vec![]);
    }

    #[test]
    fn a_failed_worktree_step_gives_worktree_failed_and_retry_runs_it_again() {
        let mut m = Machine::new(None, counter());
        run(&mut m, Input::Begin);
        let effects = run(
            &mut m,
            Input::WorkspaceFailed("the branch b exists; delete it or rename the room".into()),
        );
        // The actor made no driver: no `DropDriver`.
        assert_eq!(effects.len(), 1, "{effects:?}");
        assert_eq!(error_status(&effects, 0), MemberErrorKind::WorktreeFailed);
        assert_eq!(
            run(&mut m, Input::Retry),
            vec![
                Effect::SetStatus(MemberStatus {
                    process_preset: test_process_preset(MemberState::Starting),
                    ..MemberStatus::new(MemberState::Starting)
                }),
                Effect::Start
            ]
        );
        // With no pending start it is a stray.
        let mut m = idle_resumed();
        assert_eq!(run(&mut m, Input::WorkspaceFailed("x".into())), vec![]);
        assert_eq!(
            format!("{:?}", Input::WorkspaceFailed("/secret/path".into())),
            "WorkspaceFailed(<12 bytes>)"
        );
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

    /// #371: a refused API key (no credit, or a refused key) stops the
    /// member as a login error does, with its own kind and the text of the
    /// driver: no hold, the input goes back to `pending` with no counted
    /// attempt, the `TurnCompleted { Failed }` counts nothing, and no claim
    /// comes until a Retry.
    #[test]
    fn a_refused_api_key_stops_the_member_as_a_login_error_does() {
        for (event, kind) in [
            (login_event(), MemberErrorKind::LoginNeeded),
            (key_refused_event(), MemberErrorKind::ApiKeyRefused),
        ] {
            let DriverEvent::Error { message, .. } = &event else {
                panic!("not an error: {event:?}");
            };
            let message = message.clone();
            let mut m = running_resumed();
            let effects = run(&mut m, Input::Driver(event));
            assert!(
                matches!(effects.first(), Some(Effect::Transcript(item)) if item.turn == turn("t1")),
                "{effects:?}"
            );
            assert!(effects.contains(&Effect::FinishInputs {
                inputs: vec![input(1)],
                turn: Some(turn("t1")),
                outcome: retry(false)
            }));
            let index = effects
                .iter()
                .position(|effect| matches!(effect, Effect::SetStatus(_)))
                .unwrap();
            assert_eq!(error_status(&effects, index), kind);
            let status = m.status();
            assert_eq!(status.state, MemberState::Error);
            assert_eq!(status.hold, None);
            assert_eq!(
                status.error.map(|error| (error.kind, error.message)),
                Some((kind, message))
            );
            assert!(
                !effects
                    .iter()
                    .any(|effect| matches!(effect, Effect::Claim(_) | Effect::WakeAt { .. })),
                "{effects:?}"
            );
            // The end of the turn counts nothing, and a new message waits.
            assert_eq!(
                run(&mut m, completed("t1", StopReason::Failed, vec![input(1)])),
                vec![]
            );
            assert_eq!(run(&mut m, Input::Wake), vec![]);
            assert_eq!(run(&mut m, Input::Timer), vec![]);
            assert_eq!(m.state(), MemberState::Error);
            // Retry launches the session again, with a new check.
            let effects = run(&mut m, Input::Retry);
            assert!(
                effects.contains(&Effect::Resume(session("s0"))),
                "{effects:?}"
            );
        }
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
        for round in 1..=MAX_RESTARTS_WITHOUT_PROGRESS {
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
        // The next exit with no progress ends the loop.
        let effects = run(&mut m, exited());
        assert_eq!(error_status(&effects, 0), MemberErrorKind::ProcessExited);
        assert_eq!(effects[1..], [Effect::DropDriver]);
        assert_eq!(
            m.status().error.map(|error| error.message),
            Some(
                "the agent process exited with code 1; \
                 after 3 automatic restarts the agent finished no message"
                    .to_owned()
            )
        );
    }

    #[test]
    fn a_completed_delivery_turn_resets_the_restart_count() {
        let mut m = idle_resumed();
        for next in 1..=(MAX_RESTARTS_WITHOUT_PROGRESS * 2) {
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
        for round in 0..MAX_RESTARTS_WITHOUT_PROGRESS {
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
        // The user sees the reason (review of #130, P2-2): the message is for
        // the UI, not a log.
        assert_eq!(
            m.status().error.map(|error| error.message),
            Some(
                "the agent process exited, and the automatic restart failed: \
                 protocol error: broken pipe"
                    .to_owned()
            )
        );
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
                    process_preset: None,
                    state: MemberState::Error,
                    error: Some(MemberError {
                        kind: MemberErrorKind::LoginNeeded,
                        message: "Not logged in".to_owned()
                    }),
                    route: Some(ROUTE),
                    hold: None,
                    context: None,
                    queued: None,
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
                    name: "P".to_owned(),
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
                    Effect::SetStatus(MemberStatus {
                        process_preset: test_process_preset(MemberState::Starting),
                        ..MemberStatus::new(MemberState::Starting)
                    }),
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
            vec![end_session("s0"), Effect::DropDriver, Effect::Start]
        );
        assert_eq!(m.state(), MemberState::Starting);
        assert_eq!(m.open_session(), None);
        // The new session is a new member session: first turn, then idle.
        run(&mut m, Input::Started(Ok(session("s1"))));
        assert_eq!(
            run(&mut m, ready("s1")),
            vec![Effect::PromptFirstTurn(input(1), FirstTurnKind::Plain)]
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
                    route: ROUTE,
                    origin: crate::model::SessionOrigin::Started,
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
            vec![end_session("s0"), Effect::DropDriver, Effect::Start]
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

    #[test]
    fn a_loop_of_completed_first_turns_and_unknown_sessions_ends() {
        // P2-1 of review 2: each round completes a first turn (one model
        // turn), then the process exits and the session is unknown. A first
        // turn is not progress, so the count of restarts ends the loop.
        for stop in [StopReason::Completed, StopReason::Failed] {
            let mut m = Machine::new(None, counter());
            run(&mut m, Input::Begin);
            let mut starts = 1;
            let mut ended_in_error = false;
            for round in 0..50 {
                let session_id = format!("s{round}");
                run(&mut m, Input::Started(Ok(session(&session_id))));
                let effects = run(&mut m, ready(&session_id));
                let Some(Effect::PromptFirstTurn(first, _)) = effects.last().cloned() else {
                    panic!("no first turn: {effects:?}");
                };
                let turn_id = format!("t{round}");
                run(&mut m, Input::Prompted(first.clone(), Ok(turn(&turn_id))));
                run(&mut m, started(&turn_id));
                let effects = run(&mut m, completed(&turn_id, stop, vec![first]));
                let Some(Effect::Claim(claim)) = effects.last().cloned() else {
                    panic!("no claim: {effects:?}");
                };
                run(&mut m, Input::Claimed(claim, None));
                run(&mut m, exited());
                if m.state() == MemberState::Error {
                    ended_in_error = true;
                    break;
                }
                let effects = run(
                    &mut m,
                    Input::Resumed(Err(DriverError::UnknownSession(session_id))),
                );
                assert_eq!(effects.last(), Some(&Effect::Start));
                starts += 1;
            }
            assert!(ended_in_error, "{stop:?}: {m:?}");
            assert_eq!(starts, 1 + MAX_RESTARTS_WITHOUT_PROGRESS, "{stop:?}");
        }
    }

    #[test]
    fn a_failed_delivery_turn_is_not_progress() {
        let mut m = idle_resumed();
        let mut claim = input(1);
        for round in 0..MAX_RESTARTS_WITHOUT_PROGRESS {
            let turn_id = format!("t{round}");
            run_turn(&mut m, claim.clone(), &turn_id);
            let effects = run(&mut m, completed(&turn_id, StopReason::Failed, vec![claim]));
            let Some(Effect::Claim(next)) = effects.last().cloned() else {
                panic!("no claim: {effects:?}");
            };
            run(&mut m, exited());
            run(&mut m, Input::Resumed(Ok(())));
            run(&mut m, ready("s0"));
            claim = next;
        }
        run(&mut m, Input::Claimed(claim, None));
        let effects = run(&mut m, exited());
        assert_eq!(error_status(&effects, 0), MemberErrorKind::ProcessExited);
    }

    #[test]
    fn retry_gives_the_restarts_back() {
        // P3-2 of review 2: a mutation "Retry does not reset the count" lived.
        let mut m = idle_resumed();
        run(&mut m, Input::Claimed(input(1), None));
        for _ in 0..MAX_RESTARTS_WITHOUT_PROGRESS {
            run(&mut m, exited());
            run(&mut m, Input::Resumed(Ok(())));
            let effects = run(&mut m, ready("s0"));
            let Some(Effect::Claim(claim)) = effects.last().cloned() else {
                panic!("no claim: {effects:?}");
            };
            run(&mut m, Input::Claimed(claim, None));
        }
        run(&mut m, exited());
        assert_eq!(m.state(), MemberState::Error);
        run(&mut m, Input::Retry);
        run(&mut m, Input::Resumed(Ok(())));
        let effects = run(&mut m, ready("s0"));
        let Some(Effect::Claim(claim)) = effects.last().cloned() else {
            panic!("no claim: {effects:?}");
        };
        run(&mut m, Input::Claimed(claim, None));
        let effects = run(&mut m, exited());
        assert_eq!(effects.last(), Some(&Effect::Resume(session("s0"))));
    }

    #[test]
    fn debug_of_effects_and_inputs_holds_no_body() {
        let secret = "SECRET-BODY-TEXT";
        let mut hostile = batch();
        hostile.items[0].body = secret.to_owned();
        let events = [
            DriverEvent::TextDelta {
                text: secret.to_owned(),
            },
            DriverEvent::ToolCall {
                id: "c".to_owned(),
                name: "Bash".to_owned(),
                input: serde_json::json!({ "command": secret }),
            },
            DriverEvent::ToolResult {
                id: "c".to_owned(),
                ok: true,
                summary: secret.to_owned(),
            },
            DriverEvent::Error {
                message: secret.to_owned(),
                kind: ErrorKind::Other,
                recoverable: true,
            },
            DriverEvent::PermissionRequest(Box::new(crate::drivers::PermissionRequest {
                id: crate::model::PermissionId::from("p"),
                tool: "Bash".to_owned(),
                input: serde_json::json!({ "command": secret }),
                key: String::new(),
                note: None,
                shell: None,
            })),
        ];
        let mut texts = vec![
            format!(
                "{:?}",
                Effect::Prompt(input(1), hostile.clone(), TurnExtras::default())
            ),
            format!("{:?}", Input::Claimed(input(1), Some(hostile.clone()))),
            format!(
                "{:?}",
                Input::EffectFailed(Effect::Prompt(
                    input(1),
                    hostile.clone(),
                    TurnExtras::default()
                ))
            ),
        ];
        for event in events {
            texts.push(format!("{:?}", Input::Driver(event.clone())));
            texts.push(format!(
                "{:?}",
                Effect::Transcript(TranscriptItem {
                    turn: turn("t1"),
                    event
                })
            ));
        }
        for text in &texts {
            assert!(!text.contains(secret), "{text}");
        }
        // The IDs stay, so that a log is still useful.
        assert!(
            texts[0].contains("in-1") && texts[0].contains("seqs: [1]"),
            "{}",
            texts[0]
        );
        assert!(
            texts[4].contains("Transcript") && texts[4].contains("t1"),
            "{}",
            texts[4]
        );
    }

    #[test]
    fn a_late_end_session_cannot_end_the_row_of_a_newer_session() {
        // Found by the stricter liveness property (issue #127): `EndSession`
        // fails, a new session opens, then the `EndSession` comes back. Issue
        // #306: the end names the row of `s0`, so the machine only sends it
        // again; the row of `s1` stays open.
        let mut m = Machine::new(Some(session("s0")), counter());
        run(&mut m, Input::Begin);
        assert_eq!(
            run(
                &mut m,
                Input::Resumed(Err(DriverError::UnknownSession("s0".to_owned())))
            ),
            vec![end_session("s0"), Effect::DropDriver, Effect::Start]
        );
        run(&mut m, Input::Started(Ok(session("s1"))));
        run(&mut m, ready("s1"));
        run(&mut m, Input::Prompted(input(1), Ok(turn("t1"))));
        let effects = run(&mut m, started("t1"));
        assert_eq!(
            effects[0],
            Effect::OpenSession {
                vendor: session("s1"),
                route: ROUTE,
                origin: crate::model::SessionOrigin::Started,
            }
        );
        assert_eq!(
            run(&mut m, Input::EffectFailed(end_session("s0"))),
            vec![end_session("s0")]
        );
        assert_eq!(m.open_session(), Some(&session("s1")));
    }

    #[test]
    fn an_interrupted_delivery_turn_is_progress() {
        // P3-1 of the review of #123: an exit after each delivery turn that
        // ends `Interrupted` never gives `error`.
        let mut m = idle_resumed();
        let mut claim = input(1);
        for round in 0..(MAX_RESTARTS_WITHOUT_PROGRESS * 4) {
            let turn_id = format!("t{round}");
            run_turn(&mut m, claim.clone(), &turn_id);
            let effects = run(
                &mut m,
                completed(&turn_id, StopReason::Interrupted, vec![claim]),
            );
            let Some(Effect::Claim(next)) = effects.last().cloned() else {
                panic!("no claim: {effects:?}");
            };
            let effects = run(&mut m, exited());
            assert_eq!(
                effects.last(),
                Some(&Effect::Resume(session("s0"))),
                "round {round}"
            );
            run(&mut m, Input::Resumed(Ok(())));
            run(&mut m, ready("s0"));
            claim = next;
        }
        assert_eq!(m.state(), MemberState::Idle);
        assert_eq!(MAX_RESTARTS_WITHOUT_TURN, MAX_RESTARTS_WITHOUT_PROGRESS);
    }

    // ---- M5: a stop of the app and a helper agent (`docs/design-m5.md`, section 18) ----

    fn stopped_by_app() -> Input {
        Input::Driver(DriverEvent::StoppedByApp)
    }

    /// The text of section 18 with no provider name.
    const HELPER_TEXT: &str = "A helper agent started although the app turned them off.";

    fn helper_event() -> DriverEvent {
        DriverEvent::Error {
            message: HELPER_TEXT.to_owned(),
            kind: ErrorKind::HelperAgentStarted,
            recoverable: false,
        }
    }

    /// A member that restarts (after an exit or a stop of the app) gets back
    /// to `idle`, and its claim comes back empty.
    fn back_to_quiet_idle(m: &mut Machine) {
        assert_eq!(run(m, Input::Resumed(Ok(()))), vec![]);
        let effects = run(m, ready("s0"));
        assert_eq!(m.state(), MemberState::Idle, "{effects:?}");
        let Some(Effect::Claim(claim)) = effects.last().cloned() else {
            panic!("no claim: {effects:?}");
        };
        run(m, Input::Claimed(claim, None));
    }

    /// An idle member with no open claim.
    fn quiet_resumed() -> Machine {
        let mut m = idle_resumed();
        run(&mut m, Input::Claimed(input(1), None));
        m
    }

    fn has_error(effects: &[Effect]) -> bool {
        effects.iter().any(|effect| {
            matches!(
                effect,
                Effect::SetStatus(MemberStatus {
                    state: MemberState::Error,
                    ..
                })
            )
        })
    }

    /// Section 18, the second row: the member whose thread started a helper
    /// agent. Its inputs return with no attempt, it goes to `error`
    /// (`Other`) with the text of the driver, and it starts nothing until
    /// Retry. No `Exited` follows the event.
    #[test]
    fn a_helper_agent_of_this_member_gives_error_and_returns_the_inputs_with_no_attempt() {
        let mut m = running_resumed();
        let event = helper_event();
        let effects = run(&mut m, Input::Driver(event.clone()));
        assert_eq!(
            effects[0],
            Effect::Transcript(TranscriptItem {
                turn: turn("t1"),
                event
            })
        );
        assert!(
            effects.contains(&Effect::FinishInputs {
                inputs: vec![input(1)],
                turn: Some(turn("t1")),
                outcome: retry(false)
            }),
            "{effects:?}"
        );
        assert!(effects.contains(&Effect::EndTurn {
            turn: turn("t1"),
            stop: StopReason::Failed
        }));
        let index = effects
            .iter()
            .position(|effect| matches!(effect, Effect::SetStatus(_)))
            .unwrap();
        assert_eq!(error_status(&effects, index), MemberErrorKind::Other);
        assert!(effects.contains(&Effect::DropDriver), "{effects:?}");
        assert!(
            !effects.iter().any(|effect| matches!(
                effect,
                Effect::Start | Effect::Resume(_) | Effect::Claim(_) | Effect::WakeAt { .. }
            )),
            "{effects:?}"
        );
        assert_eq!(
            m.status().error.map(|error| (error.kind, error.message)),
            Some((MemberErrorKind::Other, HELPER_TEXT.to_owned()))
        );
        // The driver is dropped: a late end of the turn counts nothing, and
        // a new message waits for Retry.
        assert_eq!(
            run(&mut m, completed("t1", StopReason::Failed, vec![input(1)])),
            vec![]
        );
        assert_eq!(run(&mut m, Input::Wake), vec![]);
        assert_eq!(run(&mut m, Input::Timer), vec![]);
        assert_eq!(m.state(), MemberState::Error);
        // Retry resumes the same session.
        let effects = run(&mut m, Input::Retry);
        assert!(
            effects.contains(&Effect::Resume(session("s0"))),
            "{effects:?}"
        );
    }

    /// The other kinds of a driver error that is not recoverable keep the
    /// M1 rule: only the transcript (the M1 test
    /// `a_recoverable_or_other_error_event_changes_nothing`). Only the kind
    /// `HelperAgentStarted` stops the member.
    #[test]
    fn only_the_helper_kind_of_an_error_stops_the_member() {
        let mut m = running_resumed();
        let effects = run(
            &mut m,
            Input::Driver(DriverEvent::Error {
                message: HELPER_TEXT.to_owned(),
                kind: ErrorKind::Other,
                recoverable: false,
            }),
        );
        assert!(matches!(effects.as_slice(), [Effect::Transcript(_)]));
        assert_eq!(m.state(), MemberState::Running);
    }

    /// Section 18: a stop of the app uses no automatic restart. After more
    /// stops than the bound, each of the next
    /// `MAX_RESTARTS_WITHOUT_PROGRESS` exits still restarts, and only the
    /// exit after them gives `error`.
    #[test]
    fn stops_of_the_app_leave_each_automatic_restart_for_the_exits() {
        let mut m = quiet_resumed();
        for round in 0..=MAX_RESTARTS_WITHOUT_PROGRESS + 1 {
            let effects = run(&mut m, stopped_by_app());
            assert_eq!(
                effects.last(),
                Some(&Effect::Resume(session("s0"))),
                "stop {round}"
            );
            assert!(!has_error(&effects), "stop {round}: {effects:?}");
            back_to_quiet_idle(&mut m);
        }
        for round in 1..=MAX_RESTARTS_WITHOUT_PROGRESS {
            let effects = run(&mut m, exited());
            assert_eq!(
                effects.last(),
                Some(&Effect::Resume(session("s0"))),
                "exit {round}"
            );
            back_to_quiet_idle(&mut m);
        }
        let effects = run(&mut m, exited());
        assert_eq!(error_status(&effects, 0), MemberErrorKind::ProcessExited);
        assert_eq!(
            m.status().error.map(|error| error.message),
            Some(
                "the agent process exited with code 1; \
                 after 3 automatic restarts the agent finished no message"
                    .to_owned()
            )
        );
    }

    /// Section 18: a stop of the app during an automatic restart keeps it
    /// one automatic restart. The count does not grow, and the restart is
    /// still not complete: an exit before `idle` gives `error`.
    #[test]
    fn a_stop_of_the_app_during_an_automatic_restart_keeps_it_one_restart() {
        // The count: one restart is used, so two more exits restart.
        let mut m = quiet_resumed();
        let effects = run(&mut m, exited());
        assert_eq!(effects.last(), Some(&Effect::Resume(session("s0"))));
        // The app stops the new process while the call of the restart runs:
        // the rule runs at the result of the call.
        assert!(run(&mut m, stopped_by_app()).is_empty());
        let effects = run(&mut m, Input::Resumed(Ok(())));
        assert_eq!(effects.last(), Some(&Effect::Resume(session("s0"))));
        assert!(!has_error(&effects));
        back_to_quiet_idle(&mut m);
        for round in 2..=MAX_RESTARTS_WITHOUT_PROGRESS {
            let effects = run(&mut m, exited());
            assert_eq!(
                effects.last(),
                Some(&Effect::Resume(session("s0"))),
                "exit {round}"
            );
            back_to_quiet_idle(&mut m);
        }
        let effects = run(&mut m, exited());
        assert_eq!(error_status(&effects, 0), MemberErrorKind::ProcessExited);

        // The restart is still not complete.
        let mut m = quiet_resumed();
        run(&mut m, exited());
        run(&mut m, Input::Resumed(Ok(())));
        let effects = run(&mut m, stopped_by_app());
        assert_eq!(effects.last(), Some(&Effect::Resume(session("s0"))));
        run(&mut m, Input::Resumed(Ok(())));
        let effects = run(&mut m, exited());
        assert_eq!(error_status(&effects, 0), MemberErrorKind::ProcessExited);
        assert_eq!(
            m.status().error.map(|error| error.message),
            Some(
                "the agent process exited with code 1 before the automatic restart was complete"
                    .to_owned()
            )
        );
    }

    /// Section 18: the start after a stop of the app is a normal start. An
    /// exit before it is complete is a first automatic restart, not `error`.
    #[test]
    fn an_exit_after_a_stop_of_the_app_is_a_first_automatic_restart() {
        let mut m = quiet_resumed();
        let effects = run(&mut m, stopped_by_app());
        assert_eq!(effects.last(), Some(&Effect::Resume(session("s0"))));
        run(&mut m, Input::Resumed(Ok(())));
        let effects = run(&mut m, exited());
        assert!(!has_error(&effects), "{effects:?}");
        assert_eq!(effects.last(), Some(&Effect::Resume(session("s0"))));
        back_to_quiet_idle(&mut m);
        for round in 2..=MAX_RESTARTS_WITHOUT_PROGRESS {
            let effects = run(&mut m, exited());
            assert_eq!(
                effects.last(),
                Some(&Effect::Resume(session("s0"))),
                "exit {round}"
            );
            back_to_quiet_idle(&mut m);
        }
        let effects = run(&mut m, exited());
        assert_eq!(error_status(&effects, 0), MemberErrorKind::ProcessExited);
    }

    /// A driver that sends `StoppedByApp` at each start: the bound
    /// `MAX_APP_STOPS_WITHOUT_PROGRESS` ends the loop in `error` (`Other`).
    /// Retry and a completed delivery turn reset the count.
    #[test]
    fn stops_of_the_app_with_no_progress_end_in_error_at_their_bound() {
        let mut m = quiet_resumed();
        for round in 0..MAX_APP_STOPS_WITHOUT_PROGRESS {
            let effects = run(&mut m, stopped_by_app());
            assert_eq!(
                effects.last(),
                Some(&Effect::Resume(session("s0"))),
                "stop {round}"
            );
            run(&mut m, Input::Resumed(Ok(())));
        }
        let effects = run(&mut m, stopped_by_app());
        let index = effects
            .iter()
            .position(|effect| matches!(effect, Effect::SetStatus(_)))
            .unwrap();
        assert_eq!(error_status(&effects, index), MemberErrorKind::Other);
        assert!(!effects.iter().any(|e| matches!(e, Effect::Resume(_))));
        assert_eq!(
            m.status().error.map(|error| error.message),
            Some(format!(
                "the app stopped the agent process {} times, and the agent finished no message \
                 in this time",
                MAX_APP_STOPS_WITHOUT_PROGRESS + 1
            ))
        );
        // Retry resets the count.
        let effects = run(&mut m, Input::Retry);
        assert!(effects.contains(&Effect::Resume(session("s0"))));
        back_to_quiet_idle(&mut m);
        for round in 0..MAX_APP_STOPS_WITHOUT_PROGRESS {
            let effects = run(&mut m, stopped_by_app());
            assert!(!has_error(&effects), "stop {round} after Retry");
            back_to_quiet_idle(&mut m);
        }
        // A completed delivery turn resets the count.
        let mut m = idle_resumed();
        let mut claim = input(1);
        for round in 0..(MAX_APP_STOPS_WITHOUT_PROGRESS * 2) {
            run_turn(&mut m, claim.clone(), &format!("t{round}"));
            let effects = run(
                &mut m,
                completed(
                    &format!("t{round}"),
                    StopReason::Completed,
                    vec![claim.clone()],
                ),
            );
            let Some(Effect::Claim(next)) = effects.last().cloned() else {
                panic!("no claim: {effects:?}");
            };
            run(&mut m, Input::Claimed(next, None));
            let effects = run(&mut m, stopped_by_app());
            assert!(!has_error(&effects), "stop {round} after a turn");
            assert_eq!(run(&mut m, Input::Resumed(Ok(()))), vec![]);
            let effects = run(&mut m, ready("s0"));
            let Some(Effect::Claim(next)) = effects.last().cloned() else {
                panic!("no claim: {effects:?}");
            };
            claim = next;
        }
    }

    /// Section 18 with section 8.6 of `docs/design-m3.md`: a stop of the app
    /// in the handoff request turn fails the restart with handoff with a room
    /// event, as an exit does. The member keeps its session and resumes it.
    /// The turn row ends `Interrupted`, and no delivery returns.
    #[test]
    fn a_stop_of_the_app_in_the_handoff_turn_fails_the_restart_with_a_room_event() {
        let mut m = quiet_resumed();
        let effects = run(
            &mut m,
            Input::Context {
                request: ContextRequest::Restart,
                trigger: ContextTrigger::Human,
            },
        );
        let Some(handoff) = effects.iter().find_map(|effect| match effect {
            Effect::PromptHandoff(input) => Some(input.clone()),
            _ => None,
        }) else {
            panic!("no handoff turn: {effects:?}");
        };
        run(&mut m, Input::Prompted(handoff, Ok(turn("h1"))));
        run(&mut m, started("h1"));
        let effects = run(&mut m, stopped_by_app());
        assert!(
            effects.contains(&Effect::RoomEvent(RoomEventKind::RestartFailed {
                member: MemberId::from("")
            })),
            "{effects:?}"
        );
        assert!(effects.contains(&Effect::EndTurn {
            turn: turn("h1"),
            stop: StopReason::Interrupted
        }));
        assert!(
            !effects
                .iter()
                .any(|effect| matches!(effect, Effect::FinishInputs { .. }))
        );
        assert_eq!(effects.last(), Some(&Effect::Resume(session("s0"))));
        assert!(!has_error(&effects));
    }

    /// Issue #127: no text from a driver, a provider, the hub or a user gets
    /// into a `Debug` output or a `Log` text, at any level.
    mod secrets {
        use super::*;
        use crate::hub::{RosterEntry, TurnItem};
        use crate::model::{CredentialState, PermissionId, Route};
        use crate::process::ProcessError;

        /// A member token is 32 random bytes as 64 hex characters (design 5.1).
        const HEX_TOKEN: &str = "0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef";

        /// Each form of a secret, with the text that must not appear: a bus
        /// URL with a token (PRD 9, PRD 12), a bare token in lower and upper
        /// case, a token at the end of a name and in the middle of a name
        /// (so that the check covers each run, not only the last one), a turn
        /// marker, and an ID over the length limit of `SafeId`.
        fn secret_forms() -> Vec<(String, String)> {
            let upper = HEX_TOKEN.to_uppercase();
            let marker = "a1b2c3d4".repeat(4);
            let long = "id-".repeat(43);
            assert_eq!(long.len(), SAFE_ID_MAX_BYTES + 1);
            vec![
                (
                    "http://127.0.0.1:1/mcp/SECRET".to_owned(),
                    "SECRET".to_owned(),
                ),
                (HEX_TOKEN.to_owned(), HEX_TOKEN.to_owned()),
                (upper.clone(), upper),
                (format!("mcp__room__{HEX_TOKEN}"), HEX_TOKEN.to_owned()),
                (
                    format!("mcp__room__{HEX_TOKEN}__send"),
                    HEX_TOKEN.to_owned(),
                ),
                (marker.clone(), marker),
                (long.clone(), long),
            ]
        }

        /// A `&'static str` for `Unsupported` and `NotImplemented`.
        fn leak(text: &str) -> &'static str {
            Box::leak(text.to_owned().into_boxed_str())
        }

        fn driver_errors(token: &str) -> Vec<DriverError> {
            vec![
                DriverError::Unsupported(leak(token)),
                DriverError::LoginNeeded(token.to_owned()),
                DriverError::StartCheck {
                    check: StartCheck::BusConnection,
                    message: token.to_owned(),
                },
                DriverError::InvalidConfig(token.to_owned()),
                DriverError::NoSession,
                DriverError::UnknownSession(token.to_owned()),
                DriverError::TurnRunning,
                DriverError::Protocol(token.to_owned()),
                DriverError::Timeout(std::time::Duration::from_secs(60)),
                DriverError::Exited { code: Some(1) },
                DriverError::Process(ProcessError::Spawn {
                    program: token.to_owned(),
                    source: std::io::Error::other(token),
                }),
                DriverError::Process(ProcessError::Io(std::io::Error::other(token))),
                DriverError::Process(ProcessError::NotImplemented(leak(token))),
                DriverError::Process(ProcessError::WorkingDirectory {
                    folder: token.to_owned(),
                    problem: crate::process::DirectoryProblem::Missing,
                }),
            ]
        }

        fn provider_errors(token: &str) -> Vec<ProviderError> {
            let provider = ProviderId::from(token);
            vec![
                ProviderError::UnknownProvider(provider.clone()),
                ProviderError::NotFound {
                    provider: provider.clone(),
                },
                ProviderError::ConfiguredPathMissing {
                    provider: provider.clone(),
                    path: token.into(),
                },
                ProviderError::MissingFlags {
                    provider: provider.clone(),
                    flags: vec![token.to_owned()],
                },
                ProviderError::LoginNeeded {
                    provider: provider.clone(),
                    name: token.to_owned(),
                    login_command: token.to_owned(),
                },
                ProviderError::NoSubscription {
                    provider,
                    name: token.to_owned(),
                    login_command: token.to_owned(),
                    credential: CredentialState::ApiKey,
                },
            ]
        }

        fn events(token: &str) -> Vec<DriverEvent> {
            let json = serde_json::json!({ "url": token });
            vec![
                DriverEvent::SessionReady {
                    session_id: SessionId::from(token),
                    route: Route::Subscription,
                },
                DriverEvent::TurnStarted {
                    turn_id: TurnId::from(token),
                },
                DriverEvent::TextDelta {
                    text: token.to_owned(),
                },
                DriverEvent::ToolCall {
                    id: token.to_owned(),
                    name: token.to_owned(),
                    input: json.clone(),
                },
                DriverEvent::ToolResult {
                    id: token.to_owned(),
                    ok: false,
                    summary: token.to_owned(),
                },
                DriverEvent::PermissionRequest(Box::new(crate::drivers::PermissionRequest {
                    id: PermissionId::from(token),
                    tool: token.to_owned(),
                    input: json,
                    key: String::new(),
                    note: None,
                    shell: None,
                })),
                DriverEvent::PermissionClosed {
                    id: PermissionId::from(token),
                },
                DriverEvent::TurnCompleted {
                    turn_id: TurnId::from(token),
                    stop: StopReason::Failed,
                    inputs: vec![InputId::from(token)],
                },
                DriverEvent::Error {
                    message: token.to_owned(),
                    kind: ErrorKind::LoginNeeded,
                    recoverable: false,
                },
                DriverEvent::Error {
                    message: token.to_owned(),
                    kind: ErrorKind::Other,
                    recoverable: true,
                },
            ]
        }

        fn secret_batch(token: &str) -> TurnBatch {
            TurnBatch {
                room_name: token.to_owned(),
                recipient_name: token.to_owned(),
                items: vec![TurnItem {
                    seq: 1,
                    from_name: token.to_owned(),
                    from_kind: MemberKind::Agent,
                    kind: MessageKind::Task,
                    reply_to: None,
                    body: token.to_owned(),
                    routing: Default::default(),
                }],
                roster: Some(vec![RosterEntry {
                    about: None,
                    name: token.to_owned(),
                    role: token.to_owned(),
                    kind: MemberKind::Agent,
                    is_moderator: false,
                    prompt: None,
                }]),
                brief: None,
                needs_routing: 0,
                you: None,
            }
        }

        fn effects(token: &str) -> Vec<Effect> {
            let id = InputId::from(token);
            let turn_id = TurnId::from(token);
            let mut list = vec![
                Effect::Resume(SessionId::from(token)),
                Effect::PromptFirstTurn(id.clone(), FirstTurnKind::Plain),
                Effect::Claim(id.clone()),
                Effect::Prompt(id.clone(), secret_batch(token), TurnExtras::default()),
                Effect::FinishInputs {
                    inputs: vec![id.clone()],
                    turn: Some(turn_id.clone()),
                    outcome: InputOutcome::Done,
                },
                Effect::SetStatus(MemberStatus {
                    process_preset: None,
                    state: MemberState::Error,
                    error: Some(MemberError {
                        kind: MemberErrorKind::LoginNeeded,
                        message: token.to_owned(),
                    }),
                    route: Some(Route::Subscription),
                    hold: None,
                    context: None,
                    queued: None,
                }),
                Effect::OpenSession {
                    vendor: SessionId::from(token),
                    route: Route::Subscription,
                    origin: crate::model::SessionOrigin::Started,
                },
                Effect::BeginTurn {
                    turn: turn_id.clone(),
                    input: Some(id),
                },
                Effect::EndTurn {
                    turn: turn_id.clone(),
                    stop: StopReason::Failed,
                },
                Effect::MemberWarning(token.to_owned()),
            ];
            for event in events(token) {
                list.push(Effect::Transcript(TranscriptItem {
                    turn: turn_id.clone(),
                    event,
                }));
            }
            list
        }

        fn inputs(token: &str) -> Vec<Input> {
            let id = InputId::from(token);
            let mut list = vec![
                Input::Started(Ok(SessionId::from(token))),
                Input::Prompted(id.clone(), Ok(TurnId::from(token))),
                Input::Claimed(id, Some(secret_batch(token))),
            ];
            for error in provider_errors(token) {
                list.push(Input::ProviderFailed(error));
            }
            for error in driver_errors(token) {
                list.push(Input::Started(Err(error)));
            }
            for error in driver_errors(token) {
                list.push(Input::Resumed(Err(error)));
            }
            for error in driver_errors(token) {
                list.push(Input::Prompted(InputId::from(token), Err(error)));
            }
            for event in events(token) {
                list.push(Input::Driver(event));
            }
            for effect in effects(token) {
                list.push(Input::EffectFailed(effect));
            }
            list
        }

        /// Runs the inputs with the secret texts through machines in each
        /// state where they make a `Log` text, and returns each effect.
        fn effects_of_runs(token: &str) -> Vec<Effect> {
            let mut all = Vec::new();
            // Each error of `start`, as the first start and after an exit.
            for error in driver_errors(token) {
                let mut m = Machine::new(None, counter());
                all.extend(step(&mut m, Input::Begin));
                all.extend(step(&mut m, Input::Started(Err(error))));
            }
            for (n, error) in driver_errors(token).into_iter().enumerate() {
                let mut m = running_resumed();
                all.extend(step(&mut m, exited()));
                all.extend(step(&mut m, Input::Resumed(Err(error))));
                // A prompt that fails after its turn ended.
                let mut m = idle_resumed();
                all.extend(step(&mut m, Input::Claimed(input(1), Some(batch()))));
                let turn_id = format!("t{n}");
                all.extend(step(&mut m, started(&turn_id)));
                all.extend(step(
                    &mut m,
                    completed(&turn_id, StopReason::Completed, vec![input(1)]),
                ));
                all.extend(step(
                    &mut m,
                    Input::Prompted(input(1), Err(error_copy(token, n))),
                ));
                // A prompt that fails in its turn.
                let mut m = idle_resumed();
                all.extend(step(&mut m, Input::Claimed(input(1), Some(batch()))));
                all.extend(step(
                    &mut m,
                    Input::Prompted(input(1), Err(error_copy(token, n))),
                ));
            }
            for error in provider_errors(token) {
                let mut m = Machine::new(None, counter());
                all.extend(step(&mut m, Input::Begin));
                all.extend(step(&mut m, Input::ProviderFailed(error)));
            }
            // Each event in a turn, and each event as a stray.
            for event in events(token) {
                let mut m = running_resumed();
                all.extend(step(&mut m, Input::Driver(event.clone())));
                let mut m = idle_resumed();
                all.extend(step(&mut m, Input::Driver(event)));
            }
            // A resume whose `SessionReady` names another session.
            let mut m = Machine::new(Some(session("s0")), counter());
            all.extend(step(&mut m, Input::Begin));
            all.extend(step(&mut m, Input::Resumed(Ok(()))));
            all.extend(step(
                &mut m,
                Input::Driver(DriverEvent::SessionReady {
                    session_id: SessionId::from(token),
                    route: Route::Subscription,
                }),
            ));
            // Stray results, claims and failures with secret IDs.
            let mut m = running_resumed();
            for input in inputs(token) {
                all.extend(step(&mut m, input));
            }
            let mut m = idle_resumed();
            all.extend(step(
                &mut m,
                Input::Claimed(InputId::from(token), Some(secret_batch(token))),
            ));
            all.extend(step(
                &mut m,
                Input::EffectFailed(Effect::Claim(InputId::from(token))),
            ));
            // The five `Log` texts with IDs (review of #130, P2-3).
            // "prompt returned the turn {}, but the turn {} started"
            let mut m = idle_resumed();
            all.extend(step(&mut m, Input::Claimed(input(1), Some(batch()))));
            all.extend(step(&mut m, started("t1")));
            all.extend(step(
                &mut m,
                Input::Prompted(input(1), Ok(TurnId::from(token))),
            ));
            // "TurnStarted {}, but prompt returned the turn {}"
            let mut m = idle_resumed();
            all.extend(step(&mut m, Input::Claimed(input(1), Some(batch()))));
            all.extend(step(
                &mut m,
                Input::Prompted(input(1), Ok(TurnId::from(token))),
            ));
            all.extend(step(&mut m, started("t1")));
            let mut m = idle_resumed();
            all.extend(step(&mut m, Input::Claimed(input(1), Some(batch()))));
            all.extend(step(&mut m, Input::Prompted(input(1), Ok(turn("t1")))));
            all.extend(step(
                &mut m,
                Input::Driver(DriverEvent::TurnStarted {
                    turn_id: TurnId::from(token),
                }),
            ));
            // "TurnCompleted for the turn {} came with no TurnStarted"
            let mut m = prompting_first_turn();
            all.extend(step(
                &mut m,
                Input::Prompted(input(1), Ok(TurnId::from(token))),
            ));
            all.extend(step(
                &mut m,
                Input::Driver(DriverEvent::TurnCompleted {
                    turn_id: TurnId::from(token),
                    stop: StopReason::Completed,
                    inputs: vec![],
                }),
            ));
            // "TurnCompleted for the turn {} does not list its input {}"
            let mut m = idle_resumed();
            all.extend(step(&mut m, Input::Claimed(input(1), Some(batch()))));
            all.extend(step(
                &mut m,
                Input::Prompted(input(1), Ok(TurnId::from(token))),
            ));
            all.extend(step(
                &mut m,
                Input::Driver(DriverEvent::TurnStarted {
                    turn_id: TurnId::from(token),
                }),
            ));
            all.extend(step(
                &mut m,
                Input::Driver(DriverEvent::TurnCompleted {
                    turn_id: TurnId::from(token),
                    stop: StopReason::Completed,
                    inputs: vec![],
                }),
            ));
            // "the claim {} failed; claim again", with input IDs that hold the
            // secret.
            let secret_id = token.to_owned();
            let mut m = Machine::new(
                Some(session("s0")),
                Box::new(move || InputId::from(secret_id.as_str())),
            );
            all.extend(step(&mut m, Input::Begin));
            all.extend(step(&mut m, Input::Resumed(Ok(()))));
            all.extend(step(&mut m, ready("s0")));
            all.extend(step(
                &mut m,
                Input::EffectFailed(Effect::Claim(InputId::from(token))),
            ));
            all
        }

        /// The error number `n` of `driver_errors`, again (`DriverError` has no
        /// `Clone`).
        fn error_copy(token: &str, n: usize) -> DriverError {
            driver_errors(token).remove(n)
        }

        /// The `Debug` texts of each input, effect and redacted value with
        /// the secret `token`.
        fn debug_texts(token: &str) -> Vec<String> {
            let mut texts: Vec<String> = inputs(token).iter().map(|i| format!("{i:?}")).collect();
            texts.extend(effects(token).iter().map(|e| format!("{e:?}")));
            texts.extend(
                events(token)
                    .iter()
                    .map(|e| format!("{:?}", RedactedEvent(e))),
            );
            texts.extend(
                driver_errors(token)
                    .iter()
                    .map(|e| format!("{:?} {}", RedactedDriverError(e), RedactedDriverError(e))),
            );
            texts.extend(
                provider_errors(token)
                    .iter()
                    .map(|e| format!("{:?}", RedactedProviderError(e))),
            );
            texts.push(format!("{} {:?}", SafeId(token), SafeId(token)));
            texts
        }

        #[test]
        fn debug_of_each_input_and_effect_holds_no_secret() {
            for (token, probe) in secret_forms() {
                for text in debug_texts(&token) {
                    assert!(!text.contains(&probe), "{token}: {text}");
                }
            }
            // The redacted forms keep what a log needs.
            let url = "http://127.0.0.1:1/mcp/SECRET";
            assert_eq!(
                format!(
                    "{:?}",
                    Input::Started(Err(DriverError::StartCheck {
                        check: StartCheck::BusConnection,
                        message: url.to_owned(),
                    }))
                ),
                "Started(Err(StartCheck { check: BusConnection, .. }))"
            );
            assert_eq!(
                format!(
                    "{:?}",
                    Input::Resumed(Err(DriverError::Protocol(url.to_owned())))
                ),
                "Resumed(Err(Protocol(..)))"
            );
            assert!(format!("{:?}", effects(url)[5]).contains("error: Some(LoginNeeded)"));
            assert_eq!(format!("{}", SafeId(url)), "<hidden 29 bytes>");
        }

        #[test]
        fn safe_id_shows_normal_ids_and_hides_each_secret_form() {
            for normal in [
                "t-1.a_b",
                "3f2b8c1e-9d4a-4f6b-8e2c-1a7b9c0d4e5f",
                "toolu_01A2B3C4D5E6F7G8H9J0K1L2",
                "call_8f3a9b2c4d5e6f70",
                "mcp__room__send",
                "mcp__some_server__a_long_tool_name_with_many_parts",
                "Bash",
                &"x".repeat(SAFE_ID_MAX_BYTES),
                &format!("{}g", "f".repeat(SECRET_HEX_RUN - 1)),
            ] {
                assert_eq!(format!("{}", SafeId(normal)), normal);
                assert_eq!(format!("{:?}", SafeId(normal)), format!("\"{normal}\""));
            }
            for (secret, _) in secret_forms() {
                assert_eq!(
                    format!("{}", SafeId(&secret)),
                    format!("<hidden {} bytes>", secret.len())
                );
            }
            assert_eq!(
                format!("{}", SafeId(&"f".repeat(SECRET_HEX_RUN))),
                format!("<hidden {SECRET_HEX_RUN} bytes>")
            );
        }

        #[test]
        fn no_log_text_and_no_machine_debug_holds_a_secret() {
            for (token, probe) in secret_forms() {
                let effects = effects_of_runs(&token);
                let logs = crate::logging::capture(tracing::Level::TRACE);
                let mut log_texts = 0;
                for effect in &effects {
                    if let Effect::Log(text) = effect {
                        log_texts += 1;
                        assert!(!text.contains(&probe), "{text}");
                        tracing::error!("{text}");
                    }
                    tracing::debug!("{effect:?}");
                }
                for input in inputs(&token) {
                    tracing::debug!("{input:?}");
                }
                let text = logs.text();
                assert!(log_texts > 30, "{log_texts} log texts");
                assert!(text.contains("is ignored"), "the capture sees the logs");
                assert!(text.contains("<hidden"), "a secret ID was hidden in a log");
                assert!(!text.contains(&probe), "{token}: {text}");
                // The machine itself, in a state with a secret error and IDs.
                let mut m = Machine::new(Some(SessionId::from(token.as_str())), counter());
                step(&mut m, Input::Begin);
                step(
                    &mut m,
                    Input::Resumed(Err(DriverError::LoginNeeded(token.clone()))),
                );
                assert_eq!(m.state(), MemberState::Error);
                assert!(!format!("{m:?}").contains(&probe), "{m:?}");
                // The user still gets the text of the error, in the status.
                assert!(m.status().error.is_some_and(|e| e.message.contains(&probe)));
            }
        }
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
            origin: crate::model::SessionOrigin::Started,
        };
        assert_eq!(run(&mut m, Input::EffectFailed(open.clone())), vec![open]);
        let old = Effect::OpenSession {
            vendor: session("s0"),
            route: ROUTE,
            origin: crate::model::SessionOrigin::Started,
        };
        assert_eq!(run(&mut m, Input::EffectFailed(old)), vec![]);
        // A failed `EndSession` is sent again as it is. It names its row, so
        // it never ends the row of the current session, and no reopen is
        // needed (issue #306).
        assert_eq!(
            run(&mut m, Input::EffectFailed(end_session("s0"))),
            vec![end_session("s0")]
        );
        let mut m = Machine::new(None, counter());
        run(&mut m, Input::Begin);
        assert_eq!(
            run(&mut m, Input::EffectFailed(end_session("s0"))),
            vec![end_session("s0")]
        );
    }

    #[test]
    fn a_failed_record_or_driver_effect_changes_nothing() {
        let mut m = running_resumed();
        let before = format!("{m:?}");
        for effect in [
            Effect::BeginTurn {
                turn: turn("t1"),
                input: Some(input(1)),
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
            Effect::Prompt(input(1), batch(), TurnExtras::default()),
            Effect::PromptFirstTurn(input(1), FirstTurnKind::Plain),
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
        // #279: a `Usage` also sends the meter in the status.
        let effects = run(&mut m, Input::Driver(usage.clone()));
        assert_eq!(
            effects[0],
            Effect::Transcript(TranscriptItem {
                turn: turn("t1"),
                event: usage
            })
        );
        let effects = step(
            &mut m,
            Input::Driver(DriverEvent::TextDelta {
                text: "late".to_owned(),
            }),
        );
        assert!(
            effects.iter().all(|e| matches!(e, Effect::Log(_))),
            "{effects:?}"
        );
        // #279: a compaction of the provider changes no state; its room
        // event and the reset of `seen` are in `context.rs`.
        step(
            &mut m,
            Input::Driver(DriverEvent::Compacted {
                cause: CompactionCause::Provider,
                before_tokens: None,
            }),
        );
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
                input: Some(input(1))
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
        // No `TurnStarted` came: the agent never got the input, so the exit
        // counts no attempt (issue #150).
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
                        outcome: retry(false)
                    },
                    Effect::SetStatus(status(MemberState::Starting)),
                    Effect::DropDriver,
                    Effect::Resume(session("s0"))
                ]
            );
        }
    }

    /// Issue #150: an exit counts an attempt only when the turn began.
    #[test]
    fn an_exit_counts_an_attempt_only_after_the_turn_began() {
        let restart = || {
            vec![
                Effect::SetStatus(status(MemberState::Starting)),
                Effect::DropDriver,
                Effect::Resume(session("s0")),
            ]
        };
        // The prompt returned, but the turn did not begin: no attempt.
        let mut m = idle_resumed();
        run(&mut m, Input::Claimed(input(1), Some(batch())));
        run(&mut m, Input::Prompted(input(1), Ok(turn("t1"))));
        let mut expected = vec![Effect::FinishInputs {
            inputs: vec![input(1)],
            turn: Some(turn("t1")),
            outcome: retry(false),
        }];
        expected.extend(restart());
        assert_eq!(run(&mut m, exited()), expected);

        // The driver refused the prompt with `Exited`: no attempt.
        let mut m = idle_resumed();
        run(&mut m, Input::Claimed(input(1), Some(batch())));
        let mut expected = vec![Effect::FinishInputs {
            inputs: vec![input(1)],
            turn: None,
            outcome: retry(false),
        }];
        expected.extend(restart());
        assert_eq!(
            run(
                &mut m,
                Input::Prompted(input(1), Err(DriverError::Exited { code: Some(1) }))
            ),
            expected
        );

        // The turn began: one attempt, also when `TurnStarted` came before
        // the result of `prompt`.
        for started_first in [false, true] {
            let mut m = idle_resumed();
            run(&mut m, Input::Claimed(input(1), Some(batch())));
            if started_first {
                run(&mut m, started("t1"));
                run(&mut m, Input::Prompted(input(1), Ok(turn("t1"))));
            } else {
                run(&mut m, Input::Prompted(input(1), Ok(turn("t1"))));
                run(&mut m, started("t1"));
            }
            let mut expected = vec![
                Effect::EndTurn {
                    turn: turn("t1"),
                    stop: StopReason::Failed,
                },
                Effect::FinishInputs {
                    inputs: vec![input(1)],
                    turn: Some(turn("t1")),
                    outcome: retry(true),
                },
            ];
            expected.extend(restart());
            assert_eq!(run(&mut m, exited()), expected, "{started_first}");
        }
    }

    /// A login error at the result of `prompt` wins over an exit that came
    /// during the call, also after `TurnStarted`: the member goes to `error`
    /// (`LoginNeeded`) with no restart, and no attempt counts (PRD 7.4). The
    /// case of the macOS CI run 47304514515.
    #[test]
    fn a_login_error_at_the_result_wins_over_an_exit_during_the_call() {
        let mut m = idle_resumed();
        run(&mut m, Input::Claimed(input(1), Some(batch())));
        run(&mut m, started("t1"));
        assert_eq!(run(&mut m, exited()), vec![]);
        let effects = run(
            &mut m,
            Input::Prompted(input(1), Err(DriverError::LoginNeeded("x".to_owned()))),
        );
        assert_eq!(
            effects[..2],
            [
                Effect::EndTurn {
                    turn: turn("t1"),
                    stop: StopReason::Failed,
                },
                Effect::FinishInputs {
                    inputs: vec![input(1)],
                    turn: Some(turn("t1")),
                    outcome: retry(false),
                },
            ]
        );
        assert_eq!(error_status(&effects, 2), MemberErrorKind::LoginNeeded);
        assert_eq!(effects[3..], [Effect::DropDriver]);
    }

    /// Issue #150: a driver that always exits before the turn begins costs
    /// no attempt, and the restart bound still ends the loop in `error`.
    #[test]
    fn a_driver_that_always_exits_before_the_turn_begins_ends_in_error() {
        let mut m = idle_resumed();
        let mut claim = input(1);
        let mut prompts = 0;
        loop {
            let effects = run(&mut m, Input::Claimed(claim.clone(), Some(batch())));
            let Some(Effect::Prompt(prompt, ..)) = effects.last().cloned() else {
                panic!("no prompt: {effects:?}");
            };
            prompts += 1;
            let effects = run(
                &mut m,
                Input::Prompted(prompt.clone(), Err(DriverError::Exited { code: Some(1) })),
            );
            assert_eq!(
                effects[0],
                Effect::FinishInputs {
                    inputs: vec![prompt],
                    turn: None,
                    outcome: retry(false),
                },
                "an exit before the turn counts no attempt"
            );
            if m.state() == MemberState::Error {
                assert_eq!(error_status(&effects, 1), MemberErrorKind::ProcessExited);
                break;
            }
            assert_eq!(effects.last(), Some(&Effect::Resume(session("s0"))));
            run(&mut m, Input::Resumed(Ok(())));
            let effects = run(&mut m, ready("s0"));
            let Some(Effect::Claim(next)) = effects.last().cloned() else {
                panic!("no claim: {effects:?}");
            };
            claim = next;
            assert!(
                prompts <= MAX_RESTARTS_WITHOUT_PROGRESS,
                "no end of the loop"
            );
        }
        assert_eq!(prompts, MAX_RESTARTS_WITHOUT_PROGRESS + 1);
    }

    /// Issue #161: `TurnRunning` from `prompt` returns the inputs with no
    /// attempt counted, drops the driver and restarts it, as an exit before
    /// the turn began does (issue #150). No `EndTurn`: no turn began.
    #[test]
    fn turn_running_from_prompt_restarts_with_no_attempt() {
        let mut m = idle_resumed();
        run(&mut m, Input::Claimed(input(1), Some(batch())));
        let effects = step(
            &mut m,
            Input::Prompted(input(1), Err(DriverError::TurnRunning)),
        );
        let logs: Vec<&Effect> = effects
            .iter()
            .filter(|effect| matches!(effect, Effect::Log(_)))
            .collect();
        let effects: Vec<Effect> = effects
            .iter()
            .filter(|effect| !matches!(effect, Effect::Log(_)))
            .cloned()
            .collect();
        assert_eq!(
            effects,
            vec![
                Effect::FinishInputs {
                    inputs: vec![input(1)],
                    turn: None,
                    outcome: retry(false),
                },
                Effect::SetStatus(status(MemberState::Starting)),
                Effect::DropDriver,
                Effect::Resume(session("s0")),
            ]
        );
        assert!(
            logs.iter()
                .any(|log| matches!(log, Effect::Log(text) if text.contains("TurnRunning"))),
            "{logs:?}"
        );
        // The restart completes, and the member claims again.
        run(&mut m, Input::Resumed(Ok(())));
        let effects = run(&mut m, ready("s0"));
        assert!(
            matches!(effects.last(), Some(Effect::Claim(_))),
            "{effects:?}"
        );
        assert_eq!(m.state(), MemberState::Idle);
    }

    /// Issue #161: an exit that came while the `prompt` call was pending wins
    /// over `TurnRunning`: the rule of the exit applies (no attempt, because
    /// no turn began).
    #[test]
    fn an_exit_during_the_call_wins_over_turn_running() {
        let mut m = idle_resumed();
        let effects = run(&mut m, Input::Claimed(input(1), Some(batch())));
        assert!(matches!(effects.last(), Some(Effect::Prompt(id, ..)) if *id == input(1)));
        assert_eq!(run(&mut m, exited()), vec![]);
        let effects = step(
            &mut m,
            Input::Prompted(input(1), Err(DriverError::TurnRunning)),
        );
        // The log names the exit, not `TurnRunning`.
        assert!(
            !effects
                .iter()
                .any(|effect| matches!(effect, Effect::Log(text) if text.contains("TurnRunning"))),
            "{effects:?}"
        );
        let effects: Vec<Effect> = effects
            .into_iter()
            .filter(|effect| !matches!(effect, Effect::Log(_)))
            .collect();
        assert_eq!(
            effects,
            vec![
                Effect::FinishInputs {
                    inputs: vec![input(1)],
                    turn: None,
                    outcome: retry(false),
                },
                Effect::SetStatus(status(MemberState::Starting)),
                Effect::DropDriver,
                Effect::Resume(session("s0")),
            ]
        );
    }

    /// Issue #161: a driver that always gives `TurnRunning` cannot loop for
    /// ever. Each `TurnRunning` uses one automatic restart, so the member goes
    /// to `error` after `MAX_RESTARTS_WITHOUT_PROGRESS` restarts, and no
    /// attempt counts. The kind is `Other`: no process stopped.
    #[test]
    fn a_driver_that_always_gives_turn_running_ends_in_error() {
        let mut m = idle_resumed();
        let mut claim = input(1);
        let mut prompts = 0;
        loop {
            let effects = run(&mut m, Input::Claimed(claim.clone(), Some(batch())));
            let Some(Effect::Prompt(prompt, ..)) = effects.last().cloned() else {
                panic!("no prompt: {effects:?}");
            };
            prompts += 1;
            let effects = run(
                &mut m,
                Input::Prompted(prompt.clone(), Err(DriverError::TurnRunning)),
            );
            assert_eq!(
                effects[0],
                Effect::FinishInputs {
                    inputs: vec![prompt],
                    turn: None,
                    outcome: retry(false),
                },
                "TurnRunning counts no attempt"
            );
            if m.state() == MemberState::Error {
                assert_eq!(error_status(&effects, 1), MemberErrorKind::Other);
                assert!(
                    m.status()
                        .error
                        .is_some_and(|error| error.message.contains(TURN_RUNNING_TEXT))
                );
                break;
            }
            assert_eq!(effects.last(), Some(&Effect::Resume(session("s0"))));
            run(&mut m, Input::Resumed(Ok(())));
            let effects = run(&mut m, ready("s0"));
            let Some(Effect::Claim(next)) = effects.last().cloned() else {
                panic!("no claim: {effects:?}");
            };
            claim = next;
            assert!(
                prompts <= MAX_RESTARTS_WITHOUT_PROGRESS,
                "no end of the loop"
            );
        }
        assert_eq!(prompts, MAX_RESTARTS_WITHOUT_PROGRESS + 1);
    }

    /// Issue #161: `TurnRunning` from `PromptFirstTurn` restarts like the
    /// first exit. When it comes while an automatic restart runs, the member
    /// goes to `error` (`Other`), as a second exit gives `error`.
    #[test]
    fn turn_running_from_the_first_turn_restarts_and_then_gives_error() {
        let mut m = Machine::new(None, counter());
        assert_eq!(run(&mut m, Input::Begin), vec![Effect::Start]);
        run(&mut m, ready("s1"));
        let effects = run(&mut m, Input::Started(Ok(session("s1"))));
        let Some(Effect::PromptFirstTurn(first, _)) = effects.last().cloned() else {
            panic!("no first turn: {effects:?}");
        };
        // No `FinishInputs`: a first turn has no deliveries. The state is
        // already `starting`, so no `SetStatus`.
        assert_eq!(
            run(
                &mut m,
                Input::Prompted(first, Err(DriverError::TurnRunning))
            ),
            vec![Effect::DropDriver, Effect::Start]
        );
        assert_eq!(m.state(), MemberState::Starting);
        // The automatic restart runs until `idle`. A second `TurnRunning` in
        // it gives `error`.
        run(&mut m, ready("s2"));
        let effects = run(&mut m, Input::Started(Ok(session("s2"))));
        let Some(Effect::PromptFirstTurn(first, _)) = effects.last().cloned() else {
            panic!("no first turn: {effects:?}");
        };
        let effects = run(
            &mut m,
            Input::Prompted(first, Err(DriverError::TurnRunning)),
        );
        assert_eq!(error_status(&effects, 0), MemberErrorKind::Other);
        assert_eq!(effects[1..], [Effect::DropDriver]);
        let message = m
            .status()
            .error
            .map(|error| error.message)
            .unwrap_or_default();
        assert!(message.starts_with(TURN_RUNNING_TEXT), "{message}");
        assert!(message.contains("during an automatic restart"), "{message}");
    }

    /// Issue #161 and #195: a stray `TurnStarted` during the call does not
    /// make `TurnRunning` count an attempt. A driver sends no `TurnStarted`
    /// for an input that it refuses (design 2.2), so the turn is a turn that
    /// the CLI started by itself. The input returns with no attempt, the
    /// driver stays, and the member is busy until the end of that turn. The
    /// end gives `idle` and a new claim, and no finish.
    #[test]
    fn turn_running_after_a_stray_turn_started_keeps_the_turn_of_the_cli() {
        let mut m = idle_resumed();
        run(&mut m, Input::Claimed(input(1), Some(batch())));
        run(&mut m, started("t9"));
        assert_eq!(
            run(
                &mut m,
                Input::Prompted(input(1), Err(DriverError::TurnRunning))
            ),
            vec![
                // Review round 1 of PR #199, P3-1: the row gets the trigger
                // `cli` and no prompt text.
                Effect::MarkCliTurn(turn("t9")),
                Effect::FinishInputs {
                    inputs: vec![input(1)],
                    turn: None,
                    outcome: retry(false),
                }
            ]
        );
        assert_eq!(m.state(), MemberState::Running);
        // The events of the turn go to its transcript.
        let text = DriverEvent::TextDelta {
            text: "late".to_owned(),
        };
        assert_eq!(
            run(&mut m, Input::Driver(text.clone())),
            vec![Effect::Transcript(TranscriptItem {
                turn: turn("t9"),
                event: text,
            })]
        );
        // A wake waits for the end of the turn.
        assert_quiet_on_wake(&mut m);
        assert_eq!(
            run(&mut m, completed("t9", StopReason::Completed, vec![])),
            vec![
                Effect::EndTurn {
                    turn: turn("t9"),
                    stop: StopReason::Completed,
                },
                Effect::SetStatus(status(MemberState::Idle)),
                Effect::Claim(input(2)),
            ]
        );
    }

    /// Issue #195, with an exit during the call: the turn of the CLI ends
    /// `Failed`, the input returns with no attempt, and the restart runs.
    #[test]
    fn turn_running_with_an_exit_during_the_call_counts_no_attempt() {
        let mut m = idle_resumed();
        run(&mut m, Input::Claimed(input(1), Some(batch())));
        run(&mut m, started("t9"));
        run(&mut m, exited());
        assert_eq!(
            run(
                &mut m,
                Input::Prompted(input(1), Err(DriverError::TurnRunning))
            ),
            vec![
                Effect::MarkCliTurn(turn("t9")),
                Effect::FinishInputs {
                    inputs: vec![input(1)],
                    turn: None,
                    outcome: retry(false),
                },
                Effect::EndTurn {
                    turn: turn("t9"),
                    stop: StopReason::Failed,
                },
                Effect::SetStatus(status(MemberState::Starting)),
                Effect::DropDriver,
                Effect::Resume(session("s0")),
            ]
        );
    }

    /// A `Wake` gives no effect.
    fn assert_quiet_on_wake(m: &mut Machine) {
        assert_eq!(run(m, Input::Wake), vec![]);
    }

    /// A resumed member in `idle` with no open claim: the claim `in-1` got an
    /// empty answer. The next claim is `in-2`.
    fn idle_at_rest() -> Machine {
        let mut m = idle_resumed();
        assert_eq!(run(&mut m, Input::Claimed(input(1), None)), vec![]);
        m
    }

    // ---- turns that the CLI starts by itself (issue #195) ----

    /// A `TurnStarted` in `idle` with no prompt is a turn that the CLI
    /// started by itself: the member is `running` until its end, its events
    /// go to its transcript, its end finishes no input and gives a claim.
    #[test]
    fn a_turn_that_the_cli_starts_while_idle_makes_the_member_busy() {
        let mut m = idle_at_rest();
        assert_eq!(
            run(&mut m, started("c1")),
            vec![
                Effect::SetStatus(status(MemberState::Running)),
                Effect::BeginTurn {
                    turn: turn("c1"),
                    input: None,
                },
            ]
        );
        assert_eq!(m.state(), MemberState::Running);
        let call = DriverEvent::ToolCall {
            id: "call-1".to_owned(),
            name: "mcp__room__send".to_owned(),
            input: serde_json::json!({}),
        };
        let usage = DriverEvent::Usage {
            context_tokens: 5,
            context_window: None,
            input: 5,
            output: 1,
        };
        for event in [call, usage] {
            // #279: a `Usage` also sends the meter in the status.
            let effects = run(&mut m, Input::Driver(event.clone()));
            assert_eq!(
                effects[0],
                Effect::Transcript(TranscriptItem {
                    turn: turn("c1"),
                    event,
                })
            );
        }
        // A second `TurnStarted` while the turn runs is a stray.
        assert_eq!(run(&mut m, started("c2")), vec![]);
        let mut idle = status(MemberState::Idle);
        idle.context = m.status().context;
        assert!(idle.context.is_some());
        assert_eq!(
            run(&mut m, completed("c1", StopReason::Completed, vec![])),
            vec![
                Effect::EndTurn {
                    turn: turn("c1"),
                    stop: StopReason::Completed,
                },
                Effect::SetStatus(idle),
                Effect::Claim(input(2)),
            ]
        );
        // A late `ToolResult` goes to the turn of its call.
        let result = DriverEvent::ToolResult {
            id: "call-1".to_owned(),
            ok: true,
            summary: String::new(),
        };
        assert_eq!(
            run(&mut m, Input::Driver(result.clone())),
            vec![Effect::Transcript(TranscriptItem {
                turn: turn("c1"),
                event: result,
            })]
        );
    }

    /// A failed turn of the CLI fails no delivery and counts no attempt.
    #[test]
    fn a_failed_turn_of_the_cli_finishes_nothing() {
        let mut m = idle_at_rest();
        run(&mut m, started("c1"));
        let effects = run(&mut m, completed("c1", StopReason::Failed, vec![]));
        assert!(
            !effects
                .iter()
                .any(|effect| matches!(effect, Effect::FinishInputs { .. })),
            "{effects:?}"
        );
        assert_eq!(m.state(), MemberState::Idle);
    }

    /// Review round 1 of PR #199, P2-2: a completed turn of the CLI is no
    /// progress (design 4.2, "Automatic restarts"). A loop of exits with a
    /// completed turn of the CLI after each resume reaches the restart bound.
    #[test]
    fn a_turn_of_the_cli_is_no_progress() {
        let mut m = idle_resumed();
        run(&mut m, Input::Claimed(input(1), None));
        for round in 1..=MAX_RESTARTS_WITHOUT_PROGRESS {
            let effects = run(&mut m, exited());
            assert_eq!(
                effects.last(),
                Some(&Effect::Resume(session("s0"))),
                "round {round}"
            );
            run(&mut m, Input::Resumed(Ok(())));
            let effects = run(&mut m, ready("s0"));
            let Some(Effect::Claim(claim)) = effects.last().cloned() else {
                panic!("no claim: {effects:?}");
            };
            run(&mut m, Input::Claimed(claim, None));
            let id = format!("c{round}");
            run(&mut m, started(&id));
            assert_eq!(m.state(), MemberState::Running);
            let effects = run(&mut m, completed(&id, StopReason::Completed, vec![]));
            let Some(Effect::Claim(claim)) = effects.last().cloned() else {
                panic!("no claim: {effects:?}");
            };
            run(&mut m, Input::Claimed(claim, None));
        }
        let effects = run(&mut m, exited());
        assert_eq!(error_status(&effects, 0), MemberErrorKind::ProcessExited);
        assert_eq!(effects[1..], [Effect::DropDriver]);
    }

    /// Review round 1 of PR #199, P1-1, the first order: the turn of the CLI
    /// begins and ends while the `prompt` call is pending, and then the
    /// driver refuses the input with `TurnRunning`. The end of that turn
    /// finishes nothing and is no progress. The input returns with no
    /// attempt and no restart, and the member claims again.
    #[test]
    fn a_turn_of_the_cli_that_ends_before_turn_running_finishes_nothing() {
        let mut m = idle_resumed();
        run(&mut m, Input::Claimed(input(1), Some(batch())));
        assert_eq!(
            run(&mut m, started("c1")),
            vec![Effect::BeginTurn {
                turn: turn("c1"),
                input: Some(input(1)),
            }]
        );
        // Issue #201 (P3-3): set the count before the end of the turn, so
        // that a reset at that end shows.
        m.restarts = 1;
        assert_eq!(
            run(&mut m, completed("c1", StopReason::Completed, vec![])),
            vec![
                Effect::MarkCliTurn(turn("c1")),
                Effect::EndTurn {
                    turn: turn("c1"),
                    stop: StopReason::Completed,
                },
            ]
        );
        assert_eq!(m.state(), MemberState::Running);
        assert_eq!(m.restarts, 1);
        assert_eq!(
            run(
                &mut m,
                Input::Prompted(input(1), Err(DriverError::TurnRunning))
            ),
            vec![
                Effect::FinishInputs {
                    inputs: vec![input(1)],
                    turn: None,
                    outcome: retry(false),
                },
                Effect::SetStatus(status(MemberState::Idle)),
                Effect::Claim(input(2)),
            ]
        );
        // No progress, and no restart used.
        assert_eq!(m.restarts, 1);
    }

    /// The first order with an exit during the call: the restart counts no
    /// attempt, because the turn of the input never began.
    #[test]
    fn a_turn_of_the_cli_that_ends_before_an_exit_counts_no_attempt() {
        let mut m = idle_resumed();
        run(&mut m, Input::Claimed(input(1), Some(batch())));
        run(&mut m, started("c1"));
        run(&mut m, completed("c1", StopReason::Failed, vec![]));
        run(&mut m, exited());
        let effects = run(
            &mut m,
            Input::Prompted(input(1), Err(DriverError::TurnRunning)),
        );
        assert_eq!(
            effects[0],
            Effect::FinishInputs {
                inputs: vec![input(1)],
                turn: None,
                outcome: retry(false),
            }
        );
        assert_eq!(effects.last(), Some(&Effect::Resume(session("s0"))));
    }

    /// Review round 1 of PR #199, P1-1, the second order: the whole turn of
    /// the CLI comes before the `TurnStarted` of the input and the result
    /// `Ok`. The turn of the input is the turn that `prompt` returned, and
    /// only its end finishes the input: here a failed turn, so one attempt.
    #[test]
    fn a_turn_of_the_cli_before_an_accepted_prompt_leaves_the_input_to_its_turn() {
        let mut m = idle_resumed();
        run(&mut m, Input::Claimed(input(1), Some(batch())));
        run(&mut m, started("c1"));
        run(&mut m, completed("c1", StopReason::Completed, vec![]));
        assert_eq!(
            run(&mut m, started("t2")),
            vec![Effect::BeginTurn {
                turn: turn("t2"),
                input: Some(input(1)),
            }]
        );
        assert_eq!(
            run(&mut m, Input::Prompted(input(1), Ok(turn("t2")))),
            vec![]
        );
        assert_eq!(
            run(&mut m, completed("t2", StopReason::Failed, vec![input(1)])),
            vec![
                Effect::EndTurn {
                    turn: turn("t2"),
                    stop: StopReason::Failed,
                },
                Effect::FinishInputs {
                    inputs: vec![input(1)],
                    turn: Some(turn("t2")),
                    outcome: retry(true),
                },
                Effect::SetStatus(status(MemberState::Idle)),
                Effect::Claim(input(2)),
            ]
        );
    }

    /// The second order, but the result comes while the turn of the CLI
    /// still runs (a driver that accepted the prompt): the turn that began
    /// is a turn of the CLI, and the turn of the input begins at its own
    /// `TurnStarted`. The end of the turn of the CLI keeps the member busy.
    #[test]
    fn an_accepted_prompt_with_another_turn_id_makes_the_running_turn_a_turn_of_the_cli() {
        let mut m = idle_resumed();
        run(&mut m, Input::Claimed(input(1), Some(batch())));
        run(&mut m, started("c1"));
        assert_eq!(
            run(&mut m, Input::Prompted(input(1), Ok(turn("t2")))),
            vec![Effect::MarkCliTurn(turn("c1"))]
        );
        assert_eq!(
            run(&mut m, completed("c1", StopReason::Completed, vec![])),
            vec![Effect::EndTurn {
                turn: turn("c1"),
                stop: StopReason::Completed,
            }]
        );
        assert_eq!(m.state(), MemberState::Running);
        assert_eq!(
            run(&mut m, started("t2")),
            vec![Effect::BeginTurn {
                turn: turn("t2"),
                input: Some(input(1)),
            }]
        );
        assert_eq!(
            run(
                &mut m,
                completed("t2", StopReason::Completed, vec![input(1)])
            ),
            vec![
                Effect::EndTurn {
                    turn: turn("t2"),
                    stop: StopReason::Completed,
                },
                Effect::FinishInputs {
                    inputs: vec![input(1)],
                    turn: Some(turn("t2")),
                    outcome: InputOutcome::Done,
                },
                Effect::SetStatus(status(MemberState::Idle)),
                Effect::Claim(input(2)),
            ]
        );
    }

    /// Issue #201 (review round 2 of PR #199, P2-2): `prompt` returned `t2`,
    /// and then another turn starts before `t2`. That turn is a turn of the
    /// CLI: it gets no input and finishes nothing. The input finishes only at
    /// the end of `t2`, which lists it; here a failed turn, so one attempt.
    #[test]
    fn a_turn_started_after_ok_with_another_id_is_a_turn_of_the_cli() {
        let mut m = idle_resumed();
        run(&mut m, Input::Claimed(input(1), Some(batch())));
        assert_eq!(
            run(&mut m, Input::Prompted(input(1), Ok(turn("t2")))),
            vec![]
        );
        // The member is `running` already: no `SetStatus`.
        assert_eq!(
            run(&mut m, started("c3")),
            vec![Effect::BeginTurn {
                turn: turn("c3"),
                input: None,
            }]
        );
        // A second turn of the CLI while `c3` runs is a stray.
        assert_eq!(run(&mut m, started("c4")), vec![]);
        m.restarts = 1;
        assert_eq!(
            run(&mut m, completed("c3", StopReason::Completed, vec![])),
            vec![Effect::EndTurn {
                turn: turn("c3"),
                stop: StopReason::Completed,
            }]
        );
        assert_eq!(m.state(), MemberState::Running);
        assert_eq!(m.restarts, 1, "a turn of the CLI is no progress");
        assert_eq!(
            run(&mut m, started("t2")),
            vec![Effect::BeginTurn {
                turn: turn("t2"),
                input: Some(input(1)),
            }]
        );
        assert_eq!(
            run(&mut m, completed("t2", StopReason::Failed, vec![input(1)])),
            vec![
                Effect::EndTurn {
                    turn: turn("t2"),
                    stop: StopReason::Failed,
                },
                Effect::FinishInputs {
                    inputs: vec![input(1)],
                    turn: Some(turn("t2")),
                    outcome: retry(true),
                },
                Effect::SetStatus(status(MemberState::Idle)),
                Effect::Claim(input(2)),
            ]
        );
    }

    /// Issue #201: the CLI takes the input of a prompt that waits into its
    /// own turn (the `command_lifecycle` `started` line comes while that turn
    /// runs). The `TurnCompleted` of that turn lists the input, so the input
    /// finishes with it, and the member is `idle`. Each place where the
    /// turn of the CLI can begin: during the call (taken back at `Ok`), and
    /// after `Ok`. A failed turn counts one attempt.
    #[test]
    fn a_turn_of_the_cli_that_lists_the_waiting_input_finishes_it() {
        for during_the_call in [true, false] {
            for stop in [StopReason::Completed, StopReason::Failed] {
                let mut m = idle_resumed();
                run(&mut m, Input::Claimed(input(1), Some(batch())));
                if during_the_call {
                    run(&mut m, started("c1"));
                    assert_eq!(
                        run(&mut m, Input::Prompted(input(1), Ok(turn("t2")))),
                        vec![Effect::MarkCliTurn(turn("c1"))]
                    );
                } else {
                    run(&mut m, Input::Prompted(input(1), Ok(turn("t2"))));
                    run(&mut m, started("c1"));
                }
                m.restarts = 1;
                let outcome = match stop {
                    StopReason::Failed => retry(true),
                    _ => InputOutcome::Done,
                };
                let effects = run(&mut m, completed("c1", stop, vec![input(1)]));
                assert_eq!(
                    effects
                        .into_iter()
                        .filter(|effect| !matches!(effect, Effect::Log(_)))
                        .collect::<Vec<_>>(),
                    vec![
                        Effect::EndTurn {
                            turn: turn("c1"),
                            stop,
                        },
                        Effect::FinishInputs {
                            inputs: vec![input(1)],
                            turn: Some(turn("c1")),
                            outcome,
                        },
                        Effect::SetStatus(status(MemberState::Idle)),
                        Effect::Claim(input(2)),
                    ],
                    "{during_the_call} {stop:?}"
                );
                let progress = stop != StopReason::Failed;
                assert_eq!(m.restarts, u32::from(!progress), "{stop:?}");
            }
        }
    }

    /// Issue #201 (review round 1 of PR #203, P2-1): while the input of a
    /// prompt waits for its turn and no turn runs, a recoverable `Error` (the
    /// silence warning of a written prompt) is a warning on the member. Each
    /// other error with no turn is still ignored, and an error in a running
    /// turn stays in its transcript.
    #[test]
    fn a_warning_while_the_input_waits_for_its_turn_is_a_member_warning() {
        let warning = |recoverable| {
            Input::Driver(DriverEvent::Error {
                message: "The turn gave no event for 30 min.".to_owned(),
                kind: ErrorKind::Other,
                recoverable,
            })
        };
        let mut m = idle_resumed();
        // No prompt waits: ignored.
        assert_eq!(run(&mut m, warning(true)), vec![]);
        run(&mut m, Input::Claimed(input(1), Some(batch())));
        run(&mut m, Input::Prompted(input(1), Ok(turn("t1"))));
        assert_eq!(
            run(&mut m, warning(true)),
            vec![Effect::MemberWarning(
                "The turn gave no event for 30 min.".to_owned()
            )]
        );
        assert_eq!(m.state(), MemberState::Running);
        // An error that is not recoverable changes nothing here.
        assert_eq!(run(&mut m, warning(false)), vec![]);
        // In the turn, the warning goes to its transcript.
        run(&mut m, started("t1"));
        assert!(matches!(
            &run(&mut m, warning(true))[..],
            [Effect::Transcript(TranscriptItem { turn: t, .. })] if *t == turn("t1")
        ));
    }

    /// Issue #201 (P3-2 of the review round 2 of PR #199): after `Ok`, only
    /// a `TurnCompleted` that lists the input finishes it as done. The end
    /// of the returned turn with no input list is a fault of the driver:
    /// the input returns with a counted attempt (a message can come two
    /// times, but it is never lost), and the turn is no progress.
    #[test]
    fn the_returned_turn_with_no_input_list_returns_the_input() {
        for begun in [true, false] {
            let mut m = idle_resumed();
            run(&mut m, Input::Claimed(input(1), Some(batch())));
            run(&mut m, Input::Prompted(input(1), Ok(turn("t1"))));
            if begun {
                run(&mut m, started("t1"));
            }
            m.restarts = 1;
            let effects: Vec<Effect> = run(&mut m, completed("t1", StopReason::Completed, vec![]))
                .into_iter()
                .filter(|effect| !matches!(effect, Effect::Log(_) | Effect::EndTurn { .. }))
                .collect();
            assert_eq!(
                effects,
                vec![
                    Effect::FinishInputs {
                        inputs: vec![input(1)],
                        turn: Some(turn("t1")),
                        outcome: retry(true),
                    },
                    Effect::SetStatus(status(MemberState::Idle)),
                    Effect::Claim(input(2)),
                ],
                "begun {begun}"
            );
            assert_eq!(m.restarts, 1, "no progress");
        }
    }

    /// A delivery that arrives during a turn of the CLI waits for its end
    /// (PRD 7.4, one turn at a time): a `Wake` gives no claim, and a claim
    /// that was open when the turn began returns its batch with no attempt.
    /// The end of the turn claims again, and the batch then runs.
    #[test]
    fn a_delivery_during_a_turn_of_the_cli_waits_for_its_end() {
        // An open claim when the turn begins.
        let mut m = idle_new();
        assert_eq!(run(&mut m, Input::Wake), vec![]);
        run(&mut m, started("c1"));
        assert_eq!(
            run(&mut m, Input::Claimed(input(2), Some(batch()))),
            vec![Effect::FinishInputs {
                inputs: vec![input(2)],
                turn: None,
                outcome: retry(false),
            }]
        );
        // A wake during the turn: no claim.
        assert_quiet_on_wake(&mut m);
        let effects = run(&mut m, completed("c1", StopReason::Completed, vec![]));
        let Some(Effect::Claim(next)) = effects.last().cloned() else {
            panic!("no claim: {effects:?}");
        };
        let effects = run(&mut m, Input::Claimed(next.clone(), Some(batch())));
        assert!(
            matches!(effects.last(), Some(Effect::Prompt(id, ..)) if *id == next),
            "{effects:?}"
        );
        assert_eq!(m.state(), MemberState::Running);
    }

    /// The process exits during a turn of the CLI: the turn ends `Failed`,
    /// no delivery fails, and the automatic restart resumes the session.
    #[test]
    fn an_exit_during_a_turn_of_the_cli_restarts_with_no_attempt() {
        let mut m = idle_at_rest();
        run(&mut m, started("c1"));
        assert_eq!(
            run(&mut m, exited()),
            vec![
                Effect::EndTurn {
                    turn: turn("c1"),
                    stop: StopReason::Failed,
                },
                Effect::SetStatus(status(MemberState::Starting)),
                Effect::DropDriver,
                Effect::Resume(session("s0")),
            ]
        );
        // The restart completes: `idle`, and a claim.
        run(&mut m, Input::Resumed(Ok(())));
        let effects = run(&mut m, ready("s0"));
        assert!(
            matches!(effects.last(), Some(Effect::Claim(_))),
            "{effects:?}"
        );
        assert_eq!(m.state(), MemberState::Idle);
    }

    /// A login error and a shutdown end a turn of the CLI with no finish.
    #[test]
    fn a_login_error_and_a_shutdown_end_a_turn_of_the_cli() {
        let mut m = idle_at_rest();
        run(&mut m, started("c1"));
        let effects = run(&mut m, Input::Driver(login_event()));
        assert!(effects.contains(&Effect::EndTurn {
            turn: turn("c1"),
            stop: StopReason::Failed,
        }));
        assert!(
            !effects
                .iter()
                .any(|effect| matches!(effect, Effect::FinishInputs { .. })),
            "{effects:?}"
        );
        assert_eq!(m.state(), MemberState::Error);

        let mut m = idle_at_rest();
        run(&mut m, started("c1"));
        assert_eq!(
            run(&mut m, Input::Shutdown),
            vec![
                Effect::EndTurn {
                    turn: turn("c1"),
                    stop: StopReason::Interrupted,
                },
                Effect::ShutdownDriver,
            ]
        );
    }

    /// A `TurnStarted` with no prompt outside `idle` stays a stray: in
    /// `starting` it starts no turn.
    #[test]
    fn a_turn_of_the_cli_starts_only_in_idle() {
        let mut m = Machine::new(Some(session("s0")), counter());
        run(&mut m, Input::Begin);
        assert_eq!(run(&mut m, started("c1")), vec![]);
        assert_eq!(m.state(), MemberState::Starting);
        // Its end is a stray too.
        assert_eq!(
            run(&mut m, completed("c1", StopReason::Completed, vec![])),
            vec![]
        );
    }

    /// The case of the PR #163 review: at a broken stdin the reader of the
    /// driver sends `TurnCompleted { Failed }`, then `Exited`, and the result
    /// `Err(Exited)` of `prompt` can come between them. The machine then
    /// restarts at the result: no `Claim` and no `Prompt` go to the driver
    /// that exited (design 2.2, "Calls after `Exited`"). The actor drops the
    /// event channel of that driver with `DropDriver`, so the later `Exited`
    /// does not reach the machine.
    #[test]
    fn an_exited_prompt_after_its_turn_failed_restarts_with_no_call() {
        let mut m = idle_resumed();
        run(&mut m, Input::Claimed(input(1), Some(batch())));
        assert_eq!(
            run(&mut m, started("t1")),
            vec![Effect::BeginTurn {
                turn: turn("t1"),
                input: Some(input(1)),
            }]
        );
        let effects = run(&mut m, completed("t1", StopReason::Failed, vec![input(1)]));
        assert!(
            !effects
                .iter()
                .any(|effect| matches!(effect, Effect::Claim(_) | Effect::Prompt(..))),
            "a call is pending: {effects:?}"
        );
        assert_eq!(
            run(
                &mut m,
                Input::Prompted(input(1), Err(DriverError::Exited { code: None }))
            ),
            vec![
                Effect::SetStatus(status(MemberState::Starting)),
                Effect::DropDriver,
                Effect::Resume(session("s0")),
            ]
        );
        // The restart completes, and only then the member claims again.
        run(&mut m, Input::Resumed(Ok(())));
        let effects = run(&mut m, ready("s0"));
        assert!(
            matches!(effects.last(), Some(Effect::Claim(_))),
            "{effects:?}"
        );
    }

    /// After the turn ended, a login error and `TurnRunning` from `prompt`
    /// keep their rules too, so no call goes to the same driver. Another
    /// error only logs: the turn has its result, and the member claims again
    /// on the same driver (a `Timeout` gets its restart from the `Exited` of
    /// the poisoned driver, PR #132). No attempt counts again: the turn
    /// finished its inputs.
    #[test]
    fn a_prompt_error_after_its_turn_ended_keeps_its_rule() {
        let cases: [(DriverError, MemberState, Option<MemberErrorKind>, bool); 4] = [
            (
                DriverError::LoginNeeded("x".to_owned()),
                MemberState::Error,
                Some(MemberErrorKind::LoginNeeded),
                true,
            ),
            (DriverError::TurnRunning, MemberState::Starting, None, true),
            (
                DriverError::Protocol("x".to_owned()),
                MemberState::Idle,
                None,
                false,
            ),
            (
                DriverError::Timeout(std::time::Duration::from_secs(30)),
                MemberState::Idle,
                None,
                false,
            ),
        ];
        for (error, state, kind, drop) in cases {
            let name = driver_error_name(&error);
            let mut m = idle_resumed();
            run(&mut m, Input::Claimed(input(1), Some(batch())));
            run(&mut m, started("t1"));
            run(
                &mut m,
                completed("t1", StopReason::Completed, vec![input(1)]),
            );
            let effects = run(&mut m, Input::Prompted(input(1), Err(error)));
            assert_eq!(m.state(), state, "{name}: {effects:?}");
            assert_eq!(m.status().error.map(|error| error.kind), kind, "{name}");
            assert!(
                !effects.iter().any(|effect| matches!(
                    effect,
                    Effect::FinishInputs { .. } | Effect::Prompt(..)
                )),
                "{name}: {effects:?}"
            );
            assert_eq!(
                effects.contains(&Effect::DropDriver),
                drop,
                "{name}: {effects:?}"
            );
            // The member claims again only on a driver that it keeps.
            assert_eq!(
                effects
                    .iter()
                    .any(|effect| matches!(effect, Effect::Claim(_))),
                !drop,
                "{name}: {effects:?}"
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
                Effect::SetStatus(MemberStatus {
                    process_preset: test_process_preset(MemberState::Starting),
                    ..MemberStatus::new(MemberState::Starting)
                }),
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

    // ---- the machine with the real hub actor (issue #111) ----

    mod with_the_hub {
        use std::collections::VecDeque;
        use std::sync::{Arc, Mutex, PoisonError};

        use super::*;
        use crate::events::{EventSink, RecordingSink};
        use crate::hub::{HubHandle, PostOrigin, SupervisorLink, spawn_hub};
        use crate::model::{
            DeliveryState, Effort, MAX_BODY_BYTES, MAX_TURN_INPUT_BYTES, MemberId, MessageDraft,
            NewAgent, NewRoom, ProviderId, Seq,
        };
        use crate::store::{DATABASE_FILE, Store};

        /// Counts the wakes of the hub. The test never gives them to the
        /// machine.
        #[derive(Default)]
        struct Wakes(Mutex<u32>);

        impl SupervisorLink for Wakes {
            fn member_added(&self, _member: MemberId) {}

            fn wake(&self, _member: MemberId) {
                *self.0.lock().unwrap_or_else(PoisonError::into_inner) += 1;
            }

            fn stop_member(&self, _member: MemberId, _end_session: bool) {}
        }

        /// Does the effects of the machine like the actor: the hub effects
        /// on the real hub, and a driver whose turns complete at once.
        /// Returns the `seq` values of each `Prompt`.
        async fn act(m: &mut Machine, hub: &HubHandle, member: &MemberId) -> Vec<Vec<Seq>> {
            let mut prompts = Vec::new();
            let mut inputs = VecDeque::from([Input::Begin]);
            let mut turns = 0;
            while let Some(input) = inputs.pop_front() {
                assert!(
                    !matches!(input, Input::Wake),
                    "the test gives no wake to the machine"
                );
                for effect in step(m, input) {
                    match effect {
                        Effect::Start => {
                            inputs.push_back(ready("s1"));
                            inputs.push_back(Input::Started(Ok(session("s1"))));
                        }
                        Effect::PromptFirstTurn(id, _) | Effect::Prompt(id, ..) if turns > 10 => {
                            panic!("too many turns at {id}");
                        }
                        Effect::PromptFirstTurn(id, _) => {
                            turns += 1;
                            let t = format!("t{turns}");
                            inputs.push_back(Input::Prompted(id.clone(), Ok(turn(&t))));
                            inputs.push_back(started(&t));
                            inputs.push_back(completed(&t, StopReason::Completed, vec![id]));
                        }
                        Effect::Prompt(id, batch, _) => {
                            turns += 1;
                            prompts.push(batch.items.iter().map(|item| item.seq).collect());
                            let t = format!("t{turns}");
                            inputs.push_back(Input::Prompted(id.clone(), Ok(turn(&t))));
                            inputs.push_back(started(&t));
                            inputs.push_back(completed(&t, StopReason::Completed, vec![id]));
                        }
                        Effect::Claim(id) => {
                            let answer = hub
                                .claim_deliveries(member.clone(), id.clone())
                                .await
                                .unwrap();
                            inputs.push_back(match answer {
                                crate::hub::Claim::Batch(batch) => Input::Claimed(id, Some(batch)),
                                crate::hub::Claim::Nothing => Input::Claimed(id, None),
                                crate::hub::Claim::Held(hold) => Input::ClaimHeld(id, hold),
                            });
                        }
                        Effect::FinishInputs {
                            inputs: finished,
                            turn,
                            outcome,
                        } => {
                            hub.finish_inputs(member.clone(), finished, turn, outcome)
                                .await
                                .unwrap();
                        }
                        Effect::SetStatus(status) => {
                            hub.set_member_status(member.clone(), status).await.unwrap();
                        }
                        _ => {}
                    }
                }
            }
            prompts
        }

        #[tokio::test]
        async fn a_limited_claim_gets_the_rest_in_the_next_turn_with_no_wake() {
            let dir = tempfile::tempdir().unwrap();
            let store = Store::open(&dir.path().join(DATABASE_FILE)).await.unwrap();
            let writer = store.take_hub_writer().unwrap();
            let wakes = Arc::new(Wakes::default());
            let sink: Arc<dyn EventSink> = Arc::new(RecordingSink::new());
            let (hub, task) = spawn_hub(
                writer,
                store.clone(),
                Arc::clone(&wakes) as Arc<dyn SupervisorLink>,
                sink,
            );
            let snapshot = hub
                .create_room(NewRoom {
                    full_auto: false,
                    name: "limit".to_owned(),
                    brief: "the brief".to_owned(),
                    repo_path: dir.path().to_str().unwrap().to_owned(),
                    agents: vec![NewAgent {
                        about: String::new(),
                        name: "impl".to_owned(),
                        role: "implementer".to_owned(),
                        provider: ProviderId::from("test-provider"),
                        model: None,
                        effort: Some(Effort::Low),
                        prompt: "the prompt".to_owned(),
                        is_moderator: false,
                        worktree: false,
                        permission_preset: crate::model::PermissionPreset::FullAuto,
                        context_policy: None,
                        compact_threshold: None,
                    }],
                    base_branch: None,
                    settings: Default::default(),
                    moderator: Some(crate::hub::test_moderator("moderator")),
                })
                .await
                .unwrap();
            let room = snapshot.room.id.clone();
            let member = store
                .members(&room)
                .await
                .unwrap()
                .into_iter()
                .find(|member| member.name == "impl")
                .unwrap()
                .id;

            // Three bodies of almost 32 KiB: two fill one claim, the third
            // waits for the next turn.
            let body_bytes = MAX_BODY_BYTES - 100;
            assert!(2 * body_bytes <= MAX_TURN_INPUT_BYTES);
            assert!(3 * body_bytes > MAX_TURN_INPUT_BYTES);
            for n in 0..3 {
                hub.post(
                    PostOrigin::Human { room: room.clone() },
                    MessageDraft {
                        to: vec!["impl".to_owned()],
                        body: format!("{n}").repeat(body_bytes),
                        kind: None,
                        reply_to: None,
                        urgent: false,
                    },
                )
                .await
                .unwrap();
            }
            let wakes_before = *wakes.0.lock().unwrap();

            let mut m = Machine::new(None, counter());
            let prompts = act(&mut m, &hub, &member).await;

            assert_eq!(prompts, vec![vec![1, 2], vec![3]]);
            assert_eq!(m.state(), MemberState::Idle);
            for seq in 1..=3 {
                let deliveries = store.deliveries(&room, seq).await.unwrap();
                assert_eq!(deliveries.len(), 1);
                assert_eq!(deliveries[0].state, DeliveryState::Done, "message {seq}");
            }
            // The machine claimed the rest by itself: no wake came between.
            assert_eq!(*wakes.0.lock().unwrap(), wakes_before);

            hub.shutdown().await;
            task.await.unwrap();
        }
    }

    /// The bound of each loop (issue #111): with no input of the user, no
    /// sequence of driver behaviours gives an endless number of `Start`,
    /// `Resume`, `PromptFirstTurn` or `Prompt` effects. The hub counts the
    /// attempts of each delivery as `HubWriter::finish_inputs` does.
    ///
    /// M2 (`docs/design-m2.md`, section 6.2, "Bound"): the hub also holds
    /// claims (a bounded count, as a real guardrail ends), turns hit rate
    /// limits, and a `Stop` can come at any point. Each run then ends in
    /// `error`, at rest or `stopped`, with a bounded count of driver calls
    /// and claims.
    mod termination {
        use std::collections::{BTreeMap, HashMap};

        use proptest::prelude::*;

        use super::*;
        use crate::model::MAX_DELIVERY_ATTEMPTS;

        struct Hub {
            /// Delivery number to its attempts, for each `pending` delivery.
            pending: BTreeMap<i64, u32>,
            in_turn: HashMap<InputId, Vec<(i64, u32)>>,
            /// The claims that the hub can still hold.
            holds_left: u32,
            /// The finishes that counted an attempt.
            counted: usize,
        }

        enum Answer {
            Batch(Option<TurnBatch>),
            Held(Hold),
        }

        impl Hub {
            fn claim(&mut self, input: &InputId, choice: u8) -> Answer {
                if self.pending.is_empty() {
                    return Answer::Batch(None);
                }
                if self.holds_left > 0 && choice.is_multiple_of(3) {
                    self.holds_left -= 1;
                    // A turn limit has a time; a busy room waits for a wake.
                    let until = choice.is_multiple_of(2).then_some(5_000);
                    // The updater (`docs/design-updater.md`, section 7.1):
                    // the hold on new work waits for a wake too.
                    let reason = if until.is_some() {
                        HoldReason::TurnLimit
                    } else if choice % 4 == 1 {
                        HoldReason::AppUpdate
                    } else {
                        HoldReason::RoomBusy
                    };
                    return Answer::Held(Hold { reason, until });
                }
                Answer::Batch(self.take(input))
            }

            /// Claims each pending delivery, with no hold.
            fn take(&mut self, input: &InputId) -> Option<TurnBatch> {
                if self.pending.is_empty() {
                    return None;
                }
                let taken: Vec<(i64, u32)> =
                    std::mem::take(&mut self.pending).into_iter().collect();
                let mut batch = batch();
                batch.items = taken
                    .iter()
                    .map(|(seq, _)| {
                        let mut item = batch.items[0].clone();
                        item.seq = *seq;
                        item
                    })
                    .collect();
                self.in_turn.insert(input.clone(), taken);
                Some(batch)
            }

            fn finish(&mut self, inputs: &[InputId], outcome: InputOutcome) {
                for input in inputs {
                    for (seq, attempts) in self.in_turn.remove(input).unwrap_or_default() {
                        match outcome {
                            InputOutcome::Done => {}
                            InputOutcome::Retry { count_attempt } => {
                                self.counted += usize::from(count_attempt);
                                let attempts = attempts + u32::from(count_attempt);
                                if attempts < MAX_DELIVERY_ATTEMPTS {
                                    self.pending.insert(seq, attempts);
                                }
                            }
                        }
                    }
                }
            }
        }

        #[derive(Debug, Clone, PartialEq)]
        enum Call {
            Launch { resume: bool },
            Prompt(InputId),
        }

        /// The counts of one run.
        #[derive(Debug, Default)]
        struct Outcome {
            /// `Start`, `Resume`, `PromptFirstTurn` and `Prompt` effects.
            launches: usize,
            claims: usize,
            /// `Timer` inputs (one for each `WakeAt` at rest).
            timers: usize,
            /// `Wake` inputs of the hub for a hold with no time.
            wakes: usize,
            /// `Retry { count_attempt: true }` finishes.
            counted_attempts: usize,
            /// M4: the `Urgent` inputs of the run.
            urgents: usize,
            /// M4: the `Timer` inputs of a held steer (rows 21 and 22).
            steer_timers: usize,
            /// M5: the `StoppedByApp` events of the run.
            app_stops: usize,
            /// M5: the `PermissionRequest` events of the run.
            requests: usize,
            /// M5: the `OpenApproval` effects of the run.
            opened: usize,
            /// M5: the run reached the state `needs_approval` after an input.
            needs_approval: bool,
            /// The state at the end of the run.
            final_state: Option<MemberState>,
            ended: bool,
        }

        /// The run of [`run_choices`]: how the hub and the stop behave.
        #[derive(Debug, Clone, Copy, Default)]
        struct Setup {
            with_session: bool,
            deliveries: i64,
            holds: u32,
            /// `Stop` after this many inputs of the run.
            stop_at: Option<(usize, bool)>,
            /// M4 (`docs/design-m4.md`, section 7.6): the count of M4 inputs
            /// (`Urgent`, `ReleaseKeyRoute`, `InputsCancelled`) that the run
            /// gives, one after each third input. 0: none, as in M1 to M3.
            m4_inputs: u8,
            /// M5 (`docs/design-m5.md`, section 18): the most `StoppedByApp`
            /// events that the driver gives in place of an exit. The driver
            /// bounds them (one for each member on the process with no action
            /// of the human, section 18), so the run bounds them too.
            app_stops: u8,
            /// M5 (`docs/design-m5.md`, section 10.1): the member runs with
            /// `MachineSetup.deny_requests`, and the driver sends at most
            /// [`MAX_RUN_REQUESTS`] permission requests in its turns. The
            /// machine denies each one at once (`approval::on_request_denied`,
            /// issue 2.2): no `OpenApproval`, and never `needs_approval`
            /// ([`check`]). The run still answers an `OpenApproval`, so that
            /// a fault of the deny shows as a failed check, not as a hang.
            deny_requests: bool,
        }

        /// The most permission requests of one run with `deny_requests`.
        const MAX_RUN_REQUESTS: u8 = 6;

        /// M4: an input of the human or of the core that issues 1.3 and 3.1
        /// handle. The run gives the answer of each M4 effect itself.
        fn m4_input(index: u8) -> Input {
            match index % 3 {
                0 => Input::Urgent,
                1 => Input::ReleaseKeyRoute,
                _ => Input::Driver(DriverEvent::InputsCancelled { inputs: Vec::new() }),
            }
        }

        /// Runs the machine with a driver that does what `choices` says, in a
        /// cycle, and no input of the user.
        fn run_choices(setup: Setup, choices: &[u8]) -> Outcome {
            let mut machine_setup =
                MachineSetup::with_session(setup.with_session.then(|| session("s0")));
            if setup.deny_requests {
                machine_setup.deny_requests = true;
                machine_setup.capabilities.permission_requests = true;
            }
            if setup.m4_inputs > 0 {
                // M4 (issue 3.1): the driver can steer; it can interrupt in
                // half of the runs (rows 21 and 22).
                machine_setup.capabilities.steer = true;
                machine_setup.capabilities.interrupt = choices[0].is_multiple_of(2);
            }
            let mut m = Machine::with_setup(machine_setup, counter());
            let mut hub = Hub {
                pending: (1..=setup.deliveries).map(|seq| (seq, 0)).collect(),
                in_turn: HashMap::new(),
                holds_left: setup.holds,
                counted: 0,
            };
            let mut outcome = Outcome::default();
            let mut call: Option<Call> = None;
            let mut claim: Option<InputId> = None;
            let mut cli_turn: Option<(InputId, TurnId)> = None;
            let mut wake_armed = false;
            // M4 (issue 3.1): the steered inputs that the running turn took,
            // the steered inputs that the CLI holds as its next turn, and
            // the timer of a held steer.
            let mut steered: Vec<InputId> = Vec::new();
            let mut held: Vec<InputId> = Vec::new();
            let mut steer_wake = false;
            let mut inputs: Vec<Input> = vec![Input::Begin];
            let mut counter = 0;
            let mut next = 0;
            let mut given = 0;
            let mut m4_left = setup.m4_inputs;
            let mut app_stops_left = setup.app_stops;
            let mut requests_left = if setup.deny_requests {
                MAX_RUN_REQUESTS
            } else {
                0
            };
            // M5: the end of the process, as an exit or as a stop of the app.
            let mut end = |choice: u8, outcome: &mut Outcome| {
                if app_stops_left > 0 && choice & 0x20 != 0 {
                    app_stops_left -= 1;
                    outcome.app_stops += 1;
                    Input::Driver(DriverEvent::StoppedByApp)
                } else {
                    exited()
                }
            };
            for _ in 0..20_000 {
                if let Some(input) = inputs.pop() {
                    given += 1;
                    if matches!(input, Input::Urgent) {
                        // M4: an urgent message adds one pending delivery.
                        outcome.urgents += 1;
                        let seq = setup.deliveries + i64::try_from(outcome.urgents).unwrap_or(0);
                        hub.pending.insert(seq, 0);
                    }
                    let side_choice = choices[(given + next) % choices.len()];
                    for effect in step(&mut m, input) {
                        match effect {
                            Effect::Start | Effect::Resume(_) => {
                                outcome.launches += 1;
                                call = Some(Call::Launch {
                                    resume: matches!(effect, Effect::Resume(_)),
                                });
                                cli_turn = None;
                                steered.clear();
                                held.clear();
                            }
                            Effect::PromptFirstTurn(id, _) | Effect::Prompt(id, ..) => {
                                outcome.launches += 1;
                                call = Some(Call::Prompt(id));
                            }
                            Effect::Claim(id) => {
                                outcome.claims += 1;
                                claim = Some(id);
                            }
                            Effect::FinishInputs {
                                inputs: finished,
                                outcome: result,
                                ..
                            } => {
                                // One channel: the hub handles an open claim
                                // before a finish of it.
                                if claim.as_ref().is_some_and(|open| finished.contains(open)) {
                                    claim = None;
                                    for id in &finished {
                                        let _ = hub.take(id);
                                    }
                                }
                                hub.finish(&finished, result);
                            }
                            Effect::DropDriver => {
                                cli_turn = None;
                                steered.clear();
                                held.clear();
                            }
                            // M5: the store writes the row of a request.
                            Effect::OpenApproval(approval) => {
                                outcome.opened += 1;
                                inputs.insert(
                                    0,
                                    Input::ApprovalOpened(
                                        approval.permission_id,
                                        Ok(ApprovalId::from(format!("a{given}"))),
                                    ),
                                );
                            }
                            Effect::StopDriver => {
                                call = None;
                                cli_turn = None;
                                wake_armed = false;
                                steered.clear();
                                held.clear();
                            }
                            Effect::WakeAt { at, after } => {
                                assert!(at.is_some() || after >= RATE_LIMIT_BACKOFF_FIRST);
                                if m.steer.steer_held() {
                                    steer_wake = true;
                                } else {
                                    wake_armed = true;
                                }
                            }
                            // M4 (issue 3.1): the hub gives each pending
                            // delivery to two urgent claims of three.
                            Effect::ClaimUrgent(id) => {
                                let batch = if side_choice.is_multiple_of(3) {
                                    None
                                } else {
                                    hub.take(&id)
                                };
                                inputs.insert(0, Input::UrgentClaimed(id, batch));
                            }
                            // The driver takes, holds or cancels the steer,
                            // or refuses it, or its process goes.
                            Effect::Steer(id, _) => match side_choice % 7 {
                                _ if cli_turn.is_none() => inputs.insert(
                                    0,
                                    Input::Steered(id, Err(DriverError::NotSteerable("no turn"))),
                                ),
                                0 | 1 => {
                                    steered.push(id.clone());
                                    inputs.insert(0, Input::Steered(id, Ok(())));
                                }
                                2 => {
                                    held.push(id.clone());
                                    inputs.insert(0, Input::Steered(id, Ok(())));
                                }
                                3 => {
                                    inputs.insert(0, Input::Steered(id.clone(), Ok(())));
                                    inputs.insert(
                                        0,
                                        Input::Driver(DriverEvent::InputsCancelled {
                                            inputs: vec![id],
                                        }),
                                    );
                                }
                                4 => inputs.insert(
                                    0,
                                    Input::Steered(id, Err(DriverError::NotSteerable("refused"))),
                                ),
                                5 => {
                                    inputs.insert(
                                        0,
                                        Input::Steered(id, Err(DriverError::Exited { code: None })),
                                    );
                                    cli_turn = None;
                                    steered.clear();
                                    held.clear();
                                }
                                _ => {
                                    // The line can be written; the driver
                                    // stops the process.
                                    inputs.insert(
                                        0,
                                        Input::Steered(
                                            id,
                                            Err(DriverError::Timeout(Duration::from_secs(2))),
                                        ),
                                    );
                                    inputs.insert(0, exited());
                                    cli_turn = None;
                                    steered.clear();
                                    held.clear();
                                }
                            },
                            // The interrupt cancels each held input that did
                            // not start, in half of the cases (rows 18, 21).
                            Effect::Interrupt
                                if !held.is_empty() && side_choice.is_multiple_of(2) =>
                            {
                                inputs.insert(
                                    0,
                                    Input::Driver(DriverEvent::InputsCancelled {
                                        inputs: std::mem::take(&mut held),
                                    }),
                                );
                            }
                            _ => {}
                        }
                    }
                    if m.state() == MemberState::NeedsApproval {
                        outcome.needs_approval = true;
                    }
                    if m4_left > 0 && given % 3 == 0 {
                        m4_left -= 1;
                        inputs.insert(0, m4_input(m4_left));
                    }
                    // Issue #248 (review of PR #256, P2-1): a member in a
                    // rate-limited hold with no open or wanted claim always
                    // has a timer: a `WakeAt` came after the last `Timer`.
                    if m.state() == MemberState::Held
                        && m.hold
                            .is_some_and(|hold| hold.reason == HoldReason::RateLimited)
                        && m.claim.is_none()
                        && !m.want_claim
                    {
                        assert!(wake_armed, "a rate-limited hold with no timer: {m:?}");
                    }
                    if let Some((at, end_session)) = setup.stop_at
                        && given == at
                    {
                        inputs.insert(0, Input::Stop { end_session });
                    }
                    continue;
                }
                match m.state() {
                    MemberState::Error => {
                        outcome.ended = true;
                        outcome.final_state = Some(m.state());
                        outcome.counted_attempts = hub.counted;
                        return outcome;
                    }
                    MemberState::Stopped => {
                        // `Stop` returned each open input.
                        assert!(hub.in_turn.is_empty(), "{m:?}");
                        outcome.ended = true;
                        outcome.final_state = Some(m.state());
                        outcome.counted_attempts = hub.counted;
                        return outcome;
                    }
                    _ => {}
                }
                let choice = choices[next % choices.len()];
                next += 1;
                counter += 1;
                if let Some(pending) = call.take() {
                    match pending {
                        Call::Launch { resume } => {
                            let id = format!("s{counter}");
                            // M4 (`docs/design-m4.md`, section 6.3): with the
                            // M4 inputs, a launch can come on the API key, so
                            // that `ReleaseKeyRoute` drops a driver.
                            let route = if setup.m4_inputs > 0 && choice & 0x40 != 0 {
                                Route::ApiKey
                            } else {
                                ROUTE
                            };
                            let result = match choice % 5 {
                                0 => Err(DriverError::Exited { code: None }),
                                1 => Err(DriverError::UnknownSession(id.clone())),
                                _ => Ok(()),
                            };
                            // Inputs are popped from the end: push in reverse.
                            match (resume, result) {
                                (true, Ok(())) => {
                                    inputs.push(Input::Resumed(Ok(())));
                                    let open = m.open_session().cloned().unwrap_or(session(&id));
                                    inputs.push(Input::Driver(DriverEvent::SessionReady {
                                        session_id: open,
                                        route,
                                    }));
                                }
                                (true, Err(error)) => inputs.push(Input::Resumed(Err(error))),
                                (false, Ok(())) => {
                                    inputs.push(Input::Started(Ok(session(&id))));
                                    inputs.push(Input::Driver(DriverEvent::SessionReady {
                                        session_id: session(&id),
                                        route,
                                    }));
                                }
                                (false, Err(error)) => inputs.push(Input::Started(Err(error))),
                            }
                        }
                        Call::Prompt(input) => {
                            if choice.is_multiple_of(4) {
                                inputs.push(Input::Prompted(
                                    input,
                                    Err(DriverError::Exited { code: None }),
                                ));
                            } else if choice % 8 == 2 {
                                // Issue #161: the driver refuses the input.
                                inputs.push(Input::Prompted(input, Err(DriverError::TurnRunning)));
                            } else {
                                let turn_id = turn(&format!("t{counter}"));
                                cli_turn = Some((input.clone(), turn_id.clone()));
                                inputs.push(Input::Prompted(input, Ok(turn_id.clone())));
                                inputs.push(Input::Driver(DriverEvent::TurnStarted { turn_id }));
                            }
                        }
                    }
                } else if choice % 11 == 10
                    && claim.is_some()
                    && matches!(m.state(), MemberState::Idle | MemberState::Held)
                {
                    // The process exits while a claim is open (review of
                    // PR #256, P2-1). The claim is answered later.
                    inputs.push(exited());
                } else if let Some(id) = claim.take() {
                    inputs.push(match hub.claim(&id, choice) {
                        Answer::Batch(answer) => Input::Claimed(id, answer),
                        Answer::Held(hold) => Input::ClaimHeld(id, hold),
                    });
                } else if let Some((input, turn_id)) = cli_turn.take() {
                    // M5: a permission request in the turn, which goes on.
                    if requests_left > 0 && choice & 0x10 != 0 {
                        requests_left -= 1;
                        outcome.requests += 1;
                        inputs.push(Input::Driver(DriverEvent::PermissionRequest(Box::new(
                            crate::drivers::PermissionRequest {
                                id: PermissionId::from(format!("p{counter}")),
                                tool: "Write".to_owned(),
                                input: serde_json::json!({ "path": "a.txt" }),
                                key: "Write a.txt".to_owned(),
                                note: None,
                                shell: None,
                            },
                        ))));
                        cli_turn = Some((input, turn_id));
                        continue;
                    }
                    // M4: the turn lists the inputs that it took.
                    let mut listed = vec![input];
                    listed.append(&mut steered);
                    match choice % 5 {
                        0 => {
                            held.clear();
                            inputs.push(end(choice, &mut outcome));
                        }
                        1 => inputs.push(completed(turn_id.as_str(), StopReason::Failed, listed)),
                        2 => inputs.push(completed(
                            turn_id.as_str(),
                            StopReason::Interrupted,
                            listed,
                        )),
                        3 => {
                            inputs.push(completed(turn_id.as_str(), StopReason::Completed, listed))
                        }
                        _ => {
                            // A rate limit: the error, then the failed end.
                            // The reset time can be in the past.
                            inputs.push(completed(turn_id.as_str(), StopReason::Failed, listed));
                            inputs.push(rate_limited(choice.is_multiple_of(2).then_some(1)));
                        }
                    }
                } else if m.steer.steer_held()
                    && steer_wake
                    && (held.is_empty()
                        || choice.is_multiple_of(3)
                        || (outcome.steer_timers % 2 == 1 && choice % 3 == 1))
                {
                    // M4: the time limit of the held steer (rows 21, 22).
                    // After an interrupt, the CLI starts the held turn
                    // (row 16) in one case of three.
                    steer_wake = false;
                    outcome.steer_timers += 1;
                    inputs.push(Input::Timer);
                } else if !held.is_empty() {
                    // M4: the CLI runs the held inputs as its next turn
                    // (row 16).
                    let turn_id = turn(&format!("t{counter}"));
                    let mut waiting = std::mem::take(&mut held);
                    let first = waiting.remove(0);
                    steered = waiting;
                    cli_turn = Some((first, turn_id.clone()));
                    steer_wake = false;
                    inputs.push(Input::Driver(DriverEvent::TurnStarted { turn_id }));
                } else if m.state() == MemberState::Held && wake_armed {
                    // The time of the hold came.
                    wake_armed = false;
                    outcome.timers += 1;
                    inputs.push(Input::Timer);
                } else if m.state() == MemberState::Held {
                    // A hold with no time: the hub wakes the member when it
                    // can go on (a free slot, a resume).
                    outcome.wakes += 1;
                    inputs.push(Input::Wake);
                } else if choice.is_multiple_of(3) {
                    // The process exits while the member waits.
                    inputs.push(end(choice, &mut outcome));
                } else {
                    // At rest: idle, no call, no claim, no turn.
                    assert_eq!(m.state(), MemberState::Idle, "{m:?}");
                    assert!(hub.in_turn.is_empty());
                    outcome.ended = true;
                    outcome.final_state = Some(m.state());
                    outcome.counted_attempts = hub.counted;
                    return outcome;
                }
            }
            outcome
        }

        fn check(setup: Setup, choices: &[u8]) -> Result<(), TestCaseError> {
            let outcome = run_choices(setup, choices);
            prop_assert!(outcome.ended, "no end after 20 000 inputs: {:?}", outcome);
            // Each delivery has at most `MAX_DELIVERY_ATTEMPTS` counted
            // turns, the member at most `RATE_LIMITS_BEFORE_ERROR + 1`
            // rate-limited turns in a row, and each restart at most one
            // launch and one first turn.
            let as_usize = |n: u32| usize::try_from(n).unwrap_or(0);
            let per_progress = 2 * (as_usize(MAX_RESTARTS_WITHOUT_PROGRESS) + 1);
            let turns_per_delivery =
                as_usize(MAX_DELIVERY_ATTEMPTS) + as_usize(RATE_LIMITS_BEFORE_ERROR) + 2;
            let items = usize::try_from(setup.deliveries).unwrap_or(0) + outcome.urgents + 1;
            // M5 (section 18): a stop of the app counts no attempt and no
            // restart. Each one adds at most one launch, one first turn and
            // one more turn of each delivery.
            let bound = items * turns_per_delivery * (per_progress + 1)
                + outcome.app_stops * (items + 2) * (per_progress + 1);
            prop_assert!(
                outcome.launches <= bound,
                "{} launches, bound {}",
                outcome.launches,
                bound
            );
            // `docs/design-m2.md`, section 6.2, "Bound": a held member makes
            // at most one claim for each `Wake` or `Timer`, and each other
            // claim follows a launch or a turn. The holds bound the timers
            // and the wakes of a hold with no time.
            // M4 (issue 3.1): an `Urgent` claims at most as a `Wake` does,
            // and the end of a held steer's turn or of its cancel claims
            // once.
            prop_assert!(
                outcome.claims
                    <= outcome.launches + outcome.timers + outcome.wakes + 2 * outcome.urgents + 1,
                "{:?}",
                outcome
            );
            // Each held steer comes from one `Urgent` and has at most two
            // time limits (rows 21 and 22).
            prop_assert!(outcome.steer_timers <= 2 * outcome.urgents, "{:?}", outcome);
            prop_assert!(outcome.wakes <= as_usize(setup.holds), "{:?}", outcome);
            prop_assert!(
                outcome.timers <= as_usize(setup.holds) + outcome.launches,
                "{:?}",
                outcome
            );
            // M5 (`docs/design-m5.md`, section 10.1): with `deny_requests`
            // each request is denied at once: no tray row, and the member
            // never waits for an approval.
            if setup.deny_requests {
                prop_assert_eq!(outcome.opened, 0, "{:?}", outcome);
                prop_assert!(!outcome.needs_approval, "{:?}", outcome);
            }
            Ok(())
        }

        proptest! {
            #![proptest_config(ProptestConfig::with_cases(3000))]

            #[test]
            fn driver_failures_alone_end_in_error_or_at_rest(
                with_session in any::<bool>(),
                deliveries in 0i64..6,
                choices in proptest::collection::vec(any::<u8>(), 1..40),
            ) {
                let setup = Setup { with_session, deliveries, ..Setup::default() };
                check(setup, &choices)?;
            }

            /// `docs/design-m2.md`, section 6.2: holds, rate limits and a
            /// `Stop` keep the bound.
            #[test]
            fn holds_rate_limits_and_a_stop_end_in_error_at_rest_or_stopped(
                with_session in any::<bool>(),
                deliveries in 0i64..6,
                holds in 0u32..6,
                stop_at in proptest::option::of((1usize..200, any::<bool>())),
                choices in proptest::collection::vec(any::<u8>(), 1..40),
            ) {
                let setup = Setup { with_session, deliveries, holds, stop_at, ..Setup::default() };
                check(setup, &choices)?;
            }

            /// M4 (`docs/design-m4.md`, section 7.6): the M4 inputs keep the
            /// bound. Issues 1.3 and 3.1 add the answers that their hooks
            /// need (a held steer, the timer of `steer_held`).
            #[test]
            fn the_m4_inputs_keep_the_bound(
                with_session in any::<bool>(),
                deliveries in 0i64..6,
                holds in 0u32..6,
                m4_inputs in 0u8..12,
                choices in proptest::collection::vec(any::<u8>(), 1..40),
            ) {
                let setup = Setup { with_session, deliveries, holds, m4_inputs, ..Setup::default() };
                check(setup, &choices)?;
            }

            /// M5 (`docs/design-m5.md`, section 18): the machine termination
            /// property with `StoppedByApp`. A bounded count of stops of the
            /// app keeps the bound, with no automatic restart used for them.
            #[test]
            fn stops_of_the_app_keep_the_bound(
                with_session in any::<bool>(),
                deliveries in 0i64..6,
                holds in 0u32..6,
                app_stops in 0u8..8,
                choices in proptest::collection::vec(any::<u8>(), 1..40),
            ) {
                let setup = Setup { with_session, deliveries, holds, app_stops, ..Setup::default() };
                check(setup, &choices)?;
            }

            /// M5 (`docs/design-m5.md`, section 10.1): the property with
            /// `deny_requests` and permission requests in the turns. The
            /// machine denies each request at once: the run gives no
            /// `OpenApproval` and never reaches `needs_approval` ([`check`]),
            /// and the bounds of the other runs hold.
            #[test]
            fn the_deny_of_requests_keeps_the_bound(
                with_session in any::<bool>(),
                deliveries in 0i64..6,
                holds in 0u32..6,
                app_stops in 0u8..4,
                stop_at in proptest::option::of((1usize..200, any::<bool>())),
                choices in proptest::collection::vec(any::<u8>(), 1..40),
            ) {
                let setup = Setup {
                    with_session,
                    deliveries,
                    holds,
                    stop_at,
                    app_stops,
                    deny_requests: true,
                    ..Setup::default()
                };
                check(setup, &choices)?;
            }
        }

        /// The run with `deny_requests` sends permission requests: the
        /// property of the deny tests the path of section 10.1. Each one is
        /// denied with no tray row.
        #[test]
        fn a_run_with_deny_requests_sends_requests() {
            let setup = Setup {
                with_session: true,
                deliveries: 3,
                deny_requests: true,
                ..Setup::default()
            };
            // 0x13: a launch that works, a turn that starts, then requests
            // (bit 4) until the budget is used, then a failed turn.
            let outcome = run_choices(setup, &[0x13]);
            assert!(outcome.ended, "{outcome:?}");
            assert_eq!(
                outcome.requests,
                usize::from(MAX_RUN_REQUESTS),
                "{outcome:?}"
            );
            assert_eq!(outcome.opened, 0, "{outcome:?}");
            assert!(!outcome.needs_approval, "{outcome:?}");
        }

        /// Issue #161: a driver that always gives `TurnRunning`, with and
        /// without a session row (first turns, then delivery turns).
        #[test]
        fn a_driver_that_always_gives_turn_running_ends_in_error() {
            for with_session in [false, true] {
                let setup = Setup {
                    with_session,
                    deliveries: 2,
                    ..Setup::default()
                };
                let outcome = run_choices(setup, &[2]);
                assert!(outcome.ended, "{with_session}");
                assert!(outcome.launches < 40, "{with_session}: {outcome:?}");
            }
        }

        #[test]
        fn a_driver_that_always_exits_at_rest_ends_in_error() {
            let setup = Setup {
                with_session: true,
                deliveries: 2,
                ..Setup::default()
            };
            let outcome = run_choices(setup, &[3, 2, 2, 2, 2, 0]);
            assert!(outcome.ended);
            assert!(outcome.launches < 40, "{outcome:?}");
        }

        /// Review of PR #235 and of PR #247: a driver that always reports a
        /// rate limit (a misclassified error) cannot hold the member for
        /// ever. After `RATE_LIMITS_BEFORE_ERROR` holds the member is in
        /// `error`, and no delivery counted an attempt.
        #[test]
        fn a_driver_that_always_reports_a_rate_limit_ends_in_error() {
            // 9: a launch that works (`9 % 5`), a turn that starts (`9 % 4`,
            // `9 % 8`), and its rate limit (`9 % 5`).
            for with_session in [false, true] {
                let setup = Setup {
                    with_session,
                    deliveries: 3,
                    ..Setup::default()
                };
                let outcome = run_choices(setup, &[9]);
                assert!(outcome.ended, "{outcome:?}");
                assert_eq!(outcome.final_state, Some(MemberState::Error), "{outcome:?}");
                assert_eq!(
                    outcome.timers,
                    usize::try_from(RATE_LIMITS_BEFORE_ERROR).unwrap(),
                    "{outcome:?}"
                );
                assert_eq!(outcome.counted_attempts, 0, "{outcome:?}");
                assert!(outcome.launches < 60, "{outcome:?}");
            }
        }
    }

    mod property {
        use std::collections::{HashMap, HashSet, VecDeque};

        use proptest::prelude::*;

        use super::*;
        use crate::model::ContextPolicy;

        /// The count of actions of [`World::act`].
        const ACTIONS: u8 = 31;

        /// A driver call that the actor runs.
        #[derive(Debug, Clone, PartialEq)]
        enum Pending {
            Launch {
                resume: bool,
            },
            Prompt(InputId),
            /// #279: `compact`.
            Compact,
            /// #279: the store write of `EndSessionWithNote`.
            EndHandoff,
            /// #286: `set_model` and `set_permission_preset` of an Edit.
            Apply,
        }

        /// #286: the values of a process that an Edit changes with `Apply`
        /// or a reload (`docs/design-m3.md`, section 10.1).
        type ProcessValues = (Option<String>, Option<Effort>, PermissionPreset);

        fn process_values(settings: &AgentSettings) -> ProcessValues {
            (
                settings.model.clone(),
                settings.effort,
                settings.permission_preset,
            )
        }

        /// #286: the setup of a case, from one byte. Bit 0: no `compact`.
        /// Bit 1: no keep text. Bit 2: no `interrupt`. Bits 3 and 4: the
        /// context policy. Bit 5: an adopted session (with no session row).
        /// Bit 6: a handoff note from an earlier core (with no open row, or
        /// with an open `restarted` row that is not ready). Bit 7: an
        /// "Always allow" rule in the store.
        #[derive(Debug, Clone, Copy)]
        struct Setup(u8);

        impl Setup {
            /// The setup of the M1 and M2 cases and of the regressions.
            const BASIC: Self = Self(0);

            fn capabilities(self) -> Capabilities {
                Capabilities {
                    compact: self.0 & 0x01 == 0,
                    compact_keep: self.0 & 0x02 == 0,
                    interrupt: self.0 & 0x04 == 0,
                    // M4 (issue 3.1): each case can steer; only `Urgent`
                    // (action 30) uses it.
                    steer: true,
                    ..Capabilities::default()
                }
            }

            fn policy(self) -> ContextPolicy {
                [
                    ContextPolicy::Compact,
                    ContextPolicy::Restart,
                    ContextPolicy::Manual,
                    ContextPolicy::Compact,
                ][usize::from(self.0 >> 3 & 0x03)]
            }
        }

        /// What the input of a step was, for the outcome checks.
        #[derive(Debug, Clone, Copy, PartialEq)]
        enum Cause {
            Completed(StopReason),
            Exited,
            /// `Prompted(_, Err(Exited))`: the driver refused the prompt
            /// because its process exited.
            PromptExited,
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
            /// Issue #201: a prompt that the driver accepted (`Ok` with this
            /// turn ID), whose turn did not start yet: a driver can
            /// start it at a later signal of its CLI (design 5.4). A turn that the CLI started
            /// by itself can run first, and can take the input.
            waiting: Option<(InputId, TurnId)>,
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
            /// The session row in the store. `one_open_session`: an open
            /// fails while another row is open.
            store_row: Option<SessionId>,
            /// The next session writes fail.
            session_fail: bool,
            /// Session writes that failed; their failure is not given yet.
            must_fail: Vec<Effect>,
            stopped: bool,
            counter: u32,
            /// An `Exited` came while a `prompt` call was pending. The machine
            /// handles that exit at the result of the call.
            exit_in_prompt: bool,
            /// The machine handles an exit in this step, so the rule of issue
            /// #150 applies to its `FinishInputs`.
            exit_step: bool,
            /// M5 (`docs/design-m5.md`, section 18): the end of the driver
            /// was `StoppedByApp`. Its `FinishInputs` counts no attempt.
            app_stop_seen: bool,
            /// The result of a `prompt` call is `LoginNeeded`. A login error
            /// counts no attempt (PRD 7.4), also when the process exited
            /// during the call: the machine then goes to `error` for the
            /// login, not to a restart.
            login_step: bool,
            /// The result of a `prompt` call is `TurnRunning` and no exit came
            /// during the call (issue #161): no attempt, and a restart.
            turn_running_step: bool,
            /// The machine read `Exited` of the driver, or a call of the
            /// driver returned `Exited`. Design 2.2, "Calls after `Exited`":
            /// no call goes to that driver; only a new `Start` or `Resume`.
            driver_exited: bool,
            /// The turn that the CLI started by itself and that runs (issue
            /// #195). While it runs, the driver refuses a prompt with
            /// `TurnRunning`.
            own_turn: Option<TurnId>,
            /// Each turn with no input: the turns that the CLI started by
            /// itself, and the stray `TurnStarted` of `chaos`.
            own_turns: HashSet<TurnId>,
            /// The pending prompt is `PromptFirstTurn`.
            first_prompt: bool,
            /// The inputs of the `TurnCompleted` of this step.
            completed_inputs: Vec<InputId>,
            /// Issue #278: the `OpenApproval` effects whose result the
            /// world did not give yet.
            opened: Vec<PermissionId>,
            /// The rows of `ApprovalOpened(Ok)`, for an answer of the human.
            approvals: Vec<ApprovalId>,
            /// The last request of the CLI, for a `PermissionClosed`.
            last_request: Option<PermissionId>,
            /// The open rows of the tray, with the request of each.
            rows: HashMap<ApprovalId, PermissionId>,
            /// Stop turn was asked before the input of this step.
            stop_was_asked: bool,
            /// Issue #280: a `StartFresh` came in `error`, and its effects
            /// did not come yet (they wait for a pending call). It ends the
            /// open row, if one is open, and starts a new session with a
            /// room event.
            fresh_asked: bool,
            /// #279: a compaction or handoff step ran before the input of
            /// this step.
            step_before: bool,
            /// M4: the answers of the side call `ClaimUrgent` that the world
            /// gives late.
            side: Vec<Input>,
            // M4 (issue 3.1; `docs/design-m4.md`, sections 7.3 and 7.6).
            /// The answers of `ClaimUrgent` and `Steer`. The actor gives them
            /// right after the step of the effect, before each later driver
            /// event (the order rule of section 7.6).
            steer_now: VecDeque<Input>,
            /// The steered inputs that the running turn of the CLI took: its
            /// `TurnCompleted` lists them.
            steered: Vec<InputId>,
            /// The steered inputs that the CLI holds as its next turn
            /// (row 15). An interrupt cancels them.
            held: Vec<InputId>,
            /// The ID of each `ClaimUrgent`.
            urgent: HashSet<InputId>,
            /// The choice of the last action: what the hub and the driver do
            /// with an urgent claim and a steer.
            steer_plan: u8,
            /// The machine gave `WakeAt` for a held steer, and no `Timer`
            /// came yet.
            steer_timer: bool,
            /// The late held turn of the machine before the input of this
            /// step (rows 16 and 21).
            late_step: Option<TurnId>,
            /// Issue #352 (section 7.7): the inputs of the `SteerTranscript`
            /// effects of this step.
            steer_rows: Vec<InputId>,
            /// The inputs of `steer_rows` that a `FinishInputs` of this step
            /// ended with `done` or a counted attempt.
            steer_rows_finished: Vec<InputId>,
            // #286: the M3 operations and a crash of the core.
            /// The setup of the case.
            setup: Setup,
            /// The settings of the member row: the start, then each Edit.
            settings: AgentSettings,
            /// The values of the process of the driver: the settings at the
            /// last `Start` or `Resume`, then each `Applied(Ok)`.
            process: ProcessValues,
            /// The values of the pending `Apply`.
            applying: Option<ProcessValues>,
            /// The origin of the session row of the store, and whether its
            /// first turn completed (`ready_at`).
            store_origin: SessionOrigin,
            store_ready: bool,
            /// The note of the newest session row that ended, when that row
            /// ended with a handoff note (`end_session_with_note`).
            ended_note: Option<String>,
            /// The member has a session row, open or ended.
            any_row: bool,
            /// `members.adopt_session`.
            adopt: Option<SessionId>,
            /// The session of the pending `Resume`.
            resume_target: Option<SessionId>,
            /// The note of the pending `EndSessionWithNote`.
            pending_note: Option<String>,
            /// The key of each request of the CLI.
            keys: HashMap<PermissionId, String>,
            /// The "Always allow" rules of the store that are not revoked.
            store_rules: Vec<ApprovalRule>,
            /// A `RateLimited` error came in the turn that runs.
            rate_limited: bool,
            /// The input of this step is the `TurnCompleted { Failed }` of a
            /// rate-limited turn: no attempt counts (PRD 7.4).
            rate_step: bool,
            /// The machine gave `WakeAt` and no `Timer` came yet.
            timer: bool,
            /// `MarkReady` found no open row: the actor marks the row of
            /// this session when its `OpenSession` succeeds. The end of the
            /// row of this session clears it (issue #306).
            ready_owed: HashSet<SessionId>,
            /// #306: the `EndSession` of this step keeps the handoff note:
            /// `UnknownSession` on the resume of a handoff session that was
            /// not ready (design-m3 6.5).
            keep_note_step: bool,
            /// The count of crashes of the core. A new machine takes new
            /// input IDs.
            crashes: u32,
            /// The kind of the next first turn that the store facts or a
            /// carried kind require (design-m3 6.5): set at a start of the
            /// core (also after a crash) from the facts, and at
            /// `UnknownSession` from the kind that the resume had. Start
            /// fresh replaces it.
            expect_first: Option<FirstTurnKind>,
            // M4 (`docs/design-m4.md`, sections 6.3 and 13.1).
            /// The route of the last `SetStatus`: the stored member status,
            /// which a new actor reads as `MachineSetup.last_route`.
            status_route: Option<Route>,
            /// The route of the `SessionReady` of the live driver, or of the
            /// launch in flight.
            driver_route: Option<Route>,
            /// `ReleaseKeyRoute` came while the live driver, or the launch in
            /// flight, could be on the API key. Until that driver is gone, no
            /// turn and no step may start on it (the money guarantee of 6.3).
            key_released: bool,
            /// `Machine.route` before the input of this step, for the check
            /// of `RouteChanged`.
            route_before: Option<Route>,
            /// The route of the last `RouteChanged` of the member, over each
            /// crash (review of PR #341, P2-1): a restart of the app never
            /// gives the same event again.
            event_route: Option<Route>,
            /// #307: the turn that the CLI started by itself, whose
            /// `TurnStarted` the machine got and whose `TurnCompleted` it did
            /// not get. No turn and no step may start while it runs.
            own_seen: Option<TurnId>,
            /// #311: a Start fresh ran, and each of its session writes
            /// succeeded. Until a new handoff writes a note, no first turn
            /// `Handoff` may come, also after a crash.
            fresh_guard: bool,
        }

        /// #286: the kind of the first turn that the store facts give at a
        /// start of the core (the table of design-m3 6.5). `None`: no first
        /// turn, or a plain one.
        fn expected_first(facts: &StartFacts) -> Option<FirstTurnKind> {
            match &facts.open_session {
                Some(open) => match (open.origin, open.ready) {
                    (SessionOrigin::Adopted, false) => Some(FirstTurnKind::Adopted),
                    (SessionOrigin::Restarted, false) if facts.handoff_note.is_some() => {
                        Some(FirstTurnKind::Handoff)
                    }
                    (SessionOrigin::Restarted, false) => Some(FirstTurnKind::StartFresh),
                    _ => None,
                },
                None if facts.adopt.is_some() => Some(FirstTurnKind::Adopted),
                None if facts.handoff_note.is_some() => Some(FirstTurnKind::Handoff),
                None => None,
            }
        }

        /// #459: the keep text of the `compact` tool of the moderator in the
        /// properties. It never reaches a compaction call, and it reaches a
        /// turn input only as the `[keep]` block of the moderator.
        const MODERATOR_KEEP: &str = "the keep text of the moderator";

        /// #459: who stops a turn, from a bit of the choice.
        fn stop_by(choice: u8) -> StopBy {
            if choice & 0x40 == 0 {
                StopBy::Human
            } else {
                StopBy::Moderator
            }
        }

        /// An M3 input for the termination property (section 6.4): each one
        /// reaches a hook of section 6.3, or a result with no pending call.
        fn m3_input(choice: u8) -> Input {
            match choice % 10 {
                // #459: a stop of the human or of the moderator.
                0 => Input::StopTurn(stop_by(choice)),
                1 => Input::StartFresh,
                // #279: a compaction (the policy `compact`) or a restart
                // with handoff.
                2 => Input::Context {
                    request: if (choice / 10).is_multiple_of(2) {
                        ContextRequest::ByPolicy
                    } else {
                        ContextRequest::Restart
                    },
                    trigger: ContextTrigger::Human,
                },
                3 => Input::Answer {
                    approval: ApprovalId::from("ap-1"),
                    answer: ApprovalAnswer::AllowOnce,
                },
                4 => Input::Edited(AgentSettings::default()),
                5 => Input::RulesChanged(Vec::new()),
                6 => Input::CompactDone(Ok(())),
                7 => Input::Applied(Ok(())),
                8 => Input::HandoffEnded(Ok(())),
                _ => Input::ApprovalOpened(PermissionId::from("p-1"), Ok(ApprovalId::from("ap-1"))),
            }
        }

        /// #286: the input IDs of the machine after `crashes` crashes. Each
        /// ID is new: the claims of an earlier core are not used again.
        fn counter_after(crashes: u32) -> InputIdSource {
            if crashes == 0 {
                return counter();
            }
            let mut n = 0u32;
            Box::new(move || {
                n += 1;
                InputId::from(format!("c{crashes}-in-{n}"))
            })
        }

        /// #286: the note of a handoff of an earlier core.
        const OLD_NOTE: &str = "the note of an earlier core";

        impl World {
            fn new(with_session: bool) -> Self {
                Self::with(with_session, Setup::BASIC)
            }

            /// #286: a world with the setup of the case. The store facts of
            /// the setup go to the machine as the actor reads them
            /// (`docs/design-m3.md`, section 6.5).
            fn with(with_session: bool, setup: Setup) -> Self {
                let adopt = (setup.0 & 0x20 != 0 && !with_session).then(|| session("adopted"));
                let note = setup.0 & 0x40 != 0 && adopt.is_none();
                // With a session, bit 5 is a Start fresh of an earlier core:
                // its `restarted` row opened, and its first turn did not
                // complete (design-m3 6.5, the row with no note).
                let fresh = setup.0 & 0x20 != 0 && with_session && !note;
                let store_session = with_session.then(|| session("s0"));
                // A note with an open row: the row of the new session of the
                // handoff opened, and its first turn did not complete.
                let store_origin = if (note && with_session) || fresh {
                    SessionOrigin::Restarted
                } else {
                    SessionOrigin::Started
                };
                let store_ready = !((note && with_session) || fresh);
                let store_rules = if setup.0 & 0x80 != 0 {
                    vec![ApprovalRule {
                        id: ApprovalId::from("rule-0"),
                        tool: "Bash".to_owned(),
                        match_key: "k0".to_owned(),
                        starts: None,
                    }]
                } else {
                    Vec::new()
                };
                let settings = AgentSettings {
                    context_policy: setup.policy(),
                    ..AgentSettings::default()
                };
                let facts = StartFacts {
                    open_session: store_session.clone().map(|vendor| {
                        crate::store::OpenSessionFacts {
                            vendor,
                            origin: store_origin,
                            ready: store_ready,
                        }
                    }),
                    adopt: adopt.clone(),
                    handoff_note: note.then(|| OLD_NOTE.to_owned()),
                };
                let expect_first = expected_first(&facts);
                let m = Machine::with_setup(
                    MachineSetup {
                        facts,
                        settings: settings.clone(),
                        capabilities: setup.capabilities(),
                        rules: store_rules.clone(),
                        last_route: None,
                        ..MachineSetup::default()
                    },
                    counter(),
                );
                Self {
                    m,
                    setup,
                    process: process_values(&settings),
                    settings,
                    applying: None,
                    store_origin,
                    store_ready,
                    ended_note: note.then(|| OLD_NOTE.to_owned()),
                    any_row: with_session || note,
                    adopt,
                    resume_target: None,
                    pending_note: None,
                    keys: HashMap::new(),
                    store_rules,
                    rate_limited: false,
                    rate_step: false,
                    timer: false,
                    ready_owed: HashSet::new(),
                    keep_note_step: false,
                    status_route: None,
                    driver_route: None,
                    key_released: false,
                    route_before: None,
                    event_route: None,
                    own_seen: None,
                    fresh_guard: false,
                    crashes: 0,
                    expect_first,
                    store_row: store_session.clone(),
                    session_fail: false,
                    must_fail: Vec::new(),
                    pending: None,
                    driver_live: false,
                    driver_ready: false,
                    cli_turn: None,
                    waiting: None,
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
                    exit_in_prompt: false,
                    app_stop_seen: false,
                    login_step: false,
                    exit_step: false,
                    turn_running_step: false,
                    driver_exited: false,
                    own_turn: None,
                    own_turns: HashSet::new(),
                    first_prompt: false,
                    completed_inputs: Vec::new(),
                    opened: Vec::new(),
                    approvals: Vec::new(),
                    last_request: None,
                    rows: HashMap::new(),
                    stop_was_asked: false,
                    fresh_asked: false,
                    step_before: false,
                    side: Vec::new(),
                    steer_now: VecDeque::new(),
                    steered: Vec::new(),
                    held: Vec::new(),
                    urgent: HashSet::new(),
                    steer_plan: 0,
                    steer_timer: false,
                    late_step: None,
                    steer_rows: Vec::new(),
                    steer_rows_finished: Vec::new(),
                }
            }

            /// M4: the inputs that the `TurnCompleted` of the turn of `id`
            /// lists: `id` and each steered input that the turn took.
            fn listed(&mut self, id: InputId) -> Vec<InputId> {
                let mut inputs = vec![id];
                inputs.append(&mut self.steered);
                inputs
            }

            /// M4 (row 16): the CLI starts the turn of the held steered
            /// inputs after the end of the turn that held them.
            fn start_held_turn(&mut self) -> bool {
                if !self.driver_live
                    || self.held.is_empty()
                    || self.cli_turn.is_some()
                    || self.own_turn.is_some()
                {
                    return false;
                }
                let turn_id = turn(&self.next("t"));
                let first = self.held.remove(0);
                self.steered = std::mem::take(&mut self.held);
                self.cli_turn = Some((first, turn_id.clone()));
                self.queue.push_back(DriverEvent::TurnStarted { turn_id });
                true
            }

            /// M4 (rows 21 and 22): the time limit of a held steer.
            fn steer_timer_fires(&mut self) -> bool {
                if !self.steer_timer || !self.m.steer.steer_held() {
                    return false;
                }
                self.steer_timer = false;
                self.give(Input::Timer);
                true
            }

            /// Issue #278: the CLI ends the turn that runs as `Interrupted`
            /// (an `Interrupt`, or a `DenyAndStop` answer).
            fn interrupt_turn(&mut self) {
                // M4 (rows 18 and 21): the interrupt cancels each held
                // steered input that did not start, before the end of the
                // stopped turn. Issue #352: with no running turn, the CLI
                // can start the held turn after the interrupt (a late held
                // turn, rows 21 and 16): the held inputs stay.
                let late = self.cli_turn.is_none() && self.steer_plan & 0x04 != 0;
                if !self.held.is_empty() && self.driver_live && !late {
                    self.queue.push_back(DriverEvent::InputsCancelled {
                        inputs: std::mem::take(&mut self.held),
                    });
                }
                if let Some((id, turn_id)) = self.cli_turn.take() {
                    let inputs = self.listed(id);
                    // #286: a CLI can also end a stopped turn `Failed`
                    // (design-m3 10.2). The count of IDs picks the reason.
                    let stop = if self.counter.is_multiple_of(2) {
                        StopReason::Interrupted
                    } else {
                        StopReason::Failed
                    };
                    self.queue.push_back(DriverEvent::TurnCompleted {
                        turn_id,
                        stop,
                        inputs,
                    });
                } else if let Some(turn_id) = self.own_turn.take() {
                    self.queue.push_back(DriverEvent::TurnCompleted {
                        turn_id,
                        stop: StopReason::Interrupted,
                        inputs: Vec::new(),
                    });
                }
            }

            /// Issue #278: the CLI of a running turn asks for a permission,
            /// or closes its last request.
            fn permission_event(&mut self, choice: u8) {
                if !self.driver_live || (self.cli_turn.is_none() && self.own_turn.is_none()) {
                    return;
                }
                if choice % 4 == 3
                    && let Some(id) = self.last_request.take()
                {
                    self.queue.push_back(DriverEvent::PermissionClosed { id });
                    return;
                }
                let id = PermissionId::from(self.next("p").as_str());
                self.last_request = Some(id.clone());
                let key = format!("k{}", choice % 3);
                self.keys.insert(id.clone(), key.clone());
                self.queue
                    .push_back(DriverEvent::PermissionRequest(Box::new(
                        crate::drivers::PermissionRequest {
                            id,
                            tool: "Bash".to_owned(),
                            input: serde_json::json!({}),
                            key,
                            note: None,
                            shell: None,
                        },
                    )));
            }

            /// #286: the store facts that a new actor reads
            /// (`SupervisorStore::start_facts`, section 6.5).
            fn start_facts(&self) -> StartFacts {
                let open_session =
                    self.store_row
                        .clone()
                        .map(|vendor| crate::store::OpenSessionFacts {
                            vendor,
                            origin: self.store_origin,
                            ready: self.store_ready,
                        });
                let handoff_pending = open_session
                    .as_ref()
                    .is_none_or(|open| open.origin == SessionOrigin::Restarted && !open.ready);
                StartFacts {
                    adopt: self.adopt.clone().filter(|_| !self.any_row),
                    handoff_note: self.ended_note.clone().filter(|_| handoff_pending),
                    open_session,
                }
            }

            /// #547: the open row of the store is the row of the session
            /// that the machine has open. Only then can `EndSessionWithNote`
            /// write (the actor gives `NotFound` else).
            fn handoff_row_open(&self) -> bool {
                self.store_row.is_some() && self.store_row == self.store_session
            }

            /// #286: the handoff note is in the store and no new session
            /// completed its first turn.
            fn note_owed(&self) -> bool {
                self.start_facts().handoff_note.is_some()
            }

            /// #286: the core crashes and starts again. The hub resets each
            /// claimed input of the member (`recover`), the startup closes
            /// each open request row and each open turn, and a new actor
            /// reads the store facts. A pending `EndSessionWithNote` is
            /// either committed or not (`commit`): a crash at each step of a
            /// handoff.
            fn crash(&mut self, commit: bool) {
                if self.stopped {
                    return;
                }
                // M4 (review of PR #341, P2-1): the stored status holds the
                // route of the last `SessionReady`, so that the new actor
                // (`MachineSetup.last_route`) knows it. A stored `None` with
                // `Subscription` in the machine gives no event either.
                assert!(
                    self.status_route == self.m.route
                        || (self.status_route.is_none()
                            && self.m.route == Some(Route::Subscription)),
                    "the stored route {:?} differs from the route of the machine at a crash: {:?}",
                    self.status_route,
                    self.m
                );
                if self.pending == Some(Pending::EndHandoff) && commit && self.handoff_row_open() {
                    self.store_row = None;
                    self.ended_note = self.pending_note.take();
                    // #311: a new handoff note is in the store.
                    self.fresh_guard = false;
                }
                self.pending_note = None;
                // `recover`: the hub has each claimed input again.
                let open: Vec<InputId> = self
                    .claimed
                    .iter()
                    .filter(|id| !self.finished.contains_key(*id))
                    .cloned()
                    .collect();
                for id in open {
                    self.claimed.remove(&id);
                }
                self.claims.clear();
                // `close_open_turns`.
                let open_turns: Vec<TurnId> = self.begun.difference(&self.ended).cloned().collect();
                self.ended.extend(open_turns);
                // `close_all_open_approvals`; a row of an earlier core takes
                // no answer.
                self.rows.clear();
                self.approvals.clear();
                self.opened.clear();
                self.last_request = None;
                self.pending = None;
                self.driver_live = false;
                self.driver_ready = false;
                self.driver_exited = false;
                self.cli_turn = None;
                self.steered.clear();
                self.held.clear();
                self.waiting = None;
                self.own_turn = None;
                self.queue.clear();
                self.failable.clear();
                self.must_fail.clear();
                self.session_fail = false;
                self.exit_in_prompt = false;
                self.app_stop_seen = false;
                self.fresh_asked = false;
                self.rate_limited = false;
                self.timer = false;
                self.ready_owed.clear();
                self.applying = None;
                self.resume_target = None;
                self.driver_route = None;
                self.key_released = false;
                self.own_seen = None;
                // M4: the answers of the side calls of the old actor are
                // lost with it.
                self.side.clear();
                self.steer_now.clear();
                self.steer_timer = false;
                self.crashes += 1;
                let facts = self.start_facts();
                self.expect_first = expected_first(&facts);
                self.store_session = self.store_row.clone();
                self.started_session = None;
                self.m = Machine::with_setup(
                    MachineSetup {
                        facts,
                        settings: self.settings.clone(),
                        capabilities: self.setup.capabilities(),
                        rules: self.store_rules.clone(),
                        // M4: a restart of the actor reads the route of the
                        // stored status, so it gives no `RouteChanged` again.
                        last_route: self.status_route,
                        ..MachineSetup::default()
                    },
                    counter_after(self.crashes),
                );
                self.give(Input::Begin);
            }

            /// #286: an Edit of the member row. Each choice changes one part.
            fn edit(&mut self, choice: u8) {
                let mut settings = self.settings.clone();
                match choice % 6 {
                    0 => settings.model = Some(format!("m{}", choice / 6 % 3)),
                    1 => {
                        settings.effort = [None, Some(Effort::Low), Some(Effort::High)]
                            [usize::from(choice / 6 % 3)];
                    }
                    2 => {
                        settings.permission_preset = [
                            PermissionPreset::Ask,
                            PermissionPreset::FullAuto,
                            PermissionPreset::EditWorktree,
                        ][usize::from(choice / 6 % 3)];
                    }
                    3 => {
                        settings.context_policy = [
                            ContextPolicy::Compact,
                            ContextPolicy::Restart,
                            ContextPolicy::Manual,
                        ][usize::from(choice / 6 % 3)];
                    }
                    4 => settings.compact_threshold = [50, 75, 90][usize::from(choice / 6 % 3)],
                    _ => settings.role = format!("role {}", choice / 6),
                }
                self.give(Input::Edited(settings));
            }

            /// #286: a command of the human or of the moderator about the
            /// context (section 8.2), or Start fresh (section 9.4). #459: the
            /// tools `compact` (with and with no keep text) and `restart` of
            /// the moderator.
            fn context_command(&mut self, choice: u8) {
                if choice % 8 == 7 {
                    // Start fresh: the machine takes it only in `error`.
                    self.give(Input::StartFresh);
                    return;
                }
                let (request, trigger) = match choice % 8 {
                    4 => (
                        ContextRequest::Compact {
                            keep: Some(MODERATOR_KEEP.to_owned()),
                        },
                        ContextTrigger::Moderator,
                    ),
                    5 => (
                        ContextRequest::Compact { keep: None },
                        ContextTrigger::Moderator,
                    ),
                    6 => (ContextRequest::Restart, ContextTrigger::Moderator),
                    0 => (
                        ContextRequest::Compact {
                            keep: Some("keep the plan".to_owned()),
                        },
                        ContextTrigger::Human,
                    ),
                    1 => (
                        ContextRequest::Compact { keep: None },
                        ContextTrigger::Human,
                    ),
                    2 => (ContextRequest::Restart, ContextTrigger::Human),
                    _ => (ContextRequest::ByPolicy, ContextTrigger::Moderator),
                };
                self.give(Input::Context { request, trigger });
            }

            /// #286: the human revokes an "Always allow" rule. The actor
            /// reads the rules again (`RulesChanged`).
            fn revoke(&mut self, choice: u8) {
                if self.store_rules.is_empty() {
                    return;
                }
                let at = usize::from(choice) % self.store_rules.len();
                self.store_rules.remove(at);
                self.give(Input::RulesChanged(self.store_rules.clone()));
            }

            /// #286: a usage report with a window (the threshold of section
            /// 8.2), or a rate limit of the provider in the running turn.
            fn usage_or_limit(&mut self, choice: u8) {
                if !self.driver_live {
                    return;
                }
                if choice.is_multiple_of(2) {
                    self.queue.push_back(DriverEvent::Usage {
                        context_tokens: u64::from(choice / 2 % 50) + 50,
                        context_window: Some(100),
                        input: 1,
                        output: 1,
                    });
                } else if let Some((id, turn_id)) = self.cli_turn.take() {
                    // The driver sends the error before the end of the turn
                    // (`ErrorKind::RateLimited`).
                    self.queue.push_back(DriverEvent::Error {
                        message: "limit".to_owned(),
                        kind: ErrorKind::RateLimited {
                            resets_at: (choice & 0x02 != 0).then_some(1_000),
                        },
                        recoverable: false,
                    });
                    let inputs = self.listed(id);
                    self.queue.push_back(DriverEvent::TurnCompleted {
                        turn_id,
                        stop: StopReason::Failed,
                        inputs,
                    });
                }
            }

            /// #286: the hub holds a claim (`docs/design-m2.md`, section
            /// 5.5), or the wake timer fires. The machine learns of a pause
            /// only from a claim, so a threshold request can run one time
            /// after a pause (`docs/design-m3.md`, section 8.2, #293): no
            /// check forbids it.
            fn hold_or_timer(&mut self, choice: u8) {
                if choice.is_multiple_of(3) || self.claims.is_empty() {
                    if std::mem::take(&mut self.timer) {
                        self.give(Input::Timer);
                    }
                    return;
                }
                let id = self.claims.remove(usize::from(choice) % self.claims.len());
                let hold = match choice % 6 {
                    1 => Hold {
                        reason: HoldReason::RoomPaused,
                        until: None,
                    },
                    // The updater (`docs/design-updater.md`, section 7.1).
                    4 => Hold {
                        reason: HoldReason::AppUpdate,
                        until: None,
                    },
                    _ => Hold {
                        reason: HoldReason::TurnLimit,
                        until: Some(2_000),
                    },
                };
                self.give(Input::ClaimHeld(id, hold));
            }

            /// Issue #278: the store result of a request, an answer of the
            /// human, or Stop turn.
            fn human_or_store(&mut self, choice: u8) {
                let pick = usize::from(choice / 4);
                match choice % 4 {
                    0 | 1 if !self.opened.is_empty() => {
                        let id = self.opened.remove(pick % self.opened.len());
                        let result = if choice.is_multiple_of(4) {
                            let approval = ApprovalId::from(self.next("ap").as_str());
                            self.approvals.push(approval.clone());
                            if !self.stopped {
                                self.rows.insert(approval.clone(), id.clone());
                            }
                            Ok(approval)
                        } else {
                            Err(StoreError::Conflict("x".to_owned()))
                        };
                        self.give(Input::ApprovalOpened(id, result));
                    }
                    2 if !self.approvals.is_empty() => {
                        let approval = self.approvals[pick % self.approvals.len()].clone();
                        let answer = match choice / 4 % 3 {
                            0 => ApprovalAnswer::AllowOnce,
                            1 => ApprovalAnswer::AlwaysAllow {
                                choice: "exact".to_owned(),
                            },
                            _ => ApprovalAnswer::Deny { reason: None },
                        };
                        self.give(Input::Answer { approval, answer });
                    }
                    _ => self.give(Input::StopTurn(stop_by(choice))),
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
                    Input::Driver(DriverEvent::Exited { .. } | DriverEvent::StoppedByApp) => {
                        Cause::Exited
                    }
                    Input::Prompted(_, Err(DriverError::Exited { .. })) => Cause::PromptExited,
                    // #371: a refused API key is a credential event as a
                    // login error is.
                    Input::Driver(DriverEvent::Error {
                        kind: ErrorKind::LoginNeeded | ErrorKind::ApiKeyRefused,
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
                // #307: the turn of the CLI that the machine knows of.
                match &input {
                    Input::Driver(DriverEvent::TurnStarted { turn_id })
                        if self.own_turn.as_ref() == Some(turn_id) =>
                    {
                        self.own_seen = Some(turn_id.clone());
                    }
                    Input::Driver(DriverEvent::TurnCompleted { turn_id, .. })
                        if self.own_seen.as_ref() == Some(turn_id) =>
                    {
                        self.own_seen = None;
                    }
                    _ => {}
                }
                // #286: a rate-limited turn ends with no counted attempt.
                self.rate_step = false;
                match &input {
                    Input::Driver(DriverEvent::Error {
                        kind: ErrorKind::RateLimited { .. },
                        ..
                    }) => self.rate_limited = true,
                    // The failed end of the turn of the limit. A stray end
                    // of an unknown turn that completed changes nothing.
                    Input::Driver(DriverEvent::TurnCompleted { stop, turn_id, .. }) => {
                        if *stop == StopReason::Failed {
                            self.rate_step = std::mem::take(&mut self.rate_limited);
                        } else if self.begun.contains(turn_id) {
                            self.rate_limited = false;
                        }
                    }
                    Input::Edited(settings) => self.settings = settings.clone(),
                    Input::Timer => {
                        self.timer = false;
                        self.steer_timer = false;
                    }
                    _ => {}
                }
                self.completed_inputs = match &input {
                    Input::Driver(DriverEvent::TurnCompleted { inputs, .. }) => inputs.clone(),
                    _ => Vec::new(),
                };
                if let Input::Claimed(id, Some(batch)) | Input::UrgentClaimed(id, Some(batch)) =
                    &input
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
                    (Input::CompactDone(_), Some(Pending::Compact))
                    | (Input::HandoffEnded(_), Some(Pending::EndHandoff))
                    | (Input::Applied(_), Some(Pending::Apply)) => true,
                    _ => false,
                };
                // Issue #150: the machine handles an exit at an `Exited` event,
                // at `Prompted(Err(Exited))`, and at the result of a `prompt`
                // call during which an `Exited` came.
                if matches!(input, Input::Driver(DriverEvent::StoppedByApp)) {
                    self.app_stop_seen = true;
                }
                self.exit_step = match &input {
                    Input::Driver(DriverEvent::Exited { .. } | DriverEvent::StoppedByApp) => {
                        if matches!(self.pending, Some(Pending::Prompt(_))) {
                            self.exit_in_prompt = true;
                        }
                        true
                    }
                    Input::Prompted(_, Err(DriverError::LoginNeeded(_))) if ends_call => {
                        self.exit_in_prompt = false;
                        false
                    }
                    Input::Prompted(..) if ends_call => {
                        std::mem::take(&mut self.exit_in_prompt) || cause == Cause::PromptExited
                    }
                    Input::Prompted(..) => cause == Cause::PromptExited,
                    _ => false,
                };
                self.login_step = ends_call
                    && matches!(input, Input::Prompted(_, Err(DriverError::LoginNeeded(_))));
                self.turn_running_step = ends_call
                    && !self.exit_step
                    && matches!(input, Input::Prompted(_, Err(DriverError::TurnRunning)));
                if (ends_call
                    && matches!(
                        input,
                        Input::Started(Err(DriverError::Exited { .. }))
                            | Input::Resumed(Err(DriverError::Exited { .. }))
                            | Input::Prompted(_, Err(DriverError::Exited { .. }))
                    ))
                    || cause == Cause::Exited
                {
                    self.driver_exited = true;
                }
                if ends_call && !self.stopped {
                    self.pending = None;
                    match &input {
                        Input::ProviderFailed(_) => {
                            self.driver_live = false;
                            self.driver_route = None;
                            self.key_released = false;
                        }
                        Input::Started(Ok(id)) => {
                            self.driver_ready = true;
                            self.started_session = Some(id.clone());
                        }
                        Input::Resumed(Ok(())) => self.driver_ready = true,
                        // #279: one write ended the old row with the note.
                        Input::HandoffEnded(Ok(())) => {
                            // The actor: the owed mark of the session ends
                            // with its row. A failed write keeps it (#547).
                            if let Some(vendor) = self.store_session.take() {
                                self.ready_owed.remove(&vendor);
                            }
                            self.store_row = None;
                            self.ended_note = self.pending_note.take();
                            // #311: a new handoff note is in the store.
                            self.fresh_guard = false;
                        }
                        Input::HandoffEnded(Err(_)) => self.pending_note = None,
                        // #286: the process has the values of the Edit.
                        Input::Applied(Ok(())) => {
                            if let Some(values) = self.applying.take() {
                                self.process = values;
                            }
                        }
                        Input::Applied(Err(_)) => self.applying = None,
                        _ => {}
                    }
                }
                let was_stopped = self.stopped;
                self.stop_was_asked = self.m.stop_asked();
                self.step_before = self.m.context.step_runs();
                if matches!(input, Input::StartFresh) && self.m.state() == MemberState::Error {
                    self.fresh_asked = true;
                    // #286: Start fresh replaces the first turn of the facts.
                    self.expect_first = None;
                }
                // #286 (design-m3 6.5): a resume of a session that is not
                // ready runs its first turn again. `UnknownSession` carries a
                // handoff or a Start fresh to the new session.
                // A launch result in `error` is ignored: a Start fresh that
                // waited for the call runs instead (#306).
                let unknown = ends_call
                    && self.m.state() != MemberState::Error
                    && matches!(input, Input::Resumed(Err(DriverError::UnknownSession(_))));
                let carry = self
                    .m
                    .resume_kind
                    .filter(|kind| *kind != FirstTurnKind::Adopted);
                self.keep_note_step = unknown && carry == Some(FirstTurnKind::Handoff);
                // M4 (`docs/design-m4.md`, section 6.3): the route of the
                // driver, and the release of the API-key route.
                self.route_before = self.m.route;
                self.late_step = self.m.steer.late_turn().cloned();
                match &input {
                    Input::Driver(DriverEvent::SessionReady { route, .. })
                        if !matches!(self.m.state(), MemberState::Error | MemberState::Stopped)
                            && self
                                .m
                                .launch
                                .as_ref()
                                .is_some_and(|launch| launch.ready.is_none()) =>
                    {
                        self.driver_route = Some(*route);
                        if *route == Route::Subscription {
                            self.key_released = false;
                        }
                    }
                    Input::ReleaseKeyRoute
                        if !was_stopped
                            && self.driver_live
                            && self.driver_route != Some(Route::Subscription) =>
                    {
                        self.key_released = true;
                    }
                    _ => {}
                }
                // Issue #352: the end of the late held turn in this step.
                let late_end = matches!(
                    &input,
                    Input::Driver(DriverEvent::TurnCompleted { turn_id, .. })
                        if self.late_step.as_ref() == Some(turn_id)
                );
                self.steer_rows.clear();
                self.steer_rows_finished.clear();
                let held_before = self.m.steer.steer_held();
                // #371: the member error of a credential event.
                let credential = match &input {
                    Input::Driver(DriverEvent::Error {
                        kind: ErrorKind::LoginNeeded,
                        ..
                    }) => Some(MemberErrorKind::LoginNeeded),
                    Input::Driver(DriverEvent::Error {
                        kind: ErrorKind::ApiKeyRefused,
                        ..
                    }) => Some(MemberErrorKind::ApiKeyRefused),
                    _ => None,
                };
                let error_before = self.m.state() == MemberState::Error;
                let effects = step(&mut self.m, input);
                if was_stopped {
                    for effect in &effects {
                        assert!(
                            // M3: a command after the shutdown gets its reply.
                            matches!(effect, Effect::Log(_) | Effect::Reply(_))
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
                // #371: a credential event stops the member with its own
                // kind: no hold, and no claim until a Retry.
                if let Some(kind) = credential
                    && !error_before
                {
                    let status = self.m.status();
                    assert_eq!(status.state, MemberState::Error, "{effects:?}");
                    assert_eq!(status.error.map(|error| error.kind), Some(kind));
                    assert_eq!(status.hold, None);
                    assert!(
                        !effects.iter().any(|effect| matches!(
                            effect,
                            Effect::Claim(_) | Effect::WakeAt { .. }
                        )),
                        "{effects:?}"
                    );
                }
                // Issue #352 (section 7.7): each `steered` row belongs to an
                // input that ended in this step with `done` or a counted
                // attempt.
                for input in &self.steer_rows {
                    assert!(
                        self.steer_rows_finished.contains(input),
                        "a steered row of {input} with no finish that the model got: {effects:?}"
                    );
                }
                // Issue #352, item 1: a Stop turn of the human during a held
                // steer wins at row 16, also after the interrupt of row 21:
                // the stop stays, and the machine interrupts the started
                // turn.
                if self.stop_was_asked
                    && held_before
                    && effects
                        .iter()
                        .any(|effect| matches!(effect, Effect::BeginTurn { .. }))
                {
                    assert!(
                        self.m.stop_asked() && effects.contains(&Effect::Interrupt),
                        "the held turn after Stop turn runs with no stop: {:?}, {effects:?}",
                        self.m
                    );
                }
                // Issue #352, item 2: the M2 rate-limit rule holds for a late
                // held turn. A failed end with a rate limit and no Stop turn
                // makes the member `held` (or `error` after too many limits).
                // Issue #400: with `release_owed`, the same step drops the
                // driver and launches it again (design-m4 6.3). "A
                // rate-limited hold stays over the launch, as for a reload
                // (#248)" (design-m4 16, "The gate launches the new
                // driver"): the member is `starting` and keeps the hold for
                // the end of the launch.
                if late_end
                    && self.rate_step
                    && !self.stop_was_asked
                    && !self.m.steer.steer_held()
                    && self.m.cli_turn.is_none()
                {
                    let kept = self.m.state() == MemberState::Starting
                        && effects.contains(&Effect::DropDriver)
                        && self
                            .m
                            .kept_rate_hold
                            .is_some_and(|hold| hold.reason == HoldReason::RateLimited);
                    assert!(
                        kept || matches!(self.m.state(), MemberState::Held | MemberState::Error),
                        "a rate-limited late held turn gives no hold: {:?}, {effects:?}",
                        self.m
                    );
                }
                // The member is never `idle` while the first turn that the
                // facts require did not run.
                assert!(
                    self.expect_first.is_none() || self.m.state() != MemberState::Idle,
                    "a session that is not ready is idle with no first turn: {:?}, {effects:?}",
                    self.expect_first
                );
                if unknown && effects.contains(&Effect::Start) {
                    self.expect_first = carry;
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
                // Issue #278: requests make the member `needs_approval`.
                // #279: `compacting` only in a step. #286: holds come from
                // the hub and from rate limits.
                assert_eq!(
                    status.state == MemberState::Compacting,
                    self.m.context.step_runs()
                        && !matches!(self.m.state(), MemberState::Error | MemberState::Stopped),
                    "{:?}",
                    self.m
                );
                if cause == Cause::Shutdown {
                    assert_eq!(self.m.state(), MemberState::Stopped);
                    assert_eq!(effects.last(), Some(&Effect::ShutdownDriver));
                }
                self.check_approvals();
                // M4: the result of a steer comes before the next input.
                while let Some(answer) = self.steer_now.pop_front() {
                    self.give(answer);
                }
            }

            /// Issue #278 (review round 1 of PR #297, P1-1): with no turn,
            /// no stop is asked, the member is not `needs_approval`, and no
            /// request is known. Each open row of the tray has a live
            /// request.
            fn check_approvals(&self) {
                if self.m.state() == MemberState::Stopped {
                    return;
                }
                if self.m.turn.is_none() && self.m.cli_turn.is_none() {
                    // M4 (row 18): Stop turn stops a held steer too.
                    assert!(
                        !self.m.stop_asked() || self.m.steer.steer_held(),
                        "a stop with no turn: {:?}",
                        self.m
                    );
                    assert_ne!(
                        self.m.state(),
                        MemberState::NeedsApproval,
                        "needs_approval with no turn: {:?}",
                        self.m
                    );
                    assert!(
                        self.m.approval.is_empty(),
                        "requests with no turn: {:?}",
                        self.m
                    );
                }
                let open = self.m.approval.open_ids();
                for (row, request) in &self.rows {
                    assert!(
                        open.contains(request),
                        "the open row {row} has no live request: {:?}",
                        self.m
                    );
                }
            }

            fn check(&mut self, effect: &Effect, cause: Cause, turn_started: bool, last: bool) {
                let is_call = matches!(
                    effect,
                    Effect::Start
                        | Effect::Resume(_)
                        | Effect::PromptFirstTurn(..)
                        | Effect::Prompt(..)
                        | Effect::DropDriver
                        | Effect::Compact(_)
                        | Effect::PromptHandoff(_)
                        | Effect::EndSessionWithNote { .. }
                );
                if is_call {
                    assert!(
                        self.pending.is_none(),
                        "{effect:?} while {:?} is pending",
                        self.pending
                    );
                }
                // M4 (`docs/design-m4.md`, section 6.3): after
                // `ReleaseKeyRoute`, no turn and no step starts on a driver
                // that can be on the API key.
                if matches!(
                    effect,
                    Effect::PromptFirstTurn(..)
                        | Effect::Prompt(..)
                        | Effect::Compact(_)
                        | Effect::PromptHandoff(_)
                        | Effect::Apply { .. }
                        | Effect::Steer(..)
                ) {
                    assert!(
                        !self.key_released,
                        "{effect:?} on a driver of the API key after ReleaseKeyRoute: {:?}",
                        self.m
                    );
                    // #307: also a turn of the CLI that began during a step
                    // keeps the member busy until its end.
                    assert!(
                        self.own_seen.is_none(),
                        "{effect:?} while the turn {:?} of the CLI runs: {:?}",
                        self.own_seen,
                        self.m
                    );
                }
                // M4 (section 7.6): while the CLI holds a steered input as
                // its next turn, no call that needs no turn goes to it. (A
                // second steer can go: the turn that holds the first one can
                // still run, and else the driver refuses it.)
                if matches!(
                    effect,
                    Effect::PromptFirstTurn(..)
                        | Effect::Prompt(..)
                        | Effect::Compact(_)
                        | Effect::PromptHandoff(_)
                        | Effect::Apply { .. }
                ) {
                    assert!(
                        self.held.is_empty(),
                        "{effect:?} while the CLI holds {:?}: {:?}",
                        self.held,
                        self.m
                    );
                }
                if matches!(effect, Effect::PromptFirstTurn(..) | Effect::Prompt(..)) {
                    assert!(
                        !self.driver_exited,
                        "{effect:?} on a driver that exited (design 2.2)"
                    );
                }
                // #459 (A13): the keep text of the moderator comes only with
                // the line of the moderator.
                if let Effect::Prompt(_, _, extras) = effect
                    && let Some(note) = &extras.keep
                {
                    // A note of the human is never the text of the
                    // moderator, and the part of the moderator is only its
                    // text.
                    assert!(
                        note.human
                            .as_deref()
                            .is_none_or(|text| text == "keep the plan"),
                        "{note:?}"
                    );
                    assert!(
                        note.moderator
                            .as_deref()
                            .is_none_or(|text| text == MODERATOR_KEEP),
                        "{note:?}"
                    );
                }
                match effect {
                    Effect::Start | Effect::Resume(_) => {
                        if matches!(effect, Effect::Resume(_)) {
                            // A Retry launched first: no Start fresh follows.
                            self.fresh_asked = false;
                        }
                        self.driver_exited = false;
                        self.app_stop_seen = false;
                        assert!(!self.driver_live, "{effect:?} with a live driver");
                        if let Effect::Resume(id) = effect {
                            // #286: an adoption resumes the session of
                            // `adopt_session` while the member has no row.
                            let adoption = !self.any_row && self.adopt.as_ref() == Some(id);
                            assert!(
                                adoption || Some(id) == self.store_session.as_ref(),
                                "{effect:?} of no open session and no adoption"
                            );
                        }
                        self.resume_target = match effect {
                            Effect::Resume(id) => Some(id.clone()),
                            _ => None,
                        };
                        // #286: the new process reads the member row.
                        self.process = process_values(&self.settings);
                        self.applying = None;
                        self.rate_limited = false;
                        self.pending = Some(Pending::Launch {
                            resume: matches!(effect, Effect::Resume(_)),
                        });
                        self.turn_event_since_launch = false;
                        self.driver_live = true;
                        self.driver_ready = false;
                        // M4: the new launch checks its route again.
                        self.driver_route = None;
                        self.key_released = false;
                        self.own_seen = None;
                        self.cli_turn = None;
                        self.steered.clear();
                        self.held.clear();
                        self.waiting = None;
                        self.own_turn = None;
                        self.queue.clear();
                    }
                    Effect::PromptFirstTurn(id, _) | Effect::Prompt(id, ..) => {
                        assert!(self.driver_live && self.driver_ready, "{effect:?}");
                        match effect {
                            Effect::PromptFirstTurn(_, kind) => {
                                // #286: a handoff note is never lost. After a
                                // crash, the first turn carries the note of
                                // the store; the actor reads it there. The
                                // same for each kind of the table of 6.5, and
                                // for a kind that `UnknownSession` carried.
                                if let Some(expected) = self.expect_first.take() {
                                    assert_eq!(
                                        *kind, expected,
                                        "the first turn that the store facts or a carried kind require"
                                    );
                                }
                                if *kind == FirstTurnKind::Handoff {
                                    // #311: a Start fresh never gets an old
                                    // note, also after a crash, when its
                                    // session writes succeeded.
                                    assert!(
                                        !self.fresh_guard,
                                        "a handoff first turn after a Start fresh: {:?}",
                                        self.m
                                    );
                                    assert!(
                                        self.note_owed(),
                                        "a handoff first turn, and the store has no note for it: {:?}",
                                        self.m
                                    );
                                }
                            }
                            _ => {
                                // #286 (section 10.1): no delivery turn starts
                                // with the values from before an Edit. A batch
                                // that the machine took before the `Edited`
                                // input started with the old values: the
                                // window of section 10.1 (#293) is legal, and
                                // this check applies only after the input.
                                // Section 10.1 is about delivery turns, so a
                                // first turn, a `Compact` or a `PromptHandoff`
                                // after an Edit has no such check.
                                assert_eq!(
                                    self.process,
                                    process_values(&self.settings),
                                    "a delivery turn with the values before the Edit"
                                );
                            }
                        }
                        // One turn at a time.
                        assert!(
                            self.cli_turn.is_none() && self.waiting.is_none(),
                            "{effect:?} while {:?} runs",
                            self.cli_turn
                        );
                        if let Effect::Prompt(..) = effect {
                            assert!(self.claimed.contains(id), "{id} was not claimed");
                            assert!(!self.finished.contains_key(id), "{id} is finished");
                            assert!(self.prompted.insert(id.clone()));
                        }
                        self.pending = Some(Pending::Prompt(id.clone()));
                        self.first_prompt = matches!(effect, Effect::PromptFirstTurn(..));
                        self.exit_in_prompt = false;
                    }
                    Effect::Claim(id) => {
                        assert!(
                            !self.claims.contains(id)
                                && !self.claimed.contains(id)
                                && !self.urgent.contains(id),
                            "a claim ID was used again"
                        );
                        self.claims.push(id.clone());
                    }
                    Effect::FinishInputs {
                        inputs,
                        outcome,
                        turn,
                    } => {
                        assert!(!inputs.is_empty());
                        // Issue #150: at an exit, an attempt counts only
                        // when the turn began.
                        let began = turn.as_ref().is_some_and(|turn| self.begun.contains(turn));
                        if self.login_step {
                            assert_eq!(
                                *outcome,
                                InputOutcome::Retry {
                                    count_attempt: false
                                },
                                "a login error counts no attempt"
                            );
                        }
                        if self.exit_step {
                            // M5 (section 18): a stop of the app counts no
                            // attempt.
                            assert_eq!(
                                *outcome,
                                InputOutcome::Retry {
                                    count_attempt: began && !self.app_stop_seen
                                },
                                "an exit counts an attempt only after TurnStarted"
                            );
                        }
                        if self.turn_running_step {
                            assert_eq!(
                                *outcome,
                                InputOutcome::Retry {
                                    count_attempt: false
                                },
                                "TurnRunning from prompt counts no attempt"
                            );
                        }
                        let listed = inputs.iter().all(|id| self.completed_inputs.contains(id));
                        if cause == Cause::Completed(StopReason::Failed) && listed {
                            if self.stop_was_asked {
                                // #286 (design-m3 10.2): after Stop turn, a
                                // failed turn finishes its inputs as done.
                                assert_eq!(
                                    *outcome,
                                    InputOutcome::Done,
                                    "a stopped turn that failed is not done"
                                );
                            } else if self.rate_step {
                                // #286 (design-m2 6.2): a rate-limited turn
                                // returns its input with no attempt.
                                assert_eq!(
                                    *outcome,
                                    InputOutcome::Retry {
                                        count_attempt: false
                                    },
                                    "a rate-limited turn counts an attempt"
                                );
                            }
                        }
                        for id in inputs {
                            let n = self.finished.entry(id.clone()).or_default();
                            *n += 1;
                            assert_eq!(*n, 1, "{id} is finished two times");
                            if cause == Cause::Failure {
                                // The same finish again, after a failure.
                                continue;
                            }
                            // Issue #352 (section 7.7): one `steered` row for
                            // each delivery attempt that the model got. A
                            // steered input that a turn lists and that ends
                            // `done` or with a counted attempt has its row;
                            // one that returns with no attempt has none.
                            let got = matches!(
                                outcome,
                                InputOutcome::Done
                                    | InputOutcome::Retry {
                                        count_attempt: true
                                    }
                            );
                            if self.steer_rows.contains(id) {
                                assert!(got, "a steered row of {id} with {outcome:?}");
                                self.steer_rows_finished.push(id.clone());
                            } else if self.urgent.contains(id)
                                && self.completed_inputs.contains(id)
                                && matches!(cause, Cause::Completed(_))
                            {
                                assert!(!got, "no steered row of {id} with {outcome:?}");
                            }
                            // M4 (section 7.6): an urgent input that no
                            // `TurnCompleted` lists did not run: it goes back
                            // with no attempt and no turn ID, from any input.
                            if self.urgent.contains(id) && !self.completed_inputs.contains(id) {
                                assert_eq!(
                                    (turn, outcome),
                                    (
                                        &None,
                                        &InputOutcome::Retry {
                                            count_attempt: false
                                        }
                                    ),
                                    "the urgent input {id} that did not run: {:?}",
                                    self.m
                                );
                                continue;
                            }
                            match outcome {
                                InputOutcome::Done => {
                                    assert!(self.prompted.contains(id));
                                    // Issue #278: after Stop turn, also a
                                    // failed turn is done (section 10.2).
                                    assert!(
                                        matches!(
                                            cause,
                                            Cause::Completed(
                                                StopReason::Completed | StopReason::Interrupted
                                            )
                                        ) || (cause == Cause::Completed(StopReason::Failed)
                                            && self.stop_was_asked)
                                    );
                                    // Issues #195, #201: only a turn that
                                    // lists the input finishes it. A turn of
                                    // the CLI lists it only when the CLI took
                                    // the input into it.
                                    assert!(
                                        self.completed_inputs.contains(id),
                                        "{id} is done by a turn that does not list it"
                                    );
                                }
                                InputOutcome::Retry {
                                    count_attempt: true,
                                } => {
                                    assert!(self.prompted.contains(id));
                                    if cause == Cause::Completed(StopReason::Failed) {
                                        assert!(
                                            self.completed_inputs.contains(id),
                                            "{id} is retried by a turn that does not list it"
                                        );
                                    }
                                    assert!(
                                        matches!(
                                            cause,
                                            Cause::Completed(StopReason::Failed)
                                                | Cause::Exited
                                                | Cause::PromptExited
                                                | Cause::CallResult
                                        ),
                                        "a counted retry from {cause:?}"
                                    );
                                }
                                InputOutcome::Retry {
                                    count_attempt: false,
                                } => {
                                    // #286: a rate-limited turn counts no
                                    // attempt (`docs/design-m2.md`, 6.5).
                                    // M4 (rows 16 and 21): a late held turn
                                    // that the interrupt of the machine ended.
                                    let late = turn.is_some()
                                        && *turn == self.late_step
                                        && matches!(
                                            cause,
                                            Cause::Completed(
                                                StopReason::Interrupted | StopReason::Failed
                                            )
                                        );
                                    assert!(
                                        matches!(
                                            cause,
                                            Cause::Shutdown
                                                | Cause::LoginEvent
                                                | Cause::CallResult
                                                | Cause::Claimed
                                                | Cause::Exited
                                                | Cause::PromptExited
                                        ) || self.rate_step
                                            || late,
                                        "a retry with no count from {cause:?}"
                                    );
                                }
                            }
                        }
                    }
                    Effect::OpenSession { vendor, origin, .. } => {
                        if cause == Cause::Failure {
                            // The same write again.
                            assert_eq!(self.store_session.as_ref(), Some(vendor));
                        } else if *origin == SessionOrigin::Adopted {
                            // #286 (section 9.3): the adopted session is
                            // durable at `Resumed(Ok)`, before its turn.
                            assert!(self.store_session.is_none());
                            assert_eq!(Some(vendor), self.adopt.as_ref());
                            assert_eq!(Some(vendor), self.resume_target.as_ref());
                            self.store_session = Some(vendor.clone());
                        } else {
                            // PRD 6.1: only a session whose first turn ran.
                            assert!(
                                self.turn_event_since_launch,
                                "OpenSession before the first turn ran"
                            );
                            assert!(self.store_session.is_none());
                            assert_eq!(Some(vendor), self.started_session.as_ref());
                            self.store_session = Some(vendor.clone());
                        }
                        // The actor: an open of the session of the open row
                        // is a success (design 4.2).
                        let other_row = self.store_row.as_ref().is_some_and(|row| row != vendor);
                        if self.session_fail || other_row {
                            self.must_fail.push(effect.clone());
                        } else if self.store_row.as_ref() != Some(vendor) {
                            self.store_row = Some(vendor.clone());
                            self.store_origin = *origin;
                            // #311: one owed mark for each session row.
                            self.store_ready = self.ready_owed.remove(vendor);
                            self.any_row = true;
                        }
                    }
                    Effect::BeginTurn { turn, input } => {
                        assert!(turn_started);
                        // M4 (row 16): the turn of a held steer is the turn
                        // of its input; the M1 rules of a turn apply to it.
                        if let Some(id) = input {
                            self.urgent.remove(id);
                        }
                        assert!(self.begun.insert(turn.clone()), "{turn} began two times");
                    }
                    Effect::EndTurn { turn, .. } => {
                        assert!(self.begun.contains(turn));
                        assert!(self.ended.insert(turn.clone()), "{turn} ended two times");
                    }
                    Effect::MarkCliTurn(turn) => {
                        assert!(self.begun.contains(turn), "{turn} did not begin");
                        assert!(
                            self.own_turns.contains(turn),
                            "{turn} is the turn of a prompt"
                        );
                    }
                    Effect::Transcript(item) => assert!(self.begun.contains(&item.turn)),
                    Effect::MemberWarning(_) => {}
                    Effect::DropDriver => {
                        self.driver_live = false;
                        self.driver_ready = false;
                        self.driver_route = None;
                        self.key_released = false;
                        self.own_seen = None;
                        self.cli_turn = None;
                        self.steered.clear();
                        self.held.clear();
                        self.waiting = None;
                        self.own_turn = None;
                        self.queue.clear();
                    }
                    Effect::EndSession { vendor, keep_note } => {
                        // #286: a failed end that the machine sends again is
                        // the same write, not a new end.
                        if cause != Cause::Failure {
                            // #306: the machine ends the session that it has
                            // open (Start fresh, `UnknownSession`), and only
                            // the lost session of a handoff keeps the note.
                            assert_eq!(self.store_session.take().as_ref(), Some(vendor));
                            assert_eq!(*keep_note, self.keep_note_step, "{effect:?}");
                        }
                        // The actor: the owed mark of the session ends with
                        // its row.
                        self.ready_owed.remove(vendor);
                        // The store (`end_open_session`): only the open row
                        // of `vendor` ends, so a late end never ends a newer
                        // row (the second case of #306).
                        if self.session_fail {
                            self.must_fail.push(effect.clone());
                            // #311: a failed session write is the window of
                            // a double fault (a crash before its retry).
                            self.fresh_guard = false;
                        } else if self.store_row.as_ref() == Some(vendor) {
                            self.store_row = None;
                            if !keep_note {
                                // The newest ended row has no note.
                                self.ended_note = None;
                            }
                            // With `keep_note` it has the note of the row
                            // that ended before it: `ended_note` stays.
                        }
                    }
                    Effect::ShutdownDriver => {
                        assert!(last, "ShutdownDriver is not the last effect");
                        self.stopped = true;
                        self.key_released = false;
                        self.own_seen = None;
                        self.pending = None;
                        self.driver_live = false;
                        self.cli_turn = None;
                        self.steered.clear();
                        self.held.clear();
                        self.waiting = None;
                        self.own_turn = None;
                        self.queue.clear();
                    }
                    // M4: the stored status holds the route.
                    Effect::SetStatus(status) => self.status_route = status.route,
                    Effect::Log(_) => {}
                    // #286: a hold of the hub or a rate limit.
                    // M4: the time limit of a held steer (row 15).
                    Effect::WakeAt { .. } if self.m.steer.steer_held() => self.steer_timer = true,
                    Effect::WakeAt { .. } => self.timer = true,
                    // The inputs of this test hold no stop: the machine
                    // gives no such effect.
                    Effect::StopDriver => {
                        panic!("{effect:?}: no M2 input gives this effect here");
                    }
                    // M3: the commands of this test get the reply of a stub
                    // (`docs/design-m3.md`, section 6.3).
                    Effect::Reply(_) => {}
                    // M4 (`docs/design-m4.md`, section 7.6; issue 3.1): the
                    // hub gives an urgent batch to two claims of three. Each
                    // claim has a new ID, and only a running member claims.
                    Effect::ClaimUrgent(id) => {
                        assert!(
                            self.urgent.insert(id.clone())
                                && !self.claims.contains(id)
                                && !self.claimed.contains(id),
                            "an urgent claim ID was used again"
                        );
                        assert_eq!(self.m.state(), MemberState::Running, "{:?}", self.m);
                        // The actor waits for the hub in the effect, so the
                        // answer comes before the next input. One answer of
                        // three comes later (an order that the actor does
                        // not give, to test rows 8 and 9 in more states).
                        let batch = (!self.steer_plan.is_multiple_of(3)).then(batch);
                        let answer = Input::UrgentClaimed(id.clone(), batch);
                        if self.steer_plan % 3 == 2 && self.steer_plan & 0x40 != 0 {
                            self.side.push(answer);
                        } else {
                            self.steer_now.push_back(answer);
                        }
                    }
                    // The driver takes the steer into the running turn,
                    // holds it as the next turn, cancels it, refuses it, or
                    // stops its process (a timeout of the write).
                    Effect::Steer(id, _) => {
                        assert!(self.pending.is_none(), "{effect:?} with a pending call");
                        assert!(self.claimed.contains(id), "{id} was not claimed");
                        // Review of PR #350, P2-2: the conditions of a steer
                        // (row 1, and row 9 for a late batch).
                        assert!(
                            !self.m.stop_asked(),
                            "{effect:?} after Stop turn: {:?}",
                            self.m
                        );
                        assert_eq!(self.m.state(), MemberState::Running, "{:?}", self.m);
                        assert!(
                            self.m.approval.open_ids().is_empty(),
                            "{effect:?} with an open request: {:?}",
                            self.m
                        );
                        assert!(
                            self.m.turn.as_ref().is_some_and(|turn| turn.begun
                                && !turn.first
                                && !turn.handoff
                                && turn.id.is_some()),
                            "{effect:?} outside a delivery turn that began: {:?}",
                            self.m
                        );
                        // The bits above the sub-action of action 30.
                        let plan = (self.steer_plan >> 3) % 6;
                        let answer = if self.cli_turn.is_none() {
                            Err(DriverError::NotSteerable("no turn"))
                        } else {
                            match plan {
                                0 | 1 => {
                                    self.prompted.insert(id.clone());
                                    self.steered.push(id.clone());
                                    Ok(())
                                }
                                2 => {
                                    self.prompted.insert(id.clone());
                                    self.held.push(id.clone());
                                    Ok(())
                                }
                                3 => {
                                    self.queue.push_back(DriverEvent::InputsCancelled {
                                        inputs: vec![id.clone()],
                                    });
                                    Ok(())
                                }
                                4 => Err(DriverError::NotSteerable("refused")),
                                _ => {
                                    self.prompted.insert(id.clone());
                                    self.cli_turn = None;
                                    self.waiting = None;
                                    self.own_turn = None;
                                    self.steered.clear();
                                    self.held.clear();
                                    self.queue.push_back(DriverEvent::Exited { code: None });
                                    Err(DriverError::Timeout(Duration::from_secs(2)))
                                }
                            }
                        };
                        self.steer_now.push_back(Input::Steered(id.clone(), answer));
                    }
                    Effect::SteerTranscript { turn, input } => {
                        assert!(self.begun.contains(turn), "{effect:?}");
                        // The row comes before the finish of its input.
                        assert!(
                            self.completed_inputs.contains(input)
                                && !self.finished.contains_key(input),
                            "{effect:?}"
                        );
                        assert!(!self.steer_rows.contains(input), "two rows: {effect:?}");
                        self.steer_rows.push(input.clone());
                    }
                    // #311 (`docs/design-m4.md`, section 13.1): the store
                    // clears the note that waits for the next start
                    // (`drop_handoff_note`, the rule of `start_facts`).
                    Effect::DropHandoffNote => {
                        // Review of PR #341, P3-1: the actor writes the new
                        // note inside `EndSessionWithNote`, so a drop while
                        // that write is pending would clear the new note.
                        assert!(
                            self.pending != Some(Pending::EndHandoff),
                            "DropHandoffNote during the write of a handoff note: {:?}",
                            self.m
                        );
                        assert!(
                            self.m.start_kind == FirstTurnKind::StartFresh
                                || self.m.resume_kind == Some(FirstTurnKind::StartFresh),
                            "DropHandoffNote with no Start fresh: {:?}",
                            self.m
                        );
                        if self.session_fail {
                            self.must_fail.push(effect.clone());
                            self.fresh_guard = false;
                        } else if self.store_row.is_none()
                            || (self.store_origin == SessionOrigin::Restarted && !self.store_ready)
                        {
                            self.ended_note = None;
                        }
                    }
                    // Issue #278: requests, answers and Stop turn.
                    Effect::OpenApproval(new) => self.opened.push(new.permission_id.clone()),
                    Effect::AnswerPermission {
                        id,
                        decision,
                        record,
                    } => {
                        let key = self.keys.get(id).cloned().unwrap_or_default();
                        if let Some((row, state, remember)) = record {
                            self.rows.remove(row);
                            // #286: an "Always allow" answer writes the rule.
                            if *state == ApprovalState::Allowed && remember.is_some() {
                                self.store_rules.push(ApprovalRule {
                                    id: row.clone(),
                                    tool: "Bash".to_owned(),
                                    match_key: key,
                                    starts: None,
                                });
                            }
                        } else if *decision == Decision::Allow {
                            // #286: an allow with no row is the allow of a
                            // rule. No rule lives in the machine with no
                            // row in the store.
                            assert!(
                                self.store_rules.iter().any(|rule| rule.match_key == key),
                                "an allow by a rule that the store does not have: {key}"
                            );
                        }
                        if *decision == Decision::DenyAndStop {
                            self.interrupt_turn();
                        }
                    }
                    Effect::Interrupt => self.interrupt_turn(),
                    Effect::CloseApprovals(Some(id)) => {
                        self.rows.retain(|_, request| request != id);
                    }
                    Effect::CloseApprovals(None) => self.rows.clear(),
                    Effect::PermissionLog { .. } => {}
                    // #279: the compaction step, the handoff turn and the
                    // write of the note.
                    Effect::Compact(keep) => {
                        // #459 (A13): the keep text of the moderator never
                        // goes into the compaction call.
                        assert!(
                            !keep
                                .as_deref()
                                .is_some_and(|text| text.contains(MODERATOR_KEEP)),
                            "the keep text of the moderator is in the compaction call"
                        );
                        assert!(self.driver_live && self.driver_ready, "{effect:?}");
                        assert!(self.cli_turn.is_none() && self.waiting.is_none());
                        self.pending = Some(Pending::Compact);
                    }
                    Effect::PromptHandoff(id) => {
                        assert!(self.driver_live && self.driver_ready, "{effect:?}");
                        assert!(self.cli_turn.is_none() && self.waiting.is_none());
                        self.pending = Some(Pending::Prompt(id.clone()));
                        // As a first turn: the CLI starts no turn of its own
                        // during it.
                        self.first_prompt = true;
                        self.exit_in_prompt = false;
                    }
                    Effect::EndSessionWithNote { vendor, note } => {
                        assert_eq!(Some(vendor), self.store_session.as_ref());
                        // The actor forgets the owed mark only when the
                        // write succeeds (`HandoffEnded(Ok)`, issue #547).
                        self.pending = Some(Pending::EndHandoff);
                        self.pending_note = Some(note.clone());
                    }
                    Effect::RoomEvent(kind) => match kind {
                        // Issue #280: Start fresh adds `Restarted`.
                        RoomEventKind::Restarted {
                            reason: crate::model::RestartReason::StartFresh,
                            ..
                        } => {
                            assert!(std::mem::take(&mut self.fresh_asked), "{effect:?}");
                            // #311: the writes of this Start fresh came in
                            // this step, before the event.
                            self.fresh_guard = !self.session_fail;
                        }
                        // M4 (section 6.3): a `SessionReady` on another
                        // route than the last session, not `None` to
                        // `Subscription`.
                        RoomEventKind::RouteChanged { route, .. } => {
                            assert_ne!(self.route_before, Some(*route), "{effect:?}");
                            assert_ne!(
                                self.event_route,
                                Some(*route),
                                "a RouteChanged repeats the last one: {:?}",
                                self.m
                            );
                            self.event_route = Some(*route);
                            assert!(
                                self.route_before.is_some() || *route != Route::Subscription,
                                "{effect:?} for a new member on the subscription"
                            );
                        }
                        // #279: a compaction of the provider can come in
                        // each state.
                        RoomEventKind::Compacted { .. } => {}
                        // #279: the end of a compaction or handoff step that
                        // ran before this input.
                        RoomEventKind::CompactionFailed { .. }
                        | RoomEventKind::Restarted { .. }
                        | RoomEventKind::RestartFailed { .. } => {
                            assert!(self.step_before, "{effect:?} with no step");
                        }
                        _ => panic!("{effect:?}: the machine sends no such room event"),
                    },
                    // The first turn of the new session completed.
                    Effect::MarkReady { vendor } => {
                        if cause != Cause::Failure {
                            assert_eq!(Some(vendor), self.m.open_session(), "{effect:?}");
                        }
                        // The actor marks a row that opens later, when its
                        // `OpenSession` waits for a retry (`ready_owed`). It
                        // marks only the row of `vendor` (#306).
                        if self.store_row.as_ref() == Some(vendor) {
                            self.store_ready = true;
                        } else {
                            self.ready_owed.insert(vendor.clone());
                        }
                    }
                    Effect::MeasureCompaction(_) | Effect::ResetSeen => {}
                    // #286: the apply step of an Edit (section 10.1).
                    Effect::Apply { .. } => {
                        assert!(self.driver_live && self.driver_ready, "{effect:?}");
                        assert!(self.cli_turn.is_none() && self.waiting.is_none());
                        assert_ne!(
                            self.process,
                            process_values(&self.settings),
                            "Apply with no change"
                        );
                        self.pending = Some(Pending::Apply);
                        self.applying = Some(process_values(&self.settings));
                    }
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
                if self.stopped {
                    return;
                }
                if !self.must_fail.is_empty() && choice % 2 == 1 {
                    let effect = self.must_fail.remove(0);
                    self.give(Input::EffectFailed(effect));
                    return;
                }
                if self.failable.is_empty() {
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
            fn settle(&mut self, failures: &[u8]) {
                self.session_fail = false;
                // M4 (review of PR #350, P2-2): in half of the cases the CLI
                // never starts a held turn, so rows 21 and 22 must bring the
                // member back to `idle`.
                let held_starts = failures.len().is_multiple_of(2);
                for round in 0..1000 {
                    if self.stopped {
                        return;
                    }
                    // A finite number of failures first.
                    if let Some(choice) = failures.get(round)
                        && choice % 4 == 0
                    {
                        // `choice / 4` is odd or even, so session writes fail
                        // here too.
                        self.fail_effect(choice / 4);
                        continue;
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
                    // Issue #278: the store writes each request row.
                    if let Some(id) = self.opened.pop() {
                        let approval = ApprovalId::from(self.next("ap").as_str());
                        self.rows.insert(approval.clone(), id.clone());
                        self.give(Input::ApprovalOpened(id, Ok(approval)));
                        continue;
                    }
                    if let Some((id, turn_id)) = self.cli_turn.take() {
                        let inputs = self.listed(id);
                        self.queue.push_back(DriverEvent::TurnCompleted {
                            turn_id,
                            stop: StopReason::Completed,
                            inputs,
                        });
                        continue;
                    }
                    if let Some(turn_id) = self.own_turn.take() {
                        self.queue.push_back(DriverEvent::TurnCompleted {
                            turn_id,
                            stop: StopReason::Completed,
                            inputs: Vec::new(),
                        });
                        continue;
                    }
                    // M4: the CLI runs a held steer, or its limit passes.
                    if (held_starts && self.start_held_turn()) || self.steer_timer_fires() {
                        continue;
                    }
                    if self.start_waiting_turn() {
                        continue;
                    }
                    if let Some(id) = self.claims.pop() {
                        self.give(Input::Claimed(id, None));
                        continue;
                    }
                    // M4: the answer of a side call.
                    if !self.side.is_empty() {
                        let input = self.side.remove(0);
                        self.give(input);
                        continue;
                    }
                    if !self.must_fail.is_empty() {
                        let effect = self.must_fail.remove(0);
                        self.give(Input::EffectFailed(effect));
                        continue;
                    }
                    match self.m.state() {
                        MemberState::Error => self.give(Input::Retry),
                        // #286: the timer of a hold fires; the hub wakes a
                        // member whose room resumes.
                        MemberState::Held if self.timer => {
                            self.timer = false;
                            self.give(Input::Timer);
                        }
                        MemberState::Held => self.give(Input::Wake),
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
                // Failures after the shutdown: the stopped machine gives no
                // effect but `Log` (`give` checks it). The next startup
                // recovers what they left.
                let late: Vec<Effect> = std::mem::take(&mut self.failable)
                    .into_iter()
                    .chain(std::mem::take(&mut self.must_fail))
                    .collect();
                for effect in late {
                    self.give(Input::EffectFailed(effect));
                }
            }

            fn act(&mut self, action: u8, choice: u8) {
                let pick = usize::from(choice);
                self.steer_plan = choice;
                match action % ACTIONS {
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
                            self.steered.clear();
                            self.held.clear();
                            self.waiting = None;
                            self.own_turn = None;
                            // M5 (section 18): bit 7 makes the end a stop of
                            // the app.
                            self.queue.push_back(if choice & 0x80 != 0 {
                                DriverEvent::StoppedByApp
                            } else {
                                DriverEvent::Exited {
                                    code: Some(i32::from(choice)),
                                }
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
                            let inputs = self.listed(id);
                            self.queue.push_back(DriverEvent::TurnCompleted {
                                turn_id,
                                stop,
                                inputs,
                            });
                        }
                    }
                    12 => {
                        if self.driver_live {
                            let event = match choice % 6 {
                                0 if (choice / 6).is_multiple_of(2) => login_event(),
                                0 => key_refused_event(),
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
                    17 => self.session_fail = !self.session_fail,
                    18 => {
                        if choice.is_multiple_of(2) {
                            self.start_own_turn();
                        } else {
                            self.own_turn_during_prompt(choice / 2);
                        }
                    }
                    19 => {
                        if let Some(turn_id) = self.own_turn.take() {
                            let stop = [
                                StopReason::Completed,
                                StopReason::Interrupted,
                                StopReason::Failed,
                            ][pick % 3];
                            // Issue #201: the CLI can take the input of a
                            // waiting prompt into its own turn.
                            let inputs = match self.waiting.take() {
                                Some((input, _)) if choice & 0x08 != 0 => vec![input],
                                other => {
                                    self.waiting = other;
                                    Vec::new()
                                }
                            };
                            self.queue.push_back(DriverEvent::TurnCompleted {
                                turn_id,
                                stop,
                                inputs,
                            });
                        }
                    }
                    20 => {
                        self.start_waiting_turn();
                    }
                    21 => self.permission_event(choice),
                    22 => self.human_or_store(choice),
                    // #286: the M3 commands, with a weight that makes their
                    // interleavings likely at the normal count of cases.
                    23 => self.context_command(choice),
                    24 => self.edit(choice),
                    25 => match choice % 4 {
                        0 => self.crash(choice & 0x10 != 0),
                        1 => self.revoke(choice / 4),
                        _ => self.usage_or_limit(choice / 2),
                    },
                    26 => self.hold_or_timer(choice),
                    // More requests and answers while a turn runs.
                    27 => self.permission_event(choice),
                    28 => self.human_or_store(choice),
                    29 => self.own_turn_during_prompt(choice),
                    // M4 (`docs/design-m4.md`, sections 6.3 and 7.6).
                    30 => match choice % 8 {
                        0 | 4 => self.give(Input::Urgent),
                        1 => self.give(Input::ReleaseKeyRoute),
                        2 => {
                            if self.driver_live {
                                // Issue 3.1: the CLI cancels its held inputs,
                                // or names no input.
                                let inputs = if choice & 0x10 != 0 {
                                    std::mem::take(&mut self.held)
                                } else {
                                    Vec::new()
                                };
                                self.queue
                                    .push_back(DriverEvent::InputsCancelled { inputs });
                            }
                        }
                        5 => {
                            self.start_held_turn();
                        }
                        6 => {
                            self.steer_timer_fires();
                        }
                        _ => {
                            if !self.side.is_empty() {
                                let input = self.side.remove(0);
                                self.give(input);
                            }
                        }
                    },
                    14 => {
                        // Rare: a shutdown in the middle of the run.
                        if choice.is_multiple_of(8) {
                            self.give(Input::Shutdown);
                        } else if choice % 8 == 1 {
                            // M3 (`docs/design-m3.md`, section 6.4): a command
                            // of the human, or a result with no call.
                            self.give(m3_input(choice / 8));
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

            /// M4 (issue 3.1): the actions of [`World::act`] with a weight
            /// that makes running delivery turns, urgent messages, steers,
            /// held steers and their stops likely. The world and its checks
            /// are the same.
            fn steer_act(&mut self, action: u8, choice: u8) {
                match action % 20 {
                    // Action 30: `Urgent` (choices 0 and 4), the release of
                    // the API-key route, `InputsCancelled`, the start of a
                    // held turn, the time limit of a held steer.
                    0..=3 => self.act(30, choice),
                    4 | 5 => self.act(4, choice),
                    6 | 7 => self.act(7, choice),
                    8 | 9 => self.act(2, choice),
                    10 => self.act(11, choice),
                    // Stop turn, and the other commands of M3.
                    // Issue #352: Stop turn more often while a steer is
                    // held (rows 18 and 21, then 16).
                    11 if self.m.steer.steer_held() && choice.is_multiple_of(2) => {
                        // #459: a stop of the human or of the moderator.
                        self.give(Input::StopTurn(stop_by(choice)));
                    }
                    11 => self.give(m3_input(choice)),
                    12 => self.act(21, choice),
                    13 if choice.is_multiple_of(4) => self.act(10, choice),
                    14 => self.act(23, choice),
                    15 => self.act(22, choice),
                    // The time limit of a held steer when it is armed
                    // (rows 21 and 22), else a failure or a hold.
                    16 => {
                        if !self.steer_timer_fires() {
                            self.act(16, choice);
                        }
                    }
                    17 => {
                        if !self.steer_timer_fires() {
                            self.act(26, choice);
                        }
                    }
                    18 if choice.is_multiple_of(16) => self.act(25, choice),
                    // Issue #352: a rate limit ends the running turn `Failed`
                    // (an odd choice), more often in a late held turn.
                    18 if choice % 4 == 1 || self.m.steer.late_turn().is_some() => {
                        self.usage_or_limit(choice | 1);
                    }
                    // A text, a tool call, a usage, an error of the CLI.
                    19 if !choice.is_multiple_of(6) || choice.is_multiple_of(5) => {
                        self.act(12, choice)
                    }
                    _ => self.act(7, choice),
                }
            }

            /// Issue #195: the CLI starts a turn by itself, when its driver
            /// is ready, its session ran a turn, and no other turn runs in
            /// the CLI. The prompt of a
            /// delivery can be pending: the driver has not taken it yet.
            fn start_own_turn(&mut self) {
                // #307: also during a step (a compaction, the write of the
                // handoff note, an apply), for example when a background task
                // of the agent ends during `/compact`.
                let prompt_ok = match &self.pending {
                    None | Some(Pending::Compact | Pending::EndHandoff | Pending::Apply) => true,
                    Some(Pending::Prompt(_)) => !self.first_prompt,
                    Some(Pending::Launch { .. }) => false,
                };
                // A background task of the agent needs a turn that ran: the
                // session is durable. #286: as for each first turn, the world
                // starts no turn of the CLI before the first turn of a
                // resumed session that is not ready (adopted, handoff, Start
                // fresh). The machine takes a turn that begins there as its
                // first turn. This is the P3 case of #307: no recording
                // shows a turn of the CLI right after a resume, and the
                // decision is a line in `docs/drivers.md`, not a fix
                // (`docs/design-m4.md`, section 13.2). The P2 case (a turn
                // of the CLI during a step) is fixed, and the world gives it.
                let resume_first =
                    self.m.state() == MemberState::Starting && self.m.resume_kind.is_some();
                if !self.driver_live
                    || !self.driver_ready
                    || resume_first
                    || self.store_session.is_none()
                    || self.driver_exited
                    || !prompt_ok
                    || self.cli_turn.is_some()
                    || self.own_turn.is_some()
                    // M4 (row 16): a held steer is the next turn of the CLI.
                    || !self.held.is_empty()
                {
                    return;
                }
                let turn_id = turn(&self.next("c"));
                self.own_turns.insert(turn_id.clone());
                self.own_turn = Some(turn_id.clone());
                self.queue.push_back(DriverEvent::TurnStarted { turn_id });
            }

            /// #286: issue #195 as one action, so that it is likely at the
            /// normal count of cases. While a `prompt` call is pending, the
            /// CLI runs a turn of its own: it begins, it can ask for a
            /// permission (with a row of the tray), the human can ask Stop
            /// turn, and it ends. Then the result of the call comes: often
            /// `TurnRunning`, as the driver refused the input while that
            /// turn ran.
            fn own_turn_during_prompt(&mut self, choice: u8) {
                let Some(Pending::Prompt(input)) = self.pending.clone() else {
                    self.start_own_turn();
                    return;
                };
                self.start_own_turn();
                let Some(turn_id) = self.own_turn.clone() else {
                    return;
                };
                if choice & 0x01 != 0 {
                    // A request, not a close (`choice % 4 != 3`).
                    self.permission_event(choice & 0xFC);
                }
                // Design 2.2: the events of the CLI come before the result.
                while let Some(event) = self.queue.pop_front() {
                    self.give(Input::Driver(event));
                }
                if choice & 0x02 != 0
                    && let Some(id) = self.opened.pop()
                {
                    let approval = ApprovalId::from(self.next("ap").as_str());
                    self.rows.insert(approval.clone(), id.clone());
                    self.approvals.push(approval.clone());
                    self.give(Input::ApprovalOpened(id, Ok(approval)));
                }
                if self.stopped || self.pending != Some(Pending::Prompt(input.clone())) {
                    return;
                }
                // Stop turn of the human or of the moderator (#459, from
                // bit 0x80: bits 5 and 6 choose the end of the turn),
                // before or after the end of the turn of the CLI.
                if choice & 0x04 != 0 {
                    self.give(Input::StopTurn(stop_by(choice >> 1)));
                }
                if self.own_turn.as_ref() == Some(&turn_id) {
                    self.own_turn = None;
                    let stop = [
                        StopReason::Completed,
                        StopReason::Interrupted,
                        StopReason::Failed,
                    ][usize::from(choice >> 5 & 0x03) % 3];
                    self.give(Input::Driver(DriverEvent::TurnCompleted {
                        turn_id,
                        stop,
                        inputs: Vec::new(),
                    }));
                }
                if choice & 0x08 != 0 && !self.stopped {
                    self.give(Input::StopTurn(stop_by(choice >> 1)));
                }
                if !self.stopped
                    && choice & 0x10 != 0
                    && self.pending == Some(Pending::Prompt(input.clone()))
                {
                    self.give(Input::Prompted(input, Err(DriverError::TurnRunning)));
                }
            }

            /// Issue #201: the turn of a waiting prompt starts (the later
            /// signal of its CLI), when no turn of the CLI runs. Returns
            /// `true` when it started.
            fn start_waiting_turn(&mut self) -> bool {
                if self.own_turn.is_some() || self.cli_turn.is_some() || !self.driver_live {
                    return false;
                }
                let Some((input, turn_id)) = self.waiting.take() else {
                    return false;
                };
                self.cli_turn = Some((input, turn_id.clone()));
                self.queue.push_back(DriverEvent::TurnStarted { turn_id });
                true
            }

            /// Design 2.2: the events that the driver sent before its call
            /// returned come before the result. The world keeps that order
            /// for the events of a turn that the CLI started by itself.
            fn drain_own_events(&mut self) {
                let own = |event: &DriverEvent| match event {
                    DriverEvent::TurnStarted { turn_id }
                    | DriverEvent::TurnCompleted { turn_id, .. } => {
                        self.own_turns.contains(turn_id)
                    }
                    _ => false,
                };
                if let Some(last) = self.queue.iter().rposition(own) {
                    for _ in 0..=last {
                        if let Some(event) = self.queue.pop_front() {
                            self.give(Input::Driver(event));
                        }
                    }
                }
            }

            fn call_ok(&mut self, choice: u8) {
                let event_first = choice.is_multiple_of(2);
                if let Some(Pending::Prompt(input)) = self.pending.clone() {
                    self.drain_own_events();
                    if self.pending.is_none() || self.stopped {
                        return;
                    }
                    if !self.first_prompt && choice & 0x20 != 0 {
                        // Issue #201: a driver can accept the input
                        // and start its turn later (design 5.4).
                        // A turn of the CLI can run in the meantime.
                        let turn_id = turn(&self.next("t"));
                        self.waiting = Some((input.clone(), turn_id.clone()));
                        self.give(Input::Prompted(input, Ok(turn_id)));
                        return;
                    }
                    if self.own_turn.is_some() {
                        // The driver refuses the input (design 2.2).
                        self.give(Input::Prompted(input, Err(DriverError::TurnRunning)));
                        return;
                    }
                }
                match self.pending.clone() {
                    Some(Pending::Launch { resume }) => {
                        if choice % 7 == 6 {
                            self.give(Input::ProviderFailed(ProviderError::NotFound {
                                provider: ProviderId::from("p"),
                            }));
                            return;
                        }
                        let id = if resume {
                            self.resume_target
                                .clone()
                                .unwrap_or_else(|| session("gone"))
                        } else {
                            session(&self.next("s"))
                        };
                        // M4 (`docs/design-m4.md`, section 6.3): a launch can
                        // come on the API key. Bit 7 picks it, so the choices
                        // of the regressions keep their route.
                        let route = if choice & 0x80 != 0 {
                            Route::ApiKey
                        } else {
                            ROUTE
                        };
                        let ready = DriverEvent::SessionReady {
                            session_id: id.clone(),
                            route,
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
                    Some(Pending::Compact) => {
                        if event_first {
                            self.give(Input::Driver(DriverEvent::Compacted {
                                cause: CompactionCause::Requested,
                                before_tokens: Some(10),
                            }));
                        }
                        self.give(Input::CompactDone(Ok(())));
                    }
                    // The store writes the note only into the open row of
                    // the session (`end_session_with_note`); else `NotFound`.
                    Some(Pending::EndHandoff) if self.handoff_row_open() => {
                        self.give(Input::HandoffEnded(Ok(())));
                    }
                    Some(Pending::EndHandoff) => self.give(Input::HandoffEnded(Err(
                        StoreError::NotFound("no open row".to_owned()),
                    ))),
                    Some(Pending::Apply) => self.give(Input::Applied(Ok(()))),
                    None => {}
                }
            }

            fn call_err(&mut self, choice: u8) {
                let error = match choice % 7 {
                    0 => DriverError::LoginNeeded("x".to_owned()),
                    1 => DriverError::Exited { code: None },
                    2 => DriverError::Protocol("x".to_owned()),
                    3 => DriverError::StartCheck {
                        check: StartCheck::McpIsolation,
                        message: "x".to_owned(),
                    },
                    4 => DriverError::UnknownSession("x".to_owned()),
                    5 => DriverError::TurnRunning,
                    // #308: another process of the CLI holds the session.
                    // Bit 3 selects it, so the choices of the regressions
                    // keep their errors.
                    _ if choice & 0x08 != 0 => DriverError::SessionBusy("x".to_owned()),
                    _ => DriverError::Timeout(std::time::Duration::from_secs(1)),
                };
                if matches!(self.pending, Some(Pending::Prompt(_))) {
                    self.drain_own_events();
                    if self.pending.is_none() || self.stopped {
                        return;
                    }
                }
                if matches!(error, DriverError::Exited { .. }) {
                    if let Some(Pending::Prompt(input)) = self.pending.clone()
                        && choice & 0x10 != 0
                    {
                        // A broken stdin (design 5.4, the PR #163 review): the
                        // turn began and failed, and the result of the call
                        // comes before the `Exited` event.
                        let turn_id = turn(&self.next("t"));
                        self.cli_turn = None;
                        self.steered.clear();
                        self.held.clear();
                        self.waiting = None;
                        self.give(Input::Driver(DriverEvent::TurnStarted {
                            turn_id: turn_id.clone(),
                        }));
                        self.give(Input::Driver(DriverEvent::TurnCompleted {
                            turn_id,
                            stop: StopReason::Failed,
                            inputs: vec![input],
                        }));
                    }
                    self.queue.push_back(DriverEvent::Exited { code: None });
                }
                match self.pending.clone() {
                    Some(Pending::Launch { resume: true }) => self.give(Input::Resumed(Err(error))),
                    Some(Pending::Launch { resume: false }) => {
                        self.give(Input::Started(Err(error)));
                    }
                    Some(Pending::Prompt(input)) => self.give(Input::Prompted(input, Err(error))),
                    Some(Pending::Compact) => self.give(Input::CompactDone(Err(error))),
                    Some(Pending::EndHandoff) => self.give(Input::HandoffEnded(Err(
                        StoreError::Corrupt("locked".to_owned()),
                    ))),
                    // #286: each result of an Edit: a reload, or the M1 rows.
                    Some(Pending::Apply) => {
                        let error = match choice / 7 % 4 {
                            0 => DriverError::RestartNeeded("preset"),
                            1 => DriverError::Unsupported("set_model"),
                            _ => error,
                        };
                        self.give(Input::Applied(Err(error)));
                    }
                    None => {}
                }
            }

            /// Inputs that break the driver contract or arrive late.
            fn chaos(&mut self, choice: u8) {
                // Unique IDs: a driver never gives one turn ID two times.
                let id = self.next("x");
                let stray = match choice % 7 {
                    0 => completed(&id, StopReason::Completed, vec![]),
                    1 => {
                        self.own_turns.insert(turn(&id));
                        started(&id)
                    }
                    2 => Input::Claimed(InputId::from(id), Some(batch())),
                    3 => Input::Started(Ok(session("stray"))),
                    4 => Input::Prompted(input(200), Ok(turn("stray"))),
                    5 => ready("stray"),
                    _ => Input::Begin,
                };
                self.give(stray);
            }
        }

        /// The case of the macOS CI run 47304514515: `TurnStarted`, then
        /// `Exited` while `prompt` is pending, then `Prompted(Err(LoginNeeded))`.
        /// The login error wins, and counts no attempt (PRD 7.4).
        #[test]
        fn a_login_error_at_the_result_wins_over_an_exit_during_the_call() {
            let mut world = World::new(true);
            world.give(Input::Begin);
            // The actions as `action % 18` of the first run (`ACTIONS` was 18).
            for (action, choice) in [(4, 110), (10, 0), (2, 28), (13, 218), (7, 0), (6, 132)] {
                world.act(action, choice);
            }
            world.finish();
            assert_eq!(world.m.state(), MemberState::Stopped);
        }

        /// Review round 2 of PR #300: a failed case of
        /// `a_good_driver_brings_the_member_back_to_idle` (about one CI run
        /// in a hundred). A `TurnCompleted` with no `TurnStarted` set
        /// `last_turn`, and a later `Usage` named that turn, which has no
        /// row.
        #[test]
        fn a_late_usage_never_names_a_turn_with_no_turn_started() {
            let mut world = World::new(true);
            world.give(Input::Begin);
            // The actions as `action % 23` of the failed run (`ACTIONS` was
            // 23).
            for (action, choice) in [
                (0, 0),
                (0, 0),
                (4, 0),
                (0, 0),
                (2, 16),
                (18, 0),
                (21, 0),
                (22, 0),
                (18, 0),
                (4, 72),
                (11, 0),
                (12, 233),
            ] {
                world.act(action, choice);
            }
            world.settle(&[]);
            assert_eq!(world.m.state(), MemberState::Idle);
            world.finish();
            for turn in &world.begun {
                assert!(world.ended.contains(turn), "{turn} did not end");
            }
        }

        /// Issue #547: the shrunk case of
        /// `a_good_driver_brings_the_member_back_to_idle` (one case in
        /// 200 000). The setup: a handoff note of an earlier core, no open
        /// row, the policy Restart and no `compact`. The events:
        ///
        /// 1. The session writes fail. The new session of the handoff starts,
        ///    and its first turn begins: its `OpenSession` fails and waits
        ///    for its retry.
        /// 2. The human asks for a compaction; with no `compact` it is a
        ///    restart, and it waits.
        /// 3. The first turn completes: `MarkReady` finds no open row, so the
        ///    actor owes the mark. The restart runs its handoff turn.
        /// 4. The handoff turn completes: `EndSessionWithNote`. With no open
        ///    row the write fails, and the session stays (section 8.6).
        /// 5. The retry of `OpenSession` succeeds.
        ///
        /// Before the fix the actor forgot the owed mark at step 4 also when
        /// the write failed. The row then opened not ready, so the next start
        /// of the app sent the old handoff note again as a first turn.
        #[test]
        fn a_failed_write_of_a_handoff_note_keeps_the_owed_mark() {
            let mut world = World::with(false, Setup(73));
            world.give(Input::Begin);
            // The actions as `action % 31`.
            for (action, choice) in [
                (7, 0),
                (0, 0),
                (0, 0),
                (17, 0),
                (4, 0),
                (0, 0),
                (4, 0),
                (0, 0),
                (11, 108),
                (23, 0),
                (12, 44),
                (7, 0),
                (4, 62),
                (11, 3),
                (7, 0),
                (7, 0),
                (6, 0),
            ] {
                world.act(action, choice);
            }
            world.settle(&[]);
            assert_eq!(world.m.state(), MemberState::Idle);
            // The row of the session is open and ready: no note waits.
            assert_eq!(world.store_row.as_ref(), world.m.open_session());
            assert!(world.store_ready);
            assert!(!world.note_owed(), "the handoff note waits: {:?}", world.m);
            world.finish();
        }

        /// #286: the count of cases of each machine property. A case takes
        /// about 0.1 ms, so 10 000 cases take about 1 s in CI, and the rare
        /// interleavings of the review of PR #297 come at this count.
        /// `MACHINE_PROPERTY_CASES` replaces it for a long local run.
        fn machine_config() -> ProptestConfig {
            let cases = std::env::var("MACHINE_PROPERTY_CASES")
                .ok()
                .and_then(|value| value.parse().ok())
                .unwrap_or(10_000);
            ProptestConfig::with_cases(cases)
        }

        /// #286: the first failure of the M3 property (case 1 of #306). The
        /// core crashed after the new `restarted` row of a handoff opened
        /// and before its first turn completed. The resume of that session
        /// gives `UnknownSession`: the machine ends the row and starts a new
        /// session with the handoff first turn (section 6.5). Before the fix
        /// the row ended with no note, so `start_facts` gave none and the
        /// member went to `error`. Now the end keeps the note.
        #[test]
        fn a_lost_session_of_a_handoff_keeps_its_note() {
            let mut world = World::with(true, Setup(0x40));
            world.give(Input::Begin);
            world.give(Input::Resumed(Err(DriverError::UnknownSession(
                "s0".to_owned(),
            ))));
            world.settle(&[]);
        }

        /// #286: case 2 of #306. The first `OpenSession` of the handoff
        /// session and the `EndSession` after its `UnknownSession` fail. The
        /// next session opens its row; then the machine sends the
        /// `EndSession` again. Before the fix that end ended the new row, and
        /// the handoff first turn after the `Retry` found no note. Now the
        /// end names its row and ends nothing.
        #[test]
        fn a_late_end_of_a_session_keeps_the_handoff_note() {
            let mut world = World::with(false, Setup(0x40));
            world.give(Input::Begin);
            // The actions as `action % 29`.
            for (action, choice) in [
                (17, 0),
                (4, 70),
                (6, 127),
                (6, 39),
                (4, 124),
                (17, 0),
                (4, 0),
                (10, 0),
            ] {
                world.act(action, choice);
            }
            world.settle(&[]);
        }

        /// Issue #400: the shrunk case of the steer property. A late held
        /// turn on the key route ends failed with a rate limit while a
        /// release of the route is owed. The machine sets the hold, then
        /// drops the driver and launches it again in the same step, and
        /// keeps the hold over the launch (design-m4 16, "The gate launches
        /// the new driver"). Before the fix the model wanted `held` at once.
        #[test]
        fn a_late_rate_limited_turn_keeps_the_hold_over_the_release() {
            let mut world = World::with(false, Setup(28));
            world.give(Input::Begin);
            for (action, choice) in [
                (4, 128),
                (0, 43),
                (64, 2),
                (190, 0),
                (138, 2),
                (28, 4),
                (104, 0),
                (0, 3),
                (20, 164),
                (230, 0),
                (46, 0),
                (160, 149),
                (116, 0),
                (19, 6),
                (218, 1),
                (20, 153),
                (106, 0),
                (6, 0),
            ] {
                world.steer_act(action, choice);
            }
            assert_eq!(world.m.state(), MemberState::Starting);
            world.settle(&[]);
            world.finish();
        }

        proptest! {
            #![proptest_config(machine_config())]

            /// One turn at a time, one driver call at a time, each claimed
            /// input finished exactly one time with the outcome of PRD 7.4,
            /// and a clean shutdown from any state.
            #[test]
            fn the_machine_keeps_its_rules_for_each_sequence(
                with_session in any::<bool>(),
                setup in any::<u8>(),
                actions in proptest::collection::vec((any::<u8>(), any::<u8>()), 0..120),
            ) {
                let mut world = World::with(with_session, Setup(setup));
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

            /// M4 (issue 3.1): the rules of the first property, and the
            /// liveness of the second, with the actions of
            /// [`World::steer_act`]: urgent messages into running turns,
            /// steers that the driver takes, holds, cancels or refuses, held
            /// turns, Stop turn, exits, crashes and the release of the
            /// API-key route.
            #[test]
            fn the_steer_rows_keep_the_rules_and_the_liveness(
                with_session in any::<bool>(),
                setup in any::<u8>(),
                actions in proptest::collection::vec((any::<u8>(), any::<u8>()), 0..120),
                failures in proptest::collection::vec(any::<u8>(), 0..20),
                settle in any::<bool>(),
            ) {
                let mut world = World::with(with_session, Setup(setup));
                world.give(Input::Begin);
                for (action, choice) in actions {
                    world.steer_act(action, choice);
                }
                if settle {
                    world.settle(&failures);
                    prop_assert_eq!(world.m.state(), MemberState::Idle);
                    prop_assert!(!world.m.steer.steer_held() && world.held.is_empty());
                    prop_assert!(world.m.approval.is_empty() && !world.m.stop_asked());
                }
                world.finish();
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
                setup in any::<u8>(),
                actions in proptest::collection::vec((any::<u8>(), any::<u8>()), 0..120),
                failures in proptest::collection::vec(any::<u8>(), 0..20),
            ) {
                let mut world = World::with(with_session, Setup(setup));
                world.give(Input::Begin);
                for (action, choice) in actions {
                    if action % ACTIONS != 13 && action % ACTIONS != 14 {
                        world.act(action, choice);
                    }
                }
                world.settle(&failures);
                prop_assert_eq!(world.m.state(), MemberState::Idle);
                prop_assert!(world.pending.is_none() && world.claims.is_empty());
                // The session row of the store is the open session of the
                // machine: no `OpenSession` is lost, and no late `EndSession`
                // ends a newer row.
                prop_assert_eq!(world.store_row.as_ref(), world.m.open_session());
                // #286: no step stays: no request, no stop, no queued or
                // running context step, and no Edit that waits.
                prop_assert!(world.m.approval.is_empty() && !world.m.stop_asked());
                // M4: no steer is held, and the CLI holds none.
                prop_assert!(!world.m.steer.steer_held() && world.held.is_empty());
                prop_assert!(!world.m.context.step_runs());
                prop_assert_eq!(&world.process, &process_values(&world.settings));
                // A handoff note reached a new session that completed its
                // first turn, or the first turn (of the handoff, or of a
                // Start fresh that replaced it) ended with no completion,
                // for example interrupted, and runs again at the next
                // resume.
                prop_assert!(
                    !world.note_owed()
                        || matches!(
                            world.m.resume_kind,
                            Some(FirstTurnKind::Handoff | FirstTurnKind::StartFresh)
                        ),
                    "the handoff note waits: {:?}",
                    world.m
                );
                prop_assert!(world.m.status().queued.is_none());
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
