//! The member actor: it owns the driver of one member, runs the state machine
//! and does its effects (`docs/design.md`, sections 4.2 and 4.3; PRD 8.1, 8.2,
//! 8.6).
//!
//! One actor runs for each agent member. It is the only code that calls the
//! driver of its member, and its member runs one turn at a time.
//!
//! # The loop
//!
//! The loop is a `select!` over the inbox, the driver events, the pending
//! driver call and the timers. Each input goes to [`step`]. The actor does the
//! effects of one step in order, and gives the next input only after the last
//! effect of the step:
//!
//! - A **driver call** (`Start`, `Resume`, `PromptFirstTurn`, `Prompt`)
//!   becomes the pending call. Its result is a later input. While it is
//!   pending, the actor reads the driver events and handles `Shutdown`
//!   (design 2.2). Each call has a time limit ([`Limits`]). A call that does
//!   not return in its limit is dropped and gives `DriverError::Timeout`.
//! - A **hub or store effect** is awaited in the step. A claim is never
//!   dropped while it runs: it has no time limit, because the hub always
//!   answers or stops (design 4.2, "Who returns a claimed input"). A failure
//!   comes back as `Input::EffectFailed` after a backoff delay (1 s, doubled
//!   after each failure in a row of that effect, at most 30 s, reset after a
//!   success). The actor handles other inputs while it waits.
//! - `DropDriver` and `ShutdownDriver` drop a pending call first, then call
//!   `shutdown` with a limit while they drain the events, then revoke the bus
//!   token, then drop the driver.
//!
//! # Signals
//!
//! `Wake` and `Retry` are level-triggered: the manager sets a flag in
//! [`Signals`] and then puts the command in the inbox with `try_send`. The
//! actor reads both flags at each `Wake` or `Retry` that it takes from the
//! inbox. A `try_send` fails with "full" only when the inbox holds commands
//! that the actor has not taken yet. The flag was set before that failure, so
//! the actor reads it at the next of those commands. Thus a full inbox loses
//! no signal, and a burst of wakes gives one claim.
//!
//! # The transcript and the UI (design 4.3)
//!
//! The actor joins text deltas into one `text` row of `turn_events`, and
//! writes it when a different event arrives or the turn ends. `ToolCall`,
//! `ToolResult` and `Error` are one row each. The payloads are JSON objects:
//! `{"text"}`, `{"id", "name", "input"}`, `{"id", "ok", "summary"}` and
//! `{"message", "kind", "recoverable"}`. The last `Usage` of a turn goes to
//! its `turns` row at `EndTurn`. A `Usage` after `EndTurn` is not stored:
//! the store keeps the first end of a turn. A late `ToolResult` gets a row in
//! the turn of its `ToolCall`. `UiEvent::Activity` joins text deltas for at
//! most 50 ms, and the activity of one member goes out in order.
//!
//! # Logs
//!
//! No message body, tool input, turn input or marker is logged above debug
//! level. `Effect` and `Input` values are never logged with `{:?}`: they hold
//! bodies.
//!
//! Provider names stay out of this file. The actor never reads a provider ID
//! to make a decision.

use std::collections::{HashMap, VecDeque};
use std::fmt;
use std::future::Future;
use std::path::PathBuf;
use std::pin::Pin;
use std::sync::atomic::{AtomicBool, AtomicU8, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::task::Poll;
use std::time::Duration;

use serde_json::json;
use tokio::sync::mpsc::error::TrySendError;
use tokio::sync::{mpsc, oneshot, watch};

use super::MemberCommand;
use super::card::{first_turn_text, render_instructions};
use super::machine::{Effect, Input, Machine, SafeId, TranscriptItem, driver_error_name, step};
use super::turn_input::{TurnMarker, redact_marker_with, render_turn_input_with};
use crate::bus_mcp::{BusEndpoints, MemberRef};
use crate::cli_env::{ProviderError, ProviderService};
use crate::drivers::{
    AgentDriver, BusUrl, DriverContext, DriverError, DriverEvent, EVENT_CHANNEL_CAPACITY,
    ErrorKind, LaunchConfig, TurnInput,
};
use crate::events::{EventSink, UiEvent};
use crate::hub::{Claim, HubHandle};
use crate::model::{
    ActivityEvent, ActivityKind, InputId, Member, MemberError, MemberErrorKind, MemberId,
    MemberKind, MemberState, MemberStatus, PermissionPreset, ProviderId, Room, Route, SessionId,
    SessionOrigin, SessionRowId, StopReason, TurnEventKind, TurnId, TurnTrigger,
};
use crate::process::{ProcessError, ProcessSpawner};
use crate::state::CoreToken;
use crate::store::{NewTurn, SessionRow, Store, StoreError, SupervisorStore, TurnUsage};
use crate::worktree::Git;

/// The time limit of `start` and `resume`, with the readiness check and the
/// creation of the driver before them.
pub const START_LIMIT: Duration = Duration::from_secs(60);
/// The time limit of `prompt`.
pub const PROMPT_LIMIT: Duration = Duration::from_secs(30);
/// The time limit of `shutdown` of a driver.
pub const DRIVER_SHUTDOWN_LIMIT: Duration = Duration::from_secs(4);
/// The time limit of the shutdown of all member actors, in the manager.
pub const SHUTDOWN_LIMIT: Duration = Duration::from_millis(4500);
/// The time limit of the finishes that an actor sends once more at its
/// shutdown. In the normal case it and `DRIVER_SHUTDOWN_LIMIT` fit in
/// `SHUTDOWN_LIMIT` (design 4.2, `ShutdownDriver`).
pub const FINISH_FLUSH_LIMIT: Duration = Duration::from_millis(500);
/// The first backoff delay of a failed hub or store effect.
pub const BACKOFF_FIRST: Duration = Duration::from_secs(1);
/// The longest backoff delay.
pub const BACKOFF_MAX: Duration = Duration::from_secs(30);
/// The longest time that `UiEvent::Activity` joins text deltas.
pub const ACTIVITY_JOIN: Duration = Duration::from_millis(50);

/// The number of turns whose transcript state the actor keeps, for late
/// events.
const TURN_LOGS: usize = 8;
/// The number of tool names that the actor keeps for the activity of a late
/// `ToolResult`.
const TOOL_NAMES: usize = 256;

// ---------------------------------------------------------------------------
// Clock
// ---------------------------------------------------------------------------

/// A future of a clock.
pub type Sleep = Pin<Box<dyn Future<Output = ()> + Send>>;

/// The time source of the supervisor. Each time limit, backoff delay and
/// activity delay uses it, so that a test controls the time with no sleep
/// ([`ManualClock`]). The app uses [`TokioClock`].
pub trait Clock: Send + Sync {
    /// The time since the start of the clock.
    fn now(&self) -> Duration;
    /// Ends when [`Clock::now`] reaches `deadline`.
    fn sleep_until(&self, deadline: Duration) -> Sleep;
}

/// The clock of the app: tokio time.
#[derive(Debug, Clone, Copy)]
pub struct TokioClock {
    start: tokio::time::Instant,
}

impl TokioClock {
    /// A clock that starts now.
    pub fn new() -> Self {
        Self {
            start: tokio::time::Instant::now(),
        }
    }
}

impl Default for TokioClock {
    fn default() -> Self {
        Self::new()
    }
}

impl Clock for TokioClock {
    fn now(&self) -> Duration {
        self.start.elapsed()
    }

    fn sleep_until(&self, deadline: Duration) -> Sleep {
        Box::pin(tokio::time::sleep_until(self.start + deadline))
    }
}

/// A clock that moves only when a test calls [`ManualClock::advance`]. It
/// works on a multi-thread runtime, where `tokio::time::pause` does not.
#[derive(Clone)]
pub struct ManualClock {
    shared: Arc<ManualShared>,
}

struct ManualShared {
    state: Mutex<ManualState>,
    /// Changes at each advance and at each new sleep.
    changed: watch::Sender<u64>,
}

#[derive(Default)]
struct ManualState {
    now: Duration,
    /// The deadline of each sleep that waits.
    sleeps: HashMap<u64, Duration>,
    next_id: u64,
}

impl fmt::Debug for ManualClock {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("ManualClock")
            .field("now", &self.now())
            .finish_non_exhaustive()
    }
}

impl Default for ManualClock {
    fn default() -> Self {
        Self::new()
    }
}

impl ManualClock {
    /// A clock at 0.
    pub fn new() -> Self {
        Self {
            shared: Arc::new(ManualShared {
                state: Mutex::new(ManualState::default()),
                changed: watch::Sender::new(0),
            }),
        }
    }

    fn lock(&self) -> MutexGuard<'_, ManualState> {
        self.shared.lock()
    }

    /// Moves the clock. Each sleep whose deadline is reached ends.
    pub fn advance(&self, by: Duration) {
        self.lock().now += by;
        self.shared.bump();
    }

    /// The time left of each sleep that waits now, in no order.
    pub fn sleeps(&self) -> Vec<Duration> {
        let state = self.lock();
        state
            .sleeps
            .values()
            .map(|deadline| deadline.saturating_sub(state.now))
            .collect()
    }

    /// Waits until a sleep waits whose time left makes `matches` true.
    pub async fn wait_for_sleep(&self, matches: impl Fn(Duration) -> bool) {
        let mut changed = self.shared.changed.subscribe();
        loop {
            if self.sleeps().into_iter().any(&matches) {
                return;
            }
            if changed.changed().await.is_err() {
                return;
            }
        }
    }
}

impl ManualShared {
    fn lock(&self) -> MutexGuard<'_, ManualState> {
        self.state.lock().unwrap_or_else(PoisonError::into_inner)
    }

    fn bump(&self) {
        self.changed
            .send_modify(|count| *count = count.wrapping_add(1));
    }
}

/// Removes a sleep of the manual clock when its future is dropped.
struct ManualSleep {
    shared: Arc<ManualShared>,
    id: u64,
}

impl Drop for ManualSleep {
    fn drop(&mut self) {
        self.shared.lock().sleeps.remove(&self.id);
    }
}

impl Clock for ManualClock {
    fn now(&self) -> Duration {
        self.lock().now
    }

    fn sleep_until(&self, deadline: Duration) -> Sleep {
        let shared = Arc::clone(&self.shared);
        Box::pin(async move {
            let mut changed = shared.changed.subscribe();
            let id = {
                let mut state = shared.lock();
                if state.now >= deadline {
                    return;
                }
                let id = state.next_id;
                state.next_id += 1;
                state.sleeps.insert(id, deadline);
                id
            };
            let _sleep = ManualSleep {
                shared: Arc::clone(&shared),
                id,
            };
            shared.bump();
            loop {
                if shared.lock().now >= deadline {
                    return;
                }
                if changed.changed().await.is_err() {
                    std::future::pending::<()>().await;
                }
            }
        })
    }
}

// ---------------------------------------------------------------------------
// Options
// ---------------------------------------------------------------------------

/// The time limits of the supervisor.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Limits {
    /// `start` and `resume` (with the readiness check and `create`).
    pub start: Duration,
    /// `prompt`.
    pub prompt: Duration,
    /// `shutdown` of one driver.
    pub driver_shutdown: Duration,
    /// The finishes that an actor sends once more at its shutdown.
    pub finish_flush: Duration,
    /// The shutdown of all member actors, in the manager.
    pub shutdown: Duration,
}

impl Default for Limits {
    fn default() -> Self {
        Self {
            start: START_LIMIT,
            prompt: PROMPT_LIMIT,
            driver_shutdown: DRIVER_SHUTDOWN_LIMIT,
            finish_flush: FINISH_FLUSH_LIMIT,
            shutdown: SHUTDOWN_LIMIT,
        }
    }
}

/// What each member actor shares with the manager.
#[derive(Clone)]
pub(crate) struct ActorContext {
    pub(crate) store: Store,
    pub(crate) hub: HubHandle,
    pub(crate) providers: Arc<ProviderService>,
    pub(crate) bus: Arc<dyn BusEndpoints>,
    pub(crate) spawner: Arc<dyn ProcessSpawner>,
    pub(crate) events: Arc<dyn EventSink>,
    pub(crate) scratch_root: PathBuf,
    pub(crate) clock: Arc<dyn Clock>,
    pub(crate) limits: Limits,
    /// The git runner of the worktree step (`docs/design-m2.md`, section
    /// 6.4).
    #[expect(dead_code, reason = "the worktree step of the start reads it (#221)")]
    pub(crate) git: Arc<Git>,
}

/// The one place that issues a bus URL. On `Err` the agent does not start,
/// and the member goes to `error`.
fn issue_bus_url(bus: &dyn BusEndpoints, member: &MemberRef) -> Result<BusUrl, DriverError> {
    // The text goes to the member error (the UI), never to a log.
    bus.issue(member)
        .map_err(|error| DriverError::InvalidConfig(format!("cannot issue a bus URL: {error}")))
}

// ---------------------------------------------------------------------------
// Signals of the manager
// ---------------------------------------------------------------------------

/// The level-triggered signals of one actor. See the module documentation.
#[derive(Debug, Default)]
pub(crate) struct Signals {
    wake: AtomicBool,
    retry: AtomicBool,
    /// [`NO_STOP`], [`STOP_KEEP_SESSION`] or [`STOP_END_SESSION`]. A stop
    /// that ends the session wins over one that keeps it.
    stop: AtomicU8,
}

/// No stop is asked.
const NO_STOP: u8 = 0;
/// A stop that keeps the session row (a closed room).
const STOP_KEEP_SESSION: u8 = 1;
/// A stop that ends the session row (a removed member).
const STOP_END_SESSION: u8 = 2;

/// The side of the manager: the inbox and the signals of one actor.
#[derive(Debug, Clone)]
pub(crate) struct MemberLink {
    inbox: mpsc::Sender<MemberCommand>,
    signals: Arc<Signals>,
}

impl MemberLink {
    /// A link, the inbox receiver and the signals for a new actor.
    pub(crate) fn new(capacity: usize) -> (Self, mpsc::Receiver<MemberCommand>, Arc<Signals>) {
        let (inbox, receiver) = mpsc::channel(capacity);
        let signals = Arc::new(Signals::default());
        (
            Self {
                inbox,
                signals: Arc::clone(&signals),
            },
            receiver,
            signals,
        )
    }

    /// Signals that the member can have pending deliveries. Never waits.
    /// `false` when the actor stopped.
    pub(crate) fn wake(&self) -> bool {
        self.signal(&self.signals.wake, MemberCommand::Wake)
    }

    /// Signals a Retry of the user. Never waits. `false` when the actor
    /// stopped.
    pub(crate) fn retry(&self) -> bool {
        self.signal(&self.signals.retry, MemberCommand::Retry)
    }

    /// Signals a stop of the member (`docs/design-m2.md`, section 6.2).
    /// Never waits. `false` when the actor stopped.
    pub(crate) fn stop(&self, end_session: bool) -> bool {
        let level = if end_session {
            STOP_END_SESSION
        } else {
            STOP_KEEP_SESSION
        };
        // The flag first: a full inbox then still gives the signal.
        self.signals.stop.fetch_max(level, Ordering::SeqCst);
        match self.inbox.try_send(MemberCommand::Stop { end_session }) {
            Ok(()) | Err(TrySendError::Full(_)) => true,
            Err(TrySendError::Closed(_)) => false,
        }
    }

    fn signal(&self, flag: &AtomicBool, command: MemberCommand) -> bool {
        // The flag first: a full inbox then still gives the signal.
        flag.store(true, Ordering::SeqCst);
        match self.inbox.try_send(command) {
            Ok(()) | Err(TrySendError::Full(_)) => true,
            Err(TrySendError::Closed(_)) => false,
        }
    }

    /// Sends `Shutdown`. Waits for room in the inbox. The receiver gives the
    /// answer of the actor; it is dropped when the actor stopped.
    pub(crate) async fn shutdown(&self) -> oneshot::Receiver<()> {
        let (reply, answer) = oneshot::channel();
        if let Err(error) = self.inbox.send(MemberCommand::Shutdown { reply }).await {
            // The actor stopped: its answer is the dropped reply.
            drop(error);
        }
        answer
    }
}

impl Signals {
    /// The inputs of the signals that are set. Clears them.
    fn take(&self) -> Vec<Input> {
        let mut inputs = Vec::new();
        if self.retry.swap(false, Ordering::SeqCst) {
            inputs.push(Input::Retry);
        }
        if self.wake.swap(false, Ordering::SeqCst) {
            inputs.push(Input::Wake);
        }
        match self.stop.swap(NO_STOP, Ordering::SeqCst) {
            NO_STOP => {}
            level => inputs.push(Input::Stop {
                end_session: level == STOP_END_SESSION,
            }),
        }
        inputs
    }
}

/// Why an actor task ended.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum ActorExit {
    /// After `Shutdown`, or when the manager is gone.
    Stopped,
    /// The member is not an active agent.
    NotRunnable,
}

// ---------------------------------------------------------------------------
// The actor
// ---------------------------------------------------------------------------

/// The driver of the member. The pending call holds the lock, so that a drop
/// of the call releases the driver for `shutdown` (design 2.2).
type DriverSlot = Arc<tokio::sync::Mutex<Box<dyn AgentDriver>>>;

type BoxFuture<T> = Pin<Box<dyn Future<Output = T> + Send>>;

/// The driver call that is pending.
enum Pending {
    /// The readiness check, the bus URL and `create`, before `start` or
    /// `resume`.
    Launch(BoxFuture<LaunchStep>),
    /// A call of the driver. It gives the result input.
    Call(BoxFuture<CallEnd>),
}

#[derive(Clone)]
enum LaunchCall {
    Start,
    Resume(SessionId),
}

/// A new driver, ready for `start` or `resume`.
struct Prepared {
    driver: Box<dyn AgentDriver>,
    events: mpsc::Receiver<DriverEvent>,
    cfg: LaunchConfig,
    call: LaunchCall,
    deadline: Duration,
}

enum LaunchStep {
    Ready(Box<Prepared>),
    Failed(Input),
}

/// The end of a driver call.
struct CallEnd {
    input: Input,
    /// The actor dropped the call future of the driver (its time limit).
    dropped: bool,
}

impl CallEnd {
    fn done(input: Input) -> Self {
        Self {
            input,
            dropped: false,
        }
    }

    fn dropped(input: Input) -> Self {
        Self {
            input,
            dropped: true,
        }
    }
}

/// What the loop takes next.
enum Next {
    Command(Option<MemberCommand>),
    Event(Option<DriverEvent>),
    Launch(LaunchStep),
    Call(CallEnd),
    Timer,
}

/// The input of the last prompt, for `BeginTurn`.
struct LastPrompt {
    input: InputId,
    trigger: TurnTrigger,
    /// The turn input with the marker replaced.
    stored: String,
}

/// The transcript state of one turn.
struct TurnLog {
    turn: TurnId,
    next_idx: u32,
    usage: Option<TurnUsage>,
    ended: bool,
}

/// The rows of the member that the actor reads at its start.
struct Loaded {
    member: Member,
    room: Room,
    roster: Vec<Member>,
    session: Option<SessionRow>,
}

struct Actor {
    ctx: ActorContext,
    supervisor_store: SupervisorStore,
    member: Member,
    room: Room,
    roster: Vec<Member>,
    inbox: mpsc::Receiver<MemberCommand>,
    signals: Arc<Signals>,
    machine: Machine,
    driver: Option<DriverSlot>,
    events: Option<mpsc::Receiver<DriverEvent>>,
    pending: Option<Pending>,
    /// A call of the driver was dropped: only `shutdown` is valid on it.
    poisoned: bool,
    /// The machine gets `Exited` for the poisoned driver after the step of
    /// the result of the dropped call ([`Actor::poison_exit`]): the count of
    /// inputs that leave the queue before it, the last one is the result.
    poison_exit: Option<usize>,
    /// A launch issued a bus token that no revoke has ended.
    bus_issued: bool,
    /// The open session row and its vendor session, when the actor knows
    /// them.
    session_row: Option<(SessionRowId, SessionId)>,
    last_prompt: Option<LastPrompt>,
    turn_logs: VecDeque<TurnLog>,
    /// The joined text deltas of the transcript.
    text: Option<(TurnId, String)>,
    /// The joined text deltas of the activity, with the time to emit them.
    activity: Option<(TurnId, String, Duration)>,
    /// The tool name of each recent tool call, for the activity of its result.
    tools: VecDeque<(String, String)>,
    /// Failures in a row of each kind of effect.
    failures: HashMap<&'static str, u32>,
    /// Failed effects that go back to the machine at their time.
    delayed: Vec<(Duration, Effect)>,
    /// Inputs that wait for the next step.
    ready: VecDeque<Input>,
    /// The replies of the `Shutdown` commands.
    replies: Vec<oneshot::Sender<()>>,
    stopped: bool,
}

/// Runs the actor of one member until `Shutdown`. The task holds `token` for
/// its whole life, so that `Core::abort` waits for it.
pub(crate) async fn run_actor(
    member: MemberId,
    ctx: ActorContext,
    mut inbox: mpsc::Receiver<MemberCommand>,
    signals: Arc<Signals>,
    token: CoreToken,
) -> ActorExit {
    let _token = token;
    tracing::info!(member = %member, "the member actor starts");
    let loaded = loop {
        match load(&ctx.store, &member).await {
            Ok(Some(loaded)) => break loaded,
            Ok(None) => {
                tracing::info!(member = %member, "the member is not an active agent; its actor ends");
                return ActorExit::NotRunnable;
            }
            Err(error) => {
                tracing::warn!(member = %member, %error, "cannot read the member; the actor waits for Retry");
                let status = MemberStatus {
                    state: MemberState::Error,
                    error: Some(MemberError {
                        kind: MemberErrorKind::Other,
                        message: "the database cannot be read now; click Retry".to_owned(),
                    }),
                    route: None,
                    hold: None,
                };
                if let Err(error) = ctx.hub.set_member_status(member.clone(), status).await {
                    tracing::warn!(member = %member, %error, "cannot set the member status");
                }
                loop {
                    match inbox.recv().await {
                        None => return ActorExit::Stopped,
                        Some(MemberCommand::Shutdown { reply }) => {
                            let _ = reply.send(());
                            return ActorExit::Stopped;
                        }
                        Some(
                            MemberCommand::Wake | MemberCommand::Retry | MemberCommand::Stop { .. },
                        ) => {
                            if signals
                                .take()
                                .iter()
                                .any(|input| matches!(input, Input::Retry))
                            {
                                break;
                            }
                        }
                    }
                }
            }
        }
    };
    if loaded.member.status.state != MemberState::Starting {
        // After a stop by a panic the stored state is `error`. The machine
        // starts in `starting` and does not send it (design 4.2).
        let status = MemberStatus::new(MemberState::Starting);
        if let Err(error) = ctx.hub.set_member_status(member.clone(), status).await {
            tracing::warn!(member = %member, %error, "cannot set the status starting");
        }
    }
    let session_row = loaded
        .session
        .as_ref()
        .map(|row| (row.id.clone(), row.vendor.clone()));
    let machine = Machine::new(
        loaded.session.map(|row| row.vendor),
        Box::new(InputId::new_v7),
    );
    let actor = Actor {
        supervisor_store: ctx.store.supervisor(),
        ctx,
        member: loaded.member,
        room: loaded.room,
        roster: loaded.roster,
        inbox,
        signals,
        machine,
        driver: None,
        events: None,
        pending: None,
        bus_issued: false,
        session_row,
        poisoned: false,
        poison_exit: None,
        last_prompt: None,
        turn_logs: VecDeque::new(),
        text: None,
        activity: None,
        tools: VecDeque::new(),
        failures: HashMap::new(),
        delayed: Vec::new(),
        ready: VecDeque::new(),
        replies: Vec::new(),
        stopped: false,
    };
    actor.run().await
}

/// Reads the member, its room, the roster and the open session row. `None`
/// when the member is not an active agent.
async fn load(store: &Store, member: &MemberId) -> Result<Option<Loaded>, StoreError> {
    let Some(row) = store.member(member).await? else {
        return Ok(None);
    };
    if row.kind != MemberKind::Agent || row.removed_at.is_some() {
        return Ok(None);
    }
    let Some(room) = store.room(&row.room_id).await? else {
        return Ok(None);
    };
    let roster = store.members(&room.id).await?;
    let session = store.supervisor().open_session_of(member).await?;
    Ok(Some(Loaded {
        member: row,
        room,
        roster,
        session,
    }))
}

impl Actor {
    fn id(&self) -> &MemberId {
        &self.member.id
    }

    async fn run(mut self) -> ActorExit {
        self.ready.push_back(Input::Begin);
        loop {
            loop {
                let Some(input) = self.next_ready() else {
                    break;
                };
                self.step(input).await;
                // The `Exited` of a poisoned driver comes directly after the
                // step of the result of its dropped call, before the inputs
                // that this step queued (for example `Claimed`).
                if let Some(exit) = self.poison_exit() {
                    self.ready.push_front(exit);
                }
                if self.stopped {
                    tracing::info!(member = %self.id(), "the member actor stopped");
                    return ActorExit::Stopped;
                }
            }
            match self.next().await {
                Next::Command(None) => {
                    // The manager is gone: stop, with no answer.
                    self.ready.push_back(Input::Shutdown);
                }
                Next::Command(Some(MemberCommand::Shutdown { reply })) => {
                    self.replies.push(reply);
                    self.ready.push_back(Input::Shutdown);
                }
                Next::Command(Some(
                    MemberCommand::Wake | MemberCommand::Retry | MemberCommand::Stop { .. },
                )) => {
                    self.ready.extend(self.signals.take());
                }
                Next::Event(Some(event)) => self.ready.push_back(Input::Driver(event)),
                Next::Event(None) => {
                    // Each sender is gone, but no `Exited` came: the driver
                    // ended. Act as for an exit.
                    tracing::warn!(member = %self.id(), "the event channel closed with no Exited");
                    self.events = None;
                    self.ready
                        .push_back(Input::Driver(DriverEvent::Exited { code: None }));
                }
                Next::Launch(launch) => {
                    self.pending = None;
                    self.on_launch(launch).await;
                }
                Next::Call(end) => {
                    self.pending = None;
                    self.call_ended(end);
                }
                Next::Timer => self.on_timer(),
            }
        }
    }

    /// Waits for the next thing to do.
    async fn next(&mut self) -> Next {
        let timer = match self.next_deadline() {
            Some(deadline) => self.ctx.clock.sleep_until(deadline),
            None => Box::pin(std::future::pending()),
        };
        let inbox = &mut self.inbox;
        let events = &mut self.events;
        let pending = &mut self.pending;
        tokio::select! {
            command = inbox.recv() => Next::Command(command),
            event = recv_event(events) => Next::Event(event),
            next = poll_pending(pending) => next,
            () = timer => Next::Timer,
        }
    }

    fn next_deadline(&self) -> Option<Duration> {
        let delayed = self.delayed.iter().map(|(deadline, _)| *deadline).min();
        let activity = self.activity.as_ref().map(|(_, _, deadline)| *deadline);
        match (delayed, activity) {
            (Some(a), Some(b)) => Some(a.min(b)),
            (a, b) => a.or(b),
        }
    }

    fn on_timer(&mut self) {
        let now = self.ctx.clock.now();
        if self
            .activity
            .as_ref()
            .is_some_and(|(_, _, deadline)| *deadline <= now)
        {
            self.flush_activity();
        }
        let mut due: Vec<(Duration, Effect)> = Vec::new();
        let mut index = 0;
        while index < self.delayed.len() {
            if self.delayed[index].0 <= now {
                due.push(self.delayed.remove(index));
            } else {
                index += 1;
            }
        }
        due.sort_by_key(|(deadline, _)| *deadline);
        for (_, effect) in due {
            self.ready.push_back(Input::EffectFailed(effect));
        }
    }

    async fn step(&mut self, input: Input) {
        let effects = step(&mut self.machine, input);
        for effect in effects {
            self.perform(effect).await;
        }
    }

    async fn perform(&mut self, effect: Effect) {
        match effect {
            Effect::Start => self.begin_launch(LaunchCall::Start),
            Effect::Resume(session) => self.begin_launch(LaunchCall::Resume(session)),
            Effect::PromptFirstTurn(input) => {
                let text = first_turn_text().to_owned();
                self.last_prompt = Some(LastPrompt {
                    input: input.clone(),
                    trigger: TurnTrigger::Start,
                    stored: text.clone(),
                });
                self.begin_prompt(input, text).await;
            }
            Effect::Prompt(input, batch, note) => match TurnMarker::random() {
                Ok(marker) => {
                    let text = render_turn_input_with(&batch, &marker, note);
                    self.last_prompt = Some(LastPrompt {
                        input: input.clone(),
                        trigger: TurnTrigger::Delivery,
                        // `turns.input` and each log get the copy with no
                        // marker: a Full auto agent can read the database.
                        stored: redact_marker_with(&text, &marker),
                    });
                    tracing::debug!(
                        member = %self.id(),
                        input = %input,
                        text = %redact_marker_with(&text, &marker),
                        "the turn input"
                    );
                    self.begin_prompt(input, text).await;
                }
                Err(error) => {
                    tracing::error!(member = %self.id(), %error, "the OS random source failed");
                    let error = DriverError::Protocol(format!(
                        "the turn input cannot be built: no random marker: {error}"
                    ));
                    self.ready.push_back(Input::Prompted(input, Err(error)));
                }
            },
            Effect::Claim(input) => {
                // No time limit and no drop: the hub answers or stops.
                let answer = self
                    .ctx
                    .hub
                    .claim_deliveries(self.id().clone(), input.clone())
                    .await;
                // `docs/design-m2.md`, section 6.2: the M1 rows of `Claimed`
                // stay as they are.
                match answer {
                    Ok(claim) => {
                        self.effect_ok("Claim");
                        self.ready.push_back(match claim {
                            Claim::Batch(batch) => Input::Claimed(input, Some(batch)),
                            Claim::Nothing => Input::Claimed(input, None),
                            Claim::Held(hold) => Input::ClaimHeld(input, hold),
                        });
                    }
                    Err(error) => self.effect_failed(Effect::Claim(input), &error),
                }
            }
            Effect::FinishInputs {
                inputs,
                turn,
                outcome,
            } => {
                let result = self
                    .ctx
                    .hub
                    .finish_inputs(self.id().clone(), inputs.clone(), turn.clone(), outcome)
                    .await;
                match result {
                    Ok(()) => self.effect_ok("FinishInputs"),
                    Err(error) => {
                        let effect = Effect::FinishInputs {
                            inputs,
                            turn,
                            outcome,
                        };
                        self.effect_failed(effect, &error);
                    }
                }
            }
            Effect::SetStatus(status) => {
                tracing::info!(
                    member = %self.id(),
                    state = status.state.as_str(),
                    error = status.error.as_ref().map(|error| error.kind.as_str()),
                    "the member status changes"
                );
                let result = self
                    .ctx
                    .hub
                    .set_member_status(self.id().clone(), status.clone())
                    .await;
                match result {
                    Ok(()) => self.effect_ok("SetStatus"),
                    Err(error) => self.effect_failed(Effect::SetStatus(status), &error),
                }
            }
            Effect::OpenSession { vendor, route } => {
                match self.open_session(&vendor, route).await {
                    Ok(row) => {
                        tracing::info!(member = %self.id(), "the session is durable");
                        self.session_row = Some((row, vendor));
                        self.effect_ok("OpenSession");
                    }
                    Err(error) => self.effect_failed(Effect::OpenSession { vendor, route }, &error),
                }
            }
            Effect::EndSession => match self.end_session().await {
                Ok(()) => self.effect_ok("EndSession"),
                Err(error) => self.effect_failed(Effect::EndSession, &error),
            },
            Effect::BeginTurn { turn, input } => self.begin_turn(turn, input).await,
            Effect::EndTurn { turn, stop } => self.end_turn(turn, stop).await,
            Effect::MarkCliTurn(turn) => match self.supervisor_store.mark_cli_turn(&turn).await {
                Ok(()) => self.effect_ok("MarkCliTurn"),
                Err(error) => self.effect_failed(Effect::MarkCliTurn(turn), &error),
            },
            Effect::Transcript(item) => self.transcript(item).await,
            Effect::MemberWarning(text) => {
                self.flush_text().await;
                self.flush_activity();
                self.send_activity(
                    None,
                    ActivityKind::Error,
                    Activity {
                        text: Some(text),
                        ..Activity::default()
                    },
                );
            }
            Effect::DropDriver => self.drop_driver().await,
            Effect::ShutdownDriver => {
                // The next startup recovers a finish that waits for its
                // backoff, but the agent then gets the message again: send
                // each one once more now (design 4.2).
                self.flush_delayed_finishes().await;
                self.drop_driver().await;
                self.flush_activity();
                for reply in self.replies.drain(..) {
                    let _ = reply.send(());
                }
                self.stopped = true;
            }
            Effect::Log(text) => tracing::debug!(member = %self.id(), "{text}"),
            // M2 (`docs/design-m2.md`, section 6.2). The machine of wave 0
            // gives none of them. Issue #221 writes them.
            Effect::WakeAt(_) | Effect::StopDriver | Effect::PrepareWorkspace => {
                tracing::debug!(
                    member = %self.id(),
                    effect = effect_kind(&effect),
                    "an M2 effect is not built yet; it is ignored"
                );
            }
        }
    }

    // ---- effect results ----

    fn effect_ok(&mut self, kind: &'static str) {
        self.failures.remove(kind);
    }

    /// Gives `EffectFailed(effect)` to the machine after the backoff delay.
    fn effect_failed(&mut self, effect: Effect, error: &dyn fmt::Display) {
        let kind = effect_kind(&effect);
        let failures = self.failures.entry(kind).or_insert(0);
        *failures = failures.saturating_add(1);
        let delay = backoff_delay(*failures);
        tracing::warn!(
            member = %self.id(),
            effect = kind,
            %error,
            delay_ms = u64::try_from(delay.as_millis()).unwrap_or(u64::MAX),
            "an effect failed"
        );
        // The machine only logs a failed record of the transcript. One
        // delayed failure of such a kind is enough, so the list stays small.
        let record = matches!(kind, "BeginTurn" | "EndTurn" | "Transcript");
        if record
            && self
                .delayed
                .iter()
                .any(|(_, delayed)| effect_kind(delayed) == kind)
        {
            return;
        }
        let deadline = self.ctx.clock.now() + delay;
        self.delayed.push((deadline, effect));
    }

    // ---- driver calls ----

    fn begin_launch(&mut self, call: LaunchCall) {
        if self.driver.is_some() || self.pending.is_some() {
            // The machine drops the old driver first (design 4.2).
            tracing::error!(member = %self.id(), "a launch while a driver exists; the old driver is dropped");
            self.pending = None;
            self.driver = None;
            self.events = None;
            self.poisoned = false;
        }
        let deadline = self.ctx.clock.now() + self.ctx.limits.start;
        let limit = self.ctx.limits.start;
        let sleep = self.ctx.clock.sleep_until(deadline);
        let resume = matches!(call, LaunchCall::Resume(_));
        tracing::info!(member = %self.id(), resume, "the member starts its agent");
        self.bus_issued = true;
        let job = LaunchJob {
            ctx: self.ctx.clone(),
            member: self.member.clone(),
            room: self.room.clone(),
            roster: self.roster.clone(),
            call,
            deadline,
        };
        self.pending = Some(Pending::Launch(Box::pin(async move {
            tokio::select! {
                step = job.prepare() => step,
                () = sleep => LaunchStep::Failed(launch_failed(resume, DriverError::Timeout(limit))),
            }
        })));
    }

    async fn on_launch(&mut self, launch: LaunchStep) {
        let prepared = match launch {
            LaunchStep::Failed(input) => {
                self.ready.push_back(input);
                return;
            }
            LaunchStep::Ready(prepared) => *prepared,
        };
        let Prepared {
            driver,
            events,
            cfg,
            call,
            deadline,
        } = prepared;
        let slot: DriverSlot = Arc::new(tokio::sync::Mutex::new(driver));
        self.driver = Some(Arc::clone(&slot));
        self.poisoned = false;
        self.events = Some(events);
        let limit = self.ctx.limits.start;
        let sleep = self.ctx.clock.sleep_until(deadline);
        self.issue_call(Box::pin(async move {
            let mut driver = slot.lock_owned().await;
            match call {
                LaunchCall::Start => tokio::select! {
                    result = driver.start(&cfg) => CallEnd::done(Input::Started(result)),
                    () = sleep => CallEnd::dropped(Input::Started(Err(DriverError::Timeout(limit)))),
                },
                LaunchCall::Resume(session) => tokio::select! {
                    result = driver.resume(&cfg, &session) => CallEnd::done(Input::Resumed(result)),
                    () = sleep => CallEnd::dropped(Input::Resumed(Err(DriverError::Timeout(limit)))),
                },
            }
        }))
        .await;
    }

    /// Issues a driver call now: the first poll makes the call. The call is
    /// the effect, so it must not wait for the next `select!`: an event that
    /// the actor reads after the effect (for example `Exited`) must not come
    /// before the call (design 2.2, "Calls after `Exited`"). A call that does
    /// not end at once becomes the pending call.
    async fn issue_call(&mut self, mut call: BoxFuture<CallEnd>) {
        match futures::poll!(call.as_mut()) {
            Poll::Ready(end) => self.call_ended(end),
            Poll::Pending => self.pending = Some(Pending::Call(call)),
        }
    }

    /// Each event that is in the channel when a driver call ends goes to the
    /// machine before the result of the call (design 2.2, issue #195): an
    /// event that the driver sent before its call returned thus comes first.
    /// For example the `TurnStarted` of a turn that the CLI started by itself
    /// comes before `Prompted(Err(TurnRunning))` of the input that the driver
    /// refused because of that turn. It also runs for a call that ends at its
    /// first poll. At most the capacity of the channel.
    fn take_sent_events(&mut self) {
        let Some(events) = self.events.as_mut() else {
            return;
        };
        for _ in 0..EVENT_CHANNEL_CAPACITY {
            match events.try_recv() {
                Ok(event) => self.ready.push_back(Input::Driver(event)),
                // Empty: nothing more. Closed: the next `recv` sees it.
                Err(_) => break,
            }
        }
    }

    /// The result of a driver call. A call that the actor dropped poisons
    /// the driver (design 2.2, "A dropped call"): after it the actor calls
    /// nothing on that driver but `shutdown`. The machine gets the result,
    /// and then `Exited`, so that it drops the driver and starts again or
    /// goes to `error` by its own rules.
    fn call_ended(&mut self, end: CallEnd) {
        self.take_sent_events();
        self.ready.push_back(end.input);
        if end.dropped && self.driver.is_some() && !self.poisoned {
            tracing::warn!(member = %self.id(), "a driver call did not end in its limit; the driver is dropped");
            self.poisoned = true;
            // The drained events come first: the `Exited` follows the step
            // of the result, not the step of the first event (review round 1
            // of PR #199, P2-1).
            self.poison_exit = Some(self.ready.len());
        }
    }

    /// The next input of the queue. It counts the inputs before the
    /// `Exited` of a poisoned driver.
    fn next_ready(&mut self) -> Option<Input> {
        let input = self.ready.pop_front()?;
        if let Some(count) = self.poison_exit.as_mut() {
            *count = count.saturating_sub(1);
        }
        Some(input)
    }

    /// The `Exited` of a poisoned driver, for the input after the result of
    /// its dropped call. It goes to the machine only while that driver is
    /// still the driver of the actor: when the process also exited during
    /// the dropped call, the machine already acted on that exit at the result
    /// and dropped the driver (`drop_driver` clears `poisoned`), and a second
    /// `Exited` would stop the launch of the next driver (review round 2 of
    /// PR #132, P2-1). It comes before `Claimed` of a claim that the step of
    /// the result gave: the machine then returns that batch with no counted
    /// attempt (review round 3, P2-1).
    fn poison_exit(&mut self) -> Option<Input> {
        if self.poison_exit != Some(0) {
            return None;
        }
        self.poison_exit = None;
        if !self.poisoned {
            return None;
        }
        Some(Input::Driver(DriverEvent::Exited { code: None }))
    }

    async fn begin_prompt(&mut self, input: InputId, text: String) {
        let Some(slot) = self.driver.clone() else {
            self.ready
                .push_back(Input::Prompted(input, Err(DriverError::NoSession)));
            return;
        };
        if self.poisoned {
            // Only `shutdown` is valid on this driver. A defence: the machine
            // gets the `Exited` of a poisoned driver directly after the
            // result of the dropped call, and that step gives no `Prompt`.
            // A prompt here is refused as an exit, and the `Exited` makes
            // the machine drop the driver.
            self.ready.push_back(Input::Prompted(
                input,
                Err(DriverError::Exited { code: None }),
            ));
            return;
        }
        if self.pending.is_some() {
            // The machine never gives two calls at a time (design 4.2). This
            // is a fault of the supervisor, not of the driver: `Protocol`
            // puts the member in `error`, so that the fault is seen.
            // `TurnRunning` would restart the driver (issue #161).
            tracing::error!(member = %self.id(), "a prompt while a call is pending is refused");
            self.ready.push_back(Input::Prompted(
                input,
                Err(DriverError::Protocol(
                    "the supervisor refused a prompt while a call was pending".to_owned(),
                )),
            ));
            return;
        }
        let limit = self.ctx.limits.prompt;
        let sleep = self.ctx.clock.sleep_until(self.ctx.clock.now() + limit);
        self.issue_call(Box::pin(async move {
            let mut driver = slot.lock_owned().await;
            let turn_input = TurnInput {
                id: input.clone(),
                text,
            };
            tokio::select! {
                result = driver.prompt(turn_input) => CallEnd::done(Input::Prompted(input, result)),
                () = sleep => CallEnd::dropped(Input::Prompted(input, Err(DriverError::Timeout(limit)))),
            }
        }))
        .await;
    }

    /// Drops a pending call, calls `shutdown` with its limit, revokes the bus
    /// token, and drops the driver (design 2.2, 4.2).
    async fn drop_driver(&mut self) {
        // A dropped call future: after it, only `shutdown` is valid.
        self.pending = None;
        let events = self.events.take();
        self.poisoned = false;
        if let Some(slot) = self.driver.take() {
            shutdown_driver(
                &slot,
                events,
                &*self.ctx.clock,
                self.ctx.limits.driver_shutdown,
                &self.member.id,
            )
            .await;
            self.revoke();
            drop(slot);
            tracing::info!(member = %self.id(), "the driver is dropped");
        } else {
            self.revoke();
        }
    }

    fn revoke(&mut self) {
        if self.bus_issued {
            self.ctx.bus.revoke(&self.member.id);
            self.bus_issued = false;
        }
    }

    // ---- sessions ----

    /// `EndSession`: ends the open row of the member. With no open row it
    /// succeeds (design 4.2).
    async fn end_session(&mut self) -> Result<(), StoreError> {
        // At most one row is open (`one_open_session`): end that one.
        let open = self
            .supervisor_store
            .open_session_of(&self.member.id)
            .await?;
        if let Some(row) = open {
            match self.supervisor_store.end_session(&row.id).await {
                // A row that is gone has no end to write.
                Ok(()) | Err(StoreError::NotFound(_)) => {}
                Err(error) => return Err(error),
            }
        }
        self.session_row = None;
        Ok(())
    }

    /// `OpenSession`: writes the row of the session. An open row of the same
    /// vendor session is a success: the effect can come again after a
    /// failure, and again after a late `EndSession` (the reopen rule of the
    /// machine, issue #72 note of #130).
    async fn open_session(
        &mut self,
        vendor: &SessionId,
        route: Route,
    ) -> Result<SessionRowId, StoreError> {
        let result = self
            .supervisor_store
            .open_session(&self.member.id, vendor, SessionOrigin::Started, route)
            .await;
        match result {
            Err(StoreError::Conflict(text)) => {
                match self
                    .supervisor_store
                    .open_session_of(&self.member.id)
                    .await?
                {
                    Some(row) if row.vendor == *vendor => Ok(row.id),
                    _ => Err(StoreError::Conflict(text)),
                }
            }
            other => other,
        }
    }

    /// The row of the session that the machine has open, for `BeginTurn`.
    /// `None` when the store has no open row of that vendor session (for
    /// example while an `OpenSession` waits for its backoff): then the turn
    /// row is not written, and no turn goes under an older session row.
    async fn session_row(&mut self) -> Option<SessionRowId> {
        let current = self.machine.open_session()?.clone();
        if let Some((row, vendor)) = &self.session_row
            && *vendor == current
        {
            return Some(row.clone());
        }
        match self.supervisor_store.open_session_of(&self.member.id).await {
            Ok(Some(row)) if row.vendor == current => {
                self.session_row = Some((row.id.clone(), row.vendor));
                Some(row.id)
            }
            Ok(_) => None,
            Err(error) => {
                tracing::warn!(member = %self.id(), %error, "cannot read the open session");
                None
            }
        }
    }

    /// Sends each `FinishInputs` that waits for its backoff once more, with
    /// no later try: the actor stops. All of them together have
    /// `Limits::finish_flush`, so that the shutdown of the driver still fits
    /// in the limit of the manager. The next startup recovers what is left.
    async fn flush_delayed_finishes(&mut self) {
        let clock = Arc::clone(&self.ctx.clock);
        let limit = clock.sleep_until(clock.now() + self.ctx.limits.finish_flush);
        tokio::select! {
            () = self.send_delayed_finishes() => {}
            () = limit => {
                tracing::warn!(member = %self.id(), "the finishes at the shutdown did not end in their limit");
            }
        }
    }

    async fn send_delayed_finishes(&mut self) {
        let delayed = std::mem::take(&mut self.delayed);
        for (deadline, effect) in delayed {
            let Effect::FinishInputs {
                inputs,
                turn,
                outcome,
            } = effect
            else {
                self.delayed.push((deadline, effect));
                continue;
            };
            if let Err(error) = self
                .ctx
                .hub
                .finish_inputs(self.member.id.clone(), inputs, turn, outcome)
                .await
            {
                tracing::warn!(member = %self.id(), %error, "a finish failed at the shutdown; the next startup recovers it");
            }
        }
    }

    // ---- the transcript and the activity ----

    fn turn_log(&mut self, turn: &TurnId) -> &mut TurnLog {
        let index = match self.turn_logs.iter().position(|log| log.turn == *turn) {
            Some(index) => index,
            None => {
                if self.turn_logs.len() >= TURN_LOGS {
                    self.turn_logs.pop_front();
                }
                self.turn_logs.push_back(TurnLog {
                    turn: turn.clone(),
                    next_idx: 0,
                    usage: None,
                    ended: false,
                });
                self.turn_logs.len() - 1
            }
        };
        &mut self.turn_logs[index]
    }

    /// Writes the `turns` row. `input` is `None` for a turn that the CLI
    /// started by itself: its trigger is `cli`, with no input text (#195).
    async fn begin_turn(&mut self, turn: TurnId, input: Option<InputId>) {
        self.flush_text().await;
        let (trigger, stored) = match (&input, self.last_prompt.take()) {
            (None, other) => {
                self.last_prompt = other;
                (TurnTrigger::Cli, String::new())
            }
            (Some(input), Some(prompt)) if prompt.input == *input => {
                (prompt.trigger, prompt.stored)
            }
            (Some(_), other) => {
                self.last_prompt = other;
                (TurnTrigger::Delivery, String::new())
            }
        };
        self.turn_log(&turn);
        let result = match self.session_row().await {
            Some(session) => {
                let new_turn = NewTurn {
                    id: turn.clone(),
                    member: self.member.id.clone(),
                    session,
                    trigger,
                    input: stored,
                };
                self.supervisor_store
                    .begin_turn(&new_turn)
                    .await
                    .map_err(|error| error.to_string())
            }
            None => Err("the member has no open session row".to_owned()),
        };
        match result {
            Ok(()) => self.effect_ok("BeginTurn"),
            Err(error) => {
                let effect = Effect::BeginTurn {
                    turn: turn.clone(),
                    input,
                };
                self.effect_failed(effect, &error);
            }
        }
        self.emit(turn, ActivityKind::TurnStarted, Activity::default());
    }

    async fn end_turn(&mut self, turn: TurnId, stop: StopReason) {
        self.flush_text().await;
        let usage = self.turn_log(&turn).usage;
        match self
            .supervisor_store
            .end_turn(&turn, stop, usage.as_ref())
            .await
        {
            Ok(()) => self.effect_ok("EndTurn"),
            Err(error) => {
                let effect = Effect::EndTurn {
                    turn: turn.clone(),
                    stop,
                };
                self.effect_failed(effect, &error);
            }
        }
        self.turn_log(&turn).ended = true;
        let activity = Activity {
            stop: Some(stop),
            ..Activity::default()
        };
        self.emit(turn, ActivityKind::TurnCompleted, activity);
    }

    async fn transcript(&mut self, item: TranscriptItem) {
        let TranscriptItem { turn, event } = item;
        match event {
            DriverEvent::TextDelta { text } => {
                if self.text.as_ref().is_some_and(|(open, _)| *open != turn) {
                    self.flush_text().await;
                }
                match &mut self.text {
                    Some((_, joined)) => joined.push_str(&text),
                    None => self.text = Some((turn.clone(), text.clone())),
                }
                if self
                    .activity
                    .as_ref()
                    .is_some_and(|(open, _, _)| *open != turn)
                {
                    self.flush_activity();
                }
                match &mut self.activity {
                    Some((_, joined, _)) => joined.push_str(&text),
                    None => {
                        let deadline = self.ctx.clock.now() + ACTIVITY_JOIN;
                        self.activity = Some((turn, text, deadline));
                    }
                }
            }
            DriverEvent::ToolCall { id, name, input } => {
                self.flush_text().await;
                let payload = json!({ "id": id, "name": name, "input": input });
                let event = DriverEvent::ToolCall {
                    id: id.clone(),
                    name: name.clone(),
                    input,
                };
                self.row(&turn, TurnEventKind::ToolCall, payload, event)
                    .await;
                if self.tools.len() >= TOOL_NAMES {
                    self.tools.pop_front();
                }
                self.tools.push_back((id, name.clone()));
                let activity = Activity {
                    tool: Some(name),
                    ..Activity::default()
                };
                self.emit(turn, ActivityKind::ToolCall, activity);
            }
            DriverEvent::ToolResult { id, ok, summary } => {
                self.flush_text().await;
                let payload = json!({ "id": id, "ok": ok, "summary": summary });
                let event = DriverEvent::ToolResult {
                    id: id.clone(),
                    ok,
                    summary,
                };
                self.row(&turn, TurnEventKind::ToolResult, payload, event)
                    .await;
                let tool = self
                    .tools
                    .iter()
                    .position(|(call, _)| *call == id)
                    .and_then(|index| self.tools.remove(index))
                    .map(|(_, name)| name);
                let activity = Activity {
                    tool,
                    ok: Some(ok),
                    ..Activity::default()
                };
                self.emit(turn, ActivityKind::ToolResult, activity);
            }
            DriverEvent::Error {
                message,
                kind,
                recoverable,
            } => {
                self.flush_text().await;
                let kind_text = match kind {
                    ErrorKind::LoginNeeded => "login_needed",
                    ErrorKind::OutputLost => "output_lost",
                    ErrorKind::Other => "other",
                    ErrorKind::RateLimited { .. } => "rate_limited",
                };
                let payload = json!({
                    "message": message,
                    "kind": kind_text,
                    "recoverable": recoverable,
                });
                let event = DriverEvent::Error {
                    message: message.clone(),
                    kind,
                    recoverable,
                };
                self.row(&turn, TurnEventKind::Error, payload, event).await;
                let activity = Activity {
                    text: Some(message),
                    ..Activity::default()
                };
                self.emit(turn, ActivityKind::Error, activity);
            }
            DriverEvent::Usage {
                context_tokens,
                context_window,
                input,
                output,
            } => {
                let log = self.turn_log(&turn);
                if log.ended {
                    // The store keeps the first end of a turn.
                    tracing::debug!(
                        turn = %SafeId(turn.as_str()),
                        "a Usage after the end of its turn is not stored"
                    );
                } else {
                    log.usage = Some(TurnUsage {
                        context_tokens,
                        context_window,
                        input_tokens: input,
                        output_tokens: output,
                    });
                }
            }
            DriverEvent::SessionReady { .. }
            | DriverEvent::TurnStarted { .. }
            | DriverEvent::PermissionRequest { .. }
            | DriverEvent::PermissionClosed { .. }
            | DriverEvent::TurnCompleted { .. }
            | DriverEvent::Compacted { .. }
            | DriverEvent::Exited { .. } => {
                tracing::debug!(member = %self.id(), "an event that has no transcript row");
            }
        }
    }

    /// Writes one `turn_events` row. A failure goes back to the machine as a
    /// failed `Transcript` of `event`.
    async fn row(
        &mut self,
        turn: &TurnId,
        kind: TurnEventKind,
        payload: serde_json::Value,
        event: DriverEvent,
    ) {
        let idx = self.turn_log(turn).next_idx;
        match self
            .supervisor_store
            .append_turn_event(turn, idx, kind, &payload)
            .await
        {
            Ok(()) => {
                self.turn_log(turn).next_idx = idx.saturating_add(1);
                self.effect_ok("Transcript");
            }
            Err(error) => {
                let item = TranscriptItem {
                    turn: turn.clone(),
                    event,
                };
                self.effect_failed(Effect::Transcript(item), &error);
            }
        }
    }

    /// Writes the joined text of the transcript.
    async fn flush_text(&mut self) {
        if let Some((turn, text)) = self.text.take() {
            let payload = json!({ "text": text });
            let event = DriverEvent::TextDelta { text };
            self.row(&turn, TurnEventKind::Text, payload, event).await;
        }
    }

    /// Emits the joined text of the activity.
    fn flush_activity(&mut self) {
        if let Some((turn, text, _)) = self.activity.take() {
            self.send_activity(
                Some(turn),
                ActivityKind::Text,
                Activity {
                    text: Some(text),
                    ..Activity::default()
                },
            );
        }
    }

    /// Emits one activity, after the joined text that waits.
    fn emit(&mut self, turn: TurnId, kind: ActivityKind, activity: Activity) {
        self.flush_activity();
        self.send_activity(Some(turn), kind, activity);
    }

    /// Sends one activity. `turn` is `None` for a warning on the member with
    /// no turn (`Effect::MemberWarning`).
    fn send_activity(&self, turn: Option<TurnId>, kind: ActivityKind, activity: Activity) {
        self.ctx.events.emit(UiEvent::Activity(ActivityEvent {
            room_id: self.room.id.clone(),
            member_id: self.member.id.clone(),
            turn_id: turn,
            kind,
            text: activity.text,
            tool: activity.tool,
            ok: activity.ok,
            stop: activity.stop,
        }));
    }
}

/// The optional fields of one activity.
#[derive(Default)]
struct Activity {
    text: Option<String>,
    tool: Option<String>,
    ok: Option<bool>,
    stop: Option<StopReason>,
}

/// The work of a launch before `start` or `resume`.
struct LaunchJob {
    ctx: ActorContext,
    member: Member,
    room: Room,
    roster: Vec<Member>,
    call: LaunchCall,
    deadline: Duration,
}

impl LaunchJob {
    /// The readiness check, a new bus URL, the `LaunchConfig`, the event
    /// channel and `create` (issue #72, "Contract").
    async fn prepare(self) -> LaunchStep {
        let resume = matches!(self.call, LaunchCall::Resume(_));
        let fail = |error| LaunchStep::Failed(launch_failed(resume, error));
        let Some(provider) = self.member.provider.clone() else {
            let error = ProviderError::UnknownProvider(ProviderId::from(""));
            return LaunchStep::Failed(Input::ProviderFailed(error));
        };
        let ready = match self.ctx.providers.ready(&provider).await {
            Ok(ready) => ready,
            Err(error) => return LaunchStep::Failed(Input::ProviderFailed(error)),
        };
        let Some(cwd) = self
            .member
            .cwd
            .clone()
            .or_else(|| self.room.repo_path.clone())
        else {
            return fail(DriverError::InvalidConfig(
                "the member has no working directory".to_owned(),
            ));
        };
        let member_ref = MemberRef {
            member: self.member.id.clone(),
            room: self.room.id.clone(),
        };
        let bus_url = match issue_bus_url(&*self.ctx.bus, &member_ref) {
            Ok(url) => url,
            Err(error) => return fail(error),
        };
        let scratch_dir = self.ctx.scratch_root.join(self.member.id.as_str());
        if let Err(error) = tokio::fs::create_dir_all(&scratch_dir).await {
            return fail(DriverError::Process(ProcessError::Io(error)));
        }
        let cfg = LaunchConfig {
            launch_env: self.member.launch_env,
            cwd: PathBuf::from(cwd),
            model: self.member.model.clone(),
            effort: self.member.effort,
            instructions: render_instructions(&self.room, &self.member, &self.roster),
            bus_url,
            // M1 runs each agent on Full auto (design 2.2, interim rule).
            permission_preset: self
                .member
                .permission_preset
                .unwrap_or(PermissionPreset::FullAuto),
        };
        let (sender, events) = mpsc::channel(EVENT_CHANNEL_CAPACITY);
        let context = DriverContext {
            member: self.member.id.clone(),
            executable: ready.executable,
            env: self.ctx.providers.env(),
            spawner: Arc::clone(&self.ctx.spawner),
            scratch_dir,
            events: sender,
        };
        match ready.factory.create(context).await {
            Ok(driver) => LaunchStep::Ready(Box::new(Prepared {
                driver,
                events,
                cfg,
                call: self.call,
                deadline: self.deadline,
            })),
            Err(error) => fail(error),
        }
    }
}

fn launch_failed(resume: bool, error: DriverError) -> Input {
    if resume {
        Input::Resumed(Err(error))
    } else {
        Input::Started(Err(error))
    }
}

/// `shutdown` of the driver with its limit. It drains the events meanwhile,
/// so that a driver that waits for room in the channel can stop. The events
/// are of a driver that the machine dropped: they are discarded.
async fn shutdown_driver(
    slot: &DriverSlot,
    mut events: Option<mpsc::Receiver<DriverEvent>>,
    clock: &dyn Clock,
    limit: Duration,
    member: &MemberId,
) {
    let sleep = clock.sleep_until(clock.now() + limit);
    let shutdown = async {
        let mut driver = slot.lock().await;
        driver.shutdown().await
    };
    tokio::pin!(shutdown);
    tokio::pin!(sleep);
    loop {
        tokio::select! {
            result = &mut shutdown => {
                if let Err(error) = result {
                    tracing::warn!(
                        member = %member,
                        error = driver_error_name(&error),
                        "the shutdown of the driver failed"
                    );
                }
                return;
            }
            () = &mut sleep => {
                tracing::warn!(member = %member, "the shutdown of the driver did not end in its limit");
                return;
            }
            event = recv_event(&mut events) => {
                if event.is_none() {
                    events = None;
                }
            }
        }
    }
}

async fn recv_event(events: &mut Option<mpsc::Receiver<DriverEvent>>) -> Option<DriverEvent> {
    match events {
        Some(receiver) => receiver.recv().await,
        None => std::future::pending().await,
    }
}

async fn poll_pending(pending: &mut Option<Pending>) -> Next {
    match pending {
        Some(Pending::Launch(future)) => Next::Launch(future.as_mut().await),
        Some(Pending::Call(future)) => Next::Call(future.as_mut().await),
        None => std::future::pending().await,
    }
}

/// The name of the kind of an effect, for the backoff and the logs.
fn effect_kind(effect: &Effect) -> &'static str {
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
        Effect::MarkCliTurn(_) => "MarkCliTurn",
        Effect::Transcript(_) => "Transcript",
        Effect::MemberWarning(_) => "MemberWarning",
        Effect::DropDriver => "DropDriver",
        Effect::EndSession => "EndSession",
        Effect::ShutdownDriver => "ShutdownDriver",
        Effect::Log(_) => "Log",
        Effect::WakeAt(_) => "WakeAt",
        Effect::StopDriver => "StopDriver",
        Effect::PrepareWorkspace => "PrepareWorkspace",
    }
}

/// The delay after `failures` failures in a row: 1 s, doubled each time, at
/// most 30 s.
pub fn backoff_delay(failures: u32) -> Duration {
    let doublings = failures.saturating_sub(1).min(5);
    BACKOFF_FIRST
        .saturating_mul(1 << doublings)
        .min(BACKOFF_MAX)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A bus with no server, for the actor of a unit test.
    struct NoBus;

    impl BusEndpoints for NoBus {
        fn issue(&self, _member: &MemberRef) -> Result<BusUrl, crate::bus_mcp::BusError> {
            Ok(BusUrl::new("http://127.0.0.1:1/mcp/none".to_owned()))
        }
        fn revoke(&self, _member: &MemberId) {}
    }

    /// An actor with a fake driver and no task, for the tests of one
    /// method. Keep the directory and the hub receiver alive.
    async fn test_actor() -> (
        tempfile::TempDir,
        mpsc::Receiver<crate::hub::HubCommand>,
        Actor,
        crate::drivers::fake::FakeControl,
    ) {
        use crate::drivers::DriverFactory;
        let dir = tempfile::tempdir().unwrap();
        let store = Store::open(&dir.path().join("db")).await.unwrap();
        let (hub, hub_rx) = HubHandle::channel(8);
        let (provider, fake) = crate::drivers::fake::FakeProvider::new("fake");
        let events: Arc<dyn EventSink> = Arc::new(crate::events::RecordingSink::new());
        let providers = ProviderService::start_with(
            vec![provider.clone()],
            store.clone(),
            Arc::clone(&events),
            crate::process::ProcessManager::without_watchdog(store.process_log()),
            crate::cli_env::ProviderOptions::for_fake_providers(
                std::collections::BTreeMap::new(),
                &[ProviderId::from("fake")],
            ),
        )
        .await;
        let spawner: Arc<dyn ProcessSpawner> =
            crate::process::ProcessManager::without_watchdog(store.process_log());
        let ctx = ActorContext {
            store: store.clone(),
            hub,
            providers: Arc::clone(&providers),
            bus: Arc::new(NoBus),
            spawner: Arc::clone(&spawner),
            events,
            scratch_root: dir.path().join("scratch"),
            clock: Arc::new(ManualClock::new()),
            limits: Limits::default(),
            git: Arc::new(crate::worktree::Git::new(
                providers.env(),
                Arc::clone(&spawner),
            )),
        };
        let room = Room {
            id: crate::model::RoomId::from("room"),
            name: "room".into(),
            brief: String::new(),
            repo_path: Some("/repo".into()),
            state: crate::model::RoomState::Running,
            next_seq: 1,
            created_at: 0,
            base_branch: None,
            settings: Default::default(),
            pause_reason: None,
            quiet: false,
            read_seq: 0,
            turns_used: 0,
            roster_rev: 0,
            brief_rev: 0,
            close_proposal: None,
        };
        let member = Member {
            id: MemberId::from("member"),
            room_id: room.id.clone(),
            name: "a".into(),
            kind: MemberKind::Agent,
            role: String::new(),
            is_moderator: false,
            provider: Some(ProviderId::from("fake")),
            model: None,
            effort: None,
            prompt: String::new(),
            permission_preset: Some(PermissionPreset::FullAuto),
            launch_env: crate::model::LaunchEnv::Native,
            cwd: Some("/repo".into()),
            status: MemberStatus::new(MemberState::Idle),
            joined_seq: 0,
            removed_at: None,
            worktree_path: None,
            branch: None,
            catch_up: Default::default(),
            seen: Default::default(),
        };
        let (sender, events) = mpsc::channel(EVENT_CHANNEL_CAPACITY);
        let driver = provider
            .create(DriverContext {
                member: member.id.clone(),
                executable: "/nonexistent/fake-cli".into(),
                env: providers.env(),
                spawner,
                scratch_dir: dir.path().join("scratch"),
                events: sender,
            })
            .await
            .unwrap();
        let (_inbox_sender, inbox) = mpsc::channel(1);
        let actor = Actor {
            supervisor_store: store.supervisor(),
            ctx,
            roster: vec![member.clone()],
            member,
            room,
            inbox,
            signals: Arc::new(Signals::default()),
            machine: Machine::new(None, Box::new(InputId::new_v7)),
            driver: Some(Arc::new(tokio::sync::Mutex::new(driver))),
            events: Some(events),
            pending: None,
            poisoned: false,
            poison_exit: None,
            bus_issued: false,
            session_row: None,
            last_prompt: None,
            turn_logs: VecDeque::new(),
            text: None,
            activity: None,
            tools: VecDeque::new(),
            failures: HashMap::new(),
            delayed: Vec::new(),
            ready: VecDeque::new(),
            replies: Vec::new(),
            stopped: false,
        };
        (dir, hub_rx, actor, fake)
    }

    /// The guard of `begin_prompt`: a poisoned driver gets no `prompt`, and
    /// the machine gets the refusal as an exit (design 2.2, "A dropped
    /// call"). No sequence of the machine reaches it today (review round 3
    /// of PR #132), so this test calls the method itself.
    #[tokio::test]
    async fn a_poisoned_driver_gets_no_prompt() {
        let (_dir, _hub, mut actor, fake) = test_actor().await;
        actor.poisoned = true;
        let input = InputId::from("input");
        actor
            .begin_prompt(input.clone(), "a turn input".into())
            .await;
        assert!(fake.calls(&actor.member.id).is_empty());
        assert!(actor.pending.is_none());
        assert!(matches!(
            actor.ready.front(),
            Some(Input::Prompted(id, Err(DriverError::Exited { code: None }))) if *id == input
        ));
        assert!(fake.violations().is_empty());
    }

    /// Review round 1 of PR #199, P2-1: with events in the channel at the
    /// time limit of a call, the `Exited` of the poisoned driver comes after
    /// the step of the result, not after the step of the first event. This
    /// loop is the inner loop of `run`, with no `step`.
    #[tokio::test]
    async fn the_poisoned_exit_follows_the_result_also_after_drained_events() {
        let (_dir, _hub, mut actor, _fake) = test_actor().await;
        let (tx, rx) = mpsc::channel(EVENT_CHANNEL_CAPACITY);
        actor.events = Some(rx);
        for text in ["e1", "e2"] {
            tx.try_send(DriverEvent::TextDelta { text: text.into() })
                .unwrap();
        }
        actor.ready.push_back(Input::Wake);
        actor.call_ended(CallEnd::dropped(Input::Prompted(
            InputId::from("in-1"),
            Err(DriverError::Timeout(Duration::from_secs(30))),
        )));
        let mut order = Vec::new();
        while let Some(input) = actor.next_ready() {
            order.push(match input {
                Input::Driver(DriverEvent::TextDelta { text }) => text,
                Input::Driver(DriverEvent::Exited { .. }) => "Exited".to_owned(),
                Input::Prompted(..) => "Prompted".to_owned(),
                Input::Wake => "Wake".to_owned(),
                _ => "other".to_owned(),
            });
            if let Some(exit) = actor.poison_exit() {
                actor.ready.push_front(exit);
            }
        }
        assert_eq!(order, ["Wake", "e1", "e2", "Prompted", "Exited"]);
    }

    #[test]
    fn the_backoff_doubles_from_one_second_to_thirty() {
        let delays: Vec<u64> = (1..=8).map(|n| backoff_delay(n).as_secs()).collect();
        assert_eq!(delays, [1, 2, 4, 8, 16, 30, 30, 30]);
    }

    #[test]
    fn the_stored_turn_input_holds_no_marker() {
        let marker = TurnMarker::from_bytes([7; 16]);
        let batch = crate::hub::TurnBatch {
            room_name: "r".into(),
            recipient_name: "impl".into(),
            items: vec![crate::hub::TurnItem {
                seq: 1,
                from_name: "human".into(),
                from_kind: MemberKind::Human,
                kind: crate::model::MessageKind::Message,
                reply_to: None,
                body: "hello".into(),
                routing: Default::default(),
            }],
            roster: None,
            brief: None,
            needs_routing: 0,
        };
        let text = super::super::turn_input::render_turn_input(&batch, &marker);
        assert!(text.contains(marker.as_str()));
        let stored = redact_marker_with(&text, &marker);
        assert!(!stored.contains(marker.as_str()), "{stored}");
        assert!(stored.starts_with("[marker MARKER]"), "{stored}");
        assert!(stored.contains("<<<MARKER #1 from \"human\""), "{stored}");
        assert!(stored.contains("hello"));
    }

    #[test]
    fn a_wake_is_not_lost_when_the_inbox_is_full() {
        let (link, mut inbox, signals) = MemberLink::new(1);
        // The inbox is full of a Retry.
        assert!(link.retry());
        assert!(
            signals
                .take()
                .iter()
                .any(|input| matches!(input, Input::Retry))
        );
        // The command stays in the inbox. A wake now finds it full.
        assert!(link.wake());
        assert!(matches!(inbox.try_recv(), Ok(MemberCommand::Retry)));
        // The actor reads the flags at the command that it takes.
        let inputs = signals.take();
        assert_eq!(inputs.len(), 1);
        assert!(matches!(inputs[0], Input::Wake));
        // A burst of wakes gives one input.
        for _ in 0..10 {
            assert!(link.wake());
        }
        assert!(matches!(inbox.try_recv(), Ok(MemberCommand::Wake)));
        assert_eq!(signals.take().len(), 1);
        assert!(signals.take().is_empty());
        // A stopped actor: the signal reports it.
        drop(inbox);
        assert!(!link.wake());
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn the_manual_clock_ends_a_sleep_only_when_it_moves() {
        let clock = ManualClock::new();
        let sleep = clock.sleep_until(Duration::from_secs(2));
        let task = tokio::spawn(sleep);
        clock
            .wait_for_sleep(|left| left == Duration::from_secs(2))
            .await;
        clock.advance(Duration::from_secs(1));
        assert!(!task.is_finished());
        clock.advance(Duration::from_secs(1));
        task.await.unwrap();
        assert!(clock.sleeps().is_empty());
        // A deadline that passed ends at once.
        clock.sleep_until(Duration::from_secs(1)).await;
    }
}
