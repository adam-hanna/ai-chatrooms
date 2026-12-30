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
//! # M2 (`docs/design-m2.md`, sections 6.2 to 6.4)
//!
//! - **The wake timer.** `WakeAt` sets one timer at a wall time (the
//!   [`WallClock`] of the options), at least [`WAKE_MIN`] from now. The
//!   actor waits at most [`WAKE_MAX`] at a time. At the end of each wait it
//!   reads the wall time again and waits again when the wall time of the
//!   wake did not come (a long wait, or a wall clock that moved back), so
//!   the machine gets `Timer` only at the wall time of the wake.
//! - **The stop.** `StopDriver` drops the driver as `DropDriver` does, also
//!   with a pending start. The actor then ends when no finish, status or
//!   session end of the stop waits for its next try.
//! - **The worktree step.** `Start` and `Resume` first run `ensure` of the
//!   [`Workspace`] for a member with a worktree, one at a time for each
//!   member. A stop lets the step of a first start end first. A failure is
//!   `Input::WorkspaceFailed`.
//! - **The catch-up.** The first turn of a late joiner is the text of
//!   `render_first_turn` with the messages before its join.
//!
//! # M3 (`docs/design-m3.md`, section 6)
//!
//! - **Hook files.** `approval.rs`, `context.rs` and `session.rs` run the M3
//!   effects (section 6.3). This file calls them. No M3 issue after wave 0
//!   edits this file.
//! - **The start.** The actor reads the start facts, the settings of the
//!   member, the capabilities of its provider and its rules, and gives them
//!   to `Machine::with_setup` (section 6.5). `PromptFirstTurn` renders the
//!   kind `Plain` here, and calls the hook of each other kind.
//! - **Replies.** The actor keeps the reply of each command with a reply
//!   (`Answer`, `Context`, `StopTurn`, `StartFresh`) in a queue, in the
//!   order of their inputs. After the step of such an input it sends the
//!   `Effect::Reply` of the step, or `Ok(())` when the step gave none.
//! - **Side calls.** `Interrupt` and an answer to a permission request run
//!   next to the pending call ([`Actor::side_call`]): a turn runs, and the
//!   prompt call of the turn has returned. A pending call that holds the
//!   driver makes the side call fail at once with `TurnRunning`.
//! - **The card revisions.** The launch keeps the revisions of the card of
//!   the process (`card_revs`, section 8.5) for `ResetSeen`.
//!
//! # M4 (`docs/design-m4.md`, sections 6.3, 7.6 and 13.1)
//!
//! - **Hook files.** `steer.rs` runs the steer effects (`ClaimUrgent`,
//!   `Steer`, `SteerTranscript`, and the stored text of a held steer for
//!   `BeginTurn`), and `session.rs` runs `DropHandoffNote`. This file calls
//!   them.
//! - **Commands.** `Urgent` gives `Input::Urgent`. `ReleaseKeyRoute` of
//!   another provider is answered at once; else it gives
//!   `Input::ReleaseKeyRoute`, and the actor answers after the step of that
//!   input (section 6.3).
//! - **The route of the last session.** `MachineSetup.last_route` is the
//!   `route` of the stored member status.
//!
//! # M5 (`docs/design-m5.md`, sections 10.1 and 12.3)
//!
//! - **The launch of the moderator.** A member with `is_moderator` ([`moderator_launch`]) gets no worktree step,
//!   an empty folder of the app as its working directory, the preset Ask,
//!   the trust `NoRepository`, no "Always allow" rule, and
//!   `MachineSetup.deny_requests`. The rule reads only `is_moderator`.
//! - **The card at each launch.** `LaunchJob::prepare` reads the room and
//!   the members again for each card. The actor keeps no roster.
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

use std::collections::{HashMap, HashSet, VecDeque};
use std::fmt;
use std::future::Future;
use std::path::PathBuf;
use std::pin::Pin;
use std::sync::atomic::{AtomicBool, AtomicU8, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::task::Poll;
use std::time::Duration;

use async_trait::async_trait;
use serde_json::json;
use tokio::sync::mpsc::error::TrySendError;
use tokio::sync::{mpsc, oneshot, watch};

use super::card::{first_turn_text, render_instructions};
use super::machine::{
    Effect, Input, Machine, MachineSetup, SafeId, TranscriptItem, driver_error_name, step,
};
use super::turn_input::{
    CatchUpInput, FirstTurn, TurnMarker, handoff_request_text, redact_marker_with,
    render_first_turn, render_turn_input_with,
};
use super::{MemberCommand, Reply, SupervisorError};
use crate::bus_mcp::{BusEndpoints, MemberRef};
use crate::cli_env::{ProviderError, ProviderService};
use crate::clock::WallClock;
use crate::drivers::{
    AgentDriver, BusUrl, DriverContext, DriverError, DriverEvent, DriverResult,
    EVENT_CHANNEL_CAPACITY, ErrorKind, LaunchConfig, TurnInput,
};
use crate::events::{EventSink, UiEvent};
use crate::hub::{Claim, HubHandle, ItemRouting, RosterEntry, TurnItem};
use crate::model::{
    ActivityEvent, ActivityKind, CatchUpKind, ContextRevs, FirstTurnKind, HoldReason, InputId,
    Member, MemberError, MemberErrorKind, MemberId, MemberKind, MemberState, MemberStatus,
    OPEN_PART_MAX_BYTES, PermissionPreset, ProviderId, RepoTrust, Room, RoomId, Route, SessionId,
    SessionOrigin, SessionRowId, StopReason, TurnEventKind, TurnId, TurnTrigger, UnixMillis,
};
use crate::process::{ProcessError, ProcessSpawner};
use crate::state::CoreToken;
use crate::store::{
    NewTurn, SessionRow, StartFacts, Store, StoreError, SupervisorStore, TurnUsage,
};

pub mod approval;
pub mod context;
pub mod session;
pub mod steer;
use crate::worktree::trust::trust_root;
use crate::worktree::{Git, WorktreeError, WorktreePlan};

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

/// The time limit of a side call (`interrupt`, `answer_permission`): both
/// return after the write to the CLI (`docs/design-m3.md`, section 5.1).
pub const SIDE_CALL_LIMIT: Duration = Duration::from_secs(2);
/// The longest backoff delay.
pub const BACKOFF_MAX: Duration = Duration::from_secs(30);
/// The longest time that `UiEvent::Activity` joins text deltas.
pub const ACTIVITY_JOIN: Duration = Duration::from_millis(50);
/// The shortest wait of a wake timer (`docs/design-m2.md`, section 6.2): a
/// hold cannot make a loop of claims.
pub const WAKE_MIN: Duration = Duration::from_secs(1);
/// The longest wait of a wake timer before the actor reads the wall time
/// again. A computer that sleeps stops the monotonic clock, so a long hold
/// checks the wall time at least once each hour.
pub const WAKE_MAX: Duration = Duration::from_secs(60 * 60);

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
    /// The wall clock of the wake timers: a hold has a wall time
    /// (`docs/design-m2.md`, section 6.2).
    pub(crate) wall: Arc<dyn WallClock>,
    /// The worktree step of the start (`docs/design-m2.md`, section 6.4).
    pub(crate) workspace: Arc<dyn Workspace>,
    /// One worktree step at a time for each member.
    pub(crate) workspace_locks: WorkspaceLocks,
}

/// The worktree step of the start (`docs/design-m2.md`, sections 6.4 and
/// 9). The app gives [`Git`]. A test can give a fake, for example one that
/// holds `ensure` until the test lets it go.
#[async_trait]
pub trait Workspace: Send + Sync {
    /// [`Git::ensure`].
    ///
    /// # Errors
    ///
    /// Returns a [`WorktreeError`].
    async fn ensure(&self, plan: &WorktreePlan, first_start: bool) -> Result<(), WorktreeError>;
}

#[async_trait]
impl Workspace for Git {
    async fn ensure(&self, plan: &WorktreePlan, first_start: bool) -> Result<(), WorktreeError> {
        Git::ensure(self, plan, first_start).await
    }
}

/// A lock for each member: the supervisor runs at most one `ensure` at a
/// time for a member (review round 2 of PR #233, P2-A). Two calls at the
/// same time for one plan can make the loser undo the worktree and the
/// branch of the winner.
#[derive(Clone, Default)]
pub(crate) struct WorkspaceLocks(Arc<Mutex<HashMap<MemberId, Arc<tokio::sync::Mutex<()>>>>>);

impl WorkspaceLocks {
    fn of(&self, member: &MemberId) -> Arc<tokio::sync::Mutex<()>> {
        let mut locks = self.0.lock().unwrap_or_else(PoisonError::into_inner);
        Arc::clone(locks.entry(member.clone()).or_default())
    }
}

/// #431, issue #566: the member warning of a refusal of the bus of the
/// class "in the tree" (`docs/design-agent-identity.md`, section 7.5).
pub(crate) const PEER_WARNING_IN_TREE: &str = "The bus refused a request with the identity of \
    this agent from another process of its CLI or of its commands, so a tool call of the agent \
    failed. If the agent cannot reach the room, start it again. If this comes again after a CLI \
    update, report it with the version of the CLI.";

/// #431, issue #566: the member warning of a refusal of the bus of the
/// class "unknown" (`docs/design-agent-identity.md`, section 7.5).
pub(crate) const PEER_WARNING_UNKNOWN: &str = "The app could not confirm that a request with \
    the identity of this agent comes from its CLI, so a tool call of the agent failed. If the \
    agent cannot reach the room, start it again. If this comes again, check your security \
    software and the proxy setting of your system.";

/// #566: the text of the member warning of a class; `None` for the class
/// "other" (issue 8b).
fn peer_warning_text(owner: crate::bus_mcp::RefusedOwner) -> Option<&'static str> {
    use crate::bus_mcp::RefusedOwner;
    match owner {
        RefusedOwner::InTree => Some(PEER_WARNING_IN_TREE),
        RefusedOwner::Unknown => Some(PEER_WARNING_UNKNOWN),
        RefusedOwner::Other => None,
    }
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

    /// Sends an M3 command (`docs/design-m3.md`, section 6.1). Never waits:
    /// a full or closed inbox gives the command back.
    pub(crate) fn try_send(
        &self,
        command: MemberCommand,
    ) -> Result<(), TrySendError<MemberCommand>> {
        self.inbox.try_send(command)
    }

    /// The inbox, for a task that waits for room in it.
    pub(crate) fn inbox(&self) -> mpsc::Sender<MemberCommand> {
        self.inbox.clone()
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
    /// After `Shutdown`, or when the manager is gone, or after a `Stop`
    /// before the actor could read the member.
    Stopped,
    /// The member is not an active agent.
    NotRunnable,
    /// After a `Stop`: each finish, the status and (when asked) the end of
    /// the session row succeeded (`docs/design-m2.md`, section 6.2).
    StopDone,
}

// ---------------------------------------------------------------------------
// The actor
// ---------------------------------------------------------------------------

/// The driver of the member. The pending call holds the lock, so that a drop
/// of the call releases the driver for `shutdown` (design 2.2).
type DriverSlot = Arc<tokio::sync::Mutex<Box<dyn AgentDriver>>>;

type BoxFuture<T> = Pin<Box<dyn Future<Output = T> + Send>>;

/// The future of a side call: an `async_trait` method of the driver.
type DriverFuture<'a> = Pin<Box<dyn Future<Output = DriverResult<()>> + Send + 'a>>;

/// The driver call that is pending.
enum Pending {
    /// The worktree step before `start` or `resume` (`docs/design-m2.md`,
    /// section 6.4). It has no time limit of its own: each git run has one.
    Workspace(Box<WorkspaceStep>),
    /// The readiness check, the bus URL and `create`, before `start` or
    /// `resume`.
    Launch(BoxFuture<LaunchStep>),
    /// A call of the driver. It gives the result input.
    Call(BoxFuture<CallEnd>),
}

/// The worktree step of a launch that runs.
struct WorkspaceStep {
    future: BoxFuture<Result<(), WorktreeError>>,
    /// The first start of the member: a drop of `ensure` during the first
    /// `git worktree add` leaves a branch, and the next first start gives
    /// `BranchExists` (review round 2 of PR #233, P3-B). The actor thus
    /// lets such a step end before a stop.
    first_start: bool,
    call: LaunchCall,
}

#[derive(Clone)]
enum LaunchCall {
    Start,
    Resume(SessionId),
}

/// The wake timer of `Effect::WakeAt`.
struct WakeTimer {
    /// The wall time of the wake.
    target: UnixMillis,
    /// The time of the timer on the clock of the supervisor. At this time
    /// the actor reads the wall time again (issue #248).
    deadline: Duration,
}

/// A new driver, ready for `start` or `resume`.
struct Prepared {
    driver: Box<dyn AgentDriver>,
    events: mpsc::Receiver<DriverEvent>,
    cfg: LaunchConfig,
    /// The revisions of the card of `cfg` (`docs/design-m3.md`, section
    /// 8.5).
    card_revs: ContextRevs,
    /// M5: the `replace_count` of the member row of `cfg`
    /// (`docs/design-m5.md`, sections 8.2 and 10.2).
    replace_count: u32,
    call: LaunchCall,
    deadline: Duration,
}

enum LaunchStep {
    Ready(Box<Prepared>),
    /// In a box: an `Input` is large (M3).
    Failed(Box<Input>),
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
    Workspace(Result<(), WorktreeError>, LaunchCall),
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
    session: Option<SessionRow>,
    /// M3 (`docs/design-m3.md`, section 6.5).
    facts: StartFacts,
}

struct Actor {
    ctx: ActorContext,
    supervisor_store: SupervisorStore,
    member: Member,
    /// The room row of the start. The launch reads the room again for the
    /// card (`docs/design-m5.md`, section 12.3).
    room: Room,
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
    /// #566: the member warning of a refusal of the bus came for the
    /// current bus token. Each launch (a new token) clears it.
    peer_warned: bool,
    /// #566 (review of PR #617, P3-1): the bus URL of the current launch,
    /// for the refused mark of its bind slot only. `None` from the next
    /// launch until its job gives the new URL back, and after the revoke.
    /// Never in a log: `Debug` prints `<bus url>`.
    launch_bus: Option<BusUrl>,
    /// The open session row and its vendor session, when the actor knows
    /// them.
    session_row: Option<(SessionRowId, SessionId)>,
    last_prompt: Option<LastPrompt>,
    turn_logs: VecDeque<TurnLog>,
    /// The joined text deltas of the transcript.
    text: Option<(TurnId, String)>,
    /// #490: the joined thinking summary. At most one of `text` and
    /// `thinking` is open: each one writes the other one first.
    thinking: Option<(TurnId, String)>,
    /// #459, issue 5 (c): the joined text of a subagent: its turn, the ID of
    /// the tool call that started the subagent, and the text. A text of the
    /// agent writes it first; it keeps `text` open (`flush_text`).
    subagent: Option<(TurnId, String, String)>,
    /// The joined deltas of the activity (`Text` or `Thinking`), with the time
    /// to emit them.
    activity: Option<JoinedActivity>,
    /// Issue #361: the length of the activity text that the last join time
    /// kept back (`flush_activity_due`), or 0. When no text came since
    /// then, the next join time emits it whole.
    activity_held: usize,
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
    /// The wake timer of the last `WakeAt`.
    wake: Option<WakeTimer>,
    /// `StopDriver` ran: the actor ends when each finish, status and
    /// session end of the stop succeeded.
    stopping: bool,
    // M3 (`docs/design-m3.md`, section 6).
    /// The replies of the commands with a reply, in the order of their
    /// inputs in `ready`.
    command_replies: VecDeque<Reply<()>>,
    /// The revisions of the card of the current process (section 8.5).
    card_revs: ContextRevs,
    /// M5: the `replace_count` of the member row that gave the launch
    /// settings of the current process (`docs/design-m5.md`, sections 8.2
    /// and 10.2). `OpenSession` writes it. A later `Edited` replaces
    /// `member`, not this value.
    launch_replace_count: u32,
    /// `MarkReady` found no open row: the `OpenSession` of this session
    /// failed and waits for its retry. The actor marks the row ready when
    /// that `OpenSession` succeeds (review of PR #289, P2-6). The end of the
    /// row of this session clears it (issue #306). M4 (#311, review of PR
    /// #310; `docs/design-m4.md`, section 13.1): one mark for each session
    /// row, by its vendor ID, so that a late `MarkReady` of an old session
    /// never writes over the mark of the current one.
    ready_owed: HashSet<SessionId>,
    /// The state of each hook file of the actor (section 6.3). The issue of
    /// a hook file adds its fields to its own struct.
    approval_hooks: approval::ApprovalHooks,
    context_hooks: context::ContextHooks,
    session_hooks: session::SessionHooks,
    // M4 (`docs/design-m4.md`, sections 6.3 and 7.6).
    steer_hooks: steer::SteerHooks,
    /// The replies of the `ReleaseKeyRoute` commands, in the order of their
    /// inputs in `ready`. The actor answers after the step of the input.
    release_replies: VecDeque<oneshot::Sender<()>>,
}

/// Answers a command that comes while no machine runs (the actor waits for
/// Retry after a load error). Returns the commands that the loop handles
/// itself: `Shutdown`, `Wake`, `Retry` and `Stop`.
fn answer_with_no_machine(command: MemberCommand) -> Option<MemberCommand> {
    match command {
        // M3: no machine runs yet.
        MemberCommand::Answer { reply, .. }
        | MemberCommand::Context { reply, .. }
        | MemberCommand::StopTurn { reply, .. }
        | MemberCommand::StartFresh { reply }
        | MemberCommand::SendOpenPart { reply } => {
            let _ = reply.send(Err(SupervisorError::NotRunning));
            None
        }
        // No machine runs: no driver, so no bus token (#566).
        MemberCommand::RulesChanged
        | MemberCommand::Edited
        | MemberCommand::Urgent
        | MemberCommand::PeerRefused(_) => None,
        // M4 (`docs/design-m4.md`, section 6.3): no driver, no key route.
        MemberCommand::ReleaseKeyRoute { reply, .. } => {
            let _ = reply.send(());
            None
        }
        command @ (MemberCommand::Shutdown { .. }
        | MemberCommand::Wake
        | MemberCommand::Retry
        | MemberCommand::Stop { .. }) => Some(command),
    }
}

/// Tells if the step of `input` takes the front of `command_replies`: the
/// inputs of the commands with a reply (`on_m3_command`).
fn takes_command_reply(input: &Input) -> bool {
    matches!(
        input,
        Input::Answer { .. } | Input::Context { .. } | Input::StopTurn(_) | Input::StartFresh
    )
}

/// The setup of the machine from the rows that the actor read
/// (`docs/design-m3.md`, section 6.5; M4: `last_route` and `start_limit`,
/// `docs/design-m4.md`, sections 6.3 and 7.6).
fn machine_setup(
    loaded: &Loaded,
    capabilities: crate::drivers::Capabilities,
    rules: Vec<crate::model::ApprovalRule>,
    limits: &Limits,
) -> MachineSetup {
    MachineSetup {
        facts: loaded.facts.clone(),
        settings: loaded.member.agent_settings(),
        capabilities,
        rules,
        last_route: loaded.member.status.route,
        start_limit: limits.start,
        // M5 (`docs/design-m5.md`, section 10.1): each request of the
        // moderator is denied at once.
        deny_requests: moderator_launch(&loaded.member),
    }
}

/// Runs the actor of one member until `Shutdown`. The task holds `token` for
/// its whole life, so that `Core::abort` waits for it.
/// The error text of a member whose row cannot be read at the start of its
/// actor.
const READ_FAILED: &str = "the database cannot be read now; click Retry";

/// Issue 3.1 (`docs/design-m5.md`, section 13.6): the error text of a
/// moderator whose room the hub cannot upgrade. Its earlier session does
/// not resume.
pub const UPGRADE_FAILED: &str = "the app cannot upgrade this moderator to the new version, \
     so it does not start; its earlier session does not resume; click Retry";

pub(crate) async fn run_actor(
    member: MemberId,
    ctx: ActorContext,
    mut inbox: mpsc::Receiver<MemberCommand>,
    signals: Arc<Signals>,
    token: CoreToken,
) -> ActorExit {
    let _token = token;
    tracing::info!(member = %member, "the member actor starts");
    // Issue 3.1 (`docs/design-m5.md`, section 13.6): the actor of a
    // moderator asks the hub to upgrade its room before
    // it launches. A failure shows the error and waits for Retry, which
    // asks again: the session of a moderator of an earlier version never
    // resumes, also when its upgrade failed.
    let mut upgraded = false;
    let loaded = loop {
        let failure = match load(&ctx.store, &member).await {
            Ok(Some(loaded)) if loaded.member.is_moderator && !upgraded => {
                match ctx.hub.upgrade_room_of(member.clone()).await {
                    Ok(()) => {
                        // Read the rows again: the upgrade can replace the
                        // moderator.
                        upgraded = true;
                        continue;
                    }
                    Err(error) => {
                        tracing::warn!(member = %member, %error, "cannot upgrade the room of the moderator; the actor waits for Retry");
                        UPGRADE_FAILED
                    }
                }
            }
            Ok(Some(mut loaded)) => {
                loaded.member = launch_row(loaded.member, loaded.room.full_auto);
                break loaded;
            }
            Ok(None) => {
                tracing::info!(member = %member, "the member is not an active agent; its actor ends");
                return ActorExit::NotRunnable;
            }
            Err(error) => {
                tracing::warn!(member = %member, %error, "cannot read the member; the actor waits for Retry");
                READ_FAILED
            }
        };
        // Each status keeps the stored route (issue #347). When the
        // row cannot be read, the hub cannot write the status also.
        // When only this read fails, the next `SessionReady` gives
        // one more `RouteChanged` (a timeline row, no other effect).
        let route = ctx
            .store
            .member(&member)
            .await
            .ok()
            .flatten()
            .and_then(|row| row.status.route);
        let status = MemberStatus {
            state: MemberState::Error,
            error: Some(MemberError {
                kind: MemberErrorKind::Other,
                message: failure.to_owned(),
            }),
            route,
            ..MemberStatus::new(MemberState::Error)
        };
        if let Err(error) = ctx.hub.set_member_status(member.clone(), status).await {
            tracing::warn!(member = %member, %error, "cannot set the member status");
        }
        loop {
            let Some(command) = inbox.recv().await else {
                return ActorExit::Stopped;
            };
            match answer_with_no_machine(command) {
                None => {}
                Some(MemberCommand::Shutdown { reply }) => {
                    let _ = reply.send(());
                    return ActorExit::Stopped;
                }
                Some(_) => {
                    let inputs = signals.take();
                    // A stop wins over a Retry (review of PR #232):
                    // the actor has no driver and no input, so it
                    // ends. The manager ends the session row of a
                    // removed member (`ActorExit::Stopped`).
                    if inputs
                        .iter()
                        .any(|input| matches!(input, Input::Stop { .. }))
                    {
                        tracing::info!(member = %member, "a stop before the member was read; the actor ends");
                        let status = MemberStatus {
                            route,
                            ..MemberStatus::new(MemberState::Stopped)
                        };
                        if let Err(error) = ctx.hub.set_member_status(member.clone(), status).await
                        {
                            tracing::warn!(member = %member, %error, "cannot set the status stopped");
                        }
                        return ActorExit::Stopped;
                    }
                    // A Retry reads the member again, and asks
                    // for the upgrade again.
                    if inputs.iter().any(|input| matches!(input, Input::Retry)) {
                        upgraded = false;
                        break;
                    }
                }
            }
        }
    };
    if loaded.member.status.state != MemberState::Starting {
        // After a stop by a panic the stored state is `error`. The machine
        // starts in `starting` and does not send it (design 4.2).
        let status = MemberStatus {
            route: loaded.member.status.route,
            ..MemberStatus::new(MemberState::Starting)
        };
        if let Err(error) = ctx.hub.set_member_status(member.clone(), status).await {
            tracing::warn!(member = %member, %error, "cannot set the status starting");
        }
    }
    let session_row = loaded
        .session
        .as_ref()
        .map(|row| (row.id.clone(), row.vendor.clone()));
    // `docs/design-m3.md`, section 6.5.
    let capabilities = loaded
        .member
        .provider
        .as_ref()
        .and_then(|provider| ctx.providers.capabilities(provider))
        .unwrap_or_default();
    let rules = approval::rules(&ctx.store, &loaded.member).await;
    let setup = machine_setup(&loaded, capabilities, rules, &ctx.limits);
    let machine = Machine::with_setup(setup, Box::new(InputId::new_v7));
    let launch_replace_count = loaded.member.replace_count;
    let actor = Actor {
        supervisor_store: ctx.store.supervisor(),
        ctx,
        member: loaded.member,
        room: loaded.room,
        inbox,
        signals,
        machine,
        driver: None,
        events: None,
        pending: None,
        bus_issued: false,
        peer_warned: false,
        launch_bus: None,
        session_row,
        poisoned: false,
        poison_exit: None,
        last_prompt: None,
        turn_logs: VecDeque::new(),
        text: None,
        subagent: None,
        thinking: None,
        activity: None,
        activity_held: 0,
        tools: VecDeque::new(),
        failures: HashMap::new(),
        delayed: Vec::new(),
        ready: VecDeque::new(),
        replies: Vec::new(),
        stopped: false,
        wake: None,
        stopping: false,
        command_replies: VecDeque::new(),
        card_revs: ContextRevs::default(),
        launch_replace_count,
        ready_owed: HashSet::new(),
        approval_hooks: approval::ApprovalHooks::default(),
        context_hooks: context::ContextHooks::default(),
        session_hooks: session::SessionHooks::default(),
        steer_hooks: steer::SteerHooks::default(),
        release_replies: VecDeque::new(),
    };
    actor.run().await
}

/// Reads the member, its room and the open session row. `None` when the
/// member is not an active agent. The roster is not read here: the launch
/// reads it for each card (`LaunchJob::prepare`).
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
    let supervisor = store.supervisor();
    let mut session = supervisor.open_session_of(member).await?;
    // M5 (`docs/design-m5.md`, section 10.2, step 4): the start fact. An
    // open session row with a lower `replace_count` than the member row is a
    // session that was replaced: the actor ends it and never resumes it. It
    // is the only place that ends the old row of a replace, and it also
    // serves each crash case. The new session then opens with the count of
    // this row (`launch_replace_count`) and the catch-up of the member row.
    if let Some(open) = session
        .as_ref()
        .filter(|open| open.replace_count < row.replace_count)
    {
        tracing::info!(
            member = %member,
            "the open session was replaced; it ends, and a new session starts"
        );
        supervisor.end_session(&open.id).await?;
        session = None;
    }
    let facts = supervisor.start_facts(member).await?;
    Ok(Some(Loaded {
        member: row,
        room,
        session,
        facts,
    }))
}

/// Writes `member` into a room event of the supervisor (section 11.2). The
/// hub accepts only an event about the member itself.
fn own_event(kind: &mut crate::model::RoomEventKind, member: &MemberId) {
    use crate::model::RoomEventKind;
    match kind {
        RoomEventKind::Compacted { member: about, .. }
        | RoomEventKind::CompactionFailed { member: about, .. }
        | RoomEventKind::Restarted { member: about, .. }
        | RoomEventKind::RestartFailed { member: about }
        // M4 (`docs/design-m4.md`, section 6.3).
        | RoomEventKind::RouteChanged { member: about, .. } => *about = member.clone(),
        _ => {}
    }
}

impl Actor {
    fn id(&self) -> &MemberId {
        &self.member.id
    }

    async fn run(mut self) -> ActorExit {
        let exit = self.run_steps().await;
        self.refuse_left_answers();
        exit
    }

    /// #593: the actor ends (a Close of the room, a Remove, the shutdown).
    /// An answer of the human that no step took gets `NotAnswerable`, "this
    /// request ended before the answer", and not the `Stopped` of a dropped
    /// reply: the stop closed the request, and the agent gets no answer. The
    /// inbox closes first, so a later command of the manager comes back to
    /// it (`refuse`). Each other command that waits keeps the behaviour of a
    /// dropped reply.
    fn refuse_left_answers(&mut self) {
        let mut replies = std::mem::take(&mut self.command_replies);
        for input in self.ready.drain(..) {
            if !takes_command_reply(&input) {
                continue;
            }
            let reply = replies.pop_front();
            if let (Input::Answer { .. }, Some(reply)) = (input, reply) {
                let _ = reply.send(Err(SupervisorError::NotAnswerable));
            }
        }
        self.inbox.close();
        while let Ok(command) = self.inbox.try_recv() {
            if let MemberCommand::Answer { reply, .. } = command {
                let _ = reply.send(Err(SupervisorError::NotAnswerable));
            }
        }
    }

    async fn run_steps(&mut self) -> ActorExit {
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
                if self.stopping && self.stop_complete() {
                    self.flush_activity();
                    tracing::info!(member = %self.id(), "the member actor stopped after Stop");
                    return ActorExit::StopDone;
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
                Next::Command(Some(command)) => self.on_m3_command(command).await,
                Next::Event(Some(event)) => self.ready.push_back(Input::Driver(event)),
                Next::Workspace(result, call) => {
                    self.pending = None;
                    self.workspace_ended(result, call);
                }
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
        let delayed = self.delayed.iter().map(|(deadline, _)| *deadline);
        let activity = self.activity.as_ref().map(|open| open.deadline);
        let wake = self.wake.as_ref().map(|wake| wake.deadline);
        delayed.chain(activity).chain(wake).min()
    }

    /// After `Stop`: no finish, status or session end of the stop waits for
    /// its backoff or for its next try.
    fn stop_complete(&self) -> bool {
        let needed = |effect: &Effect| {
            matches!(
                effect,
                Effect::FinishInputs { .. } | Effect::SetStatus(_) | Effect::EndSession { .. }
            )
        };
        !self.delayed.iter().any(|(_, effect)| needed(effect))
            && !self
                .ready
                .iter()
                .any(|input| matches!(input, Input::EffectFailed(effect) if needed(effect)))
    }

    /// `Effect::WakeAt`: one timer at the later of `at` and `after` from
    /// now, at least [`WAKE_MIN`] from now. It replaces the timer.
    fn wake_at(&mut self, at: Option<UnixMillis>, after: Duration) {
        let now = self.ctx.wall.now();
        let after = i64::try_from(after.max(WAKE_MIN).as_millis()).unwrap_or(i64::MAX);
        let earliest = now.saturating_add(after);
        let target = at.map_or(earliest, |at| at.max(earliest));
        self.arm_wake(target);
    }

    /// Sets the wake timer for the wall time `target`. The wait is at least
    /// [`WAKE_MIN`] and at most [`WAKE_MAX`]. At its end the actor reads the
    /// wall time again.
    fn arm_wake(&mut self, target: UnixMillis) {
        let left = target.saturating_sub(self.ctx.wall.now());
        let wait = Duration::from_millis(u64::try_from(left).unwrap_or(0));
        let wait = wait.clamp(WAKE_MIN, WAKE_MAX);
        tracing::debug!(
            member = %self.id(),
            wait_ms = u64::try_from(wait.as_millis()).unwrap_or(u64::MAX),
            "the wake timer is set"
        );
        self.wake = Some(WakeTimer {
            target,
            deadline: self.ctx.clock.now() + wait,
        });
    }

    fn on_timer(&mut self) {
        let now = self.ctx.clock.now();
        if self
            .activity
            .as_ref()
            .is_some_and(|open| open.deadline <= now)
        {
            self.flush_activity_due();
        }
        if let Some(wake) = self.wake.take_if(|wake| wake.deadline <= now) {
            // Issue #248: each wake reads the wall time, not only a wait that
            // was cut to `WAKE_MAX`. A wall clock that moved back during the
            // wait thus cannot make the member claim before its reset time.
            if self.ctx.wall.now() < wake.target {
                self.arm_wake(wake.target);
            } else {
                self.ready.push_back(Input::Timer);
            }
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

    /// The M3 commands of the inbox (`docs/design-m3.md`, section 6.1).
    async fn on_m3_command(&mut self, command: MemberCommand) {
        match command {
            MemberCommand::Answer {
                approval,
                answer,
                reply,
            } => {
                self.command_replies.push_back(reply);
                self.ready.push_back(Input::Answer { approval, answer });
            }
            MemberCommand::Context {
                request,
                trigger,
                reply,
            } => {
                self.command_replies.push_back(reply);
                self.ready.push_back(Input::Context { request, trigger });
            }
            // #459 (`docs/design-agent-view.md`, section 6.4): the human or
            // the moderator. The machine has the same rows for both.
            MemberCommand::StopTurn { by, reply } => {
                self.command_replies.push_back(reply);
                self.ready.push_back(Input::StopTurn(by));
            }
            MemberCommand::StartFresh { reply } => {
                self.command_replies.push_back(reply);
                self.ready.push_back(Input::StartFresh);
            }
            // #493: no input of the machine. It changes no state.
            MemberCommand::SendOpenPart { reply } => {
                self.send_open_part();
                let _ = reply.send(Ok(()));
            }
            MemberCommand::RulesChanged => {
                let rules = approval::rules(&self.ctx.store, &self.member).await;
                self.ready.push_back(Input::RulesChanged(rules));
            }
            // Issue #500: an Edit of the member and a change of the room
            // switch both come as `Edited`. The actor reads both again.
            MemberCommand::Edited => {
                match read_launch_row(&self.ctx.store, &self.member.id, &self.member.room_id).await
                {
                    // The next launch uses the new row (section 10.1).
                    Ok(Some(row)) => {
                        let settings = row.agent_settings();
                        self.member = row;
                        self.ready.push_back(Input::Edited(settings));
                    }
                    Ok(None) => {
                        tracing::debug!(member = %self.id(), "an edit of a member that is gone")
                    }
                    Err(error) => {
                        tracing::warn!(member = %self.id(), %error, "cannot read the edited member; the edit applies at the next start");
                    }
                }
            }
            // M4 (`docs/design-m4.md`, sections 6.3 and 7.6).
            MemberCommand::Urgent => self.ready.push_back(Input::Urgent),
            // #566: no input of the machine. It changes no state.
            MemberCommand::PeerRefused(owner) => self.peer_refused(owner).await,
            MemberCommand::ReleaseKeyRoute { provider, reply } => {
                if self.member.provider.as_ref() == Some(&provider) {
                    self.release_replies.push_back(reply);
                    self.ready.push_back(Input::ReleaseKeyRoute);
                } else {
                    // Another provider: nothing to release.
                    let _ = reply.send(());
                }
            }
            MemberCommand::Wake
            | MemberCommand::Retry
            | MemberCommand::Stop { .. }
            | MemberCommand::Shutdown { .. } => {
                tracing::error!(member = %self.id(), "an M1 command in the M3 branch is ignored");
            }
        }
    }

    async fn step(&mut self, input: Input) {
        let reply = takes_command_reply(&input)
            .then(|| self.command_replies.pop_front())
            .flatten();
        // M4 (section 6.3): the answer comes after the step that set the flag.
        let release = matches!(input, Input::ReleaseKeyRoute)
            .then(|| self.release_replies.pop_front())
            .flatten();
        // #577: only the step of the human answer gives a failed record to
        // its reply. Another step (Stop turn) keeps its own reply.
        let answering = matches!(input, Input::Answer { .. });
        self.approval_hooks.failed_record = None;
        self.approval_hooks.answering = answering;
        let effects = step(&mut self.machine, input);
        let mut answer = Ok(());
        for effect in effects {
            match effect {
                Effect::Reply(result) => answer = result,
                // #577: a failed record of the human answer: no decision
                // row and no `running` status (`ApprovalHooks::skips`).
                other if self.approval_hooks.skips(&other) => {}
                other => self.perform(other).await,
            }
        }
        self.approval_hooks.answering = false;
        // #577: the store did not write the answer of the human. The machine
        // opens the request again in this step, before the reply, so that
        // the next answer of the human finds it open. The human is the
        // retry: no back-off.
        if let Some(effect) = self.approval_hooks.reopen.take() {
            for effect in step(&mut self.machine, Input::EffectFailed(effect)) {
                match effect {
                    Effect::Reply(_) => {
                        tracing::error!(member = %self.id(), "a reply of the reopen of a request is ignored");
                    }
                    other => self.perform(other).await,
                }
            }
        }
        if let Some(error) = self.approval_hooks.failed_record.take()
            && answering
            && answer.is_ok()
        {
            answer = Err(error);
        }
        if let Some(reply) = reply {
            let _ = reply.send(answer);
        }
        if let Some(release) = release {
            let _ = release.send(());
        }
    }

    async fn perform(&mut self, effect: Effect) {
        match effect {
            Effect::Start => self.begin_launch(LaunchCall::Start),
            Effect::Resume(session) => self.begin_launch(LaunchCall::Resume(session)),
            Effect::PromptFirstTurn(input, kind) => {
                // `docs/design-m3.md`, section 6.5: the hook of the kind.
                let text = match kind {
                    FirstTurnKind::Plain => self.first_turn_input().await,
                    FirstTurnKind::Handoff => context::handoff_first_turn(self).await,
                    FirstTurnKind::Adopted => session::adopt_first_turn(self).await,
                    FirstTurnKind::StartFresh => session::start_fresh_first_turn(self).await,
                };
                match text {
                    Ok((text, stored)) => {
                        self.last_prompt = Some(LastPrompt {
                            input: input.clone(),
                            trigger: TurnTrigger::Start,
                            stored,
                        });
                        self.begin_prompt(input, text).await;
                    }
                    Err(error) => self.ready.push_back(Input::Prompted(input, Err(error))),
                }
            }
            Effect::Prompt(input, batch, extras) => match TurnMarker::random() {
                Ok(marker) => {
                    let text = render_turn_input_with(&batch, &marker, &extras);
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
                        if matches!(claim, Claim::Batch(_)) {
                            // An Edit that the hub answered before this batch
                            // comes first (`docs/design-m3.md`, 10.1; #280).
                            session::edited_before_batch(self).await;
                        }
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
            Effect::SetStatus(mut status) => {
                // A rate-limited hold shows when the member tries again: the
                // wall time of its wake timer (`WakeAt` comes first).
                if status.state == MemberState::Held
                    && let Some(hold) = status.hold.as_mut()
                    && hold.reason == HoldReason::RateLimited
                    && let Some(wake) = &self.wake
                {
                    hold.until = Some(wake.target);
                }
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
            Effect::OpenSession {
                vendor,
                route,
                origin,
            } => match self.open_session(&vendor, route, origin).await {
                Ok(row) => {
                    tracing::info!(member = %self.id(), origin = origin.as_str(), "the session is durable");
                    let owed = self.ready_owed.remove(&vendor);
                    self.session_row = Some((row, vendor.clone()));
                    self.effect_ok("OpenSession");
                    if owed {
                        self.mark_ready(vendor).await;
                    }
                }
                Err(error) => {
                    let effect = Effect::OpenSession {
                        vendor,
                        route,
                        origin,
                    };
                    self.effect_failed(effect, &error);
                }
            },
            Effect::EndSession { vendor, keep_note } => {
                // The owed mark of this session ends with its row, also when
                // the end fails and waits for its retry (review of PR #289,
                // round 2, P3-B). A late end of an older session keeps the
                // owed mark of the current one (issue #306).
                self.forget_owed_mark(&vendor);
                match self.end_session(&vendor, keep_note).await {
                    Ok(()) => self.effect_ok("EndSession"),
                    Err(error) => {
                        self.effect_failed(Effect::EndSession { vendor, keep_note }, &error);
                    }
                }
            }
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
                self.settle_workspace().await;
                self.drop_driver().await;
                self.flush_activity();
                for reply in self.replies.drain(..) {
                    let _ = reply.send(());
                }
                self.stopped = true;
            }
            Effect::Log(text) => tracing::debug!(member = %self.id(), "{text}"),
            Effect::WakeAt { at, after } => self.wake_at(at, after),
            Effect::StopDriver => {
                // `docs/design-m2.md`, section 6.2. A first worktree step
                // ends first; the pending start is then dropped.
                self.settle_workspace().await;
                self.drop_driver().await;
                self.wake = None;
                self.flush_activity();
                self.stopping = true;
            }
            // M3 (`docs/design-m3.md`, section 6.4).
            Effect::MarkReady { vendor } => self.mark_ready(vendor).await,
            Effect::OpenApproval(new) => approval::open(self, new).await,
            Effect::AnswerPermission {
                id,
                decision,
                record,
            } => approval::answer(self, id, decision, record).await,
            Effect::CloseApprovals(id) => approval::close(self, id).await,
            Effect::Interrupt => {
                if let Err(error) = self.side_call(|driver| driver.interrupt()).await {
                    tracing::warn!(
                        member = %self.id(),
                        error = driver_error_name(&error),
                        "the interrupt of the turn failed"
                    );
                    // `docs/design-m3.md`, section 10.2: the hook of
                    // `control.rs` decides. No backoff: a `Timeout` does not
                    // mean that the CLI did not get the interrupt.
                    self.ready.push_back(Input::EffectFailed(Effect::Interrupt));
                }
            }
            Effect::PermissionLog { turn, log } => approval::transcript(self, turn, log).await,
            Effect::Compact(keep) => context::compact(self, keep).await,
            Effect::RoomEvent(kind) => self.room_event(kind).await,
            Effect::MeasureCompaction(after) => context::measure(self, after).await,
            Effect::ResetSeen => context::reset_seen(self).await,
            Effect::EndSessionWithNote { vendor, note } => {
                let result = self.end_session_with_note(&vendor, &note).await;
                // The owed mark of this session ends with its row. A failed
                // write ends nothing: the machine keeps the session (section
                // 8.6), so its row still gets the mark when its `OpenSession`
                // succeeds (issue #547). Else the row stays not ready, and the
                // next start sends the handoff note again.
                if result.is_ok() {
                    self.forget_owed_mark(&vendor);
                }
                self.ready.push_back(Input::HandoffEnded(result));
            }
            Effect::PromptHandoff(input) => {
                // Section 8.6: a turn with the trigger `handoff`.
                let text = handoff_request_text().to_owned();
                self.last_prompt = Some(LastPrompt {
                    input: input.clone(),
                    trigger: TurnTrigger::Handoff,
                    stored: text.clone(),
                });
                self.begin_prompt(input, text).await;
            }
            Effect::Apply {
                model,
                effort,
                preset,
            } => session::apply(self, model, effort, preset).await,
            // `step` takes each reply first.
            Effect::Reply(_) => {
                tracing::error!(member = %self.id(), "a reply with no command is dropped");
            }
            // M4 (`docs/design-m4.md`, sections 7.6 and 13.1): the hook
            // files.
            Effect::ClaimUrgent(input) => steer::claim(self, input).await,
            Effect::Steer(input, batch) => steer::steer(self, input, batch).await,
            Effect::SteerTranscript { turn, input } => {
                steer::transcript(self, turn, input).await;
            }
            Effect::DropHandoffNote => session::drop_handoff_note(self).await,
        }
    }

    /// `MarkReady`: `ready_at` of the open row of `vendor`. With no such
    /// row the `OpenSession` of the session waits for its retry: the actor
    /// marks the row at its success (`ready_owed`).
    async fn mark_ready(&mut self, vendor: SessionId) {
        match self
            .supervisor_store
            .mark_session_ready(self.id(), &vendor)
            .await
        {
            Ok(()) => self.effect_ok("MarkReady"),
            Err(StoreError::NotFound(_)) => {
                tracing::debug!(member = %self.id(), "MarkReady waits for the open session row");
                self.ready_owed.insert(vendor);
            }
            Err(error) => self.effect_failed(Effect::MarkReady { vendor }, &error),
        }
    }

    /// `EndSessionWithNote` (`docs/design-m3.md`, section 8.6): the note and
    /// the end of the row of `vendor`, in one store write. The open row must
    /// be the row of `vendor`; else the result is `NotFound` and nothing is
    /// written.
    async fn end_session_with_note(
        &mut self,
        vendor: &SessionId,
        note: &str,
    ) -> Result<(), StoreError> {
        let open = self
            .supervisor_store
            .open_session_of(&self.member.id)
            .await?;
        match open {
            Some(row) if row.vendor == *vendor => {
                self.supervisor_store
                    .end_session_with_note(&row.id, note)
                    .await?;
                self.session_row = None;
                Ok(())
            }
            _ => Err(StoreError::NotFound(
                "the session to hand off has no open row".to_owned(),
            )),
        }
    }

    /// `Effect::RoomEvent` (section 11.2): the room event of the member
    /// through the hub. The hub writes the row and emits it.
    async fn room_event(&mut self, mut kind: crate::model::RoomEventKind) {
        // The machine does not know the ID of its member (as for
        // `OpenApproval`): the actor writes it into the event.
        own_event(&mut kind, self.id());
        let result = self
            .ctx
            .hub
            .member_event(self.id().clone(), kind.clone())
            .await;
        match result {
            Ok(_) => self.effect_ok("RoomEvent"),
            Err(error) => self.effect_failed(Effect::RoomEvent(kind), &error),
        }
    }

    /// A driver call next to the pending call: `Interrupt`, or an answer to
    /// a permission request (`docs/design-m3.md`, sections 5.1 and 10.2). A
    /// turn runs and its prompt call returned, so the driver is free. A
    /// pending call that holds the driver gives `TurnRunning` at once: the
    /// actor never waits for it. Both methods return after the write to the
    /// CLI and never wait for an answer of the CLI (design 5.1), so the call
    /// has the short limit [`SIDE_CALL_LIMIT`]: the actor reads no driver
    /// event during it.
    async fn side_call<F>(&mut self, call: F) -> DriverResult<()>
    where
        F: for<'a> FnOnce(&'a mut Box<dyn AgentDriver>) -> DriverFuture<'a>,
    {
        let Some(slot) = self.driver.clone() else {
            return Err(DriverError::NoSession);
        };
        if self.poisoned {
            return Err(DriverError::Exited { code: None });
        }
        let Ok(mut driver) = slot.try_lock() else {
            return Err(DriverError::TurnRunning);
        };
        let limit = SIDE_CALL_LIMIT;
        let sleep = self.ctx.clock.sleep_until(self.ctx.clock.now() + limit);
        tokio::select! {
            result = call(&mut driver) => result,
            () = sleep => Err(DriverError::Timeout(limit)),
        }
    }

    /// Lets a worktree step of a first start end before a stop drops it
    /// (review round 2 of PR #233, P3-B). A drop no longer stops git: the
    /// git steps run in a task of the worktree manager that ends them
    /// (issue #248). The wait keeps the order of the stop and a later call
    /// of the member: the actor ends only after its first `ensure`, and the
    /// lock of the member stays held until then. Each git run has its own
    /// time limit, so this ends. A step that is not a first start can be
    /// dropped: its task ends the git runs, and `ensure` repairs the
    /// worktree at the next start.
    async fn settle_workspace(&mut self) {
        if !matches!(&self.pending, Some(Pending::Workspace(step)) if step.first_start) {
            return;
        }
        if let Some(Pending::Workspace(step)) = self.pending.take() {
            tracing::info!(member = %self.id(), "the stop waits for the first worktree step");
            if let Err(error) = step.future.await {
                tracing::debug!(member = %self.id(), %error, "the worktree step failed during a stop");
            }
        }
    }

    /// The text of the first turn of a new session, and its copy for the
    /// `turns` row (`docs/design-m2.md`, sections 6.4 and 7.4). A late
    /// joiner gets the catch-up of `render_first_turn`.
    async fn first_turn_input(&mut self) -> Result<(String, String), DriverError> {
        let catch_up = self.member.catch_up;
        if catch_up.kind == CatchUpKind::None {
            let text = first_turn_text().to_owned();
            return Ok((text.clone(), text));
        }
        let read_failed = |error: StoreError| {
            DriverError::Protocol(format!("the first turn cannot be built: {error}"))
        };
        let count = match catch_up.kind {
            CatchUpKind::LastMessages => catch_up.count,
            CatchUpKind::None | CatchUpKind::ModeratorSummary => 0,
        };
        let messages = if count > 0 {
            self.ctx
                .store
                .messages_before(
                    &self.room.id,
                    &self.member.id,
                    self.member.joined_seq,
                    count,
                )
                .await
                .map_err(read_failed)?
        } else {
            Vec::new()
        };
        let members = self
            .ctx
            .store
            .members(&self.room.id)
            .await
            .map_err(read_failed)?;
        let roster = members
            .iter()
            .filter(|row| row.removed_at.is_none())
            .map(|row| RosterEntry {
                name: row.name.clone(),
                role: row.role.clone(),
                kind: row.kind,
                is_moderator: row.is_moderator,
                about: None,
                prompt: None,
            })
            .collect();
        let items = messages
            .iter()
            .map(|message| {
                let sender = members.iter().find(|row| row.id == message.from);
                TurnItem {
                    seq: message.seq,
                    from_name: sender
                        .map_or_else(|| message.from.to_string(), |row| row.name.clone()),
                    from_kind: sender.map_or(MemberKind::Agent, |row| row.kind),
                    kind: message.kind,
                    reply_to: message.reply_to,
                    body: message.body.clone(),
                    routing: ItemRouting::Plain,
                }
            })
            .collect();
        let marker = TurnMarker::random().map_err(|error| {
            DriverError::Protocol(format!(
                "the first turn cannot be built: no random marker: {error}"
            ))
        })?;
        let input = CatchUpInput {
            room_name: self.room.name.clone(),
            recipient_name: self.member.name.clone(),
            roster,
            items,
            kind: catch_up.kind,
        };
        let text = render_first_turn(&FirstTurn::Plain(input), &marker);
        let stored = redact_marker_with(&text, &marker);
        tracing::debug!(member = %self.id(), text = %stored, "the first turn of a late joiner");
        Ok((text, stored))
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
        let record = matches!(
            kind,
            "BeginTurn" | "EndTurn" | "Transcript" | "SteerTranscript"
        );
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
        // `docs/design-m2.md`, section 6.4: the worktree step comes first. A
        // member with no worktree has no plan. M5 (`docs/design-m5.md`,
        // section 10.1): a moderator has no worktree step, also when its
        // row has a `worktree_path` (a replaced moderator of an earlier
        // version). The app does not use that worktree and does not touch it.
        let plan = if moderator_launch(&self.member) {
            None
        } else {
            WorktreePlan::of_member(&self.room, &self.member)
        };
        let Some(plan) = plan else {
            self.begin_prepare(call);
            return;
        };
        // `first_start`: the member has no open session row, so the launch
        // is a `start`.
        let first_start = matches!(call, LaunchCall::Start);
        let workspace = Arc::clone(&self.ctx.workspace);
        let lock = self.ctx.workspace_locks.of(&self.member.id);
        tracing::info!(member = %self.id(), first_start, "the worktree step of the start");
        let future: BoxFuture<Result<(), WorktreeError>> = Box::pin(async move {
            // At most one `ensure` at a time for each member (review round
            // 2 of PR #233, P2-A).
            let _guard = lock.lock().await;
            workspace.ensure(&plan, first_start).await
        });
        self.pending = Some(Pending::Workspace(Box::new(WorkspaceStep {
            future,
            first_start,
            call,
        })));
    }

    /// The end of the worktree step: the rest of the launch, or
    /// `WorkspaceFailed`.
    fn workspace_ended(&mut self, result: Result<(), WorktreeError>, call: LaunchCall) {
        match result {
            Ok(()) => self.begin_prepare(call),
            Err(error) => {
                // The text is for the user (the member card), not a log.
                tracing::warn!(member = %self.id(), "the worktree step of the start failed");
                self.ready
                    .push_back(Input::WorkspaceFailed(error.to_string()));
            }
        }
    }

    /// The readiness check, the bus URL, the `LaunchConfig`, `create`, then
    /// `start` or `resume`, all in `Limits::start`.
    fn begin_prepare(&mut self, call: LaunchCall) {
        let deadline = self.ctx.clock.now() + self.ctx.limits.start;
        let limit = self.ctx.limits.start;
        let sleep = self.ctx.clock.sleep_until(deadline);
        let resume = matches!(call, LaunchCall::Resume(_));
        tracing::info!(member = %self.id(), resume, "the member starts its agent");
        self.bus_issued = true;
        // A new bus token: its first refusal after the seal can warn again.
        // A refusal of the old token finds no slot until the job gives the
        // new URL back, and then a slot with no mark.
        self.peer_warned = false;
        self.launch_bus = None;
        let job = LaunchJob {
            ctx: self.ctx.clone(),
            member: self.member.clone(),
            room: self.room.clone(),
            call,
            deadline,
        };
        self.pending = Some(Pending::Launch(Box::pin(async move {
            tokio::select! {
                step = job.prepare() => step,
                () = sleep => LaunchStep::Failed(Box::new(launch_failed(
                    resume,
                    DriverError::Timeout(limit),
                ))),
            }
        })));
    }

    async fn on_launch(&mut self, launch: LaunchStep) {
        let prepared = match launch {
            LaunchStep::Failed(input) => {
                self.ready.push_back(*input);
                return;
            }
            LaunchStep::Ready(prepared) => *prepared,
        };
        let Prepared {
            driver,
            events,
            cfg,
            card_revs,
            replace_count,
            call,
            deadline,
        } = prepared;
        self.card_revs = card_revs;
        self.launch_replace_count = replace_count;
        // #566: a clone shares the bind slot of the new token.
        self.launch_bus = Some(cfg.bus_url.clone());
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

    /// #431, issue #566 (`docs/design-agent-identity.md`, section 7.5): the
    /// first refusal of the bus after the seal with the class `InTree` or
    /// `Unknown` for the current bus token gives one member warning with
    /// the text of its class. A later one, also of the other class, gives
    /// none until a new token. With no token (revoked, or no launch yet)
    /// there is none. The warning changes no state of the member.
    ///
    /// `BusEvent` names only the member, so an event of an old token can
    /// come after the next launch (from the channel of the bus, the inbox or
    /// a forward task, also of the actor before a Replace). The bus marks
    /// the bind slot of the token for these two classes before it sends the
    /// event (`finish_refusal`), and a new token has a new slot with no
    /// mark. So the actor warns only when the slot of the current launch has
    /// the mark: an old event gives no warning and does not use up the one
    /// warning of the new token. The read takes the short lock of the slot,
    /// which the bus never holds over an `await`.
    async fn peer_refused(&mut self, owner: crate::bus_mcp::RefusedOwner) {
        let Some(text) = peer_warning_text(owner) else {
            return;
        };
        let marked = self
            .launch_bus
            .as_ref()
            .is_some_and(|url| url.peer().refused());
        if !self.bus_issued || !marked || self.peer_warned {
            tracing::debug!(member = %self.id(), "no member warning for this bus refusal");
            return;
        }
        self.peer_warned = true;
        self.perform(Effect::MemberWarning(text.to_owned())).await;
    }

    fn revoke(&mut self) {
        self.launch_bus = None;
        if self.bus_issued {
            self.ctx.bus.revoke(&self.member.id);
            self.bus_issued = false;
        }
    }

    // ---- sessions ----

    /// `EndSession`: ends the open row of the vendor session `vendor`, in
    /// one store statement (`SupervisorStore::end_open_session`). With no
    /// open row of `vendor` it succeeds and writes nothing (design 4.2,
    /// issue #306): a late end never ends a newer row.
    async fn end_session(&mut self, vendor: &SessionId, keep_note: bool) -> Result<(), StoreError> {
        self.supervisor_store
            .end_open_session(&self.member.id, vendor, keep_note)
            .await?;
        if self
            .session_row
            .as_ref()
            .is_some_and(|(_, open)| open == vendor)
        {
            self.session_row = None;
        }
        Ok(())
    }

    /// The row of `vendor` ends: a mark that it owes ends with it.
    fn forget_owed_mark(&mut self, vendor: &SessionId) {
        self.ready_owed.remove(vendor);
    }

    /// `OpenSession`: writes the row of the session. An open row of the same
    /// vendor session is a success: the effect can come again after a
    /// failure. M5: the row gets the `replace_count` of the member row that
    /// gave the launch settings of this process (`launch_replace_count`),
    /// never a new read and never the row of a later `Edited`
    /// (`docs/design-m5.md`, sections 8.2 and 10.2).
    async fn open_session(
        &mut self,
        vendor: &SessionId,
        route: Route,
        origin: SessionOrigin,
    ) -> Result<SessionRowId, StoreError> {
        let result = self
            .supervisor_store
            .open_session(
                &self.member.id,
                vendor,
                origin,
                route,
                self.launch_replace_count,
            )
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
        // With no finish to send, no limit starts: the actor of a member with
        // no delayed finish (each moderator, in each test room of M5) ends at
        // once and sets no timer of the clock.
        if !self
            .delayed
            .iter()
            .any(|(_, effect)| matches!(effect, Effect::FinishInputs { .. }))
        {
            return;
        }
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
            (Some(input), other) => {
                self.last_prompt = other;
                // M4 (section 7.6, row 16): the turn of a held steer has the
                // stored text of the steered input.
                let stored = steer::stored_input(self, input).unwrap_or_default();
                (TurnTrigger::Delivery, stored)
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
                // The thinking and the text of a subagent before this text
                // come first. When both wait, the thinking is the older one.
                self.flush_thinking().await;
                self.flush_subagent_text().await;
                if self.text.as_ref().is_some_and(|(open, _)| *open != turn) {
                    self.flush_main_text().await;
                }
                match &mut self.text {
                    Some((_, joined)) => joined.push_str(&text),
                    None => self.text = Some((turn.clone(), text.clone())),
                }
                self.join_activity(turn, ActivityKind::Text, text);
            }
            // #490 (`docs/design-agent-view.md`, section 4.6): joined as the
            // text of the agent, in a row and an activity of its own kind.
            // The row of the text before it is in the store before the first
            // activity of the thinking.
            DriverEvent::ThinkingDelta { text, new_part } => {
                self.flush_main_text().await;
                self.flush_subagent_text().await;
                if self
                    .thinking
                    .as_ref()
                    .is_some_and(|(open, _)| *open != turn)
                {
                    self.flush_thinking().await;
                }
                let text = match &mut self.thinking {
                    Some((_, joined)) => {
                        let text = if new_part {
                            // A part can end with the blank line.
                            let ends = joined.len() - joined.trim_end_matches('\n').len();
                            let missing = THINKING_PART_BREAK.get(ends..).unwrap_or_default();
                            format!("{missing}{text}")
                        } else {
                            text
                        };
                        joined.push_str(&text);
                        text
                    }
                    None => {
                        self.thinking = Some((turn.clone(), text.clone()));
                        text
                    }
                };
                self.join_activity(turn, ActivityKind::Thinking, text);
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
            // #459, issue 5 (c): joined as the text of the agent, but with no
            // activity: it is not a part of the live tail. The open text of
            // the agent stays open: a `text` row of the agent comes only
            // before a row with an activity (the rule of the live tail of the
            // agent view, `docs/design-agent-view.md`, section 4.2). The
            // view ignores a `text` row with `parent` in that rule.
            DriverEvent::SubagentText { parent, text } => {
                if self
                    .subagent
                    .as_ref()
                    .is_some_and(|(open, of, _)| *open != turn || *of != parent)
                {
                    self.flush_subagent_text().await;
                }
                match &mut self.subagent {
                    Some((_, _, joined)) => joined.push_str(&text),
                    None => self.subagent = Some((turn, parent, text)),
                }
            }
            // #459, issue 5 (b): one row for each plan, then the activity
            // `Plan`. The activity seals the live tail of the agent view
            // (the text before the plan is in the store), and the view
            // reads the plan row at once.
            DriverEvent::Plan { explanation, steps } => {
                self.flush_text().await;
                let payload = plan_payload(explanation.as_deref(), &steps);
                let event = DriverEvent::Plan { explanation, steps };
                self.row(&turn, TurnEventKind::Plan, payload, event).await;
                self.emit(turn, ActivityKind::Plan, Activity::default());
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
                    ErrorKind::ApiKeyRefused => "api_key_refused",
                    // M5 (`docs/design-m5.md`, section 18).
                    ErrorKind::HelperAgentStarted => "helper_agent_started",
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
            | DriverEvent::PermissionRequest(_)
            | DriverEvent::PermissionClosed { .. }
            | DriverEvent::TurnCompleted { .. }
            | DriverEvent::Compacted { .. }
            | DriverEvent::Exited { .. }
            | DriverEvent::StoppedByApp
            | DriverEvent::InputsCancelled { .. } => {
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
        mut payload: serde_json::Value,
        event: DriverEvent,
    ) {
        // Issue #361 (PRD 12): a member token that an agent prints (its
        // own, or one that it read) reaches no row of the transcript and so
        // no export. The bus replaces each live token, also with no path
        // before it. This covers each provider, and the text that the
        // supervisor joins from deltas that can cut a token in parts.
        let bus = Arc::clone(&self.ctx.bus);
        crate::bus_mcp::tokens::redact_json_texts(&mut payload, &|text| bus.redact(text));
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

    /// Writes the joined text of the transcript: of the agent (its text or
    /// its thinking summary, #490), and of a
    /// subagent (#459, issue 5 (c)). Both can wait: a text of the agent
    /// writes the text of a subagent before it, but a text of a subagent
    /// keeps the text of the agent open.
    async fn flush_text(&mut self) {
        self.flush_main_text().await;
        self.flush_thinking().await;
        self.flush_subagent_text().await;
    }

    /// #490: writes the joined thinking summary as a `thinking` row. A summary
    /// with no visible character gives no row.
    async fn flush_thinking(&mut self) {
        if let Some((turn, text)) = self.thinking.take()
            && !text.trim().is_empty()
        {
            let payload = json!({ "text": text });
            let event = DriverEvent::ThinkingDelta {
                text,
                new_part: false,
            };
            self.row(&turn, TurnEventKind::Thinking, payload, event)
                .await;
        }
    }

    /// Writes the joined text of the agent.
    async fn flush_main_text(&mut self) {
        if let Some((turn, text)) = self.text.take() {
            let payload = json!({ "text": text });
            let event = DriverEvent::TextDelta { text };
            self.row(&turn, TurnEventKind::Text, payload, event).await;
        }
    }

    /// #459, issue 5 (c): writes the joined text of a subagent: a `text` row
    /// with the ID of the tool call that started the subagent.
    async fn flush_subagent_text(&mut self) {
        if let Some((turn, parent, text)) = self.subagent.take() {
            let payload = json!({ "text": text, "parent": parent });
            let event = DriverEvent::SubagentText { parent, text };
            self.row(&turn, TurnEventKind::Text, payload, event).await;
        }
    }

    /// Joins `text` to the activity that waits. An activity of another turn
    /// or of another kind goes out first.
    fn join_activity(&mut self, turn: TurnId, kind: ActivityKind, text: String) {
        if self
            .activity
            .as_ref()
            .is_some_and(|open| open.turn != turn || open.kind != kind)
        {
            self.flush_activity();
        }
        match &mut self.activity {
            Some(open) => open.text.push_str(&text),
            None => {
                let deadline = self.ctx.clock.now() + ACTIVITY_JOIN;
                self.activity = Some(JoinedActivity {
                    turn,
                    kind,
                    text,
                    deadline,
                });
            }
        }
    }

    /// Emits the joined text of the activity.
    fn flush_activity(&mut self) {
        self.activity_held = 0;
        if let Some(JoinedActivity {
            turn, kind, text, ..
        }) = self.activity.take()
        {
            self.send_activity(
                Some(turn),
                kind,
                Activity {
                    text: Some(text),
                    ..Activity::default()
                },
            );
        }
    }

    /// Issue #361: the join time of the activity ended. Emits the joined
    /// text, but keeps an end that can still become a member token
    /// (`tokens::open_token_end`) for one more join time: a token that the
    /// deltas cut in parts is then whole when `send_activity` redacts it.
    /// A new text that is only such an end goes at once, and so does a kept
    /// end when no text came during its join time: nothing waits for ever.
    fn flush_activity_due(&mut self) {
        let Some(JoinedActivity {
            turn,
            kind,
            mut text,
            ..
        }) = self.activity.take()
        else {
            return;
        };
        let open = crate::bus_mcp::tokens::open_token_end(&text);
        let held = if self.activity_held == 0 {
            // A new text that is only such an end goes at once (as `c`).
            if open == text.len() { 0 } else { open }
        } else if text.len() == self.activity_held {
            // No text came in a whole join time after a hold: emit it.
            0
        } else {
            // The kept end grew: keep its open end again.
            open
        };
        self.activity_held = held;
        if held > 0 {
            let kept = text.split_off(text.len() - held);
            let deadline = self.ctx.clock.now() + ACTIVITY_JOIN;
            self.activity = Some(JoinedActivity {
                turn: turn.clone(),
                kind,
                text: kept,
                deadline,
            });
        }
        if text.is_empty() {
            return;
        }
        self.send_activity(
            Some(turn),
            kind,
            Activity {
                text: Some(text),
                ..Activity::default()
            },
        );
    }

    /// Emits one activity, after the joined text that waits.
    fn emit(&mut self, turn: TurnId, kind: ActivityKind, activity: Activity) {
        self.flush_activity();
        self.send_activity(Some(turn), kind, activity);
    }

    /// Sends one activity. `turn` is `None` for a warning on the member with
    /// no turn (`Effect::MemberWarning`).
    /// Issue #361: the text has no member token (`BusEndpoints::redact`).
    fn send_activity(&self, turn: Option<TurnId>, kind: ActivityKind, activity: Activity) {
        self.ctx.events.emit(UiEvent::Activity(ActivityEvent {
            room_id: self.room.id.clone(),
            member_id: self.member.id.clone(),
            turn_id: turn,
            kind,
            text: activity.text.map(|text| self.ctx.bus.redact(&text)),
            tool: activity.tool,
            ok: activity.ok,
            stop: activity.stop,
            whole: activity.whole,
            skipped: activity.skipped,
            lost: None,
        }));
    }

    /// #493 (`docs/design-agent-view.md`, section 4.2): sends the open part of
    /// the agent from its start, as one activity with `whole`. The joined text
    /// that waits is not in it: that text goes out later, as at each time. So
    /// `whole` and the activities after it give each character one time.
    fn send_open_part(&mut self) {
        let (kind, (turn, text)) = match (&self.text, &self.thinking) {
            (Some(open), _) => (ActivityKind::Text, open),
            (None, Some(open)) => (ActivityKind::Thinking, open),
            (None, None) => return,
        };
        // The text that waits is the end of the open part.
        let waits = self
            .activity
            .as_ref()
            .filter(|open| open.kind == kind && open.turn == *turn)
            .map_or(0, |open| open.text.len());
        let sent = text
            .len()
            .checked_sub(waits)
            .and_then(|end| text.get(..end))
            .unwrap_or_default();
        if sent.is_empty() {
            return;
        }
        // At most the last `OPEN_PART_MAX_BYTES`, cut at a character. The
        // redaction comes first, so that the cut cannot split a token.
        let sent = self.ctx.bus.redact(sent);
        let mut start = sent.len().saturating_sub(OPEN_PART_MAX_BYTES);
        while !sent.is_char_boundary(start) {
            start += 1;
        }
        let (cut, kept) = sent.split_at(start);
        let skipped = (!cut.is_empty())
            .then(|| u32::try_from(cut.encode_utf16().count()).unwrap_or(u32::MAX));
        let activity = Activity {
            text: Some(kept.to_owned()),
            whole: true,
            skipped,
            ..Activity::default()
        };
        self.send_activity(Some(turn.clone()), kind, activity);
    }
}

/// #459, issue 5 (b): the payload of a `plan` row
/// (`docs/design-agent-view.md`, section 12).
fn plan_payload(
    explanation: Option<&str>,
    steps: &[crate::drivers::PlanStep],
) -> serde_json::Value {
    let steps: Vec<_> = steps
        .iter()
        .map(|step| json!({ "step": step.step, "status": step.status.as_str() }))
        .collect();
    json!({ "explanation": explanation, "steps": steps })
}

/// #490: the text between two parts of a thinking summary in one row.
const THINKING_PART_BREAK: &str = "\n\n";

/// The joined deltas of one activity that waits.
struct JoinedActivity {
    turn: TurnId,
    /// `Text` or `Thinking`.
    kind: ActivityKind,
    text: String,
    /// The time to emit it.
    deadline: Duration,
}

/// The optional fields of one activity.
#[derive(Default)]
struct Activity {
    text: Option<String>,
    tool: Option<String>,
    ok: Option<bool>,
    stop: Option<StopReason>,
    whole: bool,
    /// #493: with `whole`, the count of the first characters that are cut.
    skipped: Option<u32>,
}

/// The work of a launch before `start` or `resume`.
struct LaunchJob {
    ctx: ActorContext,
    member: Member,
    /// The room row of the actor. `prepare` reads the room again for the
    /// card, and uses this copy only for its ID.
    room: Room,
    call: LaunchCall,
    deadline: Duration,
}

/// The name of the working directory of a moderator in the scratch folder
/// of the member (`docs/design-m5.md`, section 10.1).
pub(crate) const MODERATOR_FOLDER: &str = "moderator";

/// M5 (`docs/design-m5.md`, section 10.1): the launch rule of the moderator
/// applies to this member. The rule reads only the stored `is_moderator`,
/// never `cwd` or `worktree_path`.
pub(super) fn moderator_launch(member: &Member) -> bool {
    member.is_moderator
}

/// The member row as the actor keeps it: its preset is the effective preset
/// ([`Member::effective_preset`]). With the launch rule of the moderator,
/// the preset is Ask, whatever the row holds (a moderator of an earlier
/// version can have another preset; `docs/design-m5.md`, section 10.1).
/// Issue #500 (`docs/design-m3.md`, section 19.2): with the room switch on
/// (`room_full_auto`), each other agent has Full auto. The machine, the
/// launch, each Edit and the "Always allow" rules then see the preset that
/// the agent runs with. The stored row keeps its own preset.
pub(super) fn launch_row(mut row: Member, room_full_auto: bool) -> Member {
    row.permission_preset = Some(row.effective_preset(room_full_auto));
    row
}

/// The member row and the room switch, read again, as [`launch_row`] makes
/// them. `Ok(None)`: the member or its room is gone. The hub writes the row
/// or the switch before it signals the actor (`member_edited`), so this read
/// sees the new values.
pub(super) async fn read_launch_row(
    store: &crate::store::Store,
    member: &MemberId,
    room: &RoomId,
) -> Result<Option<Member>, crate::store::StoreError> {
    let Some(row) = store.member(member).await? else {
        return Ok(None);
    };
    let Some(room) = store.room(room).await? else {
        return Ok(None);
    };
    Ok(Some(launch_row(row, room.full_auto)))
}

/// The empty working directory of a moderator: `<scratch dir>/moderator`,
/// made again at each launch (`docs/design-m5.md`, section 10.1). A folder
/// that an earlier process left is removed first. The remove does not follow
/// a symbolic link at the folder.
async fn moderator_folder(scratch_dir: &std::path::Path) -> std::io::Result<PathBuf> {
    let folder = scratch_dir.join(MODERATOR_FOLDER);
    make_empty_folder(&folder).await?;
    Ok(folder)
}

/// Removes what is at `folder` (a folder, a file or a symbolic link; a link
/// is removed, not followed), then makes `folder` again, empty, mode 0700.
async fn make_empty_folder(folder: &std::path::Path) -> std::io::Result<()> {
    remove_path(folder).await?;
    let folder = folder.to_path_buf();
    tokio::task::spawn_blocking(move || crate::process::platform::create_private_dir(&folder))
        .await
        .map_err(std::io::Error::other)?
}

/// Removes a folder, a file or a symbolic link at `path`, and follows no
/// link. Nothing at `path` is not an error.
async fn remove_path(path: &std::path::Path) -> std::io::Result<()> {
    match tokio::fs::symlink_metadata(path).await {
        Ok(meta) if meta.is_dir() => tokio::fs::remove_dir_all(path).await,
        Ok(meta) => {
            let path = path.to_path_buf();
            let link = meta.file_type().is_symlink();
            tokio::task::spawn_blocking(move || remove_file_or_link(&path, link))
                .await
                .map_err(std::io::Error::other)?
        }
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(()),
        Err(error) => Err(error),
    }
}

/// Removes the file or the symbolic link at `path`, and follows no link.
/// Windows removes a link to a folder only with the call that removes an
/// empty folder, so a link gets that call when the first one fails. That
/// call removes the link, never its target. On each other system it fails
/// for a link, and the first error stays.
fn remove_file_or_link(path: &std::path::Path, link: bool) -> std::io::Result<()> {
    match std::fs::remove_file(path) {
        Err(error) if link => std::fs::remove_dir(path).map_err(|_| error),
        result => result,
    }
}

/// `folder` or a folder above it has a `.git` entry: the folder is in a git
/// repository (the rule of [`trust_root`]; file reads only, no git run). A
/// folder whose real path cannot be read counts as in a repository.
fn in_git_repository(folder: &std::path::Path) -> bool {
    let Ok(real) = crate::process::platform::canonicalize(folder) else {
        return true;
    };
    real.ancestors()
        .any(|dir| std::fs::symlink_metadata(dir.join(".git")).is_ok())
}

/// The folder of the moderator folders of one data directory in the
/// temporary folder of the OS (`docs/design-m5.md`, section 10.1):
/// `<temp>/aichatrooms-moderators-<16 hex of the SHA-256 of the scratch
/// root>`. The name is stable, so a resume gets the folder of its session.
pub fn moderator_temp_root(scratch_root: &std::path::Path) -> PathBuf {
    use sha2::{Digest, Sha256};
    let digest = Sha256::digest(scratch_root.to_string_lossy().as_bytes());
    let hex: String = digest
        .iter()
        .take(8)
        .map(|byte| format!("{byte:02x}"))
        .collect();
    std::env::temp_dir().join(format!("aichatrooms-moderators-{hex}"))
}

/// The working directory of a moderator (`docs/design-m5.md`, section
/// 10.1), empty, in no git repository:
///
/// 1. `<scratch dir>/moderator` when the scratch folder is in no git
///    repository (the usual case of a release build).
/// 2. Else `<moderator temp root>/<member id>` ([`moderator_temp_root`]),
///    for example for a debug build, whose data directory `.dev-data/` is in
///    the repository of the app. The temp root is made with mode 0700, and a
///    temp root that is not a private folder of this user is refused.
/// 3. When that folder is in a git repository too: an error, and the
///    moderator does not start.
async fn moderator_workdir(
    scratch_root: &std::path::Path,
    scratch_dir: &std::path::Path,
    member: &MemberId,
) -> Result<PathBuf, DriverError> {
    let io = |error: std::io::Error| DriverError::Process(ProcessError::Io(error));
    let dir = scratch_dir.to_path_buf();
    let in_repo = tokio::task::spawn_blocking(move || in_git_repository(&dir))
        .await
        .unwrap_or(true);
    if !in_repo {
        return moderator_folder(scratch_dir).await.map_err(io);
    }
    let root = moderator_temp_root(scratch_root);
    tracing::info!(member = %member, "the scratch folder is in a git repository; the moderator works in the temporary folder");
    let made = {
        let root = root.clone();
        tokio::task::spawn_blocking(move || {
            match crate::process::platform::create_private_dir(&root) {
                Ok(()) => Ok(()),
                Err(error) if error.kind() == std::io::ErrorKind::AlreadyExists => Ok(()),
                Err(error) => Err(error),
            }?;
            if crate::process::platform::is_own_private_dir(&root) {
                Ok(())
            } else {
                Err(std::io::Error::other(
                    "the temporary folder of the moderator is not a private folder of this user",
                ))
            }
        })
        .await
        .map_err(std::io::Error::other)
        .and_then(|result| result)
    };
    made.map_err(io)?;
    let folder = root.join(member.as_str());
    make_empty_folder(&folder).await.map_err(io)?;
    let check = folder.clone();
    let in_repo = tokio::task::spawn_blocking(move || in_git_repository(&check))
        .await
        .unwrap_or(true);
    if in_repo {
        return Err(DriverError::InvalidConfig(
            "the moderator needs a folder that is in no git repository, and the temporary folder is in one".to_owned(),
        ));
    }
    Ok(folder)
}

/// Removes the temporary folder of the moderator of each member in
/// `members` (Delete room). Blocking; the caller runs it off the async
/// runtime. A member ID that is not one plain path part is skipped. An error
/// is only logged.
pub fn remove_moderator_temp_folders(scratch_root: &std::path::Path, members: &[MemberId]) {
    let root = moderator_temp_root(scratch_root);
    for member in members {
        let mut parts = std::path::Path::new(member.as_str()).components();
        if !matches!(
            (parts.next(), parts.next()),
            (Some(std::path::Component::Normal(_)), None)
        ) {
            continue;
        }
        remove_blocking(&root.join(member.as_str()));
    }
}

/// Removes the whole temporary root of the moderator folders of this data
/// directory (the scratch sweep at the start of the core). Blocking. An
/// error is only logged.
pub fn remove_moderator_temp_root(scratch_root: &std::path::Path) {
    remove_blocking(&moderator_temp_root(scratch_root));
}

fn remove_blocking(path: &std::path::Path) {
    let removed = match std::fs::symlink_metadata(path) {
        Ok(meta) if meta.is_dir() => std::fs::remove_dir_all(path),
        Ok(meta) => remove_file_or_link(path, meta.file_type().is_symlink()),
        Err(error) => Err(error),
    };
    match removed {
        Ok(()) => {}
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
        Err(error) => tracing::warn!(%error, "a temporary folder of a moderator stays"),
    }
}

impl LaunchJob {
    /// The readiness check, a new bus URL, the `LaunchConfig`, the event
    /// channel and `create` (issue #72, "Contract").
    ///
    /// M5 (`docs/design-m5.md`, section 12.3): the card comes from the room
    /// and the members as the store has them now, read at each launch. A new
    /// session (Start fresh, a restart with handoff, an automatic restart, a
    /// replace) thus gets the current prompts, brief and roles, and each
    /// agent that joined after the start of the actor. `card_revs` come from
    /// the same read.
    async fn prepare(self) -> LaunchStep {
        let resume = matches!(self.call, LaunchCall::Resume(_));
        let fail = |error| LaunchStep::Failed(Box::new(launch_failed(resume, error)));
        let Some(provider) = self.member.provider.clone() else {
            let error = ProviderError::UnknownProvider(ProviderId::from(""));
            return LaunchStep::Failed(Box::new(Input::ProviderFailed(error)));
        };
        let ready = match self.ctx.providers.ready(&provider).await {
            Ok(ready) => ready,
            Err(error) => return LaunchStep::Failed(Box::new(Input::ProviderFailed(error))),
        };
        let (room, roster) = match card_rows(&self.ctx.store, &self.room.id).await {
            Ok(rows) => rows,
            Err(error) => return fail(error),
        };
        let moderator = moderator_launch(&self.member);
        let scratch_dir = self.ctx.scratch_root.join(self.member.id.as_str());
        if let Err(error) = tokio::fs::create_dir_all(&scratch_dir).await {
            return fail(DriverError::Process(ProcessError::Io(error)));
        }
        let cwd = if moderator {
            // Section 10.1: an empty folder of the app, never the repository
            // and never a worktree. The fallback to the repository of the
            // room is not in this path.
            match moderator_workdir(&self.ctx.scratch_root, &scratch_dir, &self.member.id).await {
                Ok(folder) => folder,
                Err(error) => return fail(error),
            }
        } else {
            let Some(cwd) = self.member.cwd.clone().or_else(|| room.repo_path.clone()) else {
                return fail(DriverError::InvalidConfig(
                    "the member has no working directory".to_owned(),
                ));
            };
            PathBuf::from(cwd)
        };
        // Issue #471: a missing working directory gives an error that names
        // the folder, not the CLI, for each provider. The machine stops the
        // member with `WorkingDirectoryFailed`.
        if let Err(error) = crate::process::check_working_directory(&cwd).await {
            return fail(DriverError::Process(error));
        }
        let member_ref = MemberRef {
            member: self.member.id.clone(),
            room: room.id.clone(),
        };
        let bus_url = match issue_bus_url(&*self.ctx.bus, &member_ref) {
            Ok(url) => url,
            Err(error) => return fail(error),
        };
        let (instructions, card_revs) = render_instructions(&room, &self.member, &roster);
        // Issue #370: the record of the app, read again at each launch, so a
        // change applies at the next start or resume.
        let repo_trust = launch_trust(&self.ctx.store, &room, &self.member, moderator).await;
        let permission_preset = if moderator {
            PermissionPreset::Ask
        } else {
            // Issue #361: a row with no preset gets "Edit in worktree",
            // never Full auto (PRD 6.4). Issue #500: the row of the actor
            // holds the effective preset, with the room switch
            // (`launch_row`), as the machine has it.
            self.member.launch_preset()
        };
        let cfg = LaunchConfig {
            launch_env: self.member.launch_env,
            cwd,
            model: self.member.model.clone(),
            effort: self.member.effort,
            instructions,
            bus_url,
            permission_preset,
            repo_trust,
        };
        let (sender, events) = mpsc::channel(EVENT_CHANNEL_CAPACITY);
        let context = DriverContext {
            member: self.member.id.clone(),
            executable: ready.executable,
            // M4: the environment and the route of `ReadyProvider`, never
            // `ProviderService::env()` (`docs/design-m4.md`, section 6.3).
            env: ready.env,
            spawner: Arc::clone(&self.ctx.spawner),
            scratch_dir,
            events: sender,
            route: ready.route,
        };
        match ready.factory.create(context).await {
            Ok(driver) => LaunchStep::Ready(Box::new(Prepared {
                driver,
                events,
                cfg,
                card_revs,
                replace_count: self.member.replace_count,
                call: self.call,
                deadline: self.deadline,
            })),
            Err(error) => fail(error),
        }
    }
}

/// The room row and its members now, for the card of a launch
/// (`docs/design-m5.md`, section 12.3). A failed read fails the launch: a
/// card from an old copy would miss prompts that no later update brings.
///
/// The order of the two reads matters: the room row (with its revisions)
/// comes first, then the members. An edit between the two reads is then in
/// the card but not in `card_revs`, so the update comes again (a repeat),
/// and never the other way round (a loss).
async fn card_rows(store: &Store, room: &RoomId) -> Result<(Room, Vec<Member>), DriverError> {
    let failed = |error: &dyn fmt::Display| {
        DriverError::Protocol(format!("the card cannot be built: {error}"))
    };
    let row = store
        .room(room)
        .await
        .map_err(|error| failed(&error))?
        .ok_or_else(|| failed(&"the room is gone"))?;
    let members = store.members(room).await.map_err(|error| failed(&error))?;
    Ok((row, members))
}

/// The trust of the repository of a member at a launch (issue #370;
/// `docs/design-m4.md`, section 20.2). The folder is the repository path of
/// the room for an agent with a worktree (the worktrees of the app belong to
/// the repository of the room), else the working directory of the member (an
/// adopted session works in its own folder). The record key is the root of
/// that folder ([`trust_root`]). No folder, no root, a root that is not text,
/// no record or a store error: not trusted.
///
/// M5 (`docs/design-m5.md`, section 10.1): a member with the launch rule of
/// the moderator (`moderator`) gets [`RepoTrust::NoRepository`] before the
/// function reads `worktree_path`, `cwd` or a record: its folder is an empty
/// folder of the app, never trusted, and it gets no note about the files of
/// a repository.
pub(crate) async fn launch_trust(
    store: &Store,
    room: &Room,
    member: &Member,
    moderator: bool,
) -> RepoTrust {
    if moderator {
        return RepoTrust::NoRepository;
    }
    let folder = if member.worktree_path.is_some() {
        room.repo_path.clone()
    } else {
        member.cwd.clone().or_else(|| room.repo_path.clone())
    };
    let Some(folder) = folder else {
        return RepoTrust::NotTrusted;
    };
    let root = tokio::task::spawn_blocking(move || trust_root(std::path::Path::new(&folder)))
        .await
        .ok()
        .flatten();
    let Some(root) = root.as_deref().and_then(std::path::Path::to_str) else {
        return RepoTrust::NotTrusted;
    };
    match store.repo_trusted(root).await {
        Ok(trusted) => RepoTrust::from_trusted(trusted),
        Err(error) => {
            tracing::warn!(member = %member.id, %error, "the trust record could not be read; the repository is not trusted");
            RepoTrust::NotTrusted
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
        Some(Pending::Workspace(step)) => {
            let result = step.future.as_mut().await;
            Next::Workspace(result, step.call.clone())
        }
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
        Effect::PromptFirstTurn(..) => "PromptFirstTurn",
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

/// The delay after `failures` failures in a row: 1 s, doubled each time, at
/// most 30 s.
pub fn backoff_delay(failures: u32) -> Duration {
    let doublings = failures.saturating_sub(1).min(5);
    BACKOFF_FIRST
        .saturating_mul(1 << doublings)
        .min(BACKOFF_MAX)
}

#[cfg(test)]
pub(crate) mod tests {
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
    /// The context of an actor with a fake provider and no bus, for the
    /// tests of `actor` and of the manager. Keep the directory and the hub
    /// receiver alive.
    pub(crate) async fn test_context(
        dir: &tempfile::TempDir,
    ) -> (
        ActorContext,
        mpsc::Receiver<crate::hub::HubCommand>,
        Arc<crate::drivers::fake::FakeProvider>,
        crate::drivers::fake::FakeControl,
    ) {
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
            wall: Arc::new(crate::clock::ManualClock::new(1_000_000)),
            workspace: Arc::new(crate::worktree::Git::new(
                providers.env(),
                Arc::clone(&spawner),
            )),
            workspace_locks: WorkspaceLocks::default(),
        };
        (ctx, hub_rx, provider, fake)
    }

    async fn test_actor() -> (
        tempfile::TempDir,
        mpsc::Receiver<crate::hub::HubCommand>,
        Actor,
        crate::drivers::fake::FakeControl,
    ) {
        use crate::drivers::DriverFactory;
        let dir = tempfile::tempdir().unwrap();
        let (ctx, hub_rx, provider, fake) = test_context(&dir).await;
        let store = ctx.store.clone();
        let providers = Arc::clone(&ctx.providers);
        let spawner = Arc::clone(&ctx.spawner);
        // #471: the launch checks that the working directory is a folder.
        let repo = dir.path().join("repo");
        std::fs::create_dir_all(&repo).unwrap();
        let repo = repo.to_string_lossy().into_owned();
        let room = Room {
            full_auto: false,
            id: crate::model::RoomId::from("room"),
            name: "room".into(),
            brief: String::new(),
            repo_path: Some(repo.clone()),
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
            moderator_turns: 0,
        };
        let member = Member {
            about: String::new(),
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
            cwd: Some(repo),
            status: MemberStatus::new(MemberState::Idle),
            joined_seq: 0,
            removed_at: None,
            worktree_path: None,
            branch: None,
            catch_up: Default::default(),
            seen: Default::default(),
            context_policy: crate::model::ContextPolicy::Compact,
            compact_threshold: crate::model::DEFAULT_COMPACT_THRESHOLD,
            prompt_rev: 0,
            adopt_session: None,
            replace_count: 0,
            roster_at: 0,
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
                route: crate::model::Route::Subscription,
            })
            .await
            .unwrap();
        let (_inbox_sender, inbox) = mpsc::channel(1);
        let actor = Actor {
            supervisor_store: store.supervisor(),
            ctx,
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
            peer_warned: false,
            launch_bus: None,
            session_row: None,
            last_prompt: None,
            turn_logs: VecDeque::new(),
            text: None,
            subagent: None,
            thinking: None,
            activity: None,
            activity_held: 0,
            tools: VecDeque::new(),
            failures: HashMap::new(),
            delayed: Vec::new(),
            ready: VecDeque::new(),
            replies: Vec::new(),
            stopped: false,
            wake: None,
            stopping: false,
            command_replies: VecDeque::new(),
            card_revs: ContextRevs::default(),
            launch_replace_count: 0,
            steer_hooks: steer::SteerHooks::default(),
            release_replies: VecDeque::new(),
            ready_owed: HashSet::new(),
            approval_hooks: approval::ApprovalHooks::default(),
            context_hooks: context::ContextHooks::default(),
            session_hooks: session::SessionHooks::default(),
        };
        (dir, hub_rx, actor, fake)
    }

    /// #431, issue #566 (`docs/design-agent-identity.md`, section 7.5): the
    /// member warnings of the refusals of the bus after the seal. The class
    /// `Other` gives none. The first `InTree` or `Unknown` for the current
    /// bus token gives one warning with the text of its class, also after an
    /// `Other`; a later one, also of the other class, gives none. A new
    /// launch (a new token) can warn again, and a revoked token gives none.
    /// No warning changes the state of the member, also of the moderator:
    /// no input of the machine, and only the one activity of each warning.
    #[tokio::test]
    async fn a_peer_refusal_warns_once_for_each_bus_token() {
        use crate::bus_mcp::RefusedOwner;
        for moderator in [false, true] {
            let (_dir, _hub, mut actor, _fake) = test_actor().await;
            actor.member.is_moderator = moderator;
            let sink = Arc::new(crate::events::RecordingSink::new());
            actor.ctx.events = Arc::clone(&sink) as Arc<dyn EventSink>;
            let before = (actor.machine.status(), actor.member.status.clone());
            // A launch issued the token, and the bus marked its slot (the
            // classes "in the tree" and "unknown" mark it before the event).
            actor.bus_issued = true;
            let old = BusUrl::new("http://127.0.0.1:1/mcp/old".to_owned());
            old.peer().mark_refused();
            actor.launch_bus = Some(old);
            let mut warnings = Vec::new();
            for (owner, expected) in [
                (RefusedOwner::Other, None),
                (RefusedOwner::InTree, Some(PEER_WARNING_IN_TREE)),
                (RefusedOwner::Unknown, None),
                (RefusedOwner::InTree, None),
                (RefusedOwner::Other, None),
            ] {
                actor.on_m3_command(MemberCommand::PeerRefused(owner)).await;
                warnings.extend(expected);
                // Each step gives its warning or none at once.
                assert_eq!(sink.events().len(), warnings.len(), "{owner:?}");
            }
            // A new launch: a new token. An event of the old token before
            // the job gives the new URL back, and one after it (a new slot
            // with no mark), give no warning and use up nothing.
            actor.begin_prepare(LaunchCall::Start);
            actor.pending = None;
            actor
                .on_m3_command(MemberCommand::PeerRefused(RefusedOwner::InTree))
                .await;
            let new = BusUrl::new("http://127.0.0.1:1/mcp/new".to_owned());
            actor.launch_bus = Some(new.clone());
            actor
                .on_m3_command(MemberCommand::PeerRefused(RefusedOwner::InTree))
                .await;
            assert_eq!(sink.events().len(), warnings.len(), "an old event");
            // A real refusal of the new token warns.
            new.peer().mark_refused();
            actor
                .on_m3_command(MemberCommand::PeerRefused(RefusedOwner::Unknown))
                .await;
            warnings.push(PEER_WARNING_UNKNOWN);
            assert_eq!(sink.events().len(), warnings.len(), "the new token");
            actor
                .on_m3_command(MemberCommand::PeerRefused(RefusedOwner::InTree))
                .await;
            // The token is revoked: no warning, also with the mark.
            actor.revoke();
            actor.peer_warned = false;
            actor.launch_bus = Some(new);
            actor
                .on_m3_command(MemberCommand::PeerRefused(RefusedOwner::InTree))
                .await;

            let events = sink.take();
            let texts: Vec<&str> = events
                .iter()
                .map(|event| match event {
                    UiEvent::Activity(activity) => {
                        assert_eq!(activity.kind, ActivityKind::Error);
                        assert_eq!(activity.turn_id, None);
                        assert_eq!(activity.member_id, actor.member.id);
                        activity.text.as_deref().unwrap()
                    }
                    other => panic!("no other event: {other:?}"),
                })
                .collect();
            assert_eq!(texts, warnings, "moderator {moderator}");
            assert!(actor.ready.is_empty(), "no input of the machine");
            assert_eq!(
                (actor.machine.status(), actor.member.status.clone()),
                before,
                "moderator {moderator}"
            );
        }
    }

    /// #566 (review of PR #617, P3-1): the actor reads the mark of the bind
    /// slot of the bus URL that the launch gave the driver. No mark gives no
    /// warning; the mark of that slot gives one.
    #[tokio::test]
    async fn the_warning_reads_the_slot_of_the_bus_url_of_the_launch() {
        use crate::bus_mcp::RefusedOwner;
        let (_dir, _hub, mut actor, _fake) = test_actor().await;
        store_room(&mut actor).await;
        let sink = Arc::new(crate::events::RecordingSink::new());
        actor.ctx.events = Arc::clone(&sink) as Arc<dyn EventSink>;
        actor.begin_prepare(LaunchCall::Start);
        let Some(Pending::Launch(launch)) = actor.pending.take() else {
            panic!("the launch is pending");
        };
        let LaunchStep::Ready(prepared) = launch.await else {
            panic!("the launch is ready");
        };
        // A clone shares the slot of the URL that the driver gets.
        let url = prepared.cfg.bus_url.clone();
        actor.on_launch(LaunchStep::Ready(prepared)).await;
        actor
            .on_m3_command(MemberCommand::PeerRefused(RefusedOwner::InTree))
            .await;
        assert!(sink.events().is_empty(), "no mark, no warning");
        url.peer().mark_refused();
        actor
            .on_m3_command(MemberCommand::PeerRefused(RefusedOwner::InTree))
            .await;
        let events = sink.take();
        assert!(
            matches!(
                events.as_slice(),
                [UiEvent::Activity(activity)]
                    if activity.text.as_deref() == Some(PEER_WARNING_IN_TREE)
            ),
            "{events:?}"
        );
    }

    /// #566: the texts name no CLI and hold the next step of design 7.5.
    #[test]
    fn the_peer_warnings_name_the_next_step() {
        for text in [PEER_WARNING_IN_TREE, PEER_WARNING_UNKNOWN] {
            assert!(text.contains("start it again"), "{text}");
            assert!(!text.contains("  "), "{text}");
        }
        assert!(PEER_WARNING_IN_TREE.ends_with("report it with the version of the CLI."));
        assert!(PEER_WARNING_UNKNOWN.ends_with("the proxy setting of your system."));
    }

    /// #593 (review of PR #602, P3-2): at the end of the actor, only an
    /// answer gets `NotAnswerable`, in `ready` and in the inbox. Each other
    /// command keeps a dropped reply (`Stopped` for its caller). A command
    /// after the end comes back to its sender: the inbox is closed.
    #[tokio::test]
    async fn the_end_of_the_actor_answers_only_the_answers_that_wait() {
        let (_dir, _hub, mut actor, _fake) = test_actor().await;
        let (sender, inbox) = mpsc::channel(4);
        actor.inbox = inbox;
        let answer = || crate::model::ApprovalAnswer::AllowOnce;
        let context = || Input::Context {
            request: crate::model::ContextRequest::Restart,
            trigger: crate::model::ContextTrigger::Human,
        };
        // In `ready`: a Context, then an Answer, each with its reply in order.
        let (context_reply, context_ready) = oneshot::channel();
        let (answer_reply, answer_ready) = oneshot::channel();
        actor.ready.push_back(context());
        actor.command_replies.push_back(context_reply);
        actor.ready.push_back(Input::Answer {
            approval: crate::model::ApprovalId::from("a1"),
            answer: answer(),
        });
        actor.command_replies.push_back(answer_reply);
        // In the inbox: an Answer, then a Stop turn.
        let (inbox_answer_reply, inbox_answer) = oneshot::channel();
        let (inbox_stop_reply, inbox_stop) = oneshot::channel();
        sender
            .try_send(MemberCommand::Answer {
                approval: crate::model::ApprovalId::from("a2"),
                answer: answer(),
                reply: inbox_answer_reply,
            })
            .unwrap();
        sender
            .try_send(MemberCommand::StopTurn {
                by: crate::model::StopBy::Human,
                reply: inbox_stop_reply,
            })
            .unwrap();

        actor.refuse_left_answers();

        assert_eq!(
            answer_ready.await.unwrap(),
            Err(SupervisorError::NotAnswerable)
        );
        assert_eq!(
            inbox_answer.await.unwrap(),
            Err(SupervisorError::NotAnswerable)
        );
        assert!(context_ready.await.is_err(), "the Context reply is dropped");
        assert!(inbox_stop.await.is_err(), "the Stop turn reply is dropped");
        assert!(actor.ready.is_empty());
        assert!(actor.command_replies.is_empty());
        assert!(matches!(
            sender.try_send(MemberCommand::Urgent),
            Err(mpsc::error::TrySendError::Closed(_))
        ));
    }

    /// The guard of `begin_prompt`: a poisoned driver gets no `prompt`, and
    /// the machine gets the refusal as an exit (design 2.2, "A dropped
    /// call"). No sequence of the machine reaches it today (review round 3
    /// of PR #132), so this test calls the method itself.
    /// Review of PR #289, P2-6: a `MarkReady` that finds no open row (the
    /// `OpenSession` failed and waits for its retry) marks the row when the
    /// `OpenSession` succeeds.
    #[tokio::test]
    async fn mark_ready_with_no_open_row_marks_the_row_when_it_opens() {
        let (_dir, _hub, mut actor, _fake) = test_actor().await;
        let mut writer = actor.ctx.store.take_hub_writer().unwrap();
        writer
            .create_room(&actor.room, std::slice::from_ref(&actor.member))
            .await
            .unwrap();
        let owed = |ids: &[&str]| -> HashSet<SessionId> {
            ids.iter().map(|id| SessionId::from(*id)).collect()
        };
        actor
            .perform(Effect::MarkReady {
                vendor: SessionId::from("v1"),
            })
            .await;
        assert_eq!(actor.ready_owed, owed(&["v1"]));
        assert!(actor.ready.is_empty(), "no EffectFailed");
        // Issue #306: a late end of an older session keeps the owed mark.
        actor
            .perform(Effect::EndSession {
                vendor: SessionId::from("v0"),
                keep_note: false,
            })
            .await;
        assert_eq!(actor.ready_owed, owed(&["v1"]));
        // #311 (review of PR #310): a late `MarkReady` of an old session
        // (its row is gone) adds its own mark and keeps the mark of `v1`.
        actor
            .perform(Effect::MarkReady {
                vendor: SessionId::from("v0"),
            })
            .await;
        assert_eq!(actor.ready_owed, owed(&["v0", "v1"]));
        actor
            .perform(Effect::OpenSession {
                vendor: SessionId::from("v1"),
                route: Route::Subscription,
                origin: SessionOrigin::Adopted,
            })
            .await;
        assert_eq!(actor.ready_owed, owed(&["v0"]));
        let facts = actor
            .supervisor_store
            .start_facts(&actor.member.id)
            .await
            .unwrap();
        assert!(facts.open_session.unwrap().ready);
        // The end of the row of `v0` (sent again) ends its mark.
        actor
            .perform(Effect::EndSession {
                vendor: SessionId::from("v0"),
                keep_note: false,
            })
            .await;
        assert!(actor.ready_owed.is_empty());
    }

    /// M5 (`docs/design-m5.md`, sections 8.2 and 10.2): `OpenSession`
    /// writes the `replace_count` of the member row that gave the launch
    /// settings. Neither a new read of the store nor an `Edited` between
    /// the launch and `OpenSession` changes it.
    #[tokio::test]
    async fn open_session_writes_the_replace_count_of_the_launch_row() {
        let (_dir, _hub, mut actor, _fake) = test_actor().await;
        let mut writer = actor.ctx.store.take_hub_writer().unwrap();
        let mut stored = actor.member.clone();
        stored.replace_count = 5;
        writer
            .create_room(&actor.room, std::slice::from_ref(&stored))
            .await
            .unwrap();
        // The launch reads the row with the count 2.
        actor.member.replace_count = 2;
        let job = LaunchJob {
            ctx: actor.ctx.clone(),
            member: actor.member.clone(),
            room: actor.room.clone(),
            call: LaunchCall::Start,
            deadline: Duration::from_secs(60),
        };
        let LaunchStep::Ready(prepared) = job.prepare().await else {
            panic!("the launch is ready");
        };
        assert_eq!(prepared.replace_count, 2);
        actor.on_launch(LaunchStep::Ready(prepared)).await;
        // An edit after the launch reads the stored row (count 5).
        actor.on_m3_command(MemberCommand::Edited).await;
        assert_eq!(actor.member.replace_count, 5);
        actor
            .perform(Effect::OpenSession {
                vendor: SessionId::from("v1"),
                route: Route::Subscription,
                origin: SessionOrigin::Started,
            })
            .await;
        let open = actor
            .supervisor_store
            .open_session_of(&actor.member.id)
            .await
            .unwrap()
            .unwrap();
        assert_eq!(open.replace_count, 2);
    }

    /// Review of PR #289, round 2, P2-C: `EndSessionWithNote` writes only
    /// into the open row of its vendor ID.
    #[tokio::test]
    async fn end_session_with_note_writes_only_into_the_row_of_its_session() {
        let (_dir, _hub, mut actor, _fake) = test_actor().await;
        let mut writer = actor.ctx.store.take_hub_writer().unwrap();
        writer
            .create_room(&actor.room, std::slice::from_ref(&actor.member))
            .await
            .unwrap();
        actor
            .perform(Effect::OpenSession {
                vendor: SessionId::from("v1"),
                route: Route::Subscription,
                origin: SessionOrigin::Started,
            })
            .await;
        let end = |vendor: &str| Effect::EndSessionWithNote {
            vendor: SessionId::from(vendor),
            note: "the note".to_owned(),
        };

        // Another vendor ID: `NotFound`, and nothing is written.
        actor.perform(end("v2")).await;
        assert!(matches!(
            actor.ready.pop_front(),
            Some(Input::HandoffEnded(Err(StoreError::NotFound(_))))
        ));
        let open = actor
            .supervisor_store
            .open_session_of(&actor.member.id)
            .await
            .unwrap()
            .unwrap();
        assert_eq!(open.vendor, SessionId::from("v1"));
        assert!(actor.session_row.is_some());

        // The right vendor ID: the row ends with the note.
        actor.perform(end("v1")).await;
        assert!(matches!(
            actor.ready.pop_front(),
            Some(Input::HandoffEnded(Ok(())))
        ));
        assert!(actor.session_row.is_none());
        let facts = actor
            .supervisor_store
            .start_facts(&actor.member.id)
            .await
            .unwrap();
        assert!(facts.open_session.is_none());
        assert_eq!(facts.handoff_note.as_deref(), Some("the note"));

        // No open row: `NotFound`.
        actor.perform(end("v1")).await;
        assert!(matches!(
            actor.ready.pop_front(),
            Some(Input::HandoffEnded(Err(StoreError::NotFound(_))))
        ));
    }

    /// Issue #547: an `EndSessionWithNote` that finds no open row (the
    /// `OpenSession` of the session waits for its retry) writes nothing and
    /// keeps the owed mark. The machine keeps the session, so its row opens
    /// ready, and the next start sends no handoff note again.
    #[tokio::test]
    async fn a_failed_end_with_a_note_keeps_the_owed_mark() {
        let (_dir, _hub, mut actor, _fake) = test_actor().await;
        let mut writer = actor.ctx.store.take_hub_writer().unwrap();
        writer
            .create_room(&actor.room, std::slice::from_ref(&actor.member))
            .await
            .unwrap();
        let v1 = SessionId::from("v1");
        actor
            .perform(Effect::MarkReady { vendor: v1.clone() })
            .await;
        actor
            .perform(Effect::EndSessionWithNote {
                vendor: v1.clone(),
                note: "the note".to_owned(),
            })
            .await;
        assert!(matches!(
            actor.ready.pop_front(),
            Some(Input::HandoffEnded(Err(StoreError::NotFound(_))))
        ));
        assert!(actor.ready_owed.contains(&v1));
        actor
            .perform(Effect::OpenSession {
                vendor: v1.clone(),
                route: Route::Subscription,
                origin: SessionOrigin::Restarted,
            })
            .await;
        assert!(actor.ready_owed.is_empty());
        let facts = actor
            .supervisor_store
            .start_facts(&actor.member.id)
            .await
            .unwrap();
        assert!(facts.open_session.unwrap().ready);
        // Now the row is open: the write succeeds and ends the row.
        actor
            .perform(Effect::EndSessionWithNote {
                vendor: v1.clone(),
                note: "the note".to_owned(),
            })
            .await;
        assert!(matches!(
            actor.ready.pop_front(),
            Some(Input::HandoffEnded(Ok(())))
        ));
        assert!(actor.session_row.is_none());
        let facts = actor
            .supervisor_store
            .start_facts(&actor.member.id)
            .await
            .unwrap();
        assert!(facts.open_session.is_none());
        assert_eq!(facts.handoff_note.as_deref(), Some("the note"));
    }

    /// Issue #306: `EndSession` ends only the open row of its vendor ID. A
    /// late end of an older session is a success that writes nothing.
    #[tokio::test]
    async fn end_session_ends_only_the_row_of_its_session() {
        let (_dir, _hub, mut actor, _fake) = test_actor().await;
        let mut writer = actor.ctx.store.take_hub_writer().unwrap();
        writer
            .create_room(&actor.room, std::slice::from_ref(&actor.member))
            .await
            .unwrap();
        actor
            .perform(Effect::OpenSession {
                vendor: SessionId::from("v1"),
                route: Route::Subscription,
                origin: SessionOrigin::Started,
            })
            .await;
        let end = |vendor: &str| Effect::EndSession {
            vendor: SessionId::from(vendor),
            keep_note: false,
        };
        let open_vendor = |actor: &Actor| {
            let store = actor.supervisor_store.clone();
            let member = actor.member.id.clone();
            async move {
                store
                    .open_session_of(&member)
                    .await
                    .unwrap()
                    .map(|row| row.vendor)
            }
        };
        actor.perform(end("v0")).await;
        assert!(actor.ready.is_empty(), "no EffectFailed");
        assert_eq!(open_vendor(&actor).await, Some(SessionId::from("v1")));
        assert!(actor.session_row.is_some());
        actor.perform(end("v1")).await;
        assert!(actor.ready.is_empty(), "no EffectFailed");
        assert_eq!(open_vendor(&actor).await, None);
        assert!(actor.session_row.is_none());
        // A repeat is a success.
        actor.perform(end("v1")).await;
        assert!(actor.ready.is_empty(), "no EffectFailed");
    }

    // ---- M4 (`docs/design-m4.md`, sections 6.3 and 7.6) ----

    /// `Urgent` reaches the machine as `Input::Urgent`.
    #[tokio::test]
    async fn urgent_gives_the_input_urgent() {
        let (_dir, _hub, mut actor, _fake) = test_actor().await;
        actor.on_m3_command(MemberCommand::Urgent).await;
        assert!(matches!(actor.ready.pop_front(), Some(Input::Urgent)));
        assert!(actor.ready.is_empty());
    }

    /// `ReleaseKeyRoute` of another provider is answered at once and gives
    /// no input. Of the provider of the member, it gives the input, and the
    /// answer comes only after the step of that input.
    #[tokio::test]
    async fn release_key_route_is_answered_at_once_or_after_its_step() {
        let (_dir, _hub, mut actor, _fake) = test_actor().await;
        let (reply, mut answer) = oneshot::channel();
        actor
            .on_m3_command(MemberCommand::ReleaseKeyRoute {
                provider: ProviderId::from("other"),
                reply,
            })
            .await;
        assert!(answer.try_recv().is_ok(), "another provider: at once");
        assert!(actor.ready.is_empty());

        let (reply, mut answer) = oneshot::channel();
        actor
            .on_m3_command(MemberCommand::ReleaseKeyRoute {
                provider: ProviderId::from("fake"),
                reply,
            })
            .await;
        assert!(answer.try_recv().is_err(), "no answer before the step");
        let input = actor.ready.pop_front().unwrap();
        assert!(matches!(input, Input::ReleaseKeyRoute));
        actor.step(input).await;
        assert!(answer.try_recv().is_ok(), "the answer after the step");
    }

    /// While no machine runs (the wait for Retry after a load error), the
    /// actor answers `ReleaseKeyRoute`, ignores `Urgent`, and gives the
    /// commands of the loop back.
    #[test]
    fn with_no_machine_release_is_answered_and_urgent_is_ignored() {
        let (reply, mut answer) = oneshot::channel();
        assert!(
            answer_with_no_machine(MemberCommand::ReleaseKeyRoute {
                provider: ProviderId::from("fake"),
                reply,
            })
            .is_none()
        );
        assert!(answer.try_recv().is_ok());
        assert!(answer_with_no_machine(MemberCommand::Urgent).is_none());
        assert!(matches!(
            answer_with_no_machine(MemberCommand::Retry),
            Some(MemberCommand::Retry)
        ));
        let (reply, _answer) = oneshot::channel();
        assert!(matches!(
            answer_with_no_machine(MemberCommand::Shutdown { reply }),
            Some(MemberCommand::Shutdown { .. })
        ));
    }

    /// `MachineSetup.last_route` is the route of the stored member status,
    /// and it becomes the route of the machine; `start_limit` is
    /// `Limits::start`.
    #[tokio::test]
    async fn the_stored_route_and_the_start_limit_reach_the_machine() {
        let (_dir, _hub, actor, _fake) = test_actor().await;
        let mut member = actor.member.clone();
        member.status.route = Some(crate::model::Route::ApiKey);
        let loaded = Loaded {
            member,
            room: actor.room.clone(),
            session: None,
            facts: StartFacts::default(),
        };
        let limits = Limits {
            start: Duration::from_secs(77),
            ..Limits::default()
        };
        let setup = machine_setup(
            &loaded,
            crate::drivers::Capabilities::default(),
            Vec::new(),
            &limits,
        );
        assert_eq!(setup.last_route, Some(crate::model::Route::ApiKey));
        assert_eq!(setup.start_limit, Duration::from_secs(77));
        assert!(!setup.deny_requests);
        let machine = Machine::with_setup(setup, Box::new(InputId::new_v7));
        assert_eq!(machine.status().route, Some(crate::model::Route::ApiKey));
    }

    /// M5 (`docs/design-m5.md`, section 10.1): `deny_requests` and the
    /// preset Ask come only from `is_moderator`.
    #[tokio::test]
    async fn only_a_moderator_gets_the_deny_and_ask() {
        let (_dir, _hub, actor, _fake) = test_actor().await;
        for is_moderator in [false, true] {
            let mut member = actor.member.clone();
            member.is_moderator = is_moderator;
            member.permission_preset = Some(PermissionPreset::FullAuto);
            let member = launch_row(member, false);
            let loaded = Loaded {
                member,
                room: actor.room.clone(),
                session: None,
                facts: StartFacts::default(),
            };
            let setup = machine_setup(
                &loaded,
                crate::drivers::Capabilities::default(),
                Vec::new(),
                &Limits::default(),
            );
            assert_eq!(setup.deny_requests, is_moderator, "{is_moderator}");
            let preset = if is_moderator {
                PermissionPreset::Ask
            } else {
                PermissionPreset::FullAuto
            };
            assert_eq!(setup.settings.permission_preset, preset);
        }
    }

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
            you: None,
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

    /// Writes the room and the member of `test_actor` into the store: the
    /// launch reads the room and the members for the card.
    async fn store_room(actor: &mut Actor) {
        let mut writer = actor.ctx.store.take_hub_writer().unwrap();
        writer
            .create_room(&actor.room, std::slice::from_ref(&actor.member))
            .await
            .unwrap();
    }

    /// M4: an environment that differs from `ProviderService::env()`, for the
    /// tests of `docs/design-m4.md`, section 6.3 ("The supervisor builds
    /// each `DriverContext` from `ReadyProvider`").
    fn marked_env() -> Arc<crate::cli_env::AgentEnv> {
        let mut vars = std::collections::BTreeMap::new();
        vars.insert("AICHATROOMS_TEST_MARK".into(), "ready".into());
        Arc::new(crate::cli_env::AgentEnv::from_vars(vars))
    }

    /// M4 (`docs/design-m4.md`, section 6.3): `LaunchJob::prepare` gives the
    /// driver of a member the environment and the route of `ReadyProvider`,
    /// not `ProviderService::env()`.
    #[tokio::test]
    async fn a_launch_gives_the_driver_the_environment_and_route_of_ready_provider() {
        let (_dir, _hub, mut actor, fake) = test_actor().await;
        store_room(&mut actor).await;
        let marked = marked_env();
        actor
            .ctx
            .providers
            .override_ready_env(Arc::clone(&marked), crate::model::Route::ApiKey);
        let job = LaunchJob {
            ctx: actor.ctx.clone(),
            member: actor.member.clone(),
            room: actor.room.clone(),
            call: LaunchCall::Start,
            deadline: Duration::from_secs(60),
        };
        assert!(matches!(job.prepare().await, LaunchStep::Ready(_)));
        let creates = fake.creates(&actor.member.id);
        // The first driver is the one of `test_actor`.
        assert_eq!(creates.len(), 2);
        let launched = &creates[1];
        assert!(Arc::ptr_eq(&launched.env, &marked));
        assert!(!Arc::ptr_eq(&launched.env, &actor.ctx.providers.env()));
        assert_eq!(launched.route, crate::model::Route::ApiKey);
    }

    /// Issue #361 (PRD 6.4, F15 of the review): an agent row with no preset
    /// launches on "Edit in worktree", never on Full auto. A row with a
    /// preset keeps it.
    #[tokio::test]
    async fn a_member_with_no_preset_launches_on_edit_in_worktree() {
        let (_dir, _hub, mut actor, _fake) = test_actor().await;
        store_room(&mut actor).await;
        for (row, launched) in [
            (None, PermissionPreset::EditWorktree),
            (Some(PermissionPreset::FullAuto), PermissionPreset::FullAuto),
            (Some(PermissionPreset::Ask), PermissionPreset::Ask),
        ] {
            let mut member = actor.member.clone();
            member.permission_preset = row;
            let job = LaunchJob {
                ctx: actor.ctx.clone(),
                member: member.clone(),
                room: actor.room.clone(),
                call: LaunchCall::Start,
                deadline: Duration::from_secs(60),
            };
            let LaunchStep::Ready(prepared) = job.prepare().await else {
                panic!("the launch of {row:?} failed");
            };
            assert_eq!(prepared.cfg.permission_preset, launched, "{row:?}");
            // The agent form shows the preset that the launch uses.
            assert_eq!(member.agent_settings().permission_preset, launched);
        }
    }

    /// Issue #370: the folder of the trust of a launch. An agent with a
    /// worktree uses the repository of the room, never its worktree (which
    /// has its own `.git` file). An agent with no worktree uses its own
    /// folder (an adopted session) and the root of that folder. No record, a
    /// folder that does not exist, or no folder: not trusted.
    #[tokio::test]
    async fn the_trust_of_a_launch_is_the_record_of_the_root_of_its_folder() {
        let dir = tempfile::tempdir().unwrap();
        let real = crate::process::platform::canonicalize(dir.path()).unwrap();
        let store = Store::open(&real.join("db")).await.unwrap();
        let repo = real.join("repo");
        let worktree = repo.join(".aichatrooms/worktrees/r/a");
        std::fs::create_dir_all(repo.join(".git")).unwrap();
        std::fs::create_dir_all(&worktree).unwrap();
        std::fs::write(worktree.join(".git"), "gitdir: x").unwrap();
        let other = real.join("other");
        std::fs::create_dir_all(other.join("sub")).unwrap();
        let text = |path: &std::path::Path| path.to_str().unwrap().to_owned();
        let room = Room {
            full_auto: false,
            id: crate::model::RoomId::from("room"),
            name: "room".into(),
            brief: String::new(),
            repo_path: Some(text(&repo)),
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
            moderator_turns: 0,
        };
        let agent = |cwd: Option<String>, worktree_path: Option<String>| Member {
            about: String::new(),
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
            permission_preset: Some(PermissionPreset::Ask),
            launch_env: crate::model::LaunchEnv::Native,
            cwd,
            status: MemberStatus::new(MemberState::Idle),
            joined_seq: 0,
            removed_at: None,
            worktree_path,
            branch: None,
            catch_up: Default::default(),
            seen: Default::default(),
            context_policy: crate::model::ContextPolicy::Compact,
            compact_threshold: crate::model::DEFAULT_COMPACT_THRESHOLD,
            prompt_rev: 0,
            adopt_session: None,
            replace_count: 0,
            roster_at: 0,
        };
        let in_worktree = agent(Some(text(&worktree)), Some(text(&worktree)));
        let in_repo = agent(Some(text(&repo.join("src"))), None);
        let adopted = agent(Some(text(&other.join("sub"))), None);
        let no_folder = agent(None, None);
        std::fs::create_dir_all(repo.join("src")).unwrap();
        let trust = |member: &Member| {
            let (store, room, member) = (store.clone(), room.clone(), member.clone());
            async move { launch_trust(&store, &room, &member, false).await }
        };
        // No record: nothing is trusted.
        for member in [&in_worktree, &in_repo, &adopted, &no_folder] {
            assert_eq!(trust(member).await, RepoTrust::NotTrusted);
        }
        // The record of the repository: its worktrees and its folders are
        // trusted, the folder of the adopted session is not. With no folder
        // of its own, the member gets the repository of the room.
        store.set_repo_trust(&text(&repo), true).await.unwrap();
        assert_eq!(trust(&in_worktree).await, RepoTrust::Trusted);
        assert_eq!(trust(&in_repo).await, RepoTrust::Trusted);
        assert_eq!(trust(&no_folder).await, RepoTrust::Trusted);
        assert_eq!(trust(&adopted).await, RepoTrust::NotTrusted);
        // A record of the worktree itself does not count; one of the folder
        // of the adopted session (no `.git`: the folder is its own root) does.
        store.set_repo_trust(&text(&repo), false).await.unwrap();
        store.set_repo_trust(&text(&worktree), true).await.unwrap();
        assert_eq!(trust(&in_worktree).await, RepoTrust::NotTrusted);
        store
            .set_repo_trust(&text(&other.join("sub")), true)
            .await
            .unwrap();
        assert_eq!(trust(&adopted).await, RepoTrust::Trusted);
        // A folder that is gone is not trusted.
        std::fs::remove_dir_all(other.join("sub")).unwrap();
        assert_eq!(trust(&adopted).await, RepoTrust::NotTrusted);
        // No folder at all (a room with no repository, a member with no
        // folder): not trusted, also when other records exist.
        store.set_repo_trust(&text(&repo), true).await.unwrap();
        let no_repo = Room {
            repo_path: None,
            ..room.clone()
        };
        assert_eq!(
            launch_trust(&store, &no_repo, &no_folder, false).await,
            RepoTrust::NotTrusted
        );
        // A store read that fails: not trusted, although the record says
        // trusted.
        assert_eq!(trust(&in_repo).await, RepoTrust::Trusted);
        store.close().await;
        assert!(store.repo_trusted(&text(&repo)).await.is_err());
        assert_eq!(trust(&in_repo).await, RepoTrust::NotTrusted);
    }

    /// M5 (`docs/design-m5.md`, section 10.1): `edited_before_batch` keeps
    /// Ask for a moderator whose stored row has another preset. The machine
    /// gets the new model, never the stored preset.
    #[tokio::test]
    async fn an_edit_before_a_batch_keeps_ask_for_a_moderator() {
        let (_dir, _hub, mut actor, _fake) = test_actor().await;
        actor.member.is_moderator = true;
        let mut stored = actor.member.clone();
        stored.permission_preset = Some(PermissionPreset::FullAuto);
        stored.model = Some("model-2".to_owned());
        let mut writer = actor.ctx.store.take_hub_writer().unwrap();
        writer
            .create_room(&actor.room, std::slice::from_ref(&stored))
            .await
            .unwrap();
        actor.member.model = None;
        actor.member = launch_row(actor.member.clone(), false);
        session::edited_before_batch(&mut actor).await;
        let edits: Vec<_> = actor
            .ready
            .iter()
            .filter_map(|input| match input {
                Input::Edited(settings) => Some(settings.clone()),
                _ => None,
            })
            .collect();
        assert_eq!(edits.len(), 1);
        assert_eq!(edits[0].model.as_deref(), Some("model-2"));
        assert_eq!(edits[0].permission_preset, PermissionPreset::Ask);
        assert_eq!(actor.member.permission_preset, Some(PermissionPreset::Ask));
        // The same row again: no change, no input.
        actor.ready.clear();
        session::edited_before_batch(&mut actor).await;
        assert!(actor.ready.is_empty());
    }

    /// M5 (`docs/design-m5.md`, section 10.1): the actor loads no "Always
    /// allow" rule for a moderator. The rule stays in the store, and an
    /// agent gets it.
    #[tokio::test]
    async fn the_actor_loads_no_rule_for_a_moderator() {
        let (_dir, _hub, mut actor, _fake) = test_actor().await;
        store_room(&mut actor).await;
        let supervisor = actor.ctx.store.supervisor();
        let row = supervisor
            .open_approval(&crate::model::NewApproval {
                member_id: actor.member.id.clone(),
                room_id: actor.room.id.clone(),
                turn_id: None,
                permission_id: crate::model::PermissionId::from("p0"),
                tool: "Bash".to_owned(),
                input_json: "{}".to_owned(),
                match_key: "ls".to_owned(),
                note: None,
                shell_line: None,
                unsandboxed: false,
            })
            .await
            .unwrap();
        supervisor
            .answer_approval(
                &row.id,
                crate::model::ApprovalState::Allowed,
                Some(&crate::model::NewRule::Exact),
                None,
            )
            .await
            .unwrap();
        let mut moderator = actor.member.clone();
        moderator.is_moderator = true;
        let store = &actor.ctx.store;
        assert!(approval::rules(store, &moderator).await.is_empty());
        assert_eq!(approval::rules(store, &actor.member).await.len(), 1);
    }

    /// M5 (`docs/design-m5.md`, section 10.1): the folder of a moderator is
    /// in no git repository. A scratch folder in a repository (the data
    /// directory of a debug build) gives a private folder in the temporary
    /// folder of the OS, empty at each launch; Delete room and the sweep
    /// remove it.
    #[tokio::test]
    async fn a_scratch_folder_in_a_repository_gives_a_folder_in_the_temporary_folder() {
        let dir = tempfile::tempdir().unwrap();
        let member = MemberId::from("m1");
        // Not in a repository: the scratch folder of the member.
        let scratch_root = dir.path().join("plain/scratch");
        let scratch_dir = scratch_root.join(member.as_str());
        std::fs::create_dir_all(&scratch_dir).unwrap();
        let folder = moderator_workdir(&scratch_root, &scratch_dir, &member)
            .await
            .unwrap();
        assert_eq!(folder, scratch_dir.join(MODERATOR_FOLDER));
        // In a repository: the temporary folder.
        let repo = dir.path().join("repo");
        std::fs::create_dir_all(repo.join(".git")).unwrap();
        let scratch_root = repo.join(".dev-data/scratch");
        let scratch_dir = scratch_root.join(member.as_str());
        std::fs::create_dir_all(&scratch_dir).unwrap();
        let root = moderator_temp_root(&scratch_root);
        remove_moderator_temp_root(&scratch_root);
        let folder = moderator_workdir(&scratch_root, &scratch_dir, &member)
            .await
            .unwrap();
        assert_eq!(folder, root.join(member.as_str()));
        assert!(!in_git_repository(&folder));
        assert!(crate::process::platform::is_own_private_dir(&root));
        assert!(crate::process::platform::is_own_private_dir(&folder));
        std::fs::write(folder.join("left.txt"), "x").unwrap();
        let again = moderator_workdir(&scratch_root, &scratch_dir, &member)
            .await
            .unwrap();
        assert_eq!(again, folder);
        assert_eq!(std::fs::read_dir(&folder).unwrap().count(), 0);
        // Another data directory has another root.
        assert_ne!(root, moderator_temp_root(&dir.path().join("other")));
        // Delete room removes the folder of the member, the sweep the root.
        remove_moderator_temp_folders(&scratch_root, std::slice::from_ref(&member));
        assert!(!folder.exists());
        assert!(root.exists());
        remove_moderator_temp_root(&scratch_root);
        assert!(!root.exists());
    }

    /// M5: a temporary root that is not a private folder of this user (here
    /// a symbolic link) is refused, and the link is not followed.
    #[tokio::test]
    async fn a_temporary_root_that_is_not_private_is_refused() {
        let dir = tempfile::tempdir().unwrap();
        let member = MemberId::from("m1");
        let repo = dir.path().join("repo");
        std::fs::create_dir_all(repo.join(".git")).unwrap();
        let scratch_root = repo.join(".dev-data/scratch-link");
        let scratch_dir = scratch_root.join(member.as_str());
        std::fs::create_dir_all(&scratch_dir).unwrap();
        let root = moderator_temp_root(&scratch_root);
        remove_moderator_temp_root(&scratch_root);
        let target = dir.path().join("target");
        std::fs::create_dir_all(&target).unwrap();
        crate::process::platform::dir_link(&target, &root).unwrap();
        let refused = moderator_workdir(&scratch_root, &scratch_dir, &member).await;
        assert!(refused.is_err(), "{refused:?}");
        assert_eq!(std::fs::read_dir(&target).unwrap().count(), 0);
        remove_moderator_temp_root(&scratch_root);
        assert!(!root.exists());
        assert!(target.exists());
    }

    /// M5 (`docs/design-m5.md`, section 10.1): the folder of a moderator
    /// is empty at each launch. A file or a folder that an earlier process
    /// left is removed, and a symbolic link at the folder is removed, not
    /// followed.
    #[tokio::test]
    async fn the_folder_of_a_moderator_is_made_empty_at_each_launch() {
        let dir = tempfile::tempdir().unwrap();
        let scratch = dir.path().join("member");
        std::fs::create_dir_all(&scratch).unwrap();
        let folder = moderator_folder(&scratch).await.unwrap();
        assert_eq!(folder, scratch.join(MODERATOR_FOLDER));
        std::fs::write(folder.join("left.txt"), "x").unwrap();
        std::fs::create_dir_all(folder.join("sub")).unwrap();
        let folder = moderator_folder(&scratch).await.unwrap();
        assert_eq!(std::fs::read_dir(&folder).unwrap().count(), 0);
        // A link to another folder: the link goes, the target stays.
        let target = dir.path().join("target");
        std::fs::create_dir_all(&target).unwrap();
        std::fs::write(target.join("keep.txt"), "x").unwrap();
        std::fs::remove_dir(&folder).unwrap();
        crate::process::platform::dir_link(&target, &folder).unwrap();
        let folder = moderator_folder(&scratch).await.unwrap();
        assert!(!std::fs::symlink_metadata(&folder).unwrap().is_symlink());
        assert_eq!(std::fs::read_dir(&folder).unwrap().count(), 0);
        assert!(target.join("keep.txt").exists());
    }

    /// Issue #370: the default of the trust is "not trusted", so a launch
    /// setting that a caller does not fill is not trusted.
    #[test]
    fn the_default_trust_is_not_trusted() {
        assert_eq!(RepoTrust::default(), RepoTrust::NotTrusted);
        assert!(!RepoTrust::default().is_trusted());
    }
}
