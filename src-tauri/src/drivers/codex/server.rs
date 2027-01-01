//! `AppServer`: the one `codex app-server` process that all Codex members
//! share (PRD 2, D11; `docs/design.md`, section 2.2), with request IDs and the
//! routing of notifications to their thread.
//!
//! The parts, and the rules that keep them free of deadlocks:
//!
//! - **One writer task** owns the stdin of the process. Each request, each
//!   notification and each answer goes to it on one channel. No other code
//!   writes to stdin.
//! - **One process task** owns the `ChildControl` and reads stdout. It reads
//!   one line at a time, at most `CodexOptions::max_line_bytes`, parses it
//!   with the codec and routes it: a response to its request, a notification
//!   to the member of its thread (`thread_id_of`), a server request to an
//!   error answer. The reader never waits for a supervisor. It puts each event
//!   in the queue of its member, so a slow supervisor stops no other member of
//!   the process.
//! - **One forwarder task for each member** moves the events of its queue to
//!   the bounded event channel of the supervisor, and awaits each `send`.
//! - **The queue of a member has a hard budget** (`CodexOptions::queue_bytes`
//!   and `queue_events`), counted in real memory (`value_memory`). Only the
//!   events that are few by design always go in: `SessionReady`, `Exited`,
//!   and the `TurnStarted` and `TurnCompleted` of a turn that `prompt`
//!   started. Over the budget, a text delta joins the delta at the end of the
//!   queue (up to a cap), the newest `Usage`, `Compacted` and fatal `Error`
//!   and the first `LoginNeeded` and the first `RateLimited` wait in one
//!   slot each, a turn that Codex
//!   started alone is dropped with its end, and each other event is dropped.
//!   The first overflow of a turn sends `turn/interrupt` for that turn.
//!   Before the next kept event, one recoverable `Error` tells how many
//!   events were dropped, and the slots follow it. A tool input, a text delta
//!   and an error text are cut at the driver boundary.
//! - **While a thread opens**, its events wait in the same queue, which the
//!   forwarder does not pass yet. `SessionReady` goes in front of them.
//! - **One stderr task** reads stderr, so that the pipe never fills.
//! - **One handshake task** sends `initialize` and `initialized` one time for
//!   each process.
//! - The state (open requests, members, threads) is behind one `std` mutex.
//!   No code holds it across an `.await`. The lock order is the state, then
//!   the queue of a member, then its `closed` flag.
//!
//! M4 (`docs/design-m4.md`, sections 7.2 and 7.3): `AppServer::steer` writes
//! `turn/steer` for a steered input into the active turn of the driver, under
//! the state lock, and does not wait for the answer. The parser of the thread
//! matches the `userMessage` item of the input by `clientId`; an error answer
//! gives `InputsCancelled` for the input when it still waits for its item.
//! A steer touches only the thread of its driver: the answer carries the
//! member and the thread, so a fault of one thread does not reach another
//! member of the shared process.
//!
//! The driver keeps rules 1 to 6 of `ThreadParser` (issue #166): after each
//! notification and each forced end, each stale turn that started gets
//! `turn/interrupt`; a failed interrupt makes the parser forget the turn; and
//! `prompt` waits for the stale turns of its thread, at most `late_wait`.
//!
//! A thread that no driver holds any more gets `thread/unsubscribe` (#205):
//! the process starts with `thread_unload_delay_secs = 0`, so Codex unloads
//! the thread as soon as it is idle, and the next `thread/resume` loads it
//! with the new `config`. The request waits while an orphan turn or a late
//! `turn/start` of the thread needs the events of the thread.
//! `AppServer::unload_thread` makes sure that a thread is not loaded before a
//! resume.
//!
//! When the process exits, each member gets the events of
//! `ThreadParser::fail_active_turn` (`TurnCompleted { Failed }` for its turn),
//! and then `Exited`. Each open request fails with `DriverError::Exited`. The
//! factory starts a new process at the next `create`.
//!
//! M5 (`docs/design-m5.md`, section 18): the stop of the app. Each item of a
//! helper agent (`collabAgentToolCall` of any tool, or `subAgentActivity`) in
//! any thread of the process ([`protocol::is_helper_item`]) means that the
//! keys did not work and that a helper thread can run or start, with no
//! driver and no transcript. The reader routes the item as usual (the
//! transcript row of #374), and then, in this order: `turn/interrupt` for the
//! turn of the item, the stop of the process (the stop procedure of
//! `process/`, as at the drop of the last handle), and the report. The
//! member whose thread has the item gets `Error { kind: HelperAgentStarted,
//! recoverable: false }` at once, and its queue ends: no later event and no
//! `Exited`. From the item on, the reader routes no notification and answers
//! no request of the server, no new request goes out, a steer gets
//! `NotSteerable`, and an interrupt or an answer to a permission request
//! writes nothing and returns `Ok`. When the process ended, each other
//! member gets `PermissionClosed` for each open request and then
//! `StoppedByApp`, with no `TurnCompleted` of its open turn and no `Exited`:
//! the supervisor ends that turn itself with no attempt. One process has at
//! most one stop of the app: a later helper item is not routed. A main call
//! (not `steer`, `interrupt` or `answer_permission`) that fails because of
//! the stop returns its error only after the last event of the member went
//! to the supervisor ([`MemberHandle::wait_drained`]).
//!
//! The process stops when the last [`AppServer`] handle is dropped: close
//! stdin, wait, then `ChildControl::stop`.
//!
//! Logging: method names, request IDs and counts only. A line, a result, a
//! parameter or a stderr line is never logged above trace level. A line can
//! hold the bus URL with the member token, a message body, or the
//! configuration and the account of the user ("Never log" in
//! `docs/drivers.md`).

use std::collections::{HashMap, VecDeque};
use std::future::Future;
use std::io;
use std::sync::atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError, Weak};
use std::time::Duration;

use serde_json::{Map, Value, json};
use tokio::io::{AsyncBufRead, AsyncBufReadExt, AsyncWriteExt, BufReader};
use tokio::process::{ChildStderr, ChildStdin, ChildStdout};
use tokio::sync::{Notify, mpsc, oneshot, watch};
use tokio::task::JoinHandle;
use tokio::time::Instant;

use super::parser::{CompactionEnd, ThreadParser, rate_limit_reset, with_reset};
use super::protocol::{
    self, ApprovalDecision, ApprovalKind, Incoming, MAX_LINE_BYTES, McpStartup, McpStartupState,
    PendingRequests, ProtocolError, RpcError, method, opened_thread, redact_bus_url, thread_id_of,
};
use crate::bus_mcp::SERVER_NAME;
use crate::drivers::{
    DriverError, DriverEvent, DriverResult, ErrorKind, MAX_TOOL_RESULT_BYTES, PeerProcess,
    PermissionRequest, StopReason, TOOL_RESULT_MARK_BYTES, TurnInput,
};
use crate::model::{InputId, PermissionId, SessionId, TurnId, UnixMillis};
use crate::process::{ChildControl, ChildSpec, ExitInfo, ManagedChild, ProcessSpawner};

/// `clientInfo.name` of `initialize`. Codex writes it as the `originator` of
/// each thread (#8).
const CLIENT_NAME: &str = "aichatrooms";

/// The error code of the answer to a server request that M1 does not expect.
const NOT_SUPPORTED: i64 = -32601;

/// The longest stderr line that the stderr task keeps.
const STDERR_LINE_BYTES: usize = 64 * 1024;

/// At most this many server names of one thread, from the start status.
const MAX_STARTED_SERVERS: usize = 64;

/// The most memory of one `ToolCall.input` and of one `TextDelta` that goes
/// to the supervisor. The Claude driver uses the same limit for a tool input.
pub const MAX_TOOL_INPUT_BYTES: usize = 1024 * 1024;

/// The most bytes of one `Error.message`. The Claude driver uses the same
/// limit for the texts that it cuts.
pub const MAX_TEXT_BYTES: usize = 8 * 1024;

/// The mark at the place of a cut. The Claude driver uses the same text.
pub const CUT_MARK: &str = "…[cut: larger than the limit of the driver]";

/// The most start statuses of threads with no member that the reader keeps
/// while a `thread/start` is open, and the most memory of one of them.
const MAX_EARLY_NOTIFICATIONS: usize = 256;
const MAX_EARLY_BYTES: usize = 16 * 1024;

/// The most Codex turns that wait for an interrupt after their driver left
/// (rule 6 of `ThreadParser`), or after a late result.
const MAX_ORPHAN_TURNS: usize = 64;

/// The most threads that wait for their `thread/unsubscribe` (#205).
const MAX_DEFERRED_UNSUBSCRIBES: usize = 64;

/// The wait between two checks of `AppServer::unload_thread` (#205).
pub(crate) const UNLOAD_POLL: Duration = Duration::from_millis(200);

/// The most `turn/start` requests whose call ended before their result.
const MAX_LATE_TURNS: usize = 64;

/// The most late Codex turns that the process keeps (for all threads).
const MAX_LATE_CODEX_TURNS: usize = 64;

/// The longest turn ID or item ID that the driver reads. Codex makes these
/// IDs (UUIDs); a longer one is an error of the server, and its notification
/// is skipped, so that no kept ID can be large.
const MAX_ID_BYTES: usize = 1024;

/// The notifications of the turns that started while a `turn/start` waits
/// for its result: at most this many, of at most this much memory together.
/// The first `turn/started` and the first `turn/completed` of each turn are
/// kept over the bound.
const MAX_EARLY_TURN_NOTES: usize = 256;
const MAX_EARLY_TURN_BYTES: usize = 1024 * 1024;

/// The most memory of the small copy of a `turn/started` or `turn/completed`
/// that the early buffer keeps over its bound, and of its error value.
const SMALL_NOTE_BYTES: usize = 32 * 1024;
const SMALL_ERROR_BYTES: usize = 16 * 1024;

/// The most turns that the buffer of one member keeps while a `turn/start`
/// waits. A thread has one turn at a time, so more is an error of Codex.
const MAX_EARLY_TURNS: usize = 4;

/// The most bytes that wait for the writer before the driver drops an error
/// answer to a server request.
const MAX_WRITER_BACKLOG: usize = 1024 * 1024;

/// The most approval requests that are open at the same time on one thread
/// (M3). Codex sends one for each action that waits; more is an error of
/// Codex, and such a request gets `decline`.
const MAX_OPEN_APPROVALS: usize = 64;

/// The most reasons of denies that wait for their send (M3).
const MAX_PENDING_STEERS: usize = 16;

/// The text of the `turn/steer` that gives the reason of a deny to the agent
/// (design-m3 5.3).
const DENY_REASON_PREFIX: &str = "The human denied the last request. Reason: ";

/// M5 (`docs/design-m5.md`, section 18): the text of the `Error` of kind
/// `HelperAgentStarted`, for the member whose thread started a helper agent.
pub const HELPER_AGENT_STARTED_TEXT: &str = "Codex started a helper agent although the app \
     turned them off. The app stopped Codex to end the helper agent. The other Codex agents \
     start again by themselves. Click Retry to start this agent again.";

/// M5 (section 18): the text of `DriverError::NotSteerable` for a steer
/// after the start of a stop of the app.
pub const APP_STOP_NOT_STEERABLE: &str = "the app stops the Codex process";

/// The memory of one JSON value in place: the `Value` itself.
pub const VALUE_COST: usize = std::mem::size_of::<Value>();
/// The memory of an object with keys: its first `BTreeMap` node. The same
/// number as the Claude parser (PR #124).
pub const OBJECT_COST: usize = 640;
/// The memory of one object entry, besides its key text and its value: the
/// `String` of the key and a share of the nodes (PR #124).
pub const ENTRY_COST: usize = 96;

/// The limits of the Codex driver. The defaults are for the app. Tests make
/// them short. Each one is shorter than the limit of the supervisor around
/// it (PR #132): the readiness check of the provider (`codex login status`,
/// 10 s in `cli_env`), `create` and `start` (or `resume`) together end in
/// `10 s + handshake_timeout + 1 s + start_timeout` (54 s; the supervisor
/// waits 60 s for all three), `prompt` in `request_timeout` (20 s; the
/// supervisor waits 30 s; with the wait for the late guard and the stale
/// turns of the thread, `late_wait + request_timeout`, 28 s), and `shutdown` in `3 × stop_grace + 0.5 s` (3.5 s;
/// the supervisor waits 4 s).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CodexOptions {
    /// The limit of each request, but `thread/start` and `thread/resume`.
    pub request_timeout: Duration,
    /// The limit of `thread/start` and `thread/resume`. Codex starts the MCP
    /// servers of the thread in them.
    pub thread_timeout: Duration,
    /// The limit of a whole `start` or `resume`: all of its requests and
    /// waits together.
    pub start_timeout: Duration,
    /// The limit of the handshake (`initialize`) that `create` waits for.
    pub handshake_timeout: Duration,
    /// The longest wait of `prompt` for the late guard of its thread (a late
    /// `turn/start` of a driver that is gone, or its late turn) before it
    /// sends `turn/start`. At this limit, `prompt` returns `TurnRunning`.
    pub late_wait: Duration,
    /// The wait for an exit after stdin closes, and the wait of the graceful
    /// step of `ChildControl::stop`.
    pub stop_grace: Duration,
    /// The limit of `codex login status`.
    pub credential_timeout: Duration,
    /// The longest stdout line that the reader keeps. A longer line is
    /// skipped.
    pub max_line_bytes: usize,
    /// The budget of the event queue of one member, in bytes of memory.
    pub queue_bytes: usize,
    /// The budget of the event queue of one member, in events.
    pub queue_events: usize,
    /// The wait for `serverRequest/resolved` of each open approval request
    /// after `turn/interrupt` (design-m3 5.3, the C7 fallback). Then each
    /// request that is still open gets `cancel`.
    pub interrupt_cancel_after: Duration,
    /// The limit of `compact`: from the `thread/compact/start` result to the
    /// end of the compaction turn.
    pub compact_timeout: Duration,
}

impl Default for CodexOptions {
    fn default() -> Self {
        Self {
            request_timeout: Duration::from_secs(20),
            thread_timeout: Duration::from_secs(30),
            start_timeout: Duration::from_secs(35),
            handshake_timeout: Duration::from_secs(8),
            late_wait: Duration::from_secs(8),
            stop_grace: Duration::from_secs(1),
            credential_timeout: Duration::from_secs(10),
            max_line_bytes: MAX_LINE_BYTES,
            queue_bytes: 8 * 1024 * 1024,
            queue_events: 4096,
            interrupt_cancel_after: Duration::from_secs(5),
            compact_timeout: Duration::from_secs(120),
        }
    }
}

/// Counts the tasks that the factory and its servers started, and keeps the
/// largest size of a member queue. Tests read them.
#[derive(Debug, Clone, Default)]
pub(crate) struct TaskCounter(Arc<Counters>);

#[derive(Debug, Default)]
struct Counters {
    tasks: AtomicUsize,
    queue_bytes: AtomicUsize,
    queue_events: AtomicUsize,
}

impl TaskCounter {
    /// Spawns `future` on the current runtime. The count goes down when the
    /// task ends or is aborted.
    pub(crate) fn spawn<F>(&self, future: F) -> JoinHandle<()>
    where
        F: Future<Output = ()> + Send + 'static,
    {
        self.0.tasks.fetch_add(1, Ordering::SeqCst);
        let guard = TaskGuard(Arc::clone(&self.0));
        tokio::spawn(async move {
            let _guard = guard;
            future.await;
        })
    }

    /// The tasks that did not end.
    pub(crate) fn live(&self) -> usize {
        self.0.tasks.load(Ordering::SeqCst)
    }

    /// The largest size of one member queue so far: bytes and events.
    pub(crate) fn queue_high_water(&self) -> (usize, usize) {
        (
            self.0.queue_bytes.load(Ordering::SeqCst),
            self.0.queue_events.load(Ordering::SeqCst),
        )
    }

    fn note_queue(&self, bytes: usize, events: usize) {
        self.0.queue_bytes.fetch_max(bytes, Ordering::SeqCst);
        self.0.queue_events.fetch_max(events, Ordering::SeqCst);
    }
}

struct TaskGuard(Arc<Counters>);

impl Drop for TaskGuard {
    fn drop(&mut self) {
        self.0.tasks.fetch_sub(1, Ordering::SeqCst);
    }
}

/// The key of one driver on the server.
pub(crate) type MemberKey = u64;

/// One item of the queue of a member.
enum Forward {
    Event(DriverEvent),
    /// Answered when each earlier item went to the supervisor.
    Flush(oneshot::Sender<()>),
}

/// The overflow of one episode: from the first event over the budget to the
/// next kept event. Each slot holds at most one event.
#[derive(Default)]
struct Overflow {
    active: bool,
    /// The supervisor read the events too slowly (the queue budget).
    slow: bool,
    /// The early buffer dropped notifications before the `turn/start` result.
    early: bool,
    dropped: u64,
    joined: u64,
    joined_bytes: usize,
    login: Option<DriverEvent>,
    /// The first `RateLimited` error of the episode (#217).
    rate_limited: Option<DriverEvent>,
    fatal: Option<DriverEvent>,
    compacted: Option<DriverEvent>,
    usage: Option<DriverEvent>,
}

/// How the budget treats one event.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Class {
    /// Few by design: always goes in. It ends an overflow episode.
    Keep,
    /// The `TurnStarted` of a turn that `prompt` did not start.
    OtherTurn,
    /// The `TurnCompleted` of such a turn.
    OtherTurnEnd,
    TextDelta,
    Usage,
    Compacted,
    Fatal,
    Login,
    /// An `Error` of kind `RateLimited` (#217).
    RateLimited,
    /// Dropped over the budget: `ToolCall`, `ToolResult`, `Plan`,
    /// `SubagentText`, `ThinkingDelta`, a recoverable `Error`.
    Droppable,
}

struct QueueState {
    items: VecDeque<(Forward, usize)>,
    /// The memory of `items` and of the event that the forwarder holds.
    bytes: usize,
    in_flight: usize,
    overflow: Overflow,
    /// While a thread opens: the forwarder passes only the items before this
    /// index.
    hold_from: Option<usize>,
    /// The turns whose `TurnStarted` went in and that did not end: the
    /// turns of `prompt`, and the turns that Codex started alone under the
    /// budget. Their `TurnCompleted` always goes in.
    prompted: Vec<TurnId>,
    /// The `TurnStarted` of a turn that the queue dropped: its end is
    /// dropped too.
    dropped_turn: Option<TurnId>,
    /// No more items: the forwarder ends when `items` is empty.
    ended: bool,
}

/// The event queue of one member, with its budget (design 2.2).
pub(crate) struct EventQueue {
    state: Mutex<QueueState>,
    ready: Notify,
    /// `true`: the driver is shut down or dropped. The forwarder checks it
    /// and sends in one step under this lock.
    closed: Mutex<bool>,
    budget_bytes: usize,
    budget_events: usize,
    counters: TaskCounter,
    /// `true` when the forwarder ended: each event went to the supervisor,
    /// or the driver closed the queue (M5, [`MemberHandle::wait_drained`]).
    drained: watch::Sender<bool>,
}

/// Sets [`EventQueue::drained`] when the forwarder ends, also when it is
/// aborted.
struct DrainedGuard(Arc<EventQueue>);

impl Drop for DrainedGuard {
    fn drop(&mut self) {
        self.0.drained.send_replace(true);
    }
}

impl EventQueue {
    fn new(options: &CodexOptions, counters: TaskCounter) -> Self {
        Self {
            state: Mutex::new(QueueState {
                items: VecDeque::new(),
                bytes: 0,
                in_flight: 0,
                overflow: Overflow::default(),
                hold_from: None,
                prompted: Vec::new(),
                dropped_turn: None,
                ended: false,
            }),
            ready: Notify::new(),
            closed: Mutex::new(false),
            budget_bytes: options.queue_bytes,
            budget_events: options.queue_events,
            counters,
            drained: watch::Sender::new(false),
        }
    }

    fn lock(&self) -> MutexGuard<'_, QueueState> {
        self.state.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// The most text that one overflow episode joins into the queue.
    fn join_cap(&self) -> usize {
        self.budget_bytes / 4
    }

    fn class(queue: &QueueState, event: &DriverEvent) -> Class {
        match event {
            DriverEvent::SessionReady { .. }
            | DriverEvent::Exited { .. }
            | DriverEvent::PermissionRequest(_)
            | DriverEvent::PermissionClosed { .. }
            | DriverEvent::InputsCancelled { .. }
            | DriverEvent::StoppedByApp
            // M5: the last event of the member that started a helper agent
            // (design-m5 18), as `Exited` of the others.
            | DriverEvent::Error {
                kind: ErrorKind::HelperAgentStarted,
                ..
            } => Class::Keep,
            DriverEvent::TurnStarted { turn_id } => {
                if queue.prompted.contains(turn_id) {
                    Class::Keep
                } else {
                    Class::OtherTurn
                }
            }
            DriverEvent::TurnCompleted { turn_id, .. } => {
                if queue.prompted.contains(turn_id) {
                    Class::Keep
                } else {
                    Class::OtherTurnEnd
                }
            }
            DriverEvent::TextDelta { .. } => Class::TextDelta,
            DriverEvent::Usage { .. } => Class::Usage,
            DriverEvent::Compacted { .. } => Class::Compacted,
            DriverEvent::Error {
                kind: ErrorKind::LoginNeeded | ErrorKind::ApiKeyRefused,
                ..
            } => Class::Login,
            DriverEvent::Error {
                kind: ErrorKind::RateLimited { .. },
                ..
            } => Class::RateLimited,
            DriverEvent::Error {
                recoverable: false, ..
            } => Class::Fatal,
            // #459, issue 5 (b): a plan is a row as a tool call is. Codex
            // never gives `SubagentText`. #490: over the budget, the thinking
            // summary goes before the text of the agent.
            DriverEvent::Error { .. }
            | DriverEvent::ToolCall { .. }
            | DriverEvent::ToolResult { .. }
            | DriverEvent::Plan { .. }
            | DriverEvent::SubagentText { .. }
            | DriverEvent::ThinkingDelta { .. } => Class::Droppable,
        }
    }

    /// `prompt` started this turn: its `TurnStarted` and its `TurnCompleted`
    /// always go in. When the queue dropped its `TurnStarted` before (it came
    /// before the result, over the budget), it goes in now, so that the turn
    /// starts and ends one time.
    fn prompted(&self, turn: TurnId) {
        let mut queue = self.lock();
        if queue.dropped_turn.as_ref() == Some(&turn) {
            queue.dropped_turn = None;
            let started = DriverEvent::TurnStarted {
                turn_id: turn.clone(),
            };
            let size = event_memory(&started);
            Self::append(&mut queue, Forward::Event(started), size);
            self.after_push(&queue);
        }
        Self::keep_turn(&mut queue, turn);
    }

    /// `count` events were lost before they reached the queue (the early
    /// buffer was full). They count in an overflow episode, with the same
    /// marker and outcome as a drop of the queue. Returns `true` when this
    /// starts the episode.
    fn lost(&self, count: u64) -> bool {
        let mut queue = self.lock();
        if queue.ended || count == 0 {
            return false;
        }
        let start = !queue.overflow.active;
        queue.overflow.active = true;
        queue.overflow.early = true;
        queue.overflow.dropped += count;
        start
    }

    /// A thread has one turn at a time, so a few entries are sufficient.
    fn keep_turn(queue: &mut QueueState, turn: TurnId) {
        if !queue.prompted.contains(&turn) {
            if queue.prompted.len() >= 8 {
                queue.prompted.remove(0);
            }
            queue.prompted.push(turn);
        }
    }

    /// Puts one event in the queue under the budget rule. Returns `true` when
    /// this event starts an overflow episode.
    fn push(&self, event: DriverEvent) -> bool {
        let size = event_memory(&event);
        let mut queue = self.lock();
        if queue.ended {
            return false;
        }
        let class = Self::class(&queue, &event);
        if class == Class::Keep {
            if let DriverEvent::TurnCompleted { turn_id, .. } = &event {
                queue.prompted.retain(|turn| turn != turn_id);
            }
            self.end_episode(&mut queue);
            Self::append(&mut queue, Forward::Event(event), size);
            self.after_push(&queue);
            return false;
        }
        if class == Class::OtherTurnEnd
            && let DriverEvent::TurnCompleted { turn_id, .. } = &event
            && queue.dropped_turn.as_ref() == Some(turn_id)
        {
            queue.dropped_turn = None;
            queue.overflow.dropped += 1;
            return false;
        }
        let over =
            queue.bytes + size > self.budget_bytes || queue.items.len() + 1 > self.budget_events;
        if !over {
            // A turn that Codex started alone and that went in: its end
            // always goes in too.
            if let DriverEvent::TurnStarted { turn_id } = &event {
                Self::keep_turn(&mut queue, turn_id.clone());
            }
            Self::append(&mut queue, Forward::Event(event), size);
            self.after_push(&queue);
            return false;
        }
        // The first event over the budget starts an episode and the
        // interrupt of its turn. A turn that Codex started alone and that is
        // dropped in an episode gets its interrupt too (`deliver`).
        let mut interrupt = !queue.overflow.active;
        queue.overflow.active = true;
        queue.overflow.slow = true;
        match (class, event) {
            (Class::TextDelta, DriverEvent::TextDelta { text }) => {
                let cap = self.join_cap();
                let joined_bytes = queue.overflow.joined_bytes;
                let hold_from = queue.hold_from;
                let len = queue.items.len();
                let joinable = hold_from.is_none_or(|start| len > start);
                // The charge is the growth of the capacity of the joined text:
                // `reserve_exact` makes it known before the push.
                let joined = if joinable {
                    match queue.items.back_mut() {
                        Some((
                            Forward::Event(DriverEvent::TextDelta { text: last }),
                            last_size,
                        )) => {
                            let grown = (last.len() + text.len()).saturating_sub(last.capacity());
                            if joined_bytes + grown <= cap {
                                let before = last.capacity();
                                last.reserve_exact(text.len());
                                let grown = last.capacity() - before;
                                last.push_str(&text);
                                *last_size += grown;
                                Some(grown)
                            } else {
                                None
                            }
                        }
                        _ => None,
                    }
                } else {
                    None
                };
                if let Some(grown) = joined {
                    queue.bytes += grown;
                    queue.overflow.joined += 1;
                    queue.overflow.joined_bytes += grown;
                    self.counters.note_queue(queue.bytes, queue.items.len());
                } else {
                    queue.overflow.dropped += 1;
                }
            }
            (Class::Usage, usage) => {
                if queue.overflow.usage.replace(usage).is_some() {
                    queue.overflow.dropped += 1;
                }
            }
            (Class::Compacted, compacted) => {
                if queue.overflow.compacted.replace(compacted).is_some() {
                    queue.overflow.dropped += 1;
                }
            }
            (Class::Fatal, error) => {
                if queue.overflow.fatal.replace(error).is_some() {
                    queue.overflow.dropped += 1;
                }
            }
            (Class::Login, error) => {
                if queue.overflow.login.is_none() {
                    queue.overflow.login = Some(error);
                } else {
                    queue.overflow.dropped += 1;
                }
            }
            (Class::RateLimited, error) => {
                if queue.overflow.rate_limited.is_none() {
                    queue.overflow.rate_limited = Some(error);
                } else {
                    queue.overflow.dropped += 1;
                }
            }
            (Class::OtherTurn, DriverEvent::TurnStarted { turn_id }) => {
                queue.dropped_turn = Some(turn_id);
                queue.overflow.dropped += 1;
                interrupt = true;
            }
            _ => queue.overflow.dropped += 1,
        }
        interrupt
    }

    /// Ends an overflow episode: one counted marker, then the slots.
    fn end_episode(&self, queue: &mut QueueState) {
        if !queue.overflow.active {
            return;
        }
        let overflow = std::mem::take(&mut queue.overflow);
        let cause = match (overflow.slow, overflow.early) {
            (true, true) => {
                "the supervisor read the events too slowly, and Codex sent too many \
                 notifications before the turn/start result"
            }
            (false, true) => "Codex sent too many notifications before the turn/start result",
            _ => "the supervisor read the events too slowly",
        };
        let marker = DriverEvent::Error {
            message: format!(
                "{cause}: {} events were dropped and {} text parts were joined",
                overflow.dropped, overflow.joined
            ),
            kind: ErrorKind::Other,
            recoverable: true,
        };
        let slots = [
            Some(marker),
            overflow.login,
            overflow.rate_limited,
            overflow.fatal,
            overflow.compacted,
            overflow.usage,
        ];
        for event in slots.into_iter().flatten() {
            let size = event_memory(&event);
            Self::append(queue, Forward::Event(event), size);
        }
    }

    fn append(queue: &mut QueueState, item: Forward, size: usize) {
        queue.bytes += size;
        queue.items.push_back((item, size));
    }

    fn after_push(&self, queue: &QueueState) {
        self.counters.note_queue(queue.bytes, queue.items.len());
        if queue.hold_from.is_none_or(|start| start > 0) {
            self.ready.notify_one();
        }
    }

    /// A thread opens: its events wait until [`Self::release_held`].
    fn hold(&self) {
        let mut queue = self.lock();
        if queue.hold_from.is_none() {
            queue.hold_from = Some(queue.items.len());
        }
    }

    /// Puts `ready` in front of the events that waited, and lets the
    /// forwarder pass them.
    fn release_held(&self, ready: DriverEvent, done: oneshot::Sender<()>) {
        let size = event_memory(&ready);
        let mut queue = self.lock();
        if queue.ended {
            return;
        }
        let at = queue.hold_from.take().unwrap_or(queue.items.len());
        queue.bytes += size;
        queue.items.insert(at, (Forward::Event(ready), size));
        queue.items.push_back((Forward::Flush(done), 0));
        self.counters.note_queue(queue.bytes, queue.items.len());
        self.ready.notify_one();
    }

    /// A mark after the items that wait now. The receiver gets its answer when
    /// the forwarder passed each of them to the supervisor, or an error when
    /// the queue ends first. `None` when the queue ended.
    fn flush(&self) -> Option<oneshot::Receiver<()>> {
        let mut queue = self.lock();
        if queue.ended {
            return None;
        }
        let (done, flushed) = oneshot::channel();
        queue.items.push_back((Forward::Flush(done), 0));
        self.after_push(&queue);
        Some(flushed)
    }

    /// Drops the events of a thread that did not open.
    fn discard_held(&self) {
        let mut queue = self.lock();
        let Some(start) = queue.hold_from.take() else {
            return;
        };
        while queue.items.len() > start {
            if let Some((_, size)) = queue.items.pop_back() {
                queue.bytes = queue.bytes.saturating_sub(size);
            }
        }
        queue.overflow = Overflow::default();
        queue.dropped_turn = None;
        if !queue.items.is_empty() {
            self.ready.notify_one();
        }
    }

    /// No more items. With `clear`, the items that wait are dropped too.
    fn end(&self, clear: bool) {
        let mut queue = self.lock();
        queue.ended = true;
        if clear {
            queue.items.clear();
            queue.bytes = queue.in_flight;
        }
        queue.hold_from = None;
        drop(queue);
        self.ready.notify_one();
    }

    fn set_closed(&self) {
        *self.closed.lock().unwrap_or_else(PoisonError::into_inner) = true;
    }
}

/// What a driver holds of its member on the server.
pub(crate) struct MemberHandle {
    pub key: MemberKey,
    forwarder: Option<JoinHandle<()>>,
    queue: Arc<EventQueue>,
}

impl MemberHandle {
    /// No event goes to the supervisor after this returns. It aborts the
    /// forwarder, also one that waits for room in a full channel.
    pub(crate) fn close(&mut self) -> Option<JoinHandle<()>> {
        self.queue.set_closed();
        self.queue.end(true);
        let forwarder = self.forwarder.take()?;
        forwarder.abort();
        Some(forwarder)
    }

    /// M5 (design-m5 18): waits, at most `limit`, until the forwarder ended
    /// after the end of the queue, so that the last event of the member
    /// (`StoppedByApp`, or the `Error` of the member that started a helper
    /// agent) is in the channel of the supervisor before a call returns
    /// its error. The supervisor reads the events while a call is pending,
    /// and the limit only guards against a supervisor that does not read.
    pub(crate) async fn wait_drained(&self, limit: Duration) {
        let mut drained = self.queue.drained.subscribe();
        if tokio::time::timeout(limit, drained.wait_for(|drained| *drained))
            .await
            .is_err()
        {
            tracing::debug!("the last events of a Codex member wait in the queue");
        }
    }
}

/// Moves the events of one member to the event channel of its supervisor.
/// It reserves the capacity first, with no lock held, and then checks
/// `closed` and sends in one step under its lock: no event goes out after
/// [`MemberHandle::close`] returns.
async fn forward(queue: Arc<EventQueue>, events: mpsc::Sender<DriverEvent>) {
    let _drained = DrainedGuard(Arc::clone(&queue));
    let mut open = true;
    loop {
        let item = {
            let mut state = queue.lock();
            let held = state.hold_from == Some(0);
            match state.items.pop_front() {
                Some((item, size)) if !held => {
                    if let Some(start) = state.hold_from.as_mut() {
                        *start -= 1;
                    }
                    state.in_flight = size;
                    Some(item)
                }
                Some(item) => {
                    state.items.push_front(item);
                    None
                }
                None if state.ended => return,
                None => None,
            }
        };
        let Some(item) = item else {
            // `notify_one` keeps a permit: a push after the check wakes it.
            queue.ready.notified().await;
            continue;
        };
        match item {
            Forward::Event(event) => {
                if open {
                    match events.reserve().await {
                        Ok(permit) => {
                            let closed =
                                queue.closed.lock().unwrap_or_else(PoisonError::into_inner);
                            if *closed {
                                return;
                            }
                            permit.send(event);
                        }
                        Err(_) => {
                            open = false;
                            tracing::debug!("the supervisor closed the event channel");
                        }
                    }
                }
            }
            Forward::Flush(done) => {
                let _ = done.send(());
            }
        }
        let mut state = queue.lock();
        state.bytes = state.bytes.saturating_sub(state.in_flight);
        state.in_flight = 0;
    }
}

/// The memory of one queue entry, besides the heap of its event.
const EVENT_ENTRY: usize = std::mem::size_of::<(DriverEvent, usize)>();

/// The memory of one event in the queue: its entry and the heap of its
/// texts and values, at their capacity.
pub fn event_memory(event: &DriverEvent) -> usize {
    EVENT_ENTRY
        + match event {
            DriverEvent::SessionReady { session_id, .. } => session_id.as_str().len(),
            DriverEvent::TurnStarted { turn_id } => turn_id.as_str().len(),
            DriverEvent::TextDelta { text } | DriverEvent::ThinkingDelta { text, .. } => {
                text.capacity()
            }
            DriverEvent::ToolCall { id, name, input } => {
                id.capacity() + name.capacity() + value_memory(input)
            }
            DriverEvent::ToolResult { id, summary, .. } => id.capacity() + summary.capacity(),
            DriverEvent::PermissionRequest(request) => {
                std::mem::size_of::<crate::drivers::PermissionRequest>()
                    + request.id.as_str().len()
                    + request.tool.capacity()
                    + value_memory(&request.input)
                    + request.key.capacity()
                    + request.note.as_ref().map_or(0, String::capacity)
            }
            DriverEvent::PermissionClosed { id } => id.as_str().len(),
            DriverEvent::TurnCompleted {
                turn_id, inputs, ..
            } => {
                turn_id.as_str().len()
                    + inputs.capacity() * std::mem::size_of::<InputId>()
                    + inputs
                        .iter()
                        .map(|input| input.as_str().len())
                        .sum::<usize>()
            }
            DriverEvent::InputsCancelled { inputs } => {
                inputs.capacity() * std::mem::size_of::<InputId>()
                    + inputs
                        .iter()
                        .map(|input| input.as_str().len())
                        .sum::<usize>()
            }
            DriverEvent::Error { message, .. } => message.capacity(),
            DriverEvent::Plan { explanation, steps } => {
                explanation.as_ref().map_or(0, String::capacity)
                    + steps.capacity() * std::mem::size_of::<crate::drivers::PlanStep>()
                    + steps.iter().map(|step| step.step.capacity()).sum::<usize>()
            }
            DriverEvent::SubagentText { parent, text } => parent.capacity() + text.capacity(),
            DriverEvent::Usage { .. }
            | DriverEvent::Compacted { .. }
            | DriverEvent::Exited { .. }
            | DriverEvent::StoppedByApp => 0,
        }
}

/// The memory of a JSON value, as `serde_json` holds it (the costs of the
/// Claude parser, PR #124): [`VALUE_COST`] for each value, the capacity of
/// each string and of each list, [`OBJECT_COST`] for each object, and for
/// each object entry [`ENTRY_COST`] and its key.
pub fn value_memory(value: &Value) -> usize {
    VALUE_COST + heap_memory(value)
}

/// The memory of a value outside the `Value` itself.
fn heap_memory(value: &Value) -> usize {
    match value {
        Value::String(text) => text.capacity(),
        Value::Array(items) => {
            items.capacity() * VALUE_COST + items.iter().map(heap_memory).sum::<usize>()
        }
        Value::Object(members) => {
            OBJECT_COST
                + members
                    .iter()
                    .map(|(key, value)| ENTRY_COST + key.capacity() + value_memory(value))
                    .sum::<usize>()
        }
        _ => 0,
    }
}

/// Cuts `text` to at most `limit` bytes plus [`CUT_MARK`], at a character
/// boundary.
pub fn cut_text(text: String, limit: usize) -> String {
    if text.len() <= limit {
        return text;
    }
    let mut end = limit;
    while !text.is_char_boundary(end) {
        end -= 1;
    }
    let mut cut = String::with_capacity(end + CUT_MARK.len());
    cut.push_str(&text[..end]);
    cut.push_str(CUT_MARK);
    cut
}

/// The room for the cut marks on the path of a cut: at most one mark for
/// each level, and `serde_json` parses at most 128 levels.
const MARK_RESERVE: usize = 128 * (ENTRY_COST + CUT_MARK.len() + 2 * VALUE_COST);

/// Bounds a JSON value to at most `limit` bytes of [`value_memory`]. A string
/// that does not fit is cut with [`CUT_MARK`]. The items and the entries after
/// the budget are replaced by one [`CUT_MARK`]: as the last item of a list,
/// and as a key with the value `true` in an object. An object or a key that
/// does not fit is not kept.
pub fn bound_value(value: Value, limit: usize) -> Value {
    if value_memory(&value) <= limit {
        return value;
    }
    let mut budget = limit.saturating_sub(VALUE_COST + MARK_RESERVE);
    bound(value, &mut budget)
}

/// `budget` is the memory that the value can still take, outside its own
/// `Value`.
fn bound(value: Value, budget: &mut usize) -> Value {
    match value {
        Value::String(text) => {
            if text.len() <= *budget {
                *budget -= text.len();
                // The kept copy has no spare room.
                Value::String(text.as_str().to_owned())
            } else {
                let keep = *budget;
                *budget = 0;
                Value::String(cut_text(text, keep))
            }
        }
        Value::Array(items) => {
            let mut kept = Vec::new();
            for item in items {
                if *budget < VALUE_COST {
                    kept.push(Value::from(CUT_MARK));
                    break;
                }
                *budget -= VALUE_COST;
                kept.push(bound(item, budget));
            }
            kept.shrink_to_fit();
            Value::Array(kept)
        }
        Value::Object(members) => {
            if *budget < OBJECT_COST {
                *budget = 0;
                return Value::from(CUT_MARK);
            }
            *budget -= OBJECT_COST;
            let mut kept = Map::new();
            for (key, item) in members {
                let entry = ENTRY_COST + key.len() + VALUE_COST;
                if *budget < entry {
                    kept.insert(CUT_MARK.to_owned(), Value::Bool(true));
                    break;
                }
                *budget -= entry;
                kept.insert(key.as_str().to_owned(), bound(item, budget));
            }
            Value::Object(kept)
        }
        other => other,
    }
}

/// Cuts the large parts of one event at the driver boundary.
pub fn bound_event(event: DriverEvent) -> DriverEvent {
    match event {
        DriverEvent::ToolCall { id, name, input } => DriverEvent::ToolCall {
            id: cut_text(id, MAX_TEXT_BYTES),
            name: cut_text(name, MAX_TEXT_BYTES),
            input: bound_value(input, MAX_TOOL_INPUT_BYTES),
        },
        DriverEvent::ToolResult { id, ok, summary } => DriverEvent::ToolResult {
            id: cut_text(id, MAX_TEXT_BYTES),
            ok,
            // #490: the parser cut the summary and put its mark. An earlier
            // limit of 8 KiB here cut each result of more than 8 KiB again.
            summary: cut_text(summary, MAX_TOOL_RESULT_BYTES + TOOL_RESULT_MARK_BYTES),
        },
        DriverEvent::Error {
            message,
            kind,
            recoverable,
        } => DriverEvent::Error {
            message: cut_text(message, MAX_TEXT_BYTES),
            kind,
            recoverable,
        },
        DriverEvent::TextDelta { text } => DriverEvent::TextDelta {
            text: cut_text(text, MAX_TOOL_INPUT_BYTES),
        },
        DriverEvent::ThinkingDelta { text, new_part } => DriverEvent::ThinkingDelta {
            text: cut_text(text, MAX_TOOL_INPUT_BYTES),
            new_part,
        },
        other => other,
    }
}

/// One driver on the server.
struct Member {
    queue: Arc<EventQueue>,
    thread: Option<SessionId>,
    parser: ThreadParser,
    /// The thread opens: its events wait in the queue.
    opening: bool,
    /// From the send of `turn/start` to its result. `ThreadParser::has_turn`
    /// is `false` in that window.
    turn_requested: bool,
    /// The turns of the thread that started while a `turn/start` waits for
    /// its result. Their notifications wait here: the result decides if a
    /// turn is the turn of `prompt` (they then go to the parser) or a late
    /// turn (they are dropped, and the turn gets `turn/interrupt`). The late
    /// turns themselves are in `State::late_codex`, by thread.
    early: EarlyTurns,
    /// The Codex ID of the last turn that `turn/start` gave, for an interrupt
    /// of a turn that did not start.
    last_vendor_turn: Option<String>,
    /// The Codex turn that got `turn/interrupt` after an overflow.
    overflow_interrupted: Option<String>,
    /// The same turn, as the supervisor knows it. It ends `Failed`, not
    /// `Interrupted`: the agent did not finish its work, and the supervisor
    /// counts a failed attempt (design 2.2).
    overflow_turn: Option<TurnId>,
    /// The last start status of the bus server of the thread.
    bus_startup: Option<McpStartup>,
    /// The names of the other servers that sent a start status.
    started_servers: Vec<String>,
    /// The open approval requests of the thread, oldest first (M3). An
    /// answered request is not here: a second answer writes nothing.
    approvals: Vec<OpenApproval>,
    /// The reasons of denies that the driver did not send yet (M3).
    steers: Vec<PendingSteer>,
    /// `interrupt` came while the turn of the driver had no `turn/started`.
    /// The `turn/interrupt` goes out at its start (#10: Codex refuses it
    /// before).
    interrupt_at_start: bool,
    /// The Codex turn that got `turn/interrupt` from `interrupt`. A request
    /// of that turn that comes later gets `cancel` at once and is not shown:
    /// the human already asked for the stop (C7 of #271).
    interrupted_turn: Option<String>,
    /// The waiter of `AppServer::compact` (M3).
    compaction_done: Option<oneshot::Sender<CompactionEnd>>,
    /// `Shared::login_stale` of the process. `None` only in the unit tests
    /// that make a member with no process.
    login_stale: Option<Arc<AtomicBool>>,
    /// The driver runs on the API-key route (#371). Each new parser of the
    /// member gets it (`reset_thread`).
    key_route: bool,
}

/// An approval request of the server that waits for its answer (M3).
struct OpenApproval {
    /// The JSON-RPC `id` of the request, for the answer.
    rpc_id: Value,
    /// `PermissionRequest.id`: the thread and the `id`.
    permission: PermissionId,
    /// The turn of the request, as the supervisor knows it.
    turn: TurnId,
    /// The Codex turn of the request.
    vendor_turn: String,
    item: String,
}

/// The reason of a deny. It goes to the agent with `turn/steer` when Codex
/// closed the request (`serverRequest/resolved`) or ended its item. An
/// interrupt or the end of the turn drops it (a stop cancels each steered
/// message that has not started).
struct PendingSteer {
    rpc_id: Value,
    item: String,
    vendor_turn: String,
    text: String,
}

/// The text of a JSON-RPC `id` for a `PermissionId`.
fn id_text(id: &Value) -> String {
    id.as_str().map_or_else(|| id.to_string(), str::to_owned)
}

impl Member {
    fn new(queue: Arc<EventQueue>) -> Self {
        Self {
            queue,
            thread: None,
            parser: ThreadParser::new(),
            opening: false,
            turn_requested: false,
            early: EarlyTurns::default(),
            last_vendor_turn: None,
            overflow_interrupted: None,
            overflow_turn: None,
            bus_startup: None,
            started_servers: Vec::new(),
            approvals: Vec::new(),
            steers: Vec::new(),
            interrupt_at_start: false,
            interrupted_turn: None,
            compaction_done: None,
            login_stale: None,
            key_route: false,
        }
    }

    /// Sets the route of the driver, for this parser and each later one.
    fn set_key_route(&mut self, key_route: bool) {
        self.key_route = key_route;
        self.parser.set_key_route(key_route);
    }

    /// Forgets the thread, its events that wait, its turn and its parser.
    fn reset_thread(&mut self) {
        self.queue.discard_held();
        self.thread = None;
        self.opening = false;
        self.parser = ThreadParser::new();
        // #371: the route of the driver stays with the member.
        self.parser.set_key_route(self.key_route);
        self.turn_requested = false;
        self.early = EarlyTurns::default();
        self.last_vendor_turn = None;
        self.overflow_interrupted = None;
        self.overflow_turn = None;
        self.bus_startup = None;
        self.started_servers.clear();
        self.approvals.clear();
        self.steers.clear();
        self.interrupt_at_start = false;
        self.interrupted_turn = None;
        self.compaction_done = None;
    }

    /// Closes the open approval requests of the turn `turn` (each one when
    /// `None`) with no answer: `PermissionClosed` for each (design-m3 5.1).
    fn close_approvals(&mut self, turn: Option<&TurnId>) {
        let (closed, open): (Vec<OpenApproval>, Vec<OpenApproval>) =
            std::mem::take(&mut self.approvals)
                .into_iter()
                .partition(|approval| turn.is_none_or(|turn| approval.turn == *turn));
        self.approvals = open;
        for approval in closed {
            self.queue.push(DriverEvent::PermissionClosed {
                id: approval.permission,
            });
        }
    }

    /// Codex closed the request `id` (`serverRequest/resolved`): a request
    /// with no answer gets `PermissionClosed`. Returns the reason of a deny
    /// of that request to send now.
    fn request_resolved(&mut self, id: &Value) -> Option<PendingSteer> {
        if let Some(index) = self
            .approvals
            .iter()
            .position(|approval| approval.rpc_id == *id)
        {
            let approval = self.approvals.remove(index);
            tracing::debug!("Codex closed an approval request with no answer");
            self.queue.push(DriverEvent::PermissionClosed {
                id: approval.permission,
            });
        }
        let index = self.steers.iter().position(|steer| steer.rpc_id == *id)?;
        Some(self.steers.remove(index))
    }

    /// The reason of a deny whose item ended (`item/completed`), when
    /// `serverRequest/resolved` did not come first.
    fn steer_of_item(&mut self, item: &str) -> Option<PendingSteer> {
        let index = self.steers.iter().position(|steer| steer.item == item)?;
        Some(self.steers.remove(index))
    }

    /// Delivers one event. Returns the Codex turn to interrupt when this
    /// event starts an overflow episode. The end of a turn, and the exit,
    /// close the open approval requests of the turn first.
    fn deliver(&mut self, event: DriverEvent) -> Option<(SessionId, String)> {
        if let DriverEvent::Error { kind, .. } = &event
            && kind.is_credential()
            && let Some(stale) = &self.login_stale
        {
            // `docs/design-m4.md`, section 6.3, "The login comes back": the
            // account is the same for each thread of the process, and the
            // process can keep the login that it read at its start (L5.4 is
            // not tested). The factory gives this process to no new driver.
            stale.store(true, Ordering::SeqCst);
        }
        match &event {
            DriverEvent::TurnCompleted { turn_id, .. } => {
                let turn = turn_id.clone();
                self.close_approvals(Some(&turn));
                self.steers.clear();
                self.interrupt_at_start = false;
                self.interrupted_turn = None;
            }
            DriverEvent::Exited { .. } | DriverEvent::StoppedByApp => {
                self.close_approvals(None);
                self.steers.clear();
                self.interrupted_turn = None;
            }
            _ => {}
        }
        let event = match event {
            DriverEvent::TurnCompleted {
                turn_id,
                stop,
                inputs,
            } if self.overflow_turn.as_ref() == Some(&turn_id) => {
                self.overflow_turn = None;
                // An overflow interrupt is not an interrupt of the user: the
                // deliveries of the turn go back with a counted attempt.
                let stop = match stop {
                    StopReason::Interrupted => StopReason::Failed,
                    other => other,
                };
                DriverEvent::TurnCompleted {
                    turn_id,
                    stop,
                    inputs,
                }
            }
            other => other,
        };
        if !self.queue.push(bound_event(event)) {
            return None;
        }
        tracing::debug!("a Codex member queue is over its budget");
        self.overflow_interrupt()
    }

    /// `count` notifications of the turn of `prompt` were dropped in the
    /// early buffer. They start an overflow episode, as a drop of the queue
    /// does. Returns the Codex turn to interrupt.
    fn lost(&mut self, count: u64) -> Option<(SessionId, String)> {
        if !self.queue.lost(count) {
            return None;
        }
        tracing::debug!(
            count,
            "the early buffer of a Codex member dropped notifications of the turn of prompt"
        );
        self.overflow_interrupt()
    }

    /// The first overflow of the active turn: it gets `turn/interrupt`, and
    /// it ends `Failed`.
    fn overflow_interrupt(&mut self) -> Option<(SessionId, String)> {
        let vendor = self.parser.active_vendor_turn()?.to_owned();
        if self.overflow_interrupted.as_deref() == Some(vendor.as_str()) {
            return None;
        }
        self.overflow_interrupted = Some(vendor.clone());
        self.overflow_turn = self.parser.active_turn().cloned();
        Some((self.thread.clone()?, vendor))
    }

    /// `true`: a turn of the driver did not end. A second `turn/start` would
    /// steer it (#10). `State::has_turn` adds the late turns of the thread.
    fn has_turn(&self) -> bool {
        self.turn_requested || !self.early.is_empty() || self.parser.has_turn()
    }

    /// M4: the Codex turn that a steered input can go into now, else
    /// `NotSteerable` (`docs/design-m4.md`, section 7.2). Only the active turn
    /// of a `turn/start` of this driver takes a steer: not a turn that waits
    /// for its `turn/started`, a turn that Codex started alone, a turn that
    /// ends (an interrupt went out), and never a late or a stale turn (they
    /// are not the active turn of the parser). A compaction of the driver
    /// has no active turn: its turn is not a turn of the parser.
    fn steerable_turn(&self) -> Result<String, DriverError> {
        if self.opening || self.thread.is_none() {
            return Err(DriverError::NotSteerable("no running turn"));
        }
        let Some(vendor) = self.parser.active_vendor_turn() else {
            return Err(DriverError::NotSteerable("no running turn"));
        };
        if self.parser.active_turn_has_no_input() {
            return Err(DriverError::NotSteerable(
                "a turn that the CLI started by itself",
            ));
        }
        if self.interrupted_turn.as_deref() == Some(vendor)
            || self.overflow_interrupted.as_deref() == Some(vendor)
        {
            return Err(DriverError::NotSteerable("the turn is ending"));
        }
        Ok(vendor.to_owned())
    }

    /// When the turn of the thread is a turn that Codex started alone: a mark
    /// after its `TurnStarted` in the queue, so that `prompt` can return
    /// `TurnRunning` only after the supervisor has that event (design 2.2,
    /// issue #200). The supervisor then keeps the driver. Each other turn
    /// gives `None`: the supervisor already knows a turn of its own prompt,
    /// and a late or stale turn sends no event.
    fn flush_turn_of_codex(&self) -> Option<oneshot::Receiver<()>> {
        if self.turn_requested || !self.parser.active_turn_has_no_input() {
            return None;
        }
        self.queue.flush()
    }

    /// A Codex turn that the driver knows: the active turn of the parser, the
    /// turn of the last `turn/start` result, or a stale turn of the parser.
    /// Its `turn/started` goes to the parser.
    fn knows_turn(&self, vendor: &str) -> bool {
        self.parser.active_vendor_turn() == Some(vendor)
            || self.last_vendor_turn.as_deref() == Some(vendor)
            || self
                .parser
                .stale_turns()
                .iter()
                .any(|turn| turn.vendor == vendor)
    }

    /// Rule 3 of `ThreadParser`: the stale turns to send `turn/interrupt`
    /// for now.
    fn take_interrupts(&mut self) -> Vec<(SessionId, String)> {
        let vendors = self.parser.take_interrupts();
        let Some(thread) = &self.thread else {
            return Vec::new();
        };
        vendors
            .into_iter()
            .map(|vendor| (thread.clone(), vendor))
            .collect()
    }

    /// A start status of a server of the thread (#9). Returns `true` for a
    /// status of the bus.
    fn note_server(&mut self, params: &Value) -> bool {
        let startup = match protocol::mcp_startup(params) {
            Ok(startup) => startup,
            Err(error) => {
                tracing::debug!(%error, "a start status that the driver cannot read");
                return false;
            }
        };
        if startup.name == SERVER_NAME {
            self.bus_startup = Some(startup);
            return true;
        }
        let name = short(&startup.name).to_owned();
        if !self.started_servers.contains(&name) && self.started_servers.len() < MAX_STARTED_SERVERS
        {
            self.started_servers.push(name);
        }
        false
    }

    /// Rule 2 of `ThreadParser`: after a parser error that blocks the thread,
    /// end the turn from outside. The caller then does rule 3.
    fn on_parse_error(&mut self, method: &str, error: &ProtocolError) -> Vec<(SessionId, String)> {
        tracing::debug!(
            method = short(method),
            %error,
            "a Codex notification that the parser cannot read"
        );
        let mut interrupts = Vec::new();
        if !self.parser.is_blocked() {
            return interrupts;
        }
        let events = self.parser.fail_active_turn();
        if events.is_empty() {
            return interrupts;
        }
        interrupts.extend(self.deliver(DriverEvent::Error {
            message: "Codex sent a turn message that the driver cannot read; the turn ends".into(),
            kind: ErrorKind::Other,
            recoverable: false,
        }));
        for event in events {
            interrupts.extend(self.deliver(event));
        }
        interrupts
    }
}

/// What the client waits for.
enum PendingKind {
    Call,
    /// `turn/interrupt` of a Codex turn. When it fails, the parser of the
    /// thread forgets that turn if it is a stale turn (rule 3 of
    /// `ThreadParser`).
    Interrupt {
        thread: SessionId,
        vendor: String,
    },
    /// `thread/start` (`start: true`) or `thread/resume`: a result binds the
    /// thread to the member before the reader reads the next line.
    Open {
        member: MemberKey,
        start: bool,
    },
    /// `turn/start`: the parser of the member reads the result.
    Turn {
        member: MemberKey,
        thread: SessionId,
        input: InputId,
    },
    /// `thread/unsubscribe` (#205). While it is open, `unload_thread` of the
    /// same thread waits: an answer that comes after a new `thread/resume`
    /// would end the subscription of the new driver.
    Unsubscribe {
        thread: SessionId,
    },
    /// `turn/steer` of a steered input (M4). An error answer gives
    /// `InputsCancelled` for the input, when it still waits for its item in
    /// the active turn of the member on that thread.
    Steer {
        member: MemberKey,
        thread: SessionId,
        /// The Codex turn of the steer. A late error answer cancels the
        /// input only in that turn, never a later steer with the same ID.
        vendor: String,
        input: InputId,
    },
}

/// A good answer.
enum Answer {
    Value(Value),
    Turn(TurnId),
}

/// A failed answer.
enum Failure {
    Rpc(RpcError),
    Exited(Option<i32>),
    Protocol(String),
}

struct Pending {
    kind: PendingKind,
    reply: oneshot::Sender<Result<Answer, Failure>>,
}

/// A `turn/start` whose call ended before its result: a time limit, or a
/// dropped call. Its turn is not a turn of the parser: it gets
/// `turn/interrupt`, in each order of its `turn/started` and its result.
struct LateTurn {
    thread: SessionId,
    since: Instant,
    /// The Codex turn that started on the thread after the call ended, or
    /// that waited in `Member::early`. It is a late turn.
    started: Option<String>,
}

/// A late Codex turn: the turn of a `turn/start` whose call ended before its
/// result. It is never a turn of a parser. The process keeps it by thread,
/// for the life of a late record, so that each driver that holds the thread
/// drops its events: also a new driver that resumed the thread after the
/// old driver was dropped (the Retry path of the supervisor).
struct LateCodexTurn {
    thread: SessionId,
    vendor: String,
    /// Until when the thread keeps the `TurnRunning` guard: the request limit
    /// after the turn became late (Codex ends an interrupted turn at once).
    /// Its `turn/completed` ends the guard.
    guard_until: Option<Instant>,
    /// Until when its events are dropped: the life of a late record.
    drop_until: Instant,
    /// A stale turn of a driver that left (`State::leave_member`), not the
    /// turn of a late `turn/start`. It started, or it is an orphan, so a
    /// failed `turn/interrupt` means that Codex ended it.
    left_stale: bool,
}

/// The two lives of a late `turn/start`: the `TurnRunning` guard of its
/// thread (the request limit), and its record, which knows the late turn
/// when it starts (ten times the request limit: Codex under load can answer
/// late).
#[derive(Debug, Clone, Copy)]
struct LateLimits {
    guard: Duration,
    record: Duration,
}

/// The notifications of one turn that started while a `turn/start` waits.
struct EarlyTurn {
    vendor: String,
    notes: Vec<(String, Value)>,
    bytes: usize,
    ended: bool,
    /// The notifications dropped over the bound.
    lost: u64,
    /// The index in `notes` where the first one was dropped.
    lost_at: Option<usize>,
}

/// The turns that started while a `turn/start` waits for its result, with
/// one bound for all of them.
#[derive(Default)]
struct EarlyTurns {
    turns: Vec<EarlyTurn>,
    notes: usize,
    bytes: usize,
}

impl EarlyTurns {
    fn is_empty(&self) -> bool {
        self.turns.is_empty()
    }

    fn position(&self, vendor: &str) -> Option<usize> {
        self.turns.iter().position(|turn| turn.vendor == vendor)
    }

    /// `true` when a notification of `size` bytes does not fit in the bound.
    fn full(&self, size: usize) -> bool {
        self.notes >= MAX_EARLY_TURN_NOTES || self.bytes + size > MAX_EARLY_TURN_BYTES
    }

    /// The copy of a `turn/started` or `turn/completed` that the buffer
    /// keeps: the notification itself, or over the bound a small copy.
    fn kept_copy(&self, method: &str, params: &Value) -> Value {
        if self.full(note_memory(method, params)) {
            small_turn_note(params)
        } else {
            params.clone()
        }
    }

    /// A new turn, with its `turn/started`. `false` when the buffer has
    /// [`MAX_EARLY_TURNS`] turns.
    fn start(&mut self, vendor: &str, params: &Value) -> bool {
        if self.turns.len() >= MAX_EARLY_TURNS {
            return false;
        }
        const METHOD: &str = "turn/started";
        let kept = self.kept_copy(METHOD, params);
        let size = note_memory(METHOD, &kept);
        self.notes += 1;
        self.bytes += size;
        self.turns.push(EarlyTurn {
            vendor: vendor.to_owned(),
            notes: vec![(METHOD.to_owned(), kept)],
            bytes: size,
            ended: false,
            lost: 0,
            lost_at: None,
        });
        true
    }

    /// Keeps one notification of the turn at `index` under the bound. The
    /// turn keeps its first `turn/started` (from `start`) and its first
    /// `turn/completed` over the bound (as a small copy), and nothing after
    /// its end. Each other notification over the bound is counted as lost.
    fn keep(&mut self, index: usize, method: &str, params: &Value) {
        if method == "turn/started" || self.turns.get(index).is_none_or(|turn| turn.ended) {
            return;
        }
        let full = self.full(note_memory(method, params));
        let kept = if method == "turn/completed" {
            self.kept_copy(method, params)
        } else {
            Value::Null
        };
        let Some(turn) = self.turns.get_mut(index) else {
            return;
        };
        let kept = if method == "turn/completed" {
            turn.ended = true;
            kept
        } else if full {
            turn.lost += 1;
            turn.lost_at.get_or_insert(turn.notes.len());
            return;
        } else {
            params.clone()
        };
        let size = note_memory(method, &kept);
        turn.bytes += size;
        turn.notes.push((method.to_owned(), kept));
        self.notes += 1;
        self.bytes += size;
    }

    /// Removes the turn `vendor`.
    fn take(&mut self, vendor: &str) -> Option<EarlyTurn> {
        let turn = self.turns.remove(self.position(vendor)?);
        self.notes = self.notes.saturating_sub(turn.notes.len());
        self.bytes = self.bytes.saturating_sub(turn.bytes);
        Some(turn)
    }

    /// Removes each turn, in the order of their start.
    fn take_all(&mut self) -> Vec<EarlyTurn> {
        std::mem::take(self).turns
    }
}

/// The memory of one kept notification of the early buffer: its method name
/// (the `String` of the entry) and its value.
fn note_memory(method: &str, params: &Value) -> usize {
    method.len() + value_memory(params)
}

/// A small copy of a `turn/started` or `turn/completed`: the thread, the turn
/// ID, its status, and its error value cut to [`SMALL_ERROR_BYTES`]. The
/// parser reads only these members of the two notifications.
fn small_turn_note(params: &Value) -> Value {
    let turn = params.get("turn");
    let member = |name: &str| turn.and_then(|turn| turn.get(name)).cloned();
    let copy = json!({
        "threadId": params.get("threadId").cloned().unwrap_or(Value::Null),
        "turn": {
            "id": member("id").unwrap_or(Value::Null),
            "items": [],
            "status": member("status").unwrap_or(Value::Null),
            "error": small_turn_error(member("error")),
        },
    });
    bound_value(copy, SMALL_NOTE_BYTES)
}

/// The error value of a small copy, at most [`SMALL_ERROR_BYTES`]. Of an
/// object, only the two members that the parser reads, each with its own
/// part of the bound: `codexErrorInfo` gives the kind of the error (for
/// example `LoginNeeded`), and a long `message` must not push it out. The
/// copy does not depend on the order of the keys.
fn small_turn_error(error: Option<Value>) -> Value {
    match error {
        Some(Value::Object(mut error)) => {
            let mut take = |name: &str, limit: usize| {
                error
                    .remove(name)
                    .map_or(Value::Null, |value| bound_value(value, limit))
            };
            let info = take("codexErrorInfo", SMALL_ERROR_BYTES / 4);
            let message = take("message", SMALL_ERROR_BYTES / 2);
            json!({ "codexErrorInfo": info, "message": message })
        }
        Some(other) => bound_value(other, SMALL_ERROR_BYTES),
        None => Value::Null,
    }
}

/// The time now, in unix milliseconds. A clock before 1970 gives 0.
fn now_millis() -> UnixMillis {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .ok()
        .and_then(|since| UnixMillis::try_from(since.as_millis()).ok())
        .unwrap_or(0)
}

/// The Codex turn of a notification: `turnId`, or `turn.id`.
fn turn_of(params: &Value) -> Option<&str> {
    params.get("turnId").and_then(Value::as_str).or_else(|| {
        params
            .get("turn")
            .and_then(|turn| turn.get("id"))
            .and_then(Value::as_str)
    })
}

/// `true` when a turn ID or an item ID of the notification is longer than
/// [`MAX_ID_BYTES`].
fn has_long_id(params: &Value) -> bool {
    let long = |value: Option<&Value>| {
        value
            .and_then(Value::as_str)
            .is_some_and(|id| id.len() > MAX_ID_BYTES)
    };
    long(params.get("turnId"))
        || long(params.get("itemId"))
        || long(params.get("turn").and_then(|turn| turn.get("id")))
        || long(params.get("item").and_then(|item| item.get("id")))
}

/// The Codex turn of a `turn/start` result, when its ID is not too long.
fn result_turn(result: &Result<Value, RpcError>) -> Option<String> {
    result
        .as_ref()
        .ok()?
        .get("turn")?
        .get("id")?
        .as_str()
        .filter(|id| id.len() <= MAX_ID_BYTES)
        .map(str::to_owned)
}

/// One start status of a thread with no member yet.
struct Early {
    thread: SessionId,
    method: String,
    params: Value,
}

struct State {
    pending: PendingRequests<Pending>,
    members: HashMap<MemberKey, Member>,
    threads: HashMap<SessionId, MemberKey>,
    next_member: MemberKey,
    exit: Option<ExitInfo>,
    /// The open `thread/start` requests.
    open_starts: usize,
    /// The start statuses of threads with no member, while a start is open.
    early: VecDeque<Early>,
    /// The Codex turns that wait for `turn/started` to get `turn/interrupt`
    /// and that no parser keeps: the stale turns of drivers that left (rule
    /// 6 of `ThreadParser`), the turns of `turn/start` results that came
    /// after their driver left, and late turns.
    orphans: Vec<(SessionId, String)>,
    /// The `turn/interrupt` requests to send after the lock is free.
    interrupts: Vec<(SessionId, String)>,
    /// The `turn/start` requests whose call ended before their result, by
    /// request ID. Each one stays at most the record life of `late`.
    late_turns: HashMap<u64, LateTurn>,
    /// The late Codex turns, by thread, for the life of a late record. The
    /// stale turns of drivers that left are here too.
    late_codex: Vec<LateCodexTurn>,
    /// A guard of `start_turn` can have ended: a late result came, a late
    /// turn ended, or a parser forgot a stale turn. `start_turn` waits for
    /// this.
    guard_changed: bool,
    late: LateLimits,
    /// A start status of a bus came.
    bus_status: bool,
    /// The threads that no driver holds and that get `thread/unsubscribe`
    /// when no orphan turn and no late `turn/start` of the thread waits for
    /// its events, at the latest after the life of a late record (#205).
    deferred_unsubscribes: Vec<(SessionId, Instant)>,
    /// The `thread/unsubscribe` requests to send after the lock is free.
    unsubscribes: Vec<SessionId>,
    /// The reset time of the full rate-limit window of the last
    /// `account/rateLimits/updated` (#217). The account is the same for each
    /// thread of the process. `route` gives it to each `RateLimited` error
    /// with no reset time, when it is still in the future.
    rate_reset: Option<UnixMillis>,
    /// The `turn/steer` requests (the reason of a deny) to send after the
    /// lock is free: thread, Codex turn, text (M3).
    steers: Vec<(SessionId, String, String)>,
    /// The approval requests that get `cancel` after the lock is free: the
    /// requests of a driver that left (M3).
    cancels: Vec<Value>,
    /// M5 (design-m5 18): the stop of the app began at a helper item.
    /// From then on the reader routes no notification.
    app_stop: Option<AppStop>,
}

/// M5: a stop of the app (design-m5 18).
#[derive(Debug, Clone, Copy)]
struct AppStop {
    /// The member whose thread had the helper item. `None`: a thread
    /// that no driver holds (a late turn, or a helper thread). Then each
    /// member gets `StoppedByApp`.
    cause: Option<MemberKey>,
}

impl State {
    fn new(late_limit: Duration) -> Self {
        Self {
            pending: PendingRequests::new(),
            members: HashMap::new(),
            threads: HashMap::new(),
            next_member: 1,
            exit: None,
            open_starts: 0,
            early: VecDeque::new(),
            orphans: Vec::new(),
            interrupts: Vec::new(),
            late_turns: HashMap::new(),
            late_codex: Vec::new(),
            guard_changed: false,
            late: LateLimits {
                guard: late_limit,
                record: late_limit * 10,
            },
            bus_status: false,
            deferred_unsubscribes: Vec::new(),
            unsubscribes: Vec::new(),
            rate_reset: None,
            steers: Vec::new(),
            cancels: Vec::new(),
            app_stop: None,
        }
    }

    /// M5 (design-m5 18): a helper item came in `thread`. Collects
    /// `turn/interrupt` for the turn of the item, sends the `Error` of the
    /// member of the thread, and ends its queue. Returns `false` when a stop
    /// of the app already began: one process has at most one.
    fn begin_app_stop(&mut self, thread: Option<SessionId>, vendor: Option<&str>) -> bool {
        if self.app_stop.is_some() {
            return false;
        }
        let cause = thread
            .as_ref()
            .and_then(|thread| self.threads.get(thread).copied());
        self.app_stop = Some(AppStop { cause });
        if let (Some(thread), Some(vendor)) = (thread, vendor)
            && vendor.len() <= MAX_ID_BYTES
        {
            self.interrupts.push((thread, vendor.to_owned()));
        }
        if let Some(member) = cause.and_then(|key| self.members.get_mut(&key)) {
            // The open requests of the member close with the error, as at
            // `Exited`. The error is the last event of the member.
            member.close_approvals(None);
            member.steers.clear();
            member.queue.push(DriverEvent::Error {
                message: HELPER_AGENT_STARTED_TEXT.into(),
                kind: ErrorKind::HelperAgentStarted,
                recoverable: false,
            });
            member.queue.end(false);
        }
        true
    }

    fn exit_error(&self) -> DriverError {
        DriverError::Exited {
            code: self.exit.and_then(|exit| exit.code),
        }
    }

    /// Keeps a `turn/start` whose call ended before its result. Its thread
    /// keeps the `TurnRunning` guard until the result, or until the request
    /// limit.
    ///
    /// The turns that started while the call waited (in `Member::early`) are
    /// late turns: each one that did not end gets `turn/interrupt` now, and
    /// their events are dropped.
    fn add_late_turn(&mut self, id: u64, key: MemberKey, thread: SessionId) {
        let now = Instant::now();
        let limits = self.late;
        let mut buffered = Vec::new();
        if let Some(member) = self.members.get_mut(&key) {
            member.turn_requested = false;
            if member.thread.as_ref() == Some(&thread) {
                buffered = member.early.take_all();
            }
        }
        let mut started = None;
        for early in buffered {
            if !early.ended {
                self.interrupts.push((thread.clone(), early.vendor.clone()));
            }
            self.mark_late(&thread, early.vendor.clone(), early.ended);
            started = Some(early.vendor);
        }
        self.late_turns
            .retain(|_, late| now.duration_since(late.since) < limits.record);
        if self.late_turns.len() >= MAX_LATE_TURNS {
            return;
        }
        self.late_turns.insert(
            id,
            LateTurn {
                thread,
                since: now,
                started,
            },
        );
    }

    /// Keeps `vendor` as a late Codex turn of `thread`. An `ended` turn keeps
    /// no `TurnRunning` guard.
    fn mark_late(&mut self, thread: &SessionId, vendor: String, ended: bool) {
        let now = Instant::now();
        if let Some(known) = self
            .late_codex
            .iter_mut()
            .find(|late| late.thread == *thread && late.vendor == vendor)
        {
            if ended {
                known.guard_until = None;
            }
            return;
        }
        self.late_codex.retain(|late| now < late.drop_until);
        if self.late_codex.len() >= MAX_LATE_CODEX_TURNS {
            self.late_codex.remove(0);
        }
        self.late_codex.push(LateCodexTurn {
            thread: thread.clone(),
            vendor,
            guard_until: (!ended).then(|| now + self.late.guard),
            drop_until: now + self.late.record,
            left_stale: false,
        });
    }

    /// Keeps a stale turn of a driver that left as a late Codex turn of
    /// `thread` (issue #181). A new driver that resumes the thread then
    /// waits for its end, as for a late turn, and does not steer it (#10).
    /// No driver gets its events. A known late turn stays as it is.
    fn mark_left_stale(&mut self, thread: &SessionId, vendor: String) {
        let known = self
            .late_codex
            .iter()
            .any(|late| late.thread == *thread && late.vendor == vendor);
        self.mark_late(thread, vendor.clone(), false);
        if known {
            return;
        }
        if let Some(late) = self
            .late_codex
            .iter_mut()
            .find(|late| late.thread == *thread && late.vendor == vendor)
        {
            late.left_stale = true;
        }
    }

    /// `true` when `vendor` is a late Codex turn of `thread`.
    fn is_late(&self, thread: &SessionId, vendor: &str) -> bool {
        let now = Instant::now();
        self.late_codex
            .iter()
            .any(|late| late.thread == *thread && late.vendor == vendor && now < late.drop_until)
    }

    /// A notification of a late Codex turn: it reaches no driver. Its
    /// `turn/completed` ends the `TurnRunning` guard of the thread. Returns
    /// `true` when the notification is of a late turn.
    fn drop_late(&mut self, thread: &SessionId, method: &str, params: &Value) -> bool {
        if self.late_codex.is_empty() {
            return false;
        }
        let Some(vendor) = turn_of(params) else {
            return false;
        };
        let now = Instant::now();
        let Some(late) = self
            .late_codex
            .iter_mut()
            .find(|late| late.thread == *thread && late.vendor == vendor && now < late.drop_until)
        else {
            return false;
        };
        if method == "turn/completed" {
            late.guard_until = None;
            self.guard_changed = true;
        }
        true
    }

    /// Until when the late guard of `thread` holds: a late `turn/start` with
    /// no result, or a late turn that did not end, each at most the request
    /// limit. A record whose turn is known, late and ended holds no guard.
    /// `None` when no guard holds. A `turn/start` now would steer the late
    /// turn (#10).
    fn late_guard(&mut self, thread: &SessionId) -> Option<Instant> {
        let now = Instant::now();
        let guard = self.late.guard;
        self.late_codex.retain(|late| now < late.drop_until);
        let ended = |vendor: &str| {
            self.late_codex.iter().any(|late| {
                late.thread == *thread && late.vendor == vendor && late.guard_until.is_none()
            })
        };
        let records = self
            .late_turns
            .values()
            .filter(|late| late.thread == *thread)
            .filter(|late| !late.started.as_deref().is_some_and(ended))
            .map(|late| late.since + guard);
        let turns = self
            .late_codex
            .iter()
            .filter(|late| late.thread == *thread)
            .filter_map(|late| late.guard_until);
        records.chain(turns).filter(|until| now < *until).max()
    }

    /// `true`: a turn of the driver `key` did not end, or the late guard of
    /// its thread holds. (`AppServer::claim_turn` checks the two parts one
    /// by one.)
    #[cfg(test)]
    fn has_turn(&mut self, key: MemberKey) -> bool {
        let Some(member) = self.members.get(&key) else {
            return false;
        };
        if member.has_turn() {
            return true;
        }
        let Some(thread) = member.thread.clone() else {
            return false;
        };
        self.late_guard(&thread).is_some()
    }

    /// The open late record of `thread`: a late `turn/start` with no result
    /// and no turn yet.
    fn open_late(&self, thread: &SessionId) -> Option<u64> {
        let record = self.late.record;
        let now = Instant::now();
        self.late_turns
            .iter()
            .find(|(_, late)| {
                late.thread == *thread
                    && late.started.is_none()
                    && now.duration_since(late.since) < record
            })
            .map(|(id, _)| *id)
    }

    /// A `turn/started` of a thread with a late `turn/start` whose result did
    /// not come: when the driver of the thread does not know that turn, it is
    /// the late turn. It gets `turn/interrupt` now. Returns `true` when the
    /// notification is of such a turn.
    fn late_started(&mut self, key: Option<MemberKey>, thread: &SessionId, vendor: &str) -> bool {
        let Some(id) = self.open_late(thread) else {
            return false;
        };
        if let Some(key) = key
            && let Some(member) = self.members.get(&key)
            && member.knows_turn(vendor)
        {
            return false;
        }
        if let Some(late) = self.late_turns.get_mut(&id) {
            late.started = Some(vendor.to_owned());
        }
        self.mark_late(thread, vendor.to_owned(), false);
        self.interrupts.push((thread.clone(), vendor.to_owned()));
        true
    }

    /// Marks the open late record of a thread with a turn that ended before
    /// the driver knew it. Returns `true` when a record was open.
    fn claim_late(&mut self, thread: &SessionId, vendor: &str) -> bool {
        let Some(id) = self.open_late(thread) else {
            return false;
        };
        if let Some(late) = self.late_turns.get_mut(&id) {
            late.started = Some(vendor.to_owned());
        }
        self.mark_late(thread, vendor.to_owned(), true);
        true
    }

    /// The result of a late `turn/start`. Its turn is a late turn: it gets
    /// `turn/interrupt`, and no driver gets its events.
    ///
    /// In each order: when its turn already started (it waited in
    /// `Member::early`, or `late_started` saw it), it got its interrupt. When
    /// it waits in the early buffer of the driver that holds the thread now,
    /// it leaves the buffer and gets its interrupt now. Else the turn gets
    /// `turn/interrupt` now (Codex refuses it before `turn/started`, #10) and
    /// again at its `turn/started` (an orphan). The one exception: a later
    /// `turn/start` of the driver that holds the thread steered the turn (its
    /// result named it first). Then it is the turn of that `prompt`, and it
    /// runs on. A turn that the parser took as a turn that Codex started
    /// alone gets its interrupt, and its end reaches the parser. A stale turn
    /// of the parser stays with the parser.
    fn late_result(&mut self, late: LateTurn, result: Result<Value, RpcError>) {
        self.guard_changed = true;
        let Some(vendor) = result_turn(&result) else {
            return;
        };
        if late.started.as_deref() == Some(vendor.as_str()) {
            return;
        }
        let holder = self.threads.get(&late.thread).copied();
        if let Some(member) = holder.and_then(|key| self.members.get_mut(&key)) {
            // The late `turn/start` steered a stale turn of the parser (also
            // the turn of the last `turn/start` result, ended by force). The
            // parser keeps it, so that its end reaches the parser (issue
            // #181). A stale turn that started gets `turn/interrupt` again:
            // Codex runs it with the input. A stale turn that did not start
            // gets it at its `turn/started` (rule 3 of `ThreadParser`).
            if let Some(stale) = member
                .parser
                .stale_turns()
                .into_iter()
                .find(|turn| turn.vendor == vendor)
            {
                if stale.started {
                    self.interrupts.push((late.thread, vendor));
                }
                return;
            }
            // A later `turn/start` steered the turn, and its result named it.
            if member.last_vendor_turn.as_deref() == Some(vendor.as_str()) {
                return;
            }
            // The parser took the turn as a turn that Codex started alone
            // (another turn took the late record). It gets its interrupt, and
            // its end reaches the parser, so that its turn ends.
            if member.parser.active_vendor_turn() == Some(vendor.as_str()) {
                self.interrupts.push((late.thread, vendor));
                return;
            }
            if let Some(early) = member.early.take(&vendor) {
                if !early.ended {
                    self.interrupts.push((late.thread.clone(), vendor.clone()));
                }
                self.mark_late(&late.thread, vendor, early.ended);
                return;
            }
        }
        self.mark_late(&late.thread, vendor.clone(), false);
        self.interrupts.push((late.thread.clone(), vendor.clone()));
        self.add_orphan(late.thread, vendor);
    }

    fn open_pending(&mut self, pending: Pending) -> u64 {
        if matches!(pending.kind, PendingKind::Open { start: true, .. }) {
            self.open_starts += 1;
        }
        self.pending.open(pending)
    }

    fn close_pending(&mut self, id: u64) -> Option<Pending> {
        let pending = self.pending.close(id)?;
        if matches!(pending.kind, PendingKind::Open { start: true, .. }) {
            self.open_starts = self.open_starts.saturating_sub(1);
        }
        Some(pending)
    }

    /// With no open start, no start status of an unknown thread waits.
    fn trim_early(&mut self) {
        if self.open_starts == 0 {
            self.early.clear();
        }
    }

    /// Binds a thread to a member. Its events wait until `SessionReady`.
    fn bind_thread(&mut self, key: MemberKey, thread: &SessionId) -> Result<(), DriverError> {
        if self.threads.get(thread).is_some_and(|owner| *owner != key) {
            return Err(DriverError::Protocol(
                "the thread is open in another member of the process".into(),
            ));
        }
        let Some(member) = self.members.get_mut(&key) else {
            return Err(DriverError::Protocol("the driver is shut down".into()));
        };
        if let Some(old) = member.thread.take() {
            self.threads.remove(&old);
        }
        member.reset_thread();
        member.thread = Some(thread.clone());
        member.opening = true;
        member.queue.hold();
        self.threads.insert(thread.clone(), key);
        Ok(())
    }

    /// The result of `thread/start` or `thread/resume`. A start binds the new
    /// thread and routes its early start statuses. A resume was bound before
    /// the request.
    fn opened(&mut self, key: MemberKey, start: bool, result: &Value) -> Result<(), Failure> {
        // A result with no thread ID: the driver reads it and fails.
        let Ok(thread) = opened_thread(result) else {
            return Ok(());
        };
        if !start {
            return Ok(());
        }
        if !self.members.contains_key(&key) {
            return Ok(());
        }
        self.bind_thread(key, &thread.id)
            .map_err(|error| Failure::Protocol(error.to_string()))?;
        let (early, rest): (VecDeque<Early>, VecDeque<Early>) = std::mem::take(&mut self.early)
            .into_iter()
            .partition(|early| early.thread == thread.id);
        self.early = rest;
        for early in early {
            self.route(key, &early.method, &early.params);
        }
        Ok(())
    }

    fn turn_result(
        &mut self,
        key: MemberKey,
        thread: SessionId,
        input: &InputId,
        result: Result<Value, RpcError>,
    ) -> Result<Answer, Failure> {
        let vendor = result_turn(&result);
        let late = vendor
            .as_deref()
            .is_some_and(|vendor| self.is_late(&thread, vendor));
        let Some(member) = self.members.get_mut(&key) else {
            // The driver left while the request ran: interrupt the turn when
            // it starts.
            if let Some(vendor) = vendor
                && !late
            {
                self.add_orphan(thread, vendor);
            }
            return Err(Failure::Protocol("the driver is shut down".into()));
        };
        member.turn_requested = false;
        let ours = vendor.clone().filter(|_| !late);
        let mut steered = None;
        let answer = match result {
            Err(error) => Err(Failure::Rpc(error)),
            Ok(value) => match vendor {
                None => Err(Failure::Protocol(
                    "the turn/start result has no usable turn ID".into(),
                )),
                // The input steered a late turn (#10). That turn got
                // `turn/interrupt`, and no driver gets its events: it is not
                // a turn of `prompt`, and the parser does not wait for it.
                Some(_) if late => Err(Failure::Protocol(
                    "the turn/start result names a late turn that the driver interrupted".into(),
                )),
                // A result that names a turn that the parser keeps as ended
                // or stale is an error. The input steered that turn (#10), so
                // Codex runs it now with the input: it gets `turn/interrupt`,
                // as a late turn does (rule 1 of `ThreadParser`).
                Some(vendor) => {
                    member.last_vendor_turn = Some(vendor.clone());
                    match member.parser.on_turn_start_result(input, &value) {
                        Ok(turn) => {
                            member.queue.prompted(turn.clone());
                            Ok(Answer::Turn(turn))
                        }
                        Err(error) => {
                            steered = Some(vendor);
                            Err(Failure::Protocol(error.to_string()))
                        }
                    }
                }
            },
        };
        // An `interrupt` that waited for the start of this turn: no turn
        // starts (M3).
        if answer.is_err() {
            member.interrupt_at_start = false;
        }
        if let Some(vendor) = steered {
            self.interrupts.push((thread.clone(), vendor));
        }
        // The turns that started before this result. The one that the result
        // names is the turn of `prompt`: its notifications go to the parser
        // in their order. Else, when a late `turn/start` of the thread has no
        // result yet, a turn is that late turn: it gets `turn/interrupt`
        // (when it did not end), and its notifications are dropped. Else
        // Codex started it alone.
        let buffered = member.early.take_all();
        for early in buffered {
            if ours.as_deref() != Some(early.vendor.as_str()) {
                let claimed = if early.ended {
                    self.claim_late(&thread, &early.vendor)
                } else {
                    self.late_started(Some(key), &thread, &early.vendor)
                };
                if claimed {
                    continue;
                }
            }
            self.replay(key, early);
        }
        answer
    }

    /// Routes the notifications of a buffered turn to the member. When the
    /// buffer dropped some of them, an overflow episode starts at that point.
    fn replay(&mut self, key: MemberKey, early: EarlyTurn) {
        let EarlyTurn {
            notes,
            lost,
            lost_at,
            ..
        } = early;
        let count = notes.len();
        for (index, (method, params)) in notes.into_iter().enumerate() {
            if lost_at == Some(index) {
                self.lose(key, lost);
            }
            self.route(key, &method, &params);
        }
        if lost_at.is_some_and(|at| at >= count) {
            self.lose(key, lost);
        }
    }

    fn lose(&mut self, key: MemberKey, count: u64) {
        if let Some(member) = self.members.get_mut(&key) {
            let interrupt = member.lost(count);
            self.interrupts.extend(interrupt);
        }
    }

    fn add_orphan(&mut self, thread: SessionId, vendor: String) {
        if self.orphans.len() >= MAX_ORPHAN_TURNS {
            self.orphans.remove(0);
        }
        self.orphans.push((thread, vendor));
    }

    /// Removes the member `key`, and does rule 6 of `ThreadParser` for its
    /// thread: the turns of the thread become stale turns, each one that
    /// started gets `turn/interrupt` now, and each one that did not start
    /// waits as an orphan for its `turn/started`. Each stale turn is also
    /// kept as a late turn of the thread, so that a new driver of the thread
    /// waits for its end (`mark_left_stale`). The events of
    /// `fail_active_turn` go nowhere: the driver left. Returns the member.
    fn leave_member(&mut self, key: MemberKey) -> Option<Member> {
        let mut member = self.members.remove(&key)?;
        let Some(thread) = member.thread.clone() else {
            return Some(member);
        };
        self.threads.remove(&thread);
        // A request that waits holds its turn in Codex: `cancel` ends it.
        self.cancels
            .extend(member.approvals.drain(..).map(|approval| approval.rpc_id));
        member.steers.clear();
        let _ = member.parser.fail_active_turn();
        let interrupts = member.take_interrupts();
        self.interrupts.extend(interrupts);
        for turn in member.parser.stale_turns() {
            if !turn.started {
                self.add_orphan(thread.clone(), turn.vendor.clone());
            }
            // The stale turns hold the thread until they end (issue #181).
            self.mark_left_stale(&thread, turn.vendor);
        }
        self.release_thread(thread);
        Some(member)
    }

    /// `true` while a `thread/unsubscribe` of `thread` is open (#205).
    fn unsubscribe_open(&self, thread: &SessionId) -> bool {
        self.pending.values().any(|pending| {
            matches!(&pending.kind, PendingKind::Unsubscribe { thread: open } if open == thread)
        })
    }

    /// Asks `turn/interrupt` again for each orphan turn of `thread`. Codex
    /// refuses it before `turn/started`, and with no subscription the client
    /// does not see `turn/started` (#205).
    fn interrupt_orphans(&mut self, thread: &SessionId) {
        let orphans: Vec<(SessionId, String)> = self
            .orphans
            .iter()
            .filter(|(orphan, _)| orphan == thread)
            .cloned()
            .collect();
        self.interrupts.extend(orphans);
    }

    /// An orphan turn or a late `turn/start` of `thread` waits for its
    /// events.
    fn needs_events(&self, thread: &SessionId) -> bool {
        self.orphans.iter().any(|(orphan, _)| orphan == thread)
            || self.late_turns.values().any(|late| late.thread == *thread)
    }

    /// No driver holds `thread` now. It gets `thread/unsubscribe` now, or
    /// when the client does not need its events any more (#205).
    fn release_thread(&mut self, thread: SessionId) {
        if self.needs_events(&thread)
            && self.deferred_unsubscribes.len() < MAX_DEFERRED_UNSUBSCRIBES
        {
            if !self
                .deferred_unsubscribes
                .iter()
                .any(|(deferred, _)| *deferred == thread)
            {
                self.deferred_unsubscribes.push((thread, Instant::now()));
            }
        } else {
            self.unsubscribes.push(thread);
        }
    }

    /// The threads to unsubscribe now. A deferred thread goes when the client
    /// does not need its events, or after the life of a late record
    /// (`late.record`): a result that never comes, or an orphan that never
    /// starts, does not keep the thread loaded for the life of the process.
    /// A deferred thread that a driver holds again leaves the list: that
    /// driver unloaded it before its resume.
    fn take_unsubscribes(&mut self) -> Vec<SessionId> {
        let deferred = std::mem::take(&mut self.deferred_unsubscribes);
        let record = self.late.record;
        for (thread, since) in deferred {
            if self.threads.contains_key(&thread) {
                continue;
            }
            if self.needs_events(&thread) && since.elapsed() < record {
                self.deferred_unsubscribes.push((thread, since));
            } else {
                self.unsubscribes.push(thread);
            }
        }
        std::mem::take(&mut self.unsubscribes)
    }

    /// Codex unloaded `thread` (`thread/closed`, or `notLoaded` from
    /// `thread/unsubscribe`), and no driver holds it. No turn of it runs:
    /// forget its orphans, its late turns and its late `turn/start`
    /// requests, so that they hold no guard for a new driver (#205).
    fn forget_thread(&mut self, thread: &SessionId) {
        if self.threads.contains_key(thread) {
            return;
        }
        self.orphans.retain(|(orphan, _)| orphan != thread);
        self.late_codex.retain(|late| late.thread != *thread);
        self.late_turns.retain(|_, late| late.thread != *thread);
        self.deferred_unsubscribes
            .retain(|(deferred, _)| deferred != thread);
        self.guard_changed = true;
    }

    /// `turn/interrupt` of `vendor` failed (for example `no active turn to
    /// interrupt`). When it is a stale turn of the parser that holds the
    /// thread, the parser forgets it (rule 3 of `ThreadParser`), and a
    /// `prompt` that waits for it wakes. When it is a stale turn of a driver
    /// that left, it holds the thread no longer.
    fn interrupt_failed(&mut self, thread: &SessionId, vendor: &str) {
        // A stale turn of a driver that left: Codex ended it, and it holds
        // the thread no longer. An orphan did not start: Codex refuses an
        // interrupt before `turn/started` (#10), so the turn holds the
        // thread until its `turn/started` and its end (issue #190).
        let orphan = self
            .orphans
            .iter()
            .any(|(orphan_thread, orphan)| orphan_thread == thread && orphan == vendor);
        if !orphan
            && let Some(late) = self
                .late_codex
                .iter_mut()
                .find(|late| late.left_stale && late.thread == *thread && late.vendor == vendor)
            && late.guard_until.take().is_some()
        {
            self.guard_changed = true;
        }
        let Some(member) = self
            .threads
            .get(thread)
            .and_then(|key| self.members.get_mut(key))
        else {
            return;
        };
        let busy = member.parser.is_busy();
        member.parser.forget_stale_turn(vendor);
        if busy && !member.parser.is_busy() {
            self.guard_changed = true;
        }
    }

    /// Routes one notification of a bound thread to its member. The
    /// notifications of a late turn do not come here (`drop_late`).
    fn route(&mut self, key: MemberKey, method: &str, params: &Value) {
        // M5 (design-m5 18): after the start of a stop of the app, no event
        // goes to a member, also from the replay of an early turn.
        if self.app_stop.is_some() {
            return;
        }
        if has_long_id(params) {
            tracing::debug!(
                method = short(method),
                "a Codex notification with a turn or item ID over the limit; it is skipped"
            );
            return;
        }
        let Some(member) = self.members.get_mut(&key) else {
            return;
        };
        if method == protocol::MCP_STARTUP_STATUS_UPDATED && member.note_server(params) {
            self.bus_status = true;
        }
        // The close of a request of the server, and the end of the item of a
        // deny: the reason of the deny goes to the agent now (M3).
        let steer = if method == protocol::SERVER_REQUEST_RESOLVED {
            protocol::resolved_request_id(params).and_then(|id| member.request_resolved(id))
        } else if method == "item/completed" {
            params
                .get("item")
                .and_then(|item| item.get("id"))
                .and_then(Value::as_str)
                .and_then(|item| member.steer_of_item(item))
        } else {
            None
        };
        if let (Some(steer), Some(thread)) = (steer, member.thread.clone()) {
            self.steers.push((thread, steer.vendor_turn, steer.text));
        }
        let Some(member) = self.members.get_mut(&key) else {
            return;
        };
        let vendor = turn_of(params);
        // The notifications of a turn that waits for the `turn/start` result.
        if let Some(vendor) = vendor
            && let Some(index) = member.early.position(vendor)
        {
            member.early.keep(index, method, params);
            return;
        }
        if method == "turn/started"
            && let Some(vendor) = vendor
            && !member.knows_turn(vendor)
        {
            // A turn starts while a `turn/start` waits: the result decides.
            if member.turn_requested && member.early.start(vendor, params) {
                return;
            }
            // A turn starts after a `turn/start` call ended with no result:
            // it is the late turn.
            if let Some(thread) = member.thread.clone()
                && self.late_started(Some(key), &thread, vendor)
            {
                return;
            }
        }
        // A reset time in the past is not a reset time: the window of that
        // notification ended, and the limit of now is a different one.
        let reset = self.rate_reset.filter(|reset| *reset > now_millis());
        let Some(member) = self.members.get_mut(&key) else {
            return;
        };
        let busy = member.parser.is_busy();
        let mut interrupts = Vec::new();
        match member.parser.on_notification(method, params) {
            Ok(events) => {
                for event in events {
                    interrupts.extend(member.deliver(with_reset(event, reset)));
                }
            }
            Err(error) => interrupts.extend(member.on_parse_error(method, &error)),
        }
        // Rule 3 of `ThreadParser`, after each notification and after
        // `fail_active_turn`.
        interrupts.extend(member.take_interrupts());
        // An `interrupt` that came before the start of the turn (M3).
        if member.interrupt_at_start
            && let (Some(vendor), Some(thread)) =
                (member.parser.active_vendor_turn(), member.thread.as_ref())
        {
            interrupts.push((thread.clone(), vendor.to_owned()));
            member.interrupted_turn = Some(vendor.to_owned());
            member.interrupt_at_start = false;
        }
        // The end of the compaction of the driver (M3).
        if let Some(end) = member.parser.take_compaction_end()
            && let Some(done) = member.compaction_done.take()
        {
            let _ = done.send(end);
        }
        // The thread has no turn and no stale turn now: a `prompt` that
        // waits for a stale turn wakes.
        if busy && !member.parser.is_busy() {
            self.guard_changed = true;
        }
        self.interrupts.extend(interrupts);
    }

    /// An error answer of the `turn/steer` of `input` (M4). The input gets
    /// `InputsCancelled` when it still waits for its item in the active turn
    /// of the member `key` on `thread`, and that turn is `vendor`, the turn of
    /// the steer. Else it already ended (its turn ended first and cancelled
    /// it) or it started: nothing. Only the kind of the error is logged.
    fn steer_refused(
        &mut self,
        key: MemberKey,
        thread: &SessionId,
        vendor: &str,
        input: &InputId,
        error: &RpcError,
    ) {
        tracing::debug!(
            code = error.code,
            refusal = protocol::steer_refusal(error).as_str(),
            "Codex refused a steered input"
        );
        let Some(member) = self.members.get_mut(&key) else {
            return;
        };
        if member.thread.as_ref() != Some(thread)
            || member.parser.active_vendor_turn() != Some(vendor)
            || !member.parser.steer_refused(input)
        {
            return;
        }
        let interrupt = member.deliver(DriverEvent::InputsCancelled {
            inputs: vec![input.clone()],
        });
        self.interrupts.extend(interrupt);
    }

    /// An approval request of the server (M3; design-m3 5.1, 5.3). The
    /// request of the active turn of a driver goes to the supervisor as
    /// `PermissionRequest`. Returns the answer that the driver gives at once:
    ///
    /// - `cancel` for a thread that no driver holds: the turn stops.
    /// - `decline` for a request that the driver cannot show: a request of a
    ///   turn that is not the active turn, a request that it cannot read, a
    ///   file change with no known `changes`, an input over the limit, or
    ///   too many open requests.
    ///
    /// `None`: the request waits for the answer of the human, or it is a
    /// repeat of an open request.
    fn approval_request(
        &mut self,
        id: &Value,
        kind: ApprovalKind,
        params: &Value,
    ) -> Option<ApprovalDecision> {
        let key = thread_id_of(params).and_then(|thread| self.threads.get(&thread).copied());
        let Some(member) = key.and_then(|key| self.members.get_mut(&key)) else {
            tracing::debug!("an approval request of a thread with no driver gets cancel");
            return Some(ApprovalDecision::Cancel);
        };
        let thread = member.thread.clone()?;
        let request = match protocol::approval_request(kind, params) {
            Ok(request) => request,
            Err(error) => {
                tracing::debug!(%error, "an approval request that the driver cannot read");
                return Some(ApprovalDecision::Decline);
            }
        };
        if member.interrupted_turn.as_deref() == Some(request.turn.as_str()) {
            tracing::debug!("an approval request of an interrupted turn gets cancel");
            return Some(ApprovalDecision::Cancel);
        }
        let (Some(turn), Some(vendor)) = (
            member.parser.active_turn().cloned(),
            member.parser.active_vendor_turn(),
        ) else {
            tracing::debug!("an approval request with no active turn gets decline");
            return Some(ApprovalDecision::Decline);
        };
        if vendor != request.turn {
            tracing::debug!("an approval request of a turn that is not active gets decline");
            return Some(ApprovalDecision::Decline);
        }
        let permission = PermissionId(format!("{thread}/{}", id_text(id)));
        if member
            .approvals
            .iter()
            .any(|approval| approval.permission == permission)
        {
            return None;
        }
        if member.approvals.len() >= MAX_OPEN_APPROVALS {
            tracing::debug!("too many open approval requests; this one gets decline");
            return Some(ApprovalDecision::Decline);
        }
        let Some(input) =
            protocol::approval_input(&request, member.parser.file_changes(&request.item))
        else {
            tracing::debug!(
                "an approval request with no known changes or with a cut value gets decline"
            );
            return Some(ApprovalDecision::Decline);
        };
        if value_memory(&input.input) > MAX_TOOL_INPUT_BYTES {
            tracing::debug!("an approval request over the input limit gets decline");
            return Some(ApprovalDecision::Decline);
        }
        member.approvals.push(OpenApproval {
            rpc_id: id.clone(),
            permission: permission.clone(),
            turn,
            vendor_turn: request.turn,
            item: request.item,
        });
        tracing::debug!(
            tool = input.tool,
            "a Codex approval request waits for its answer"
        );
        // A request is few by design: the queue always keeps it.
        let _ = member.deliver(DriverEvent::PermissionRequest(Box::new(
            PermissionRequest {
                id: permission,
                tool: input.tool.to_owned(),
                input: input.input,
                key: input.key,
                note: input.note,
                shell: input.shell,
            },
        )));
        None
    }

    /// A `turn/started` or `turn/completed` of an orphan turn.
    fn check_orphans(&mut self, thread: &SessionId, method: &str, params: &Value) {
        if self.orphans.is_empty() {
            return;
        }
        let Some(vendor) = params
            .get("turn")
            .and_then(|turn| turn.get("id"))
            .and_then(Value::as_str)
        else {
            return;
        };
        let Some(index) = self
            .orphans
            .iter()
            .position(|(orphan, turn)| orphan == thread && turn == vendor)
        else {
            return;
        };
        match method {
            "turn/started" => {
                let orphan = self.orphans.remove(index);
                self.interrupts.push(orphan);
            }
            "turn/completed" => {
                self.orphans.remove(index);
            }
            _ => {}
        }
    }
}

enum WriterMessage {
    Line(String),
    /// Close stdin.
    Close,
}

/// Why the handshake failed. It is `Clone`, so that each driver that waits
/// gets it.
#[derive(Debug, Clone)]
enum HandshakeFailure {
    Timeout(Duration),
    Exited(Option<i32>),
    Refused(String),
}

impl HandshakeFailure {
    /// The kind of the failure, with no text of the CLI.
    fn kind(&self) -> &'static str {
        match self {
            HandshakeFailure::Timeout(_) => "timeout",
            HandshakeFailure::Exited(_) => "exited",
            HandshakeFailure::Refused(_) => "refused",
        }
    }
}

impl From<HandshakeFailure> for DriverError {
    fn from(failure: HandshakeFailure) -> Self {
        match failure {
            HandshakeFailure::Timeout(limit) => DriverError::Timeout(limit),
            HandshakeFailure::Exited(code) => DriverError::Exited { code },
            HandshakeFailure::Refused(text) => {
                DriverError::Protocol(format!("initialize failed: {text}"))
            }
        }
    }
}

/// The part of the server that its tasks share.
struct Shared {
    state: Mutex<State>,
    writer: mpsc::UnboundedSender<WriterMessage>,
    /// The bytes that wait for the writer.
    backlog: Arc<AtomicUsize>,
    stop: watch::Sender<bool>,
    exited: watch::Sender<Option<ExitInfo>>,
    ready: watch::Sender<Option<Result<(), HandshakeFailure>>>,
    /// Changes at each start status of a bus server.
    startup: watch::Sender<u64>,
    /// Changes when a guard of `start_turn` can have ended: the late guard,
    /// or a stale turn (`State::guard_changed`).
    guard_changes: watch::Sender<u64>,
    /// Changes at each `thread/closed` and at each answer of a
    /// `thread/unsubscribe` (#205). `AppServer::unload_thread` waits for it.
    unloads: watch::Sender<u64>,
    tasks: TaskCounter,
    options: CodexOptions,
    /// The process reported a login problem: a login error or a refused API
    /// key in a turn, or an `account/read` at a start that does not match
    /// the route of the app's own check (`docs/design-m4.md`, section 6.3,
    /// "The login comes back"). The factory then starts a new process for
    /// the next driver, which reads the current login at its start.
    login_stale: Arc<AtomicBool>,
    /// Issue #422: the count of `configWarning` notifications that name the
    /// read limit ([`protocol::names_read_limit`]). Codex sends the warnings
    /// of a thread start before its result, on the same connection, and the
    /// warning has no thread ID. The driver of a thread with the read limit
    /// reads the count before and after its `thread/start` or
    /// `thread/resume` ([`AppServer::read_limit_warnings`]).
    read_limit_warnings: AtomicU64,
}

impl Shared {
    fn lock(&self) -> MutexGuard<'_, State> {
        self.state.lock().unwrap_or_else(PoisonError::into_inner)
    }

    fn write(&self, line: String) -> bool {
        let size = line.len();
        self.backlog.fetch_add(size, Ordering::SeqCst);
        if self.writer.send(WriterMessage::Line(line)).is_ok() {
            true
        } else {
            self.backlog.fetch_sub(size, Ordering::SeqCst);
            false
        }
    }

    /// Sends one request and waits for its answer, at most `limit`. The outer
    /// error is the transport: the process exited, or no answer came. The
    /// inner error is the error answer of the server.
    async fn request(
        &self,
        method: &'static str,
        params: Value,
        kind: PendingKind,
        limit: Duration,
    ) -> DriverResult<Result<Answer, RpcError>> {
        let (reply, answer) = oneshot::channel();
        let id = {
            let mut state = self.lock();
            // M5 (design-m5 18): after the start of a stop of the app, no new
            // request goes out: the process ends.
            if state.exit.is_some() || state.app_stop.is_some() {
                return Err(state.exit_error());
            }
            state.open_pending(Pending { kind, reply })
        };
        // Closes the request when the call ends or its future is dropped.
        let _open = OpenRequest { shared: self, id };
        if !self.write(protocol::request(id, method, params)) {
            return Err(self.lock().exit_error());
        }
        tracing::debug!(method, id, "Codex request sent");
        let mut answer = answer;
        let received = match tokio::time::timeout(limit, &mut answer).await {
            Ok(received) => received,
            Err(_) => {
                // At the limit, close the request under the state lock. When
                // the reader closed it first, the reader has the answer and
                // sends it next (after it unlocks): wait for it. Else a result
                // at the limit would be lost (a turn with no caller).
                let closed = {
                    let mut state = self.lock();
                    let pending = state.close_pending(id);
                    if let Some(Pending {
                        kind: PendingKind::Turn { member, thread, .. },
                        ..
                    }) = &pending
                    {
                        state.add_late_turn(id, *member, thread.clone());
                    }
                    pending.is_some()
                };
                if closed {
                    tracing::debug!(method, id, "Codex request timed out");
                    return Err(DriverError::Timeout(limit));
                }
                // The reader sends in a short step with no await; `finish`
                // also sends to each open request.
                answer.await
            }
        };
        match received {
            Ok(Ok(answer)) => Ok(Ok(answer)),
            Ok(Err(Failure::Rpc(error))) => Ok(Err(error)),
            Ok(Err(Failure::Exited(code))) => Err(DriverError::Exited { code }),
            Ok(Err(Failure::Protocol(text))) => Err(DriverError::Protocol(text)),
            Err(_) => Err(self.lock().exit_error()),
        }
    }

    /// Sends a request and does not wait for its answer. The open request
    /// closes at the answer, at the request limit, or when the process ends.
    /// With no runtime (a drop outside the runtime), the request still goes
    /// out, and its open request closes at the answer or at the end of the
    /// process. `kind` is `Call`, `Interrupt` or `Unsubscribe`.
    fn send_detached(self: &Arc<Self>, method: &'static str, params: Value, kind: PendingKind) {
        let (reply, answer) = oneshot::channel();
        let id = {
            let mut state = self.lock();
            if state.exit.is_some() {
                return;
            }
            state.open_pending(Pending { kind, reply })
        };
        if !self.write(protocol::request(id, method, params)) {
            self.lock().close_pending(id);
            return;
        }
        tracing::debug!(method, id, "Codex request sent with no wait");
        self.watch_detached(id, answer);
    }

    /// Closes the open request `id` of a request with no wait at its answer,
    /// at the request limit, or when the process ends. With no runtime, the
    /// open request closes at the answer or at the end of the process.
    fn watch_detached(
        self: &Arc<Self>,
        id: u64,
        answer: oneshot::Receiver<Result<Answer, Failure>>,
    ) {
        if tokio::runtime::Handle::try_current().is_err() {
            return;
        }
        let weak: Weak<Self> = Arc::downgrade(self);
        let mut exited = self.exited.subscribe();
        let limit = self.options.request_timeout;
        // The task ends at the answer (the reader closed the request), at
        // the limit, or when the process ends.
        self.tasks.spawn(async move {
            tokio::select! {
                _ = answer => return,
                () = tokio::time::sleep(limit) => {}
                _ = exited.wait_for(Option::is_some) => {}
            }
            if let Some(shared) = weak.upgrade() {
                shared.lock().close_pending(id);
            }
        });
    }

    /// Sends each `turn/interrupt` that the state collected.
    fn send_interrupts(self: &Arc<Self>) {
        let interrupts = std::mem::take(&mut self.lock().interrupts);
        for (thread, vendor) in interrupts {
            let params = protocol::turn_interrupt_params(&thread, &vendor);
            self.send_detached(
                method::TURN_INTERRUPT,
                params,
                PendingKind::Interrupt { thread, vendor },
            );
        }
    }

    /// Sends each `thread/unsubscribe` that the state collected (#205).
    fn send_unsubscribes(self: &Arc<Self>) {
        let threads = self.lock().take_unsubscribes();
        for thread in threads {
            let params = protocol::thread_unsubscribe_params(&thread);
            self.send_detached(
                method::THREAD_UNSUBSCRIBE,
                params,
                PendingKind::Unsubscribe { thread },
            );
        }
    }

    fn handle_line(self: &Arc<Self>, line: &str) {
        let mut app_stop = false;
        match protocol::parse_line(line) {
            Ok(Incoming::Response { id, result }) => self.on_response(id, result),
            Ok(Incoming::Notification { method, params }) => {
                app_stop = self.on_notification(&method, &params);
            }
            // M5 (design-m5 18): after the start of a stop of the app, a
            // request of the server gets no answer. The process ends.
            Ok(Incoming::ServerRequest { .. }) if self.lock().app_stop.is_some() => {}
            Ok(Incoming::ServerRequest { id, method, params }) => {
                self.on_server_request(&id, &method, &params);
            }
            Err(error) => {
                tracing::debug!(%error, "Codex sent a line that is not a message; it is skipped");
                self.decline_unread_request(line.as_bytes());
            }
        }
        self.send_interrupts();
        self.send_unsubscribes();
        self.send_steers();
        self.send_cancels();
        if app_stop {
            // Step 2 of design-m5 18, after the `turn/interrupt` of step 1 is
            // in the writer channel: the process task closes stdin after it,
            // and then runs the stop procedure of `process/`.
            tracing::warn!(
                "Codex started a helper agent although the app turned them off; \
                 the app stops the Codex process"
            );
            self.stop.send_replace(true);
        }
    }

    /// An approval request that the driver cannot parse (a line over a limit)
    /// gets `decline` when its head has the recorded shape, so that its turn
    /// does not wait for an answer that never comes. Else it gets no answer
    /// (a deny by default).
    fn decline_unread_request(&self, head: &[u8]) {
        let Some(id) = protocol::approval_request_id_of_head(head) else {
            return;
        };
        if self.backlog.load(Ordering::SeqCst) > MAX_WRITER_BACKLOG {
            return;
        }
        tracing::debug!("an approval request that the driver cannot parse gets decline");
        self.write(protocol::approval_answer(&id, ApprovalDecision::Decline));
    }

    /// Sends each `turn/steer` (the reason of a deny) that the state
    /// collected. Its answer is not read: a failed steer only loses the
    /// reason.
    fn send_steers(self: &Arc<Self>) {
        let steers = std::mem::take(&mut self.lock().steers);
        for (thread, vendor, text) in steers {
            let params = protocol::turn_steer_params(&thread, &vendor, &text);
            self.send_detached(method::TURN_STEER, params, PendingKind::Call);
        }
    }

    /// Answers `cancel` to each approval request that the state collected.
    fn send_cancels(&self) {
        let cancels = std::mem::take(&mut self.lock().cancels);
        for id in cancels {
            self.write(protocol::approval_answer(&id, ApprovalDecision::Cancel));
        }
    }

    /// The C7 fallback (design-m3 5.3): `open` are the approval requests of
    /// the turn that waited at `turn/interrupt`. Each one that got no
    /// `serverRequest/resolved` after `interrupt_cancel_after` gets
    /// `cancel` (the deny and stop of Codex) and `PermissionClosed`. When
    /// Codex closes the requests itself, this finds none.
    fn cancel_after_interrupt(self: &Arc<Self>, key: MemberKey, open: Vec<PermissionId>) {
        if tokio::runtime::Handle::try_current().is_err() {
            return;
        }
        let weak: Weak<Self> = Arc::downgrade(self);
        let mut exited = self.exited.subscribe();
        let after = self.options.interrupt_cancel_after;
        self.tasks.spawn(async move {
            tokio::select! {
                () = tokio::time::sleep(after) => {}
                _ = exited.wait_for(Option::is_some) => return,
            }
            let Some(shared) = weak.upgrade() else {
                return;
            };
            let ids: Vec<Value> = {
                let mut state = shared.lock();
                let Some(member) = state.members.get_mut(&key) else {
                    return;
                };
                let (late, rest): (Vec<OpenApproval>, Vec<OpenApproval>) =
                    std::mem::take(&mut member.approvals)
                        .into_iter()
                        .partition(|approval| open.contains(&approval.permission));
                member.approvals = rest;
                late.into_iter()
                    .map(|approval| {
                        member.queue.push(DriverEvent::PermissionClosed {
                            id: approval.permission,
                        });
                        approval.rpc_id
                    })
                    .collect()
            };
            if !ids.is_empty() {
                tracing::debug!(
                    count = ids.len(),
                    "no serverRequest/resolved after turn/interrupt; the driver answers cancel"
                );
            }
            for id in ids {
                shared.write(protocol::approval_answer(&id, ApprovalDecision::Cancel));
            }
        });
    }

    fn on_response(&self, id: u64, result: Result<Value, RpcError>) {
        let mut state = self.lock();
        let Some(Pending { kind, reply }) = state.close_pending(id) else {
            if let Some(late) = state.late_turns.remove(&id) {
                // Nobody waits for it, but the turn can run in Codex.
                state.late_result(late, result);
                let guard_changed = std::mem::take(&mut state.guard_changed);
                drop(state);
                self.signal(false, guard_changed);
                return;
            }
            tracing::debug!(id, "a Codex response with no open request");
            return;
        };
        let mut unload_changed = false;
        let answer = match kind {
            PendingKind::Call => result.map(Answer::Value).map_err(Failure::Rpc),
            PendingKind::Unsubscribe { thread } => {
                // `notLoaded`: Codex unloaded the thread.
                if let Ok(value) = &result
                    && matches!(
                        protocol::unsubscribe_status(value),
                        Ok(protocol::UnsubscribeStatus::NotLoaded)
                    )
                {
                    state.forget_thread(&thread);
                }
                // A wait of `unload_thread` for this request wakes.
                unload_changed = true;
                result.map(Answer::Value).map_err(Failure::Rpc)
            }
            PendingKind::Interrupt { thread, vendor } => {
                if result.is_err() {
                    tracing::debug!(id, "a Codex turn/interrupt failed");
                    state.interrupt_failed(&thread, &vendor);
                }
                result.map(Answer::Value).map_err(Failure::Rpc)
            }
            PendingKind::Steer {
                member,
                thread,
                vendor,
                input,
            } => {
                if let Err(error) = &result {
                    state.steer_refused(member, &thread, &vendor, &input, error);
                }
                result.map(Answer::Value).map_err(Failure::Rpc)
            }
            PendingKind::Open { member, start } => match result {
                Ok(value) => state
                    .opened(member, start, &value)
                    .map(|()| Answer::Value(value)),
                Err(error) => Err(Failure::Rpc(error)),
            },
            PendingKind::Turn {
                member,
                thread,
                input,
            } => state.turn_result(member, thread, &input, result),
        };
        state.trim_early();
        let bus_status = std::mem::take(&mut state.bus_status);
        let guard_changed = std::mem::take(&mut state.guard_changed);
        drop(state);
        self.signal(bus_status, guard_changed);
        if unload_changed {
            self.signal_unload();
        }
        // The caller can be gone: a time limit, or a dropped call.
        let _ = reply.send(answer);
    }

    /// Routes one notification. Returns `true` when it began the stop of the
    /// app (M5, design-m5 18): the caller then stops the process.
    fn on_notification(&self, method: &str, params: &Value) -> bool {
        if self.lock().app_stop.is_some() {
            return false;
        }
        if method == protocol::CONFIG_WARNING && protocol::names_read_limit(params) {
            self.read_limit_warnings.fetch_add(1, Ordering::SeqCst);
        }
        // The item goes to its member first, so that the transcript has its
        // row (#374), and the stop of the app comes after it.
        self.route_notification(method, params);
        if !protocol::is_helper_item(method, params) {
            return false;
        }
        let thread = thread_id_of(params);
        let mut state = self.lock();
        let began = state.begin_app_stop(thread, turn_of(params));
        let guard_changed = std::mem::take(&mut state.guard_changed);
        drop(state);
        self.signal(false, guard_changed);
        began
    }

    fn route_notification(&self, method: &str, params: &Value) {
        if method == protocol::ACCOUNT_RATE_LIMITS_UPDATED {
            // The last notification wins, also with no full window (#217).
            self.lock().rate_reset = rate_limit_reset(params);
            return;
        }
        let Some(thread) = thread_id_of(params) else {
            tracing::trace!(
                method = short(method),
                "a Codex notification of the process"
            );
            return;
        };
        let mut state = self.lock();
        let closed = method == protocol::THREAD_CLOSED;
        if closed {
            state.forget_thread(&thread);
        }
        state.check_orphans(&thread, method, params);
        // A late turn reaches no driver: also a new driver that holds its
        // thread now.
        if state.drop_late(&thread, method, params) {
            let guard_changed = std::mem::take(&mut state.guard_changed);
            drop(state);
            self.signal(false, guard_changed);
            return;
        }
        let bound = state.threads.get(&thread).copied();
        // The driver of a late `turn/start` left: its turn gets
        // `turn/interrupt` when it starts.
        if bound.is_none()
            && method == "turn/started"
            && let Some(vendor) = turn_of(params)
            && vendor.len() <= MAX_ID_BYTES
        {
            state.late_started(None, &thread, vendor);
        }
        match bound {
            Some(key) => state.route(key, method, params),
            // Only a start status can belong to the thread of an open
            // `thread/start`, and the check needs it.
            None if state.open_starts > 0 && method == protocol::MCP_STARTUP_STATUS_UPDATED => {
                if state.early.len() < MAX_EARLY_NOTIFICATIONS
                    && value_memory(params) <= MAX_EARLY_BYTES
                {
                    state.early.push_back(Early {
                        thread,
                        method: method.to_owned(),
                        params: params.clone(),
                    });
                } else {
                    tracing::debug!("too many Codex start statuses of unknown threads");
                }
            }
            None => {
                tracing::debug!(
                    method = short(method),
                    "a Codex notification of a thread with no member"
                );
            }
        }
        let bus_status = std::mem::take(&mut state.bus_status);
        let guard_changed = std::mem::take(&mut state.guard_changed);
        drop(state);
        self.signal(bus_status, guard_changed);
        if closed {
            self.signal_unload();
        }
    }

    /// Wakes the waits of `AppServer::unload_thread` (#205).
    fn signal_unload(&self) {
        self.unloads
            .send_modify(|count| *count = count.wrapping_add(1));
    }

    /// Wakes the waits for a bus start status and for a guard of
    /// `start_turn` (the late guard, or a stale turn).
    fn signal(&self, bus_status: bool, guard_changed: bool) {
        if bus_status {
            self.startup
                .send_modify(|count| *count = count.wrapping_add(1));
        }
        if guard_changed {
            self.guard_changes
                .send_modify(|count| *count = count.wrapping_add(1));
        }
    }

    fn on_server_request(&self, id: &Value, method: &str, params: &Value) {
        // The answer repeats the ID: none for a long ID, and none while the
        // writer is behind (Codex does not read stdin), so that the answers
        // cannot fill the memory.
        if id.to_string().len() > MAX_ID_BYTES
            || self.backlog.load(Ordering::SeqCst) > MAX_WRITER_BACKLOG
        {
            tracing::debug!(
                method = short(method),
                "Codex sent a request that gets no answer: a long ID or a full writer"
            );
            return;
        }
        // The two approval requests of the Ask and Edit in worktree presets
        // (M3). The bus entry approves the bus tools (#9, C8 of #271).
        if let Some(kind) = ApprovalKind::of(method) {
            let answer = self.lock().approval_request(id, kind, params);
            if let Some(decision) = answer {
                self.write(protocol::approval_answer(id, decision));
            }
            return;
        }
        tracing::debug!(
            method = short(method),
            "Codex sent a request that the driver does not expect; it gets an error answer"
        );
        self.write(protocol::error_response(
            id,
            NOT_SUPPORTED,
            "the client does not support this request",
        ));
    }

    /// The process ended: fail each open request, and send the last events
    /// of each member.
    fn finish(&self, info: ExitInfo) {
        let mut state = self.lock();
        state.exit = Some(info);
        // The input of each `turn/start` that waits for its result, by member.
        let mut waiting_inputs: HashMap<MemberKey, InputId> = HashMap::new();
        for (_, pending) in state.pending.drain() {
            if let PendingKind::Turn { member, input, .. } = &pending.kind {
                waiting_inputs.insert(*member, input.clone());
            }
            let _ = pending.reply.send(Err(Failure::Exited(info.code)));
        }
        state.open_starts = 0;
        state.early.clear();
        state.orphans.clear();
        state.interrupts.clear();
        state.late_turns.clear();
        state.late_codex.clear();
        state.steers.clear();
        state.cancels.clear();
        let mut members: Vec<(MemberKey, Member)> = state.members.drain().collect();
        state.threads.clear();
        let app_stop = state.app_stop;
        drop(state);
        members.sort_by_key(|(key, _)| *key);
        for (key, mut member) in members {
            // A thread that opens gets no event but `Exited`: its start or
            // resume call fails.
            member.queue.discard_held();
            // M5 (design-m5 18): a stop of the app. The member of the cause
            // has its error already, and its queue ended. Each other member
            // gets `StoppedByApp` as its last event, with no `TurnCompleted`
            // of its open turn: the supervisor ends that turn with no
            // attempt. The open requests of its turn close first.
            if let Some(stop) = app_stop {
                if stop.cause != Some(key) {
                    member.deliver(DriverEvent::StoppedByApp);
                }
                member.queue.end(false);
                continue;
            }
            // A turn that started before the result of its live `turn/start`
            // (it waits in `early`): Codex had the input, and the agent can
            // have acted. It starts and ends for the supervisor before
            // `Exited` (design 2.2), so the exit counts an attempt.
            if !member.early.take_all().is_empty()
                && let Some(input) = waiting_inputs.remove(&key)
            {
                let turn_id = TurnId::new_v7();
                member.queue.prompted(turn_id.clone());
                member.deliver(DriverEvent::TurnStarted {
                    turn_id: turn_id.clone(),
                });
                member.deliver(DriverEvent::TurnCompleted {
                    turn_id,
                    stop: StopReason::Failed,
                    inputs: vec![input],
                });
            }
            // Rule 5 of `ThreadParser`. The turn of the thread ends with the
            // process: `TurnCompleted { Failed }`, and `TurnStarted` first for
            // a turn that did not start. The process took its stale turns
            // with it.
            for event in member.parser.fail_active_turn() {
                member.deliver(event);
            }
            member.parser.forget_stale_turns();
            member.deliver(DriverEvent::Exited { code: info.code });
            member.queue.end(false);
        }
        self.exited.send_replace(Some(info));
    }
}

/// Closes a request of the client when its call ends, also when the future
/// of the call is dropped. A `turn/start` with no result becomes a late turn.
struct OpenRequest<'a> {
    shared: &'a Shared,
    id: u64,
}

impl Drop for OpenRequest<'_> {
    fn drop(&mut self) {
        let mut state = self.shared.lock();
        if let Some(pending) = state.close_pending(self.id)
            && let PendingKind::Turn { member, thread, .. } = pending.kind
        {
            // The call ended with no result: a time limit, or a dropped
            // call. The turn can still start in Codex.
            state.add_late_turn(self.id, member, thread);
        }
        state.trim_early();
    }
}

/// A handle of the shared `codex app-server` process. Each driver holds one.
/// The process stops when the last handle is dropped.
pub(crate) struct AppServer {
    shared: Arc<Shared>,
    pid: u32,
    /// #431 (`docs/design-agent-identity.md`, sections 7.2 and 7.7): the one
    /// record of this process for the peer check of the bus, shared by each
    /// token of its threads.
    peer: Arc<PeerProcess>,
}

impl AppServer {
    /// Starts the process and its tasks. The handshake runs in a task:
    /// [`Self::wait_ready`] waits for it.
    pub(crate) async fn start(
        spawner: &dyn ProcessSpawner,
        spec: ChildSpec,
        options: CodexOptions,
        tasks: TaskCounter,
    ) -> DriverResult<Arc<Self>> {
        let ManagedChild {
            stdin,
            stdout,
            stderr,
            control,
        } = spawner.spawn(spec).await?;
        let pid = control.pid();
        let peer = PeerProcess::new(control.identity());
        let (writer, lines) = mpsc::unbounded_channel();
        let backlog = Arc::new(AtomicUsize::new(0));
        let shared = Arc::new(Shared {
            state: Mutex::new(State::new(options.request_timeout)),
            writer,
            backlog: Arc::clone(&backlog),
            stop: watch::Sender::new(false),
            exited: watch::Sender::new(None),
            ready: watch::Sender::new(None),
            startup: watch::Sender::new(0),
            guard_changes: watch::Sender::new(0),
            unloads: watch::Sender::new(0),
            tasks: tasks.clone(),
            options,
            login_stale: Arc::new(AtomicBool::new(false)),
            read_limit_warnings: AtomicU64::new(0),
        });
        let writer_task = tasks.spawn(write_stdin(stdin, lines, backlog));
        let stderr_task = tasks.spawn(drain_stderr(stderr));
        tasks.spawn(run_process(
            Arc::clone(&shared),
            control,
            stdout,
            writer_task,
            stderr_task,
        ));
        tasks.spawn(handshake(Arc::clone(&shared)));
        tracing::info!(pid, "the Codex app-server process started");
        Ok(Arc::new(Self { shared, pid, peer }))
    }

    pub(crate) fn pid(&self) -> u32 {
        self.pid
    }

    /// #431: the record of this process for the peer check of the bus. The
    /// driver binds each token of a thread of this process to it, and seals
    /// it at the first start check that passes.
    pub(crate) fn peer(&self) -> &Arc<PeerProcess> {
        &self.peer
    }

    /// Issue #422: the count of the `configWarning` notifications of this
    /// process that name the read limit ([`Shared::read_limit_warnings`]).
    pub(crate) fn read_limit_warnings(&self) -> u64 {
        self.shared.read_limit_warnings.load(Ordering::SeqCst)
    }

    /// `true` after the process reported a login problem
    /// ([`Shared::login_stale`]). The process still serves its drivers.
    pub(crate) fn login_stale(&self) -> bool {
        self.shared.login_stale.load(Ordering::SeqCst)
    }

    /// Marks a login problem of the process ([`Shared::login_stale`]).
    pub(crate) fn mark_login_stale(&self) {
        self.shared.login_stale.store(true, Ordering::SeqCst);
    }

    /// `false` when the process ended, stops, or failed its handshake.
    pub(crate) fn is_usable(&self) -> bool {
        let handshake_failed = matches!(*self.shared.ready.borrow(), Some(Err(_)));
        let state = self.shared.lock();
        !*self.shared.stop.borrow()
            && !handshake_failed
            && state.exit.is_none()
            && state.app_stop.is_none()
    }

    /// The exit code, when the process ended.
    pub(crate) fn exit_code(&self) -> Option<Option<i32>> {
        self.shared.lock().exit.map(|exit| exit.code)
    }

    /// M5 (design-m5 18): `true` when a stop of the app began on this
    /// process.
    pub(crate) fn stopped_by_app(&self) -> bool {
        self.shared.lock().app_stop.is_some()
    }

    /// Waits until `initialize` has its answer and `initialized` is sent.
    pub(crate) async fn wait_ready(&self) -> DriverResult<()> {
        let mut ready = self.shared.ready.subscribe();
        // The handshake request has its own limit. This one only guards it.
        let limit = self.shared.options.handshake_timeout + Duration::from_secs(1);
        let result = match tokio::time::timeout(limit, ready.wait_for(Option::is_some)).await {
            Ok(Ok(value)) => value.clone(),
            Ok(Err(_)) => Some(Err(HandshakeFailure::Exited(None))),
            Err(_) => Some(Err(HandshakeFailure::Timeout(limit))),
        };
        match result {
            Some(Ok(())) => Ok(()),
            Some(Err(failure)) => Err(failure.into()),
            None => Err(DriverError::Protocol("no handshake result".into())),
        }
    }

    /// Adds a driver. Its events go to `events` through a forwarder task.
    /// M4: `route` is the route of the driver; on the API-key route its
    /// parser reads a quota refusal as a refusal of the key
    /// (`ThreadParser::set_key_route`).
    pub(crate) fn add_member(
        &self,
        events: mpsc::Sender<DriverEvent>,
        route: crate::model::Route,
    ) -> DriverResult<MemberHandle> {
        let queue = Arc::new(EventQueue::new(
            &self.shared.options,
            self.shared.tasks.clone(),
        ));
        let key = {
            let mut state = self.shared.lock();
            if state.exit.is_some() {
                return Err(state.exit_error());
            }
            let key = state.next_member;
            state.next_member += 1;
            let mut member = Member::new(Arc::clone(&queue));
            member.set_key_route(route == crate::model::Route::ApiKey);
            member.login_stale = Some(Arc::clone(&self.shared.login_stale));
            state.members.insert(key, member);
            key
        };
        let forwarder = self.shared.tasks.spawn(forward(Arc::clone(&queue), events));
        Ok(MemberHandle {
            key,
            forwarder: Some(forwarder),
            queue,
        })
    }

    /// Removes a driver (rule 6 of `ThreadParser`). Its thread gets no more
    /// events. Each turn of the thread, also a stale turn, gets
    /// `turn/interrupt`: at once when it started, at its `turn/started` when
    /// it waits, and at its `turn/start` result when that result did not
    /// come. A dropped driver thus leaves no turn running in Codex. The
    /// thread then gets `thread/unsubscribe`, so that Codex unloads it when
    /// it is idle (#205).
    pub(crate) fn remove_member(&self, key: MemberKey) {
        let mut state = self.shared.lock();
        let Some(member) = state.leave_member(key) else {
            return;
        };
        member.queue.end(true);
        drop(state);
        self.shared.send_cancels();
        self.shared.send_interrupts();
        self.shared.send_unsubscribes();
    }

    /// Forgets the thread of a driver, for example after a failed start
    /// check. Its events that wait are dropped, and it gets
    /// `thread/unsubscribe` (#205).
    pub(crate) fn close_thread(&self, key: MemberKey) {
        let mut state = self.shared.lock();
        let thread = state.members.get_mut(&key).and_then(|member| {
            let thread = member.thread.take();
            member.reset_thread();
            thread
        });
        if let Some(thread) = thread {
            state.threads.remove(&thread);
            state.release_thread(thread);
        }
        drop(state);
        self.shared.send_unsubscribes();
    }

    /// Makes sure that Codex has not loaded `thread`, at most `limit`, so
    /// that the next `thread/resume` loads it with the `config` of the
    /// request (#205). A loaded thread keeps its old `config`: the old bus
    /// URL with a revoked member token, and the old protocol card.
    ///
    /// It sends `thread/unsubscribe` until the result is `notLoaded`. With
    /// `thread_unload_delay_secs = 0`, Codex unloads a thread with no
    /// subscription as soon as no turn of it runs. While a
    /// `thread/unsubscribe` of the thread is open, it waits first. With no
    /// subscription, the client does not see the `turn/started` of an orphan
    /// turn: each orphan turn of the thread gets `turn/interrupt` again at
    /// each check, so that it does not keep the thread loaded. Between two
    /// checks it waits `UNLOAD_POLL`; `thread/closed` or the answer of
    /// another `thread/unsubscribe` ends the wait early. At
    /// `notLoaded`, the reader forgets the late turns of the thread: no turn
    /// of an unloaded thread runs.
    ///
    /// The inner error is the error answer of `thread/unsubscribe`.
    pub(crate) async fn unload_thread(
        &self,
        thread: &SessionId,
        limit: Duration,
    ) -> DriverResult<Result<(), RpcError>> {
        let deadline = Instant::now() + limit;
        let mut changes = self.shared.unloads.subscribe();
        loop {
            let open = {
                let state = self.shared.lock();
                if state.exit.is_some() {
                    return Err(state.exit_error());
                }
                state.unsubscribe_open(thread)
            };
            if !open {
                let left = deadline.saturating_duration_since(Instant::now());
                let limit = self.shared.options.request_timeout.min(left);
                // `unloads` counts its changes. The answer of this request
                // adds one.
                let before = *changes.borrow_and_update();
                let answer = self
                    .shared
                    .request(
                        method::THREAD_UNSUBSCRIBE,
                        protocol::thread_unsubscribe_params(thread),
                        PendingKind::Unsubscribe {
                            thread: thread.clone(),
                        },
                        limit,
                    )
                    .await;
                // Only another change (`thread/closed`, or the answer of
                // another `thread/unsubscribe`) ends the pause below early:
                // mark the change of this answer as seen when it is the only
                // one.
                if *changes.borrow() == before.wrapping_add(1) {
                    changes.borrow_and_update();
                }
                let result = match plain(answer?)? {
                    Ok(result) => result,
                    Err(error) => return Ok(Err(error)),
                };
                if protocol::unsubscribe_status(&result)? == protocol::UnsubscribeStatus::NotLoaded
                {
                    // The reader forgot the late turns of the thread at the
                    // answer.
                    return Ok(Ok(()));
                }
                self.shared.lock().interrupt_orphans(thread);
                self.shared.send_interrupts();
            }
            if Instant::now() >= deadline {
                tracing::debug!("a Codex thread did not unload in time");
                return Err(DriverError::Timeout(limit));
            }
            let wake = (Instant::now() + UNLOAD_POLL).min(deadline);
            tokio::select! {
                _ = changes.changed() => {}
                () = tokio::time::sleep_until(wake) => {}
            }
        }
    }

    /// The servers other than the bus that sent a start status on the thread
    /// of a driver.
    pub(crate) fn started_servers(&self, key: MemberKey) -> Vec<String> {
        self.shared
            .lock()
            .members
            .get(&key)
            .map(|member| member.started_servers.clone())
            .unwrap_or_default()
    }

    /// Waits until the bus server of the thread of a driver sent the start
    /// status `ready` or `failed`, at most `limit`. `None` at the limit.
    pub(crate) async fn wait_bus_startup(
        &self,
        key: MemberKey,
        limit: Duration,
    ) -> Option<McpStartup> {
        let mut changes = self.shared.startup.subscribe();
        let deadline = tokio::time::Instant::now() + limit;
        loop {
            let startup = self
                .shared
                .lock()
                .members
                .get(&key)
                .and_then(|member| member.bus_startup.clone());
            if let Some(startup) = startup
                && matches!(
                    startup.state,
                    McpStartupState::Ready | McpStartupState::Failed
                )
            {
                return Some(startup);
            }
            match tokio::time::timeout_at(deadline, changes.changed()).await {
                Ok(Ok(())) => {}
                Ok(Err(_)) | Err(_) => return None,
            }
        }
    }

    /// Sends `ready` (the `SessionReady` event) and then the events of the
    /// thread that waited. The receiver gets its answer when the supervisor
    /// has each of these events.
    pub(crate) fn ready(
        &self,
        key: MemberKey,
        ready: DriverEvent,
    ) -> DriverResult<oneshot::Receiver<()>> {
        let mut state = self.shared.lock();
        if state.exit.is_some() {
            return Err(state.exit_error());
        }
        let Some(member) = state.members.get_mut(&key) else {
            return Err(DriverError::Protocol("the driver is shut down".into()));
        };
        member.opening = false;
        let (done, flushed) = oneshot::channel();
        member.queue.release_held(ready, done);
        Ok(flushed)
    }

    /// A request with a plain result.
    pub(crate) async fn call(
        &self,
        method: &'static str,
        params: Value,
        limit: Duration,
    ) -> DriverResult<Result<Value, RpcError>> {
        plain(
            self.shared
                .request(method, params, PendingKind::Call, limit)
                .await?,
        )
    }

    /// `thread/start` (`resume` is `None`) or `thread/resume`. A resume binds
    /// its thread to the driver before the request, because Codex sends the
    /// first notifications of the thread before the result (recording
    /// `app-server-resume`). A start binds at the result and gets the
    /// notifications that came before it.
    pub(crate) async fn open_thread(
        &self,
        key: MemberKey,
        method: &'static str,
        params: Value,
        resume: Option<&SessionId>,
        limit: Duration,
    ) -> DriverResult<Result<Value, RpcError>> {
        if let Some(thread) = resume {
            self.shared.lock().bind_thread(key, thread)?;
        }
        let kind = PendingKind::Open {
            member: key,
            start: resume.is_none(),
        };
        plain(self.shared.request(method, params, kind, limit).await?)
    }

    /// `turn/start` for the driver `key`. Returns `TurnRunning` with no
    /// request when its turn did not end: a second `turn/start` would steer
    /// the running turn (#10). When only the late guard of its thread holds
    /// (a late `turn/start` or a late turn, also of a driver that is gone),
    /// or only stale turns of its parser remain, it first waits for them to
    /// end, at most `late_wait` (rule 1 of `ThreadParser`).
    pub(crate) async fn start_turn(
        &self,
        key: MemberKey,
        input: &InputId,
        params: Value,
        limit: Duration,
    ) -> DriverResult<Result<TurnId, RpcError>> {
        let thread = self.claim_turn(key).await?;
        let kind = PendingKind::Turn {
            member: key,
            thread,
            input: input.clone(),
        };
        let result = self
            .shared
            .request(method::TURN_START, params, kind, limit)
            .await;
        match result {
            Ok(Ok(Answer::Turn(turn_id))) => Ok(Ok(turn_id)),
            Ok(Ok(Answer::Value(_))) => {
                Err(DriverError::Protocol("turn/start gave no turn".into()))
            }
            Ok(Err(error)) => Ok(Err(error)),
            // The request guard made a late turn of it: the `TurnRunning`
            // guard of the thread stays until its result or its limit.
            Err(error) => Err(error),
        }
    }

    /// Checks that the driver `key` can start a turn, and marks its
    /// `turn/start` as sent. Returns the thread.
    ///
    /// A turn of the driver itself gives `TurnRunning` at once. For a turn
    /// that Codex started alone, it comes after the forwarder passed the
    /// `TurnStarted` of that turn to the supervisor (issue #200). Two guards
    /// make it wait, together at most `late_wait`: the late guard of the
    /// thread, and the stale turns of its parser (rule 1 of `ThreadParser`;
    /// their `turn/interrupt` went out at the forced end). The end of a late
    /// turn, a late result, the end or the failed interrupt of a stale turn,
    /// the end of the late guard by time and the exit of the process wake
    /// the wait. At `late_wait`, a late guard that still holds gives
    /// `TurnRunning`. Stale turns that still remain are forgotten, and the
    /// `turn/start` goes out: when Codex still runs such a turn, the result
    /// names it, and `prompt` fails with that error. A forgotten stale turn
    /// that did not start becomes an orphan: it gets `turn/interrupt` at its
    /// `turn/started`.
    async fn claim_turn(&self, key: MemberKey) -> DriverResult<SessionId> {
        let mut changes = self.shared.guard_changes.subscribe();
        let mut exited = self.shared.exited.subscribe();
        let deadline = Instant::now() + self.shared.options.late_wait;
        let flushed = loop {
            let guard_until = {
                let mut state = self.shared.lock();
                if state.exit.is_some() {
                    return Err(state.exit_error());
                }
                let Some(member) = state.members.get(&key) else {
                    return Err(DriverError::Protocol("the driver is shut down".into()));
                };
                let Some(thread) = member.thread.clone() else {
                    return Err(DriverError::NoSession);
                };
                if member.opening {
                    return Err(DriverError::NoSession);
                }
                if member.has_turn() {
                    // A turn of the driver itself: `TurnRunning` at once,
                    // after the `TurnStarted` of a turn that Codex started
                    // alone (issue #200).
                    break member.flush_turn_of_codex();
                }
                let stale = member.parser.is_busy();
                let late = state.late_guard(&thread);
                let at_limit = Instant::now() >= deadline;
                if late.is_some() && at_limit {
                    tracing::debug!("the late guard of a Codex thread did not end in time");
                    return Err(DriverError::TurnRunning);
                }
                let Some(member) = state.members.get_mut(&key) else {
                    return Err(DriverError::Protocol("the driver is shut down".into()));
                };
                if stale && at_limit {
                    tracing::debug!("a stale Codex turn did not end in time; it is forgotten");
                    // A stale turn that did not start can still start: it
                    // waits as an orphan for its `turn/started`, and gets
                    // `turn/interrupt` then (issue #181).
                    let unstarted: Vec<String> = member
                        .parser
                        .stale_turns()
                        .into_iter()
                        .filter(|turn| !turn.started)
                        .map(|turn| turn.vendor)
                        .collect();
                    member.parser.forget_stale_turns();
                    for vendor in unstarted {
                        state.add_orphan(thread.clone(), vendor);
                    }
                } else if stale {
                    // Rule 3: in the normal case the interrupts went out at
                    // the forced end, and this finds none.
                    let interrupts = member.take_interrupts();
                    state.interrupts.extend(interrupts);
                }
                if late.is_none() && (!stale || at_limit) {
                    if let Some(member) = state.members.get_mut(&key) {
                        member.turn_requested = true;
                    }
                    return Ok(thread);
                }
                late
            };
            self.shared.send_interrupts();
            // Wake at a change, at the end of the late guard, at the limit,
            // or at the exit of the process.
            let wake = guard_until.map_or(deadline, |until| until.min(deadline));
            tokio::select! {
                _ = changes.changed() => {}
                () = tokio::time::sleep_until(wake) => {}
                _ = exited.wait_for(Option::is_some) => {}
            }
        };
        if let Some(flushed) = flushed {
            self.wait_flush(flushed).await;
        }
        Err(DriverError::TurnRunning)
    }

    /// Waits until the supervisor has each event before the mark `flushed`,
    /// at most the request limit. The loop of `claim_turn` waits at most
    /// `late_wait` (a turn that Codex started alone can start while it waits
    /// for a stale turn), and the flush at most `request_timeout`, so
    /// `prompt` stays in its time budget (`late_wait + request_timeout`).
    /// At the limit, `TurnRunning` goes out
    /// with no `TurnStarted` before it, and the supervisor restarts the
    /// member, as before issue #200.
    async fn wait_flush(&self, flushed: oneshot::Receiver<()>) {
        let limit = self.shared.options.request_timeout;
        if tokio::time::timeout(limit, flushed).await.is_err() {
            tracing::debug!("the events of a Codex turn did not reach the supervisor in time");
        }
    }

    /// Stops the running turn of the driver `key` (design-m3 5.1, 5.3). It
    /// returns after the write and waits for no answer: the result is the
    /// `TurnCompleted` of the turn.
    ///
    /// - A started turn gets `turn/interrupt`. The reasons of denies that
    ///   wait are dropped. When approval requests of the turn wait, the C7
    ///   fallback runs ([`Shared::cancel_after_interrupt`]).
    /// - A turn of the driver with no `turn/started` yet gets its
    ///   `turn/interrupt` at its start (Codex refuses it before, #10).
    /// - With no turn, nothing is sent: a repeat is harmless.
    pub(crate) fn interrupt(&self, key: MemberKey) -> DriverResult<()> {
        let open = {
            let mut state = self.shared.lock();
            // M5 (design-m5 18): a stop of the app ends each turn of the
            // process. The interrupt writes nothing, and it is no error:
            // `StoppedByApp` ends the turn for the supervisor.
            if state.app_stop.is_some() {
                return Ok(());
            }
            if state.exit.is_some() {
                return Err(state.exit_error());
            }
            let Some(member) = state.members.get_mut(&key) else {
                return Err(DriverError::Protocol("the driver is shut down".into()));
            };
            member.steers.clear();
            let Some(thread) = member.thread.clone() else {
                return Ok(());
            };
            match member.parser.active_vendor_turn().map(str::to_owned) {
                Some(vendor) => {
                    let open: Vec<PermissionId> = member
                        .approvals
                        .iter()
                        .filter(|approval| approval.vendor_turn == vendor)
                        .map(|approval| approval.permission.clone())
                        .collect();
                    member.interrupted_turn = Some(vendor.clone());
                    state.interrupts.push((thread, vendor));
                    open
                }
                None => {
                    if member.turn_requested
                        || !member.early.is_empty()
                        || member.parser.waiting_turn().is_some()
                    {
                        member.interrupt_at_start = true;
                    }
                    Vec::new()
                }
            }
        };
        self.shared.send_interrupts();
        if !open.is_empty() {
            self.shared.cancel_after_interrupt(key, open);
        }
        Ok(())
    }

    /// Writes `turn/steer` for `input` into the active turn of the driver
    /// `key` (M4; `docs/design-m4.md`, sections 7.2 and 7.3), with
    /// `expectedTurnId` and `clientUserMessageId` = the input ID. It returns
    /// after the write and waits for no answer. `NotSteerable` when no turn
    /// can take the input ([`Member::steerable_turn`]): nothing is written.
    ///
    /// The parser keeps the input and the line goes to the writer under one
    /// state lock, before the reader can see an item or an answer of it, and
    /// before an exit of the process can end the turn. So the input ends one
    /// time: in the `inputs` of the `TurnCompleted` of its turn, in an
    /// `InputsCancelled`, or (when the write fails) with the error of this
    /// call. The text of the input is never logged.
    ///
    /// Unlike an answer to an approval request, a steer does not check the
    /// writer backlog (`MAX_WRITER_BACKLOG`): the parser bounds the steers
    /// that wait in one turn (`parser::MAX_STEERED_INPUTS`), and each one is
    /// a call of the supervisor.
    pub(crate) fn steer(&self, key: MemberKey, input: &TurnInput) -> DriverResult<()> {
        let (id, answer) = {
            let mut state = self.shared.lock();
            // M5 (design-m5 18): no steer after the start of a stop of the
            // app. The supervisor holds the input, and `StoppedByApp`
            // returns it with no attempt.
            if state.app_stop.is_some() {
                return Err(DriverError::NotSteerable(APP_STOP_NOT_STEERABLE));
            }
            if state.exit.is_some() {
                return Err(state.exit_error());
            }
            let Some(member) = state.members.get_mut(&key) else {
                return Err(DriverError::Protocol("the driver is shut down".into()));
            };
            let vendor = member.steerable_turn()?;
            let Some(thread) = member.thread.clone() else {
                return Err(DriverError::NotSteerable("no running turn"));
            };
            if !member.parser.on_steer(&input.id) {
                return Err(DriverError::NotSteerable(
                    "the turn has this input, or too many steered inputs wait",
                ));
            }
            let params = protocol::turn_steer_input_params(&thread, &vendor, input);
            let (reply, answer) = oneshot::channel();
            let id = state.open_pending(Pending {
                kind: PendingKind::Steer {
                    member: key,
                    thread,
                    vendor,
                    input: input.id.clone(),
                },
                reply,
            });
            if !self
                .shared
                .write(protocol::request(id, method::TURN_STEER, params))
            {
                // No process got the input: it ends with the error of this
                // call, not with an event.
                state.close_pending(id);
                if let Some(member) = state.members.get_mut(&key) {
                    member.parser.steer_refused(&input.id);
                }
                return Err(state.exit_error());
            }
            (id, answer)
        };
        tracing::debug!(
            method = method::TURN_STEER,
            id,
            "Codex request sent with no wait"
        );
        self.shared.watch_detached(id, answer);
        Ok(())
    }

    /// Answers the open approval request `id` of the driver `key` (design-m3
    /// 5.1, 5.3). It returns after the write. A request that is not open (it
    /// was answered or closed) gets nothing. A deny with `reason` sends the
    /// reason to the agent with `turn/steer` when Codex closed the request.
    pub(crate) fn answer(
        &self,
        key: MemberKey,
        id: &PermissionId,
        decision: ApprovalDecision,
        reason: Option<&str>,
    ) -> DriverResult<()> {
        let rpc_id = {
            let mut state = self.shared.lock();
            // M5: after the start of a stop of the app, as after an exit.
            if state.exit.is_some() || state.app_stop.is_some() {
                return Ok(());
            }
            let Some(member) = state.members.get_mut(&key) else {
                return Ok(());
            };
            let Some(index) = member
                .approvals
                .iter()
                .position(|approval| approval.permission == *id)
            else {
                tracing::debug!("an answer to an approval request that is not open");
                return Ok(());
            };
            let approval = member.approvals.remove(index);
            if let Some(reason) = reason.filter(|reason| !reason.trim().is_empty())
                && member.steers.len() < MAX_PENDING_STEERS
            {
                member.steers.push(PendingSteer {
                    rpc_id: approval.rpc_id.clone(),
                    item: approval.item,
                    vendor_turn: approval.vendor_turn,
                    text: format!("{DENY_REASON_PREFIX}{reason}"),
                });
            }
            approval.rpc_id
        };
        tracing::debug!(
            decision = decision.as_str(),
            "the driver answers a Codex approval request"
        );
        if self
            .shared
            .write(protocol::approval_answer(&rpc_id, decision))
        {
            Ok(())
        } else {
            Err(self.shared.lock().exit_error())
        }
    }

    /// `thread/compact/start` on the thread of the driver `key`, then a wait
    /// for the end of the compaction turn, at most `compact_limit` (design-m3
    /// 5.3; #11). The `Compacted { cause: Requested }` event reaches the
    /// supervisor before the return. No turn may run.
    pub(crate) async fn compact(
        &self,
        key: MemberKey,
        limit: Duration,
        compact_limit: Duration,
    ) -> DriverResult<()> {
        let (thread, done) = {
            let mut state = self.shared.lock();
            if state.exit.is_some() {
                return Err(state.exit_error());
            }
            let Some(member) = state.members.get(&key) else {
                return Err(DriverError::Protocol("the driver is shut down".into()));
            };
            let Some(thread) = member.thread.clone().filter(|_| !member.opening) else {
                return Err(DriverError::NoSession);
            };
            if member.has_turn() || member.parser.is_busy() || state.late_guard(&thread).is_some() {
                return Err(DriverError::TurnRunning);
            }
            let Some(member) = state.members.get_mut(&key) else {
                return Err(DriverError::Protocol("the driver is shut down".into()));
            };
            member.parser.expect_compaction();
            let (sender, done) = oneshot::channel();
            member.compaction_done = Some(sender);
            (thread, done)
        };
        let sent = self
            .shared
            .request(
                method::THREAD_COMPACT_START,
                protocol::thread_compact_start_params(&thread),
                PendingKind::Call,
                limit,
            )
            .await;
        let failure = match sent {
            Ok(Ok(_)) => None,
            Ok(Err(error)) => Some(DriverError::Protocol(format!(
                "{} failed: {error}",
                method::THREAD_COMPACT_START
            ))),
            Err(error) => Some(error),
        };
        if let Some(error) = failure {
            self.end_compaction(key, false);
            return Err(error);
        }
        match tokio::time::timeout(compact_limit, done).await {
            Ok(Ok(Ok(()))) => {
                // `Compacted` is in the queue: it reaches the supervisor
                // before the return, as `SessionReady` does.
                let flushed = self
                    .shared
                    .lock()
                    .members
                    .get(&key)
                    .and_then(|member| member.queue.flush());
                if let Some(flushed) = flushed {
                    self.wait_flush(flushed).await;
                }
                Ok(())
            }
            Ok(Ok(Err(text))) => Err(DriverError::Protocol(format!(
                "the compaction failed: {}",
                cut_text(redact_bus_url(&text), MAX_TEXT_BYTES)
            ))),
            Ok(Err(_)) => {
                let state = self.shared.lock();
                Err(if state.exit.is_some() {
                    state.exit_error()
                } else {
                    DriverError::Protocol("the compaction ended with no result".into())
                })
            }
            Err(_) => {
                self.end_compaction(key, true);
                Err(DriverError::Timeout(compact_limit))
            }
        }
    }

    /// A compaction that failed (`abandon: false`: no compaction turn comes)
    /// or that did not end in its limit (`abandon: true`: its turn gets
    /// `turn/interrupt`).
    fn end_compaction(&self, key: MemberKey, abandon: bool) {
        {
            let mut state = self.shared.lock();
            let Some(member) = state.members.get_mut(&key) else {
                return;
            };
            member.compaction_done = None;
            if abandon {
                member.parser.abandon_compaction();
            } else {
                member.parser.cancel_compaction();
            }
            let interrupts = member.take_interrupts();
            state.interrupts.extend(interrupts);
        }
        self.shared.send_interrupts();
        self.shared
            .guard_changes
            .send_modify(|count| *count = count.wrapping_add(1));
    }

    /// Drops this handle. When it was the last handle, the process stops,
    /// and this call waits until the process ended, at most a limit. Two
    /// drivers that release at the same time: the one whose drop is the last
    /// one sees the stop and waits.
    pub(crate) async fn release(server: Arc<Self>) {
        let shared = Arc::clone(&server.shared);
        drop(server);
        if !*shared.stop.borrow() {
            return;
        }
        let mut exited = shared.exited.subscribe();
        let grace = shared.options.stop_grace;
        let limit = grace * 3 + Duration::from_millis(500);
        if tokio::time::timeout(limit, exited.wait_for(Option::is_some))
            .await
            .is_err()
        {
            tracing::warn!("the Codex app-server did not stop in time");
        }
    }
}

impl Drop for AppServer {
    fn drop(&mut self) {
        // The process task does the stop procedure.
        self.shared.stop.send_replace(true);
    }
}

fn plain(answer: Result<Answer, RpcError>) -> DriverResult<Result<Value, RpcError>> {
    match answer {
        Ok(Answer::Value(value)) => Ok(Ok(value)),
        Ok(Answer::Turn(_)) => Err(DriverError::Protocol("an unexpected turn answer".into())),
        Err(error) => Ok(Err(error)),
    }
}

/// Sends `initialize` and `initialized` one time for the process (#8).
async fn handshake(shared: Arc<Shared>) {
    let params = protocol::initialize_params(CLIENT_NAME, env!("CARGO_PKG_VERSION"));
    let limit = shared.options.handshake_timeout;
    let result = match shared
        .request(method::INITIALIZE, params, PendingKind::Call, limit)
        .await
    {
        Ok(Ok(_)) => {
            if shared.write(protocol::notification(method::INITIALIZED, json!({}))) {
                Ok(())
            } else {
                Err(HandshakeFailure::Exited(None))
            }
        }
        Ok(Err(error)) => Err(HandshakeFailure::Refused(error.to_string())),
        Err(DriverError::Timeout(limit)) => Err(HandshakeFailure::Timeout(limit)),
        Err(DriverError::Exited { code }) => Err(HandshakeFailure::Exited(code)),
        Err(error) => Err(HandshakeFailure::Refused(error.to_string())),
    };
    match &result {
        Ok(()) => tracing::debug!("the Codex app-server is initialized"),
        Err(failure) => {
            // Issue #361 (F19 of the review): the text of the CLI can hold a
            // path or a line of its configuration. Only the kind goes above
            // debug.
            tracing::warn!(
                kind = failure.kind(),
                "the Codex app-server handshake failed"
            );
            tracing::debug!(?failure, "the Codex app-server handshake failed");
            shared.stop.send_replace(true);
        }
    }
    shared.ready.send_replace(Some(result));
}

/// The process task: it reads stdout, and it ends the child.
async fn run_process(
    shared: Arc<Shared>,
    mut control: ChildControl,
    stdout: ChildStdout,
    writer: JoinHandle<()>,
    stderr: JoinHandle<()>,
) {
    let grace = shared.options.stop_grace;
    let mut stop = shared.stop.subscribe();
    let stop_requested = async move {
        // An error: each sender is gone. That is a stop too.
        let _ = stop.wait_for(|stop| *stop).await;
    };
    let reader = read_stdout(stdout, Arc::clone(&shared));
    tokio::pin!(reader, stop_requested);
    let info = tokio::select! {
        info = control.wait() => {
            // Route the lines that are still in the pipe.
            let _ = tokio::time::timeout(grace, &mut reader).await;
            info
        }
        () = &mut reader => {
            tracing::debug!("the stdout of the Codex app-server closed");
            end_child(&shared, &mut control, grace).await
        }
        () = &mut stop_requested => {
            let info = end_child(&shared, &mut control, grace).await;
            let _ = tokio::time::timeout(grace, &mut reader).await;
            info
        }
    };
    writer.abort();
    stderr.abort();
    shared.finish(info);
    tracing::info!(
        code = ?info.code,
        signal = ?info.signal,
        "the Codex app-server process ended"
    );
}

/// Closes stdin, waits `grace` for the exit, then runs the stop procedure.
async fn end_child(shared: &Shared, control: &mut ChildControl, grace: Duration) -> ExitInfo {
    let _ = shared.writer.send(WriterMessage::Close);
    match tokio::time::timeout(grace, control.wait()).await {
        Ok(info) => info,
        Err(_) => control.stop(grace).await,
    }
}

async fn read_stdout(stdout: ChildStdout, shared: Arc<Shared>) {
    let mut reader = BufReader::new(stdout);
    let mut buffer = Vec::new();
    let limit = shared.options.max_line_bytes;
    loop {
        match read_line(&mut reader, &mut buffer, limit).await {
            Ok(Line::Complete) => match std::str::from_utf8(&buffer) {
                Ok(line) => shared.handle_line(line),
                Err(_) => tracing::debug!("Codex sent a line that is not UTF-8; it is skipped"),
            },
            Ok(Line::TooLong) => {
                tracing::debug!(limit, "Codex sent a line over the limit; it is skipped");
                shared.decline_unread_request(&buffer);
            }
            Ok(Line::End) => return,
            Err(error) => {
                tracing::debug!(%error, "cannot read the stdout of the Codex app-server");
                return;
            }
        }
    }
}

async fn write_stdin(
    mut stdin: ChildStdin,
    mut lines: mpsc::UnboundedReceiver<WriterMessage>,
    backlog: Arc<AtomicUsize>,
) {
    while let Some(message) = lines.recv().await {
        let WriterMessage::Line(line) = message else {
            break;
        };
        let written = write_line(&mut stdin, &line).await;
        backlog.fetch_sub(line.len(), Ordering::SeqCst);
        if let Err(error) = written {
            tracing::debug!(%error, "cannot write to the stdin of the Codex app-server");
            break;
        }
    }
    // The drop of `stdin` closes the pipe.
}

async fn write_line(stdin: &mut ChildStdin, line: &str) -> io::Result<()> {
    stdin.write_all(line.as_bytes()).await?;
    stdin.flush().await
}

/// Reads stderr to its end, so that the pipe never fills. A line can hold the
/// bus URL or a path of the user: only trace level, with no token.
async fn drain_stderr(stderr: ChildStderr) {
    let mut reader = BufReader::new(stderr);
    let mut buffer = Vec::new();
    loop {
        match read_line(&mut reader, &mut buffer, STDERR_LINE_BYTES).await {
            Ok(Line::Complete) => {
                let text = redact_bus_url(&String::from_utf8_lossy(&buffer));
                tracing::trace!(line = short(&text), "Codex stderr");
            }
            Ok(Line::TooLong) => {}
            Ok(Line::End) | Err(_) => return,
        }
    }
}

/// The result of one [`read_line`].
#[derive(Debug, PartialEq, Eq)]
enum Line {
    /// `buffer` holds one line, with no line end.
    Complete,
    /// The line had more than the limit. It is skipped. `buffer` holds at
    /// most [`LONG_LINE_HEAD`] bytes of its start.
    TooLong,
    /// End of file.
    End,
}

/// The bytes of the start of a line over the limit that [`read_line`] keeps:
/// enough for the method and the `id` of a request.
const LONG_LINE_HEAD: usize = 256;

/// Reads one line into `buffer`, and keeps at most `limit` bytes. A longer
/// line is read to its end and skipped, so the buffer never holds more than
/// `limit` bytes. Of a longer line, the buffer keeps its first
/// [`LONG_LINE_HEAD`] bytes (at most `limit`).
async fn read_line<R: AsyncBufRead + Unpin>(
    reader: &mut R,
    buffer: &mut Vec<u8>,
    limit: usize,
) -> io::Result<Line> {
    buffer.clear();
    let mut too_long = false;
    let mut any = false;
    loop {
        let available = reader.fill_buf().await?;
        if available.is_empty() {
            return Ok(match (any, too_long) {
                (false, _) => Line::End,
                (true, true) => Line::TooLong,
                (true, false) => Line::Complete,
            });
        }
        any = true;
        let (used, found) = match available.iter().position(|byte| *byte == b'\n') {
            Some(end) => (end + 1, true),
            None => (available.len(), false),
        };
        if !too_long {
            let content = &available[..if found { used - 1 } else { used }];
            if buffer.len() + content.len() > limit {
                too_long = true;
                let head = LONG_LINE_HEAD.min(limit);
                buffer.truncate(head);
                let room = head - buffer.len();
                buffer.extend_from_slice(&content[..room.min(content.len())]);
            } else {
                buffer.extend_from_slice(content);
            }
        }
        reader.consume(used);
        if found {
            return Ok(if too_long {
                Line::TooLong
            } else {
                Line::Complete
            });
        }
    }
}

/// At most 64 bytes of a text from the CLI, for a log line or an error text.
pub(crate) fn short(text: &str) -> &str {
    let mut end = text.len().min(64);
    while !text.is_char_boundary(end) {
        end -= 1;
    }
    &text[..end]
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::drivers::StopReason;

    async fn lines(input: &[u8], limit: usize) -> Vec<(Line, Vec<u8>)> {
        let mut reader = BufReader::with_capacity(4, input);
        let mut buffer = Vec::new();
        let mut out = Vec::new();
        loop {
            let line = read_line(&mut reader, &mut buffer, limit).await.unwrap();
            if line == Line::End {
                return out;
            }
            out.push((line, buffer.clone()));
        }
    }

    #[tokio::test]
    async fn read_line_keeps_at_most_the_limit_and_skips_a_longer_line() {
        let out = lines(b"short\nthis line is too long\n\nend", 8).await;
        assert_eq!(
            out,
            vec![
                (Line::Complete, b"short".to_vec()),
                (Line::TooLong, b"this lin".to_vec()),
                (Line::Complete, Vec::new()),
                (Line::Complete, b"end".to_vec()),
            ]
        );
        // A line of exactly the limit is kept.
        let out = lines(b"12345678\n123456789\n", 8).await;
        assert_eq!(out[0], (Line::Complete, b"12345678".to_vec()));
        assert_eq!(out[1].0, Line::TooLong);
        // A long last line with no line end.
        let out = lines(b"0123456789", 4).await;
        assert_eq!(out, vec![(Line::TooLong, b"0123".to_vec())]);
    }

    #[test]
    fn short_cuts_at_a_character_boundary() {
        let text = "é".repeat(40);
        let cut = short(&text);
        assert!(cut.len() <= 64);
        assert!(text.starts_with(cut));
        assert_eq!(short("abc"), "abc");
    }

    fn queue(bytes: usize, events: usize) -> Arc<EventQueue> {
        let options = CodexOptions {
            queue_bytes: bytes,
            queue_events: events,
            ..CodexOptions::default()
        };
        Arc::new(EventQueue::new(&options, TaskCounter::default()))
    }

    /// Takes each event out of the queue, as the forwarder does.
    fn take(queue: &EventQueue) -> Vec<DriverEvent> {
        let mut state = queue.lock();
        let items: Vec<DriverEvent> = state
            .items
            .drain(..)
            .filter_map(|(item, _)| match item {
                Forward::Event(event) => Some(event),
                Forward::Flush(_) => None,
            })
            .collect();
        state.bytes = 0;
        items
    }

    fn delta(text: &str) -> DriverEvent {
        DriverEvent::TextDelta { text: text.into() }
    }

    fn usage(tokens: u64) -> DriverEvent {
        DriverEvent::Usage {
            context_tokens: tokens,
            context_window: None,
            input: 0,
            output: 0,
        }
    }

    fn completed() -> DriverEvent {
        DriverEvent::TurnCompleted {
            turn_id: TurnId::from("t"),
            stop: StopReason::Completed,
            inputs: Vec::new(),
        }
    }

    #[test]
    fn the_queue_keeps_its_budget_and_each_lifecycle_event() {
        let queue = queue(10_000, 4);
        let tool = || DriverEvent::ToolCall {
            id: "c".into(),
            name: "commandExecution".into(),
            input: json!({ "command": "x".repeat(100) }),
        };
        assert!(!queue.push(DriverEvent::TurnStarted {
            turn_id: TurnId::from("t")
        }));
        assert!(!queue.push(delta("a")));
        assert!(!queue.push(tool()));
        assert!(!queue.push(delta("b")));
        // The fifth event is over the budget of 4 events: an overflow starts
        // one time.
        assert!(queue.push(delta("c")));
        assert!(!queue.push(tool()));
        assert!(!queue.push(usage(1)));
        assert!(!queue.push(usage(2)));
        assert!(!queue.push(delta("d")));
        {
            let state = queue.lock();
            assert_eq!(state.items.len(), 4);
            assert!(state.bytes <= 1000 + queue.join_cap());
        }
        // A lifecycle event always goes in, after one counted marker and the
        // newest usage.
        assert!(!queue.push(completed()));
        let got = take(&queue);
        assert_eq!(got.len(), 7, "{got:?}");
        assert_eq!(got[3], delta("bcd"));
        let DriverEvent::Error {
            message,
            kind: ErrorKind::Other,
            recoverable: true,
        } = &got[4]
        else {
            panic!("{got:?}");
        };
        // One tool call and one older usage were dropped, two deltas joined.
        assert!(message.contains("2 events were dropped"), "{message}");
        assert!(message.contains("2 text parts were joined"), "{message}");
        assert_eq!(got[5], usage(2));
        assert_eq!(got[6], completed());
        // The next episode starts again.
        for _ in 0..4 {
            queue.push(delta("x"));
        }
        assert!(queue.push(delta("y")));
    }

    #[test]
    fn the_joined_text_of_an_episode_has_a_cap() {
        let queue = queue(400, 1000);
        queue.push(delta(&"a".repeat(200)));
        let part = "b".repeat(40);
        for _ in 0..20 {
            queue.push(delta(&part));
        }
        let state = queue.lock();
        // The budget, plus at most the join cap (a quarter of the budget).
        assert!(state.bytes <= 400 + 100, "{}", state.bytes);
        assert!(state.overflow.dropped > 0);
        drop(state);
        let (bytes, _) = queue.counters.queue_high_water();
        assert!(bytes <= 500, "{bytes}");
    }

    #[test]
    fn a_large_tool_input_and_error_text_are_cut_with_a_mark() {
        let big = "x".repeat(3 * MAX_TOOL_INPUT_BYTES);
        let event = bound_event(DriverEvent::ToolCall {
            id: "c".into(),
            name: "fileChange".into(),
            input: json!({ "changes": [{ "path": "a", "diff": big }, { "path": "b" }] }),
        });
        let DriverEvent::ToolCall { input, .. } = &event else {
            panic!()
        };
        let text = input.to_string();
        assert!(text.len() <= MAX_TOOL_INPUT_BYTES + 256, "{}", text.len());
        assert!(text.contains(CUT_MARK));
        // The keys are in order: `diff` takes the budget and is cut, and the
        // rest of the input is one mark.
        let diff = input["changes"][0]["diff"].as_str().unwrap();
        assert!(diff.ends_with(CUT_MARK));
        assert!(diff.len() < MAX_TOOL_INPUT_BYTES + CUT_MARK.len());
        assert_eq!(input["changes"][0][CUT_MARK], true);
        let event = bound_event(DriverEvent::Error {
            message: "é".repeat(MAX_TEXT_BYTES),
            kind: ErrorKind::Other,
            recoverable: false,
        });
        let DriverEvent::Error { message, .. } = &event else {
            panic!()
        };
        assert!(message.ends_with(CUT_MARK));
        assert!(message.len() <= MAX_TEXT_BYTES + CUT_MARK.len());
        // #490: one text of the thinking summary has the limit of a text.
        let event = bound_event(DriverEvent::ThinkingDelta {
            text: "x".repeat(MAX_TOOL_INPUT_BYTES + 1),
            new_part: true,
        });
        let DriverEvent::ThinkingDelta { text, new_part } = &event else {
            panic!()
        };
        assert!(*new_part && text.ends_with(CUT_MARK));
        assert!(text.len() <= MAX_TOOL_INPUT_BYTES + CUT_MARK.len());
        // #490: a tool result that the parser cut, with its mark, stays whole.
        let summary =
            crate::drivers::cut_tool_result("x".repeat(MAX_TOOL_RESULT_BYTES), 9_000_000_000);
        let event = DriverEvent::ToolResult {
            id: "c".into(),
            ok: true,
            summary,
        };
        assert!(bound_event(event.clone()) == event);
        // A small input stays as it is.
        let small = json!({ "to": ["a"], "body": "b" });
        assert_eq!(bound_value(small.clone(), MAX_TOOL_INPUT_BYTES), small);
        // Many keys: the rest is one mark, and the memory is in the limit.
        let mut wide = Map::new();
        for index in 0..1000 {
            wide.insert(format!("key-{index}"), json!("v".repeat(100)));
        }
        let limit = 64 * 1024;
        let bounded = bound_value(Value::Object(wide.clone()), limit);
        assert!(value_memory(&bounded) <= limit);
        assert_eq!(bounded[CUT_MARK], true);
        // A limit smaller than the room of the marks: one mark.
        let bounded = bound_value(Value::Object(wide), 1024);
        assert_eq!(bounded, Value::from(CUT_MARK));
    }

    fn member() -> (Member, Arc<EventQueue>) {
        let queue = queue(8 * 1024 * 1024, 4096);
        (Member::new(Arc::clone(&queue)), queue)
    }

    #[test]
    fn a_blocked_turn_ends_one_time_with_an_error_and_the_next_turn_works() {
        let (mut member, queue) = member();
        member.thread = Some(SessionId::from("t"));
        let input = InputId::from("in-1");
        member.turn_requested = true;
        assert!(member.has_turn());
        let turn = member
            .parser
            .on_turn_start_result(&input, &json!({ "turn": { "id": "v1" } }))
            .unwrap();
        member.turn_requested = false;
        assert!(member.has_turn());
        for event in member
            .parser
            .on_notification(
                "turn/started",
                &json!({ "threadId": "t", "turn": { "id": "v1" } }),
            )
            .unwrap()
        {
            member.deliver(event);
        }
        let params = json!({ "threadId": "t", "turn": { "id": "v1", "status": "weird" } });
        let error = member
            .parser
            .on_notification("turn/completed", &params)
            .unwrap_err();
        member.on_parse_error("turn/completed", &error);
        // A second refused end gives nothing: the turn ended.
        if let Err(error) = member.parser.on_notification("turn/completed", &params) {
            member.on_parse_error("turn/completed", &error);
        }
        let got = take(&queue);
        assert_eq!(got.len(), 3, "{got:?}");
        assert!(matches!(&got[0], DriverEvent::TurnStarted { turn_id } if *turn_id == turn));
        assert!(matches!(
            &got[1],
            DriverEvent::Error {
                kind: ErrorKind::Other,
                recoverable: false,
                ..
            }
        ));
        assert_eq!(
            got[2],
            DriverEvent::TurnCompleted {
                turn_id: turn,
                stop: StopReason::Failed,
                inputs: vec![input],
            }
        );
        assert!(!member.has_turn());
        // A parser error that blocks nothing gives no event.
        let error = member
            .parser
            .on_notification("item/agentMessage/delta", &json!({ "threadId": "t" }))
            .unwrap_err();
        member.on_parse_error("item/agentMessage/delta", &error);
        assert!(take(&queue).is_empty());
        // The next turn works.
        let next = member
            .parser
            .on_notification(
                "turn/started",
                &json!({ "threadId": "t", "turn": { "id": "v2" } }),
            )
            .unwrap();
        assert_eq!(next.len(), 1);
    }

    /// While a thread opens, its events wait in the queue, under the budget,
    /// and `SessionReady` goes in front of them.
    #[tokio::test]
    async fn the_events_of_an_opening_thread_wait_and_session_ready_comes_first() {
        let queue = queue(100_000, 8);
        let tasks = TaskCounter::default();
        let (events, mut receiver) = mpsc::channel(256);
        queue.push(delta("before"));
        queue.hold();
        let forwarder = tasks.spawn(forward(Arc::clone(&queue), events));
        queue.push(usage(1));
        for _ in 0..20 {
            queue.push(delta("x"));
        }
        assert_eq!(receiver.recv().await, Some(delta("before")));
        tokio::task::yield_now().await;
        assert!(receiver.try_recv().is_err(), "an event passed the hold");
        // The budget holds also for the events that wait.
        assert!(queue.lock().items.len() <= 8);
        let ready = DriverEvent::SessionReady {
            session_id: SessionId::from("t"),
            route: crate::model::Route::Subscription,
        };
        let (done, flushed) = oneshot::channel();
        queue.release_held(ready.clone(), done);
        flushed.await.unwrap();
        let mut got = Vec::new();
        while let Ok(event) = receiver.try_recv() {
            got.push(event);
        }
        assert_eq!(got[0], ready);
        assert_eq!(got[1], usage(1));
        // The forwarder released the bytes of each sent event.
        assert_eq!(queue.lock().bytes, 0);
        // A thread that does not open drops its events.
        queue.hold();
        queue.push(delta("lost"));
        queue.discard_held();
        assert!(queue.lock().items.is_empty());
        queue.end(true);
        forwarder.await.unwrap();
    }

    /// Issue #200, review of PR #202 (P2-1): the mark of `flush` goes after
    /// each item that waits. With the `TurnStarted` still in the queue behind
    /// other events, and a channel of one event, the mark gets its answer
    /// only after the receiver has the `TurnStarted`.
    #[tokio::test]
    async fn the_flush_mark_is_answered_only_after_each_earlier_event() {
        let queue = queue(100_000, 64);
        let tasks = TaskCounter::default();
        let (events, mut receiver) = mpsc::channel(1);
        let started = DriverEvent::TurnStarted {
            turn_id: TurnId::from("alone"),
        };
        let earlier = [delta("a"), usage(1), delta("b")];
        for event in &earlier {
            queue.push(event.clone());
        }
        queue.push(started.clone());
        // The mark goes in before the forwarder runs: each event still
        // waits in the queue.
        let mut flushed = queue.flush().expect("the queue did not end");
        let forwarder = tasks.spawn(forward(Arc::clone(&queue), events));
        // The channel holds one event, so the `TurnStarted` is not in it
        // before the receiver has each earlier event.
        for event in &earlier {
            for _ in 0..8 {
                tokio::task::yield_now().await;
            }
            assert!(
                matches!(flushed.try_recv(), Err(oneshot::error::TryRecvError::Empty)),
                "the mark got its answer while the TurnStarted waited, before {event:?}"
            );
            assert_eq!(receiver.recv().await.as_ref(), Some(event));
        }
        assert_eq!(receiver.recv().await, Some(started));
        tokio::time::timeout(Duration::from_secs(5), flushed)
            .await
            .expect("no answer of the mark")
            .expect("the mark was dropped");
        // A queue that ended gives no mark.
        queue.end(true);
        assert!(queue.flush().is_none());
        forwarder.await.unwrap();
    }

    /// The forwarder releases the memory of each event that it sent, so the
    /// budget is for the events that wait, not for each event of a driver.
    #[tokio::test]
    async fn the_forwarder_releases_the_bytes_of_each_sent_event() {
        let queue = queue(4096, 4096);
        let tasks = TaskCounter::default();
        let (events, mut receiver) = mpsc::channel(4);
        let forwarder = tasks.spawn(forward(Arc::clone(&queue), events));
        for round in 0..200 {
            assert!(!queue.push(delta(&"y".repeat(500))), "round {round}");
            assert_eq!(receiver.recv().await, Some(delta(&"y".repeat(500))));
        }
        while queue.lock().bytes != 0 {
            tokio::task::yield_now().await;
        }
        queue.end(true);
        forwarder.await.unwrap();
    }

    fn fatal(text: &str) -> DriverEvent {
        DriverEvent::Error {
            message: text.into(),
            kind: ErrorKind::Other,
            recoverable: false,
        }
    }

    /// P2-1 of round 2: no class of event passes the budget with no limit.
    /// A flood of fatal errors keeps only the newest; the first starts the
    /// episode.
    #[test]
    fn a_flood_of_any_class_stays_in_the_budget() {
        let budget = 64 * 1024;
        let queue = queue(budget, 128);
        let started = TurnId::from("p");
        queue.prompted(started.clone());
        assert!(!queue.push(DriverEvent::TurnStarted {
            turn_id: started.clone()
        }));
        let mut episodes = 0;
        for index in 0..2000 {
            if queue.push(fatal(&format!("{index} {}", "e".repeat(4000)))) {
                episodes += 1;
            }
            if queue.push(DriverEvent::Compacted {
                cause: crate::drivers::CompactionCause::Provider,
                before_tokens: Some(index),
            }) {
                episodes += 1;
            }
            if queue.push(DriverEvent::Error {
                message: "login".into(),
                kind: ErrorKind::LoginNeeded,
                recoverable: false,
            }) {
                episodes += 1;
            }
            // A turn that Codex started alone, and its end.
            let other = TurnId::from(format!("o-{index}"));
            queue.push(DriverEvent::TurnStarted {
                turn_id: other.clone(),
            });
            queue.push(DriverEvent::TurnCompleted {
                turn_id: other,
                stop: StopReason::Completed,
                inputs: Vec::new(),
            });
        }
        // One episode, or two: the kept end of a turn that went in just under
        // the budget ends the first one.
        assert!((1..=2).contains(&episodes), "{episodes}");
        // The bound: the budget, plus one episode end (the marker and four
        // slots, each at most 8 KiB) and the few kept events.
        let bound = budget + 5 * (MAX_TEXT_BYTES + 512) + 4096;
        {
            let state = queue.lock();
            assert!(state.bytes <= bound, "{}", state.bytes);
            assert!(state.items.len() <= 128 + 8);
        }
        // `Exited` and the end of the prompted turn always go in, after the
        // marker and the slots.
        queue.push(DriverEvent::TurnCompleted {
            turn_id: started.clone(),
            stop: StopReason::Failed,
            inputs: Vec::new(),
        });
        queue.push(DriverEvent::Exited { code: Some(1) });
        let (bytes, events) = queue.counters.queue_high_water();
        assert!(bytes <= bound, "{bytes}");
        assert!(events <= 128 + 8, "{events}");
        let got = take(&queue);
        let tail = &got[got.len() - 6..];
        assert!(
            matches!(&tail[0], DriverEvent::Error { recoverable: true, message, .. } if message.contains("dropped"))
        );
        assert!(matches!(
            &tail[1],
            DriverEvent::Error {
                kind: ErrorKind::LoginNeeded,
                ..
            }
        ));
        assert!(
            matches!(&tail[2], DriverEvent::Error { message, .. } if message.starts_with("1999 "))
        );
        assert!(matches!(
            &tail[3],
            DriverEvent::Compacted {
                before_tokens: Some(1999),
                ..
            }
        ));
        assert!(
            matches!(&tail[4], DriverEvent::TurnCompleted { turn_id, stop: StopReason::Failed, .. } if *turn_id == started)
        );
        assert_eq!(tail[5], DriverEvent::Exited { code: Some(1) });
        // Each turn that went in also ends in the queue: no `TurnCompleted`
        // without its `TurnStarted`, and the reverse.
        let mut open = Vec::new();
        for event in &got {
            match event {
                DriverEvent::TurnStarted { turn_id } => open.push(turn_id.clone()),
                DriverEvent::TurnCompleted { turn_id, .. } => {
                    let index = open.iter().position(|turn| turn == turn_id).unwrap();
                    open.remove(index);
                }
                _ => {}
            }
        }
        assert!(open.is_empty(), "{open:?}");
    }

    /// The charge of the queue is exact: `bytes` is the sum of the charge of
    /// each item, and each charge is the `event_memory` of its event now
    /// (also after a join). The byte budget binds text before the event
    /// count: the real text in the queue stays under the budget and the
    /// join cap.
    #[test]
    fn the_byte_budget_binds_text_and_each_charge_is_exact() {
        let budget = 8 * 1024;
        let queue = queue(budget, 100_000);
        let check = |queue: &EventQueue| {
            let state = queue.lock();
            let mut sum = 0;
            let mut text = 0;
            for (item, size) in &state.items {
                if let Forward::Event(event) = item {
                    assert_eq!(*size, event_memory(event), "{event:?}");
                    if let DriverEvent::TextDelta { text: delta } = event {
                        text += delta.capacity();
                    }
                }
                sum += size;
            }
            assert_eq!(state.bytes, sum + state.in_flight);
            text
        };
        for index in 0..400 {
            queue.push(delta(&format!("{index:03}-{}", "t".repeat(200))));
            let text = check(&queue);
            assert!(text <= budget + queue.join_cap(), "{text}");
        }
        assert!(queue.lock().overflow.joined > 0);
        assert!(queue.lock().overflow.dropped > 0);
        // A kept event ends the episode; the next text goes the same way.
        queue.push(DriverEvent::Exited { code: None });
        for _ in 0..100 {
            queue.push(delta(&"u".repeat(300)));
            check(&queue);
        }
    }

    /// Round 3: a dropped Codex turn keeps its end out also after the queue
    /// drained; the first `LoginNeeded` stays; no text joins across a hold;
    /// a failed open ends its episode.
    #[test]
    fn the_slots_and_the_hold_keep_their_rules() {
        // The end of a dropped Codex turn, after a drain.
        let queue = queue(100_000, 1);
        queue.push(delta("fill"));
        let other = TurnId::from("other");
        assert!(queue.push(DriverEvent::TurnStarted {
            turn_id: other.clone()
        }));
        take(&queue);
        queue.push(DriverEvent::TurnCompleted {
            turn_id: other,
            stop: StopReason::Completed,
            inputs: Vec::new(),
        });
        assert!(take(&queue).is_empty());

        // The first `LoginNeeded` of an episode stays.
        let queue = queue_with(100_000, 1);
        queue.push(delta("fill"));
        for text in ["first login error", "second login error"] {
            queue.push(DriverEvent::Error {
                message: text.into(),
                kind: ErrorKind::LoginNeeded,
                recoverable: false,
            });
        }
        queue.push(DriverEvent::Exited { code: None });
        let got = take(&queue);
        assert!(got.iter().any(|event| matches!(event, DriverEvent::Error { message, .. } if message == "first login error")));
        assert!(!got.iter().any(|event| matches!(event, DriverEvent::Error { message, .. } if message == "second login error")));

        // #217: the first `RateLimited` of an episode stays in its own slot,
        // also with later fatal errors, and comes before the end of the turn.
        let queue = queue_with(100_000, 1);
        let prompted = TurnId::from("p");
        queue.prompted(prompted.clone());
        queue.push(delta("fill"));
        for (text, resets_at) in [("first limit", Some(1)), ("second limit", None)] {
            queue.push(DriverEvent::Error {
                message: text.into(),
                kind: ErrorKind::RateLimited { resets_at },
                recoverable: false,
            });
        }
        queue.push(fatal("a later fatal error"));
        queue.push(DriverEvent::TurnCompleted {
            turn_id: prompted,
            stop: StopReason::Failed,
            inputs: Vec::new(),
        });
        let got = take(&queue);
        let position = |pick: &dyn Fn(&DriverEvent) -> bool| got.iter().position(pick);
        let limit = position(&|event| {
            matches!(event, DriverEvent::Error {
                message,
                kind: ErrorKind::RateLimited { resets_at: Some(1) },
                recoverable: false,
            } if message == "first limit")
        })
        .unwrap();
        let end = position(&|event| matches!(event, DriverEvent::TurnCompleted { .. })).unwrap();
        assert!(limit < end, "{got:?}");
        assert!(!got.iter().any(
            |event| matches!(event, DriverEvent::Error { message, .. } if message == "second limit")
        ));
        assert!(got.iter().any(|event| matches!(event, DriverEvent::Error { message, .. } if message == "a later fatal error")));

        // No join into a text that waits before the hold.
        let queue = queue_with(100_000, 1);
        queue.push(delta("before"));
        queue.hold();
        queue.push(delta("held"));
        assert_eq!(take(&queue), [delta("before")]);

        // A failed open ends its overflow episode: no marker later.
        let queue = queue_with(100_000, 1);
        queue.hold();
        queue.push(delta("a"));
        queue.push(delta("b"));
        assert!(queue.lock().overflow.active);
        queue.discard_held();
        queue.push(DriverEvent::Exited { code: None });
        assert_eq!(take(&queue), [DriverEvent::Exited { code: None }]);
    }

    fn queue_with(bytes: usize, events: usize) -> Arc<EventQueue> {
        queue(bytes, events)
    }

    /// Round 3, P3-1 and P3-8: a turn whose `TurnStarted` was dropped over
    /// the budget and then became the turn of `prompt` gets its start back;
    /// a turn that Codex started alone and that is dropped in an open
    /// episode asks for its interrupt.
    #[test]
    fn a_dropped_start_comes_back_for_prompt_and_a_dropped_codex_turn_asks_an_interrupt() {
        let queue = queue(100_000, 1);
        queue.push(delta("fill"));
        let turn = TurnId::from("p");
        assert!(queue.push(DriverEvent::TurnStarted {
            turn_id: turn.clone()
        }));
        // In the same episode, another dropped Codex turn asks again.
        assert!(queue.push(DriverEvent::TurnStarted {
            turn_id: TurnId::from("q")
        }));
        queue.prompted(TurnId::from("q"));
        queue.push(DriverEvent::TurnCompleted {
            turn_id: TurnId::from("q"),
            stop: StopReason::Completed,
            inputs: Vec::new(),
        });
        let got = take(&queue);
        let starts = got
            .iter()
            .filter(|event| matches!(event, DriverEvent::TurnStarted { turn_id } if turn_id.as_str() == "q"))
            .count();
        let ends = got
            .iter()
            .filter(|event| matches!(event, DriverEvent::TurnCompleted { turn_id, .. } if turn_id.as_str() == "q"))
            .count();
        assert_eq!((starts, ends), (1, 1), "{got:?}");
    }

    /// Round 3, P3-6 and P3-7: a notification with a long turn ID is
    /// skipped; a server request gets no answer while the writer is behind.
    #[test]
    fn a_long_id_is_skipped_and_a_full_writer_gets_no_answer() {
        let (shared, mut lines) = shared();
        let (key, queue) = add(&shared);
        shared
            .lock()
            .bind_thread(key, &SessionId::from("t"))
            .unwrap();
        let long = "x".repeat(MAX_ID_BYTES + 1);
        shared.on_notification(
            "turn/started",
            &json!({ "threadId": "t", "turn": { "id": long } }),
        );
        assert!(!shared.lock().members[&key].parser.has_turn());
        assert!(queue.lock().items.is_empty());
        shared.on_server_request(&json!(1), "item/tool/requestUserInput", &json!({}));
        assert!(matches!(lines.try_recv(), Ok(WriterMessage::Line(_))));
        shared
            .backlog
            .store(MAX_WRITER_BACKLOG + 1, Ordering::SeqCst);
        shared.on_server_request(&json!(2), "item/tool/requestUserInput", &json!({}));
        assert!(lines.try_recv().is_err());
        shared.backlog.store(0, Ordering::SeqCst);
        shared.on_server_request(&json!("y".repeat(MAX_ID_BYTES)), "x", &json!({}));
        assert!(lines.try_recv().is_err());
    }

    #[test]
    fn a_start_status_names_only_other_servers() {
        let (mut member, _queue) = member();
        assert!(member.note_server(&json!({ "name": "room", "status": "starting" })));
        assert!(member.note_server(&json!({ "name": "room", "status": "ready" })));
        assert_eq!(
            member.bus_startup.as_ref().map(|startup| startup.state),
            Some(McpStartupState::Ready)
        );
        assert!(!member.note_server(&json!({ "name": "mail", "status": "starting" })));
        assert!(!member.note_server(&json!({ "name": "mail", "status": "ready" })));
        assert!(!member.note_server(&json!({ "status": "ready" })));
        // Codex sends a start status only for a server that it starts.
        assert_eq!(member.started_servers, ["mail"]);
    }

    /// The drop rule of design 2.2 on a runtime with 4 workers: after
    /// `MemberHandle::close` returns, no event goes to the supervisor. The
    /// check of `closed` under its lock is the part that makes it hold: with
    /// no check, the review of PR #128 saw late events in 8,785 of 20,000
    /// rounds.
    #[test]
    fn no_event_goes_out_after_close_returns_under_stress() {
        let runtime = tokio::runtime::Builder::new_multi_thread()
            .worker_threads(4)
            .enable_all()
            .build()
            .unwrap();
        runtime.block_on(async {
            let mut violations = 0;
            let rounds = 5000;
            for round in 0..rounds {
                let tasks = TaskCounter::default();
                let queue = queue(8 * 1024 * 1024, 4096);
                let (events, mut receiver) = mpsc::channel(256);
                let forwarder = tasks.spawn(forward(Arc::clone(&queue), events));
                let mut handle = MemberHandle {
                    key: 1,
                    forwarder: Some(forwarder),
                    queue: Arc::clone(&queue),
                };
                let producer = {
                    let queue = Arc::clone(&queue);
                    tokio::spawn(async move {
                        for index in 0..200u32 {
                            queue.push(delta(&index.to_string()));
                            if index % 8 == 0 {
                                tokio::task::yield_now().await;
                            }
                        }
                    })
                };
                for _ in 0..(round % 30) {
                    let _ = receiver.recv().await;
                }
                handle.close();
                let after_close = receiver.len();
                while tasks.live() > 0 {
                    tokio::task::yield_now().await;
                }
                producer.await.unwrap();
                if receiver.len() != after_close {
                    violations += 1;
                }
            }
            assert_eq!(
                violations, 0,
                "late events in {violations} of {rounds} rounds"
            );
        });
    }

    fn shared() -> (Arc<Shared>, mpsc::UnboundedReceiver<WriterMessage>) {
        let (writer, lines) = mpsc::unbounded_channel();
        let shared = Arc::new(Shared {
            state: Mutex::new(State::new(Duration::from_secs(30))),
            writer,
            backlog: Arc::new(AtomicUsize::new(0)),
            stop: watch::Sender::new(false),
            exited: watch::Sender::new(None),
            ready: watch::Sender::new(None),
            startup: watch::Sender::new(0),
            guard_changes: watch::Sender::new(0),
            unloads: watch::Sender::new(0),
            tasks: TaskCounter::default(),
            options: CodexOptions::default(),
            login_stale: Arc::new(AtomicBool::new(false)),
            read_limit_warnings: AtomicU64::new(0),
        });
        (shared, lines)
    }

    fn add(shared: &Shared) -> (MemberKey, Arc<EventQueue>) {
        let queue = queue(8 * 1024 * 1024, 4096);
        let mut state = shared.lock();
        let key = state.next_member;
        state.next_member += 1;
        state.members.insert(key, Member::new(Arc::clone(&queue)));
        (key, queue)
    }

    /// While a `thread/start` is open, the notifications of an unknown thread
    /// wait, and the result routes those of its thread to the member.
    #[test]
    fn a_start_result_gets_the_notifications_of_its_thread_that_came_first() {
        let (shared, _lines) = shared();
        let (key, _queue) = add(&shared);
        let (reply, _answer) = oneshot::channel();
        let id = shared.lock().open_pending(Pending {
            kind: PendingKind::Open {
                member: key,
                start: true,
            },
            reply,
        });
        let status = |thread: &str, name: &str| json!({ "threadId": thread, "name": name, "status": "starting" });
        shared.on_notification("mcpServer/startupStatus/updated", &status("t-1", "mail"));
        shared.on_notification("mcpServer/startupStatus/updated", &status("t-2", "other"));
        // Only a start status waits: the slots are not for other messages.
        shared.on_notification(
            "item/agentMessage/delta",
            &json!({ "threadId": "t-1", "turnId": "x", "delta": "d" }),
        );
        assert_eq!(shared.lock().early.len(), 2);
        shared.on_response(id, Ok(json!({ "thread": { "id": "t-1" } })));
        let state = shared.lock();
        assert_eq!(state.members[&key].started_servers, ["mail"]);
        assert_eq!(state.threads.get(&SessionId::from("t-1")), Some(&key));
        // No start is open now: the rest is dropped.
        assert!(state.early.is_empty());
        assert_eq!(state.open_starts, 0);
        drop(state);
        // With no open start, a notification of an unknown thread is dropped.
        shared.on_notification("mcpServer/startupStatus/updated", &status("t-3", "x"));
        assert!(shared.lock().early.is_empty());
    }

    /// A detached request with no answer closes its open request at the
    /// limit, and its task ends; an answer closes it at once.
    #[tokio::test(start_paused = true)]
    async fn a_detached_request_closes_at_its_answer_or_its_limit() {
        let (shared, mut lines) = shared();
        shared.send_detached(
            method::TURN_INTERRUPT,
            json!({ "threadId": "t", "turnId": "v" }),
            PendingKind::Call,
        );
        assert!(matches!(lines.recv().await, Some(WriterMessage::Line(_))));
        assert_eq!(shared.lock().pending.len(), 1);
        assert_eq!(shared.tasks.live(), 1);
        // The paused clock moves when each task waits.
        tokio::time::sleep(shared.options.request_timeout + Duration::from_millis(10)).await;
        while shared.tasks.live() > 0 {
            tokio::time::sleep(Duration::from_millis(1)).await;
        }
        assert_eq!(shared.lock().pending.len(), 0);
        // An answer closes the request and ends the task before the limit.
        shared.send_detached(
            method::TURN_INTERRUPT,
            json!({ "threadId": "t", "turnId": "w" }),
            PendingKind::Call,
        );
        let Some(WriterMessage::Line(line)) = lines.recv().await else {
            panic!("no line");
        };
        let id = serde_json::from_str::<Value>(&line).unwrap()["id"]
            .as_u64()
            .unwrap();
        let begin = Instant::now();
        shared.on_response(id, Ok(json!({})));
        while shared.tasks.live() > 0 {
            tokio::time::sleep(Duration::from_millis(1)).await;
        }
        assert!(begin.elapsed() < shared.options.request_timeout);
        assert_eq!(shared.lock().pending.len(), 0);
    }

    /// Round 3, P2-1: the driver of a late `turn/start` is gone. Its turn
    /// gets `turn/interrupt` at its `turn/started`, before any result.
    #[test]
    fn a_late_turn_of_a_gone_driver_is_interrupted_when_it_starts() {
        let (shared, mut lines) = shared();
        let (key, _queue) = add(&shared);
        let thread = SessionId::from("t");
        shared.lock().bind_thread(key, &thread).unwrap();
        {
            let mut state = shared.lock();
            state.add_late_turn(7, key, thread.clone());
            state.members.remove(&key);
            state.threads.remove(&thread);
        }
        shared.on_notification(
            "turn/started",
            &json!({ "threadId": "t", "turn": { "id": "late-1" } }),
        );
        shared.send_interrupts();
        let Ok(WriterMessage::Line(line)) = lines.try_recv() else {
            panic!("no interrupt");
        };
        let request: Value = serde_json::from_str(&line).unwrap();
        assert_eq!(request["method"], method::TURN_INTERRUPT);
        assert_eq!(request["params"]["turnId"], "late-1");
    }

    /// Round 3, P3-2, and round 4, P3-1: the reader takes the answer at the
    /// moment of the limit, before the request closes it, and sends it after
    /// it unlocks the state (as `on_response` does). The call waits for that
    /// answer and uses it: it is not lost.
    #[test]
    fn an_answer_at_the_limit_is_not_lost() {
        let runtime = tokio::runtime::Builder::new_multi_thread()
            .worker_threads(2)
            .enable_all()
            .build()
            .unwrap();
        runtime.block_on(async {
            let (shared, mut lines) = shared();
            let call = {
                let shared = Arc::clone(&shared);
                tokio::spawn(async move {
                    shared
                        .request(
                            "x/y",
                            json!({}),
                            PendingKind::Call,
                            Duration::from_millis(200),
                        )
                        .await
                })
            };
            assert!(matches!(lines.recv().await, Some(WriterMessage::Line(_))));
            let pending = {
                // The limit passes while the reader holds the state.
                let mut state = shared.lock();
                std::thread::sleep(Duration::from_millis(400));
                state.close_pending(0).unwrap()
            };
            // The call sees the closed request in this window.
            std::thread::sleep(Duration::from_millis(200));
            let _ = pending.reply.send(Ok(Answer::Value(json!({ "ok": true }))));
            let result = call.await.unwrap();
            assert!(
                matches!(&result, Ok(Ok(Answer::Value(value))) if value["ok"] == true),
                "the answer was lost"
            );
        });
    }

    /// A resume binds its thread before the request, and the binding refuses
    /// a thread of another member.
    #[test]
    fn a_thread_binds_to_one_member_only() {
        let (shared, _lines) = shared();
        let (a, _) = add(&shared);
        let (b, _) = add(&shared);
        let thread = SessionId::from("t-1");
        shared.lock().bind_thread(a, &thread).unwrap();
        assert!(matches!(
            shared.lock().bind_thread(b, &thread),
            Err(DriverError::Protocol(_))
        ));
        assert_eq!(shared.lock().threads.get(&thread), Some(&a));
    }

    /// A forwarder that waits for room in a full channel ends at `close`,
    /// with no read by the receiver.
    #[tokio::test]
    async fn close_ends_a_forwarder_that_waits_for_room() {
        let tasks = TaskCounter::default();
        let queue = queue(8 * 1024 * 1024, 4096);
        let (events, receiver) = mpsc::channel(4);
        let forwarder = tasks.spawn(forward(Arc::clone(&queue), events));
        let mut handle = MemberHandle {
            key: 1,
            forwarder: Some(forwarder),
            queue: Arc::clone(&queue),
        };
        for index in 0..20 {
            queue.push(delta(&index.to_string()));
        }
        // The channel is full and nobody reads it.
        while receiver.len() < 4 {
            tokio::task::yield_now().await;
        }
        assert_eq!(tasks.live(), 1);
        if let Some(forwarder) = handle.close() {
            let ended = tokio::time::timeout(Duration::from_secs(5), forwarder).await;
            assert!(ended.is_ok(), "the forwarder did not end");
        }
        assert_eq!(tasks.live(), 0);
        assert_eq!(receiver.len(), 4);
    }

    fn shared_with(options: CodexOptions) -> (Arc<Shared>, mpsc::UnboundedReceiver<WriterMessage>) {
        let (writer, lines) = mpsc::unbounded_channel();
        let shared = Arc::new(Shared {
            state: Mutex::new(State::new(options.request_timeout)),
            writer,
            backlog: Arc::new(AtomicUsize::new(0)),
            stop: watch::Sender::new(false),
            exited: watch::Sender::new(None),
            ready: watch::Sender::new(None),
            startup: watch::Sender::new(0),
            guard_changes: watch::Sender::new(0),
            unloads: watch::Sender::new(0),
            tasks: TaskCounter::default(),
            options,
            login_stale: Arc::new(AtomicBool::new(false)),
            read_limit_warnings: AtomicU64::new(0),
        });
        (shared, lines)
    }

    /// A server with a short request limit: the late guard is this limit, and
    /// a late record lives ten times as long.
    fn shared_late(guard: Duration) -> (Arc<Shared>, mpsc::UnboundedReceiver<WriterMessage>) {
        shared_with(CodexOptions {
            request_timeout: guard,
            ..CodexOptions::default()
        })
    }

    /// One line of the server, through the reader path.
    /// Answers each `thread/unsubscribe` of the writer at once with
    /// `status`, until the writer closes. Returns the count of requests, and
    /// the count of `turn/interrupt` lines.
    async fn answer_unsubscribes(
        shared: Arc<Shared>,
        mut lines: mpsc::UnboundedReceiver<WriterMessage>,
        status: &'static str,
        limit: Duration,
    ) -> (usize, usize) {
        let (mut unsubscribes, mut interrupts) = (0, 0);
        let deadline = Instant::now() + limit;
        while let Ok(Some(WriterMessage::Line(text))) =
            tokio::time::timeout_at(deadline, lines.recv()).await
        {
            let request: Value = serde_json::from_str(&text).unwrap();
            match request["method"].as_str() {
                Some(method::THREAD_UNSUBSCRIBE) => {
                    unsubscribes += 1;
                    line(
                        &shared,
                        &json!({ "id": request["id"], "result": { "status": status } }),
                    );
                }
                Some(method::TURN_INTERRUPT) => interrupts += 1,
                _ => {}
            }
        }
        (unsubscribes, interrupts)
    }

    /// P1-1 of the review of PR #208: while Codex answers `notSubscribed` at
    /// once (the thread shuts down, or a turn of it runs), `unload_thread`
    /// waits `UNLOAD_POLL` between two requests. Its own answer does not wake
    /// it. Each orphan turn of the thread gets one `turn/interrupt` at each
    /// check.
    #[tokio::test]
    async fn the_unload_waits_between_two_checks() {
        let (shared, lines) = shared_with(CodexOptions::default());
        let server = server_on(&shared);
        let thread = SessionId::from("t");
        shared.lock().add_orphan(thread.clone(), "v-orphan".into());
        let answers = tokio::spawn(answer_unsubscribes(
            Arc::clone(&shared),
            lines,
            "notSubscribed",
            Duration::from_millis(1500),
        ));
        let begin = Instant::now();
        let result = server.unload_thread(&thread, Duration::from_secs(1)).await;
        assert!(matches!(result, Err(DriverError::Timeout(_))), "{result:?}");
        assert!(begin.elapsed() >= Duration::from_secs(1));
        let (unsubscribes, interrupts) = answers.await.unwrap();
        // 1 s with a pause of 200 ms: 6 checks. Before the fix: about 25 000.
        assert!((4..=8).contains(&unsubscribes), "{unsubscribes}");
        assert!(interrupts <= unsubscribes, "{interrupts}");
        assert!(interrupts >= 1, "{interrupts}");
    }

    /// `thread/closed` of the thread ends the pause early, and the next
    /// check sees `notLoaded`.
    #[tokio::test]
    async fn thread_closed_ends_the_pause_of_the_unload() {
        let (shared, mut lines) = shared_with(CodexOptions::default());
        let server = server_on(&shared);
        let thread = SessionId::from("t");
        let unload = server.unload_thread(&thread, Duration::from_secs(10));
        tokio::pin!(unload);
        let begin = Instant::now();
        let mut answered = 0;
        let result = loop {
            tokio::select! {
                result = &mut unload => break result,
                Some(WriterMessage::Line(text)) = lines.recv() => {
                    let request: Value = serde_json::from_str(&text).unwrap();
                    if request["method"] == method::THREAD_UNSUBSCRIBE {
                        answered += 1;
                        let status = if answered == 1 { "unsubscribed" } else { "notLoaded" };
                        line(&shared, &json!({ "id": request["id"], "result": { "status": status } }));
                        if answered == 1 {
                            note(&shared, protocol::THREAD_CLOSED, &json!({ "threadId": "t" }));
                        }
                    }
                }
            }
        };
        assert!(matches!(result, Ok(Ok(()))), "{result:?}");
        assert_eq!(answered, 2);
        // The wake came from `thread/closed`, not from the pause.
        assert!(begin.elapsed() < UNLOAD_POLL, "{:?}", begin.elapsed());
    }

    fn line(shared: &Arc<Shared>, message: &Value) {
        shared.handle_line(&message.to_string());
    }

    fn note(shared: &Arc<Shared>, method: &str, params: &Value) {
        line(shared, &json!({ "method": method, "params": params }));
    }

    fn turn_started(shared: &Arc<Shared>, vendor: &str) {
        note(
            shared,
            "turn/started",
            &json!({ "threadId": "t", "turn": { "id": vendor, "items": [], "status": "inProgress", "error": null } }),
        );
    }

    fn turn_delta(shared: &Arc<Shared>, vendor: &str, text: &str) {
        note(
            shared,
            "item/agentMessage/delta",
            &json!({ "threadId": "t", "turnId": vendor, "itemId": format!("msg-{vendor}"), "delta": text }),
        );
    }

    fn turn_completed(shared: &Arc<Shared>, vendor: &str, status: &str) {
        note(
            shared,
            "turn/completed",
            &json!({ "threadId": "t", "turn": { "id": vendor, "items": [], "status": status, "error": null } }),
        );
    }

    /// The `turn/start` result of the request `id`, for the Codex turn
    /// `vendor`.
    fn turn_result(shared: &Arc<Shared>, id: u64, vendor: &str) {
        line(
            shared,
            &json!({ "id": id, "result": { "turn": { "id": vendor, "items": [], "itemsView": "notLoaded", "status": "inProgress", "error": null } } }),
        );
    }

    /// A member bound to the thread `t`, with its events open.
    fn member_on_t(shared: &Arc<Shared>) -> (MemberKey, Arc<EventQueue>) {
        let (key, queue) = add(shared);
        let mut state = shared.lock();
        state.bind_thread(key, &SessionId::from("t")).unwrap();
        let member = state.members.get_mut(&key).unwrap();
        member.opening = false;
        member.queue.lock().hold_from = None;
        (key, queue)
    }

    type Reply = oneshot::Receiver<Result<Answer, Failure>>;

    /// A `turn/start` of `key` on `t` that waits for its result.
    fn waiting_turn(shared: &Shared, key: MemberKey) -> (u64, InputId, Reply) {
        let (reply, answer) = oneshot::channel();
        let input = InputId::new_v7();
        let mut state = shared.lock();
        let id = state.open_pending(Pending {
            kind: PendingKind::Turn {
                member: key,
                thread: SessionId::from("t"),
                input: input.clone(),
            },
            reply,
        });
        state.members.get_mut(&key).unwrap().turn_requested = true;
        (id, input, answer)
    }

    /// The call of the request `id` ends before its result (its limit, or a
    /// dropped call), as `OpenRequest` ends it.
    fn end_call(shared: &Shared, id: u64) {
        let mut state = shared.lock();
        let pending = state.close_pending(id).unwrap();
        if let PendingKind::Turn { member, thread, .. } = pending.kind {
            state.add_late_turn(id, member, thread);
        }
    }

    /// The supervisor drops the driver `key` (`remove_member`).
    fn drop_member(shared: &Shared, key: MemberKey) {
        shared.lock().leave_member(key).unwrap();
    }

    /// The Codex turns that got `turn/interrupt`, in order.
    fn interrupted(lines: &mut mpsc::UnboundedReceiver<WriterMessage>) -> Vec<String> {
        let mut out = Vec::new();
        while let Ok(message) = lines.try_recv() {
            let WriterMessage::Line(line) = message else {
                continue;
            };
            let request: Value = serde_json::from_str(&line).unwrap();
            if request["method"] == method::TURN_INTERRUPT {
                out.push(request["params"]["turnId"].as_str().unwrap().to_owned());
            }
        }
        out
    }

    /// The turn of each `TurnStarted` and `TurnCompleted`, and each text, in
    /// order.
    fn shape(events: &[DriverEvent]) -> Vec<String> {
        events
            .iter()
            .filter_map(|event| match event {
                DriverEvent::TurnStarted { turn_id } => Some(format!("start {turn_id}")),
                DriverEvent::TextDelta { text } => Some(format!("text {text}")),
                DriverEvent::TurnCompleted { turn_id, stop, .. } => {
                    Some(format!("end {turn_id} {stop:?}"))
                }
                DriverEvent::Error { message, .. } => Some(format!("error {message}")),
                _ => None,
            })
            .collect()
    }

    fn answer_turn(answer: &mut Reply) -> TurnId {
        match answer.try_recv() {
            Ok(Ok(Answer::Turn(turn))) => turn,
            Ok(Ok(Answer::Value(_))) => panic!("a value answer"),
            Ok(Err(_)) => panic!("an error answer"),
            Err(error) => panic!("no answer: {error}"),
        }
    }

    fn is_protocol_error(answer: &mut Reply) -> bool {
        matches!(answer.try_recv(), Ok(Err(Failure::Protocol(_))))
    }

    /// Round 4, P2-1, orders G and G2: the driver of the late `turn/start`
    /// is gone, and a new driver resumed its thread (the Retry path). The
    /// late turn reaches the new driver in no order: with no prompt, and with
    /// a prompt that waits (G2, whose result names its own turn).
    #[test]
    fn a_late_turn_reaches_no_new_driver_of_its_thread() {
        for prompt_waits in [false, true] {
            let (shared, mut lines) = shared();
            let (old, _) = member_on_t(&shared);
            let (p1, _, _answer) = waiting_turn(&shared, old);
            end_call(&shared, p1);
            drop_member(&shared, old);
            let (new, queue) = member_on_t(&shared);
            let waiting = prompt_waits.then(|| waiting_turn(&shared, new));
            // The late result, then the late turn.
            turn_result(&shared, p1, "v1");
            turn_started(&shared, "v1");
            turn_delta(&shared, "v1", "LATE");
            turn_completed(&shared, "v1", "interrupted");
            assert_eq!(interrupted(&mut lines), ["v1", "v1"]);
            let Some((p2, input, mut answer)) = waiting else {
                let got = take(&queue);
                assert!(got.is_empty(), "{got:?}");
                assert!(!shared.lock().has_turn(new));
                continue;
            };
            turn_result(&shared, p2, "v2");
            let turn = answer_turn(&mut answer);
            turn_started(&shared, "v2");
            turn_delta(&shared, "v2", "OURS");
            turn_completed(&shared, "v2", "completed");
            let got = take(&queue);
            assert_eq!(
                shape(&got),
                [
                    format!("start {turn}"),
                    "text OURS".to_owned(),
                    format!("end {turn} Completed")
                ]
            );
            assert!(matches!(
                got.last(),
                Some(DriverEvent::TurnCompleted { inputs, .. }) if inputs == &[input]
            ));
            assert!(!shared.lock().has_turn(new));
        }
    }

    /// Round 4, P2-1, orders E and F: a prompt waits, and the late turn
    /// starts before the late result, so it waits in the early buffer. The
    /// late result takes it out of the buffer and interrupts it, for a new
    /// driver of the thread (E) and for the same driver (F). The turn of the
    /// prompt is then the one that its result names, and it starts and ends
    /// one time.
    #[test]
    fn the_late_result_takes_its_turn_out_of_the_early_buffer() {
        for new_driver in [true, false] {
            let (shared, mut lines) = shared();
            let (first, first_queue) = member_on_t(&shared);
            let (p1, _, _answer) = waiting_turn(&shared, first);
            end_call(&shared, p1);
            let (key, queue) = if new_driver {
                drop_member(&shared, first);
                member_on_t(&shared)
            } else {
                (first, first_queue)
            };
            let (p2, _, mut answer) = waiting_turn(&shared, key);
            turn_started(&shared, "v1");
            turn_delta(&shared, "v1", "LATE");
            assert!(!shared.lock().members[&key].early.is_empty());
            turn_result(&shared, p1, "v1");
            assert!(shared.lock().members[&key].early.is_empty());
            assert_eq!(interrupted(&mut lines), ["v1"]);
            turn_completed(&shared, "v1", "interrupted");
            turn_result(&shared, p2, "v2");
            let turn = answer_turn(&mut answer);
            turn_started(&shared, "v2");
            turn_completed(&shared, "v2", "completed");
            assert_eq!(
                shape(&take(&queue)),
                [format!("start {turn}"), format!("end {turn} Completed")],
                "new driver: {new_driver}"
            );
            assert!(interrupted(&mut lines).is_empty());
            assert!(!shared.lock().has_turn(key));
        }
    }

    /// Round 4, P2-1: a prompt waits, the late turn waits in the early
    /// buffer, and the result of the prompt comes before the late result. A
    /// buffered turn that the result does not name is the late turn: it gets
    /// `turn/interrupt` when it did not end, and it never reaches the
    /// supervisor, also after the late result.
    #[test]
    fn a_buffered_turn_that_the_result_does_not_name_is_the_late_turn() {
        for ended in [false, true] {
            let (shared, mut lines) = shared();
            let (key, queue) = member_on_t(&shared);
            let (p1, _, _answer) = waiting_turn(&shared, key);
            end_call(&shared, p1);
            let (p2, _, mut answer) = waiting_turn(&shared, key);
            turn_started(&shared, "v1");
            turn_delta(&shared, "v1", "LATE");
            if ended {
                turn_completed(&shared, "v1", "completed");
                // The turn of the prompt starts after the late turn ended,
                // also before its result: the buffer keeps both turns.
                turn_started(&shared, "v2");
            }
            turn_result(&shared, p2, "v2");
            let turn = answer_turn(&mut answer);
            let expected: &[&str] = if ended { &[] } else { &["v1"] };
            assert_eq!(interrupted(&mut lines), expected, "ended: {ended}");
            turn_result(&shared, p1, "v1");
            turn_delta(&shared, "v1", "LATE");
            turn_completed(&shared, "v1", "interrupted");
            turn_started(&shared, "v2");
            turn_completed(&shared, "v2", "completed");
            assert_eq!(
                shape(&take(&queue)),
                [format!("start {turn}"), format!("end {turn} Completed")],
                "ended: {ended}"
            );
            assert!(interrupted(&mut lines).is_empty(), "ended: {ended}");
            assert!(!shared.lock().has_turn(key));
            // The late turn stays known: a result that names it is an error.
            let (p3, _, mut answer) = waiting_turn(&shared, key);
            turn_result(&shared, p3, "v1");
            assert!(is_protocol_error(&mut answer), "ended: {ended}");
        }
    }

    /// Round 4, P2-1: a late record is open, and the turn of the next prompt
    /// ends in the early buffer before its result. The result names it, so
    /// it is the turn of `prompt`, not the late turn.
    #[test]
    fn a_turn_of_prompt_that_ended_in_the_buffer_is_not_the_late_turn() {
        let (shared, mut lines) = shared();
        let (key, queue) = member_on_t(&shared);
        let (p1, _, _answer) = waiting_turn(&shared, key);
        end_call(&shared, p1);
        let (p2, _, mut answer) = waiting_turn(&shared, key);
        turn_started(&shared, "v2");
        turn_delta(&shared, "v2", "QUICK");
        turn_completed(&shared, "v2", "completed");
        turn_result(&shared, p2, "v2");
        let turn = answer_turn(&mut answer);
        assert_eq!(
            shape(&take(&queue)),
            [
                format!("start {turn}"),
                "text QUICK".to_owned(),
                format!("end {turn} Completed")
            ]
        );
        assert!(interrupted(&mut lines).is_empty());
    }

    /// Round 4, P2-1: a turn that waits in the early buffer when the call
    /// ends is a late turn: it gets `turn/interrupt`, the thread keeps the
    /// guard after the late result until the turn ends, its events are
    /// dropped, and a result that names it is an error.
    #[test]
    fn a_buffered_turn_at_the_call_end_is_a_late_turn() {
        let (shared, mut lines) = shared();
        let (key, queue) = member_on_t(&shared);
        let (p1, _, _answer) = waiting_turn(&shared, key);
        turn_started(&shared, "v1");
        end_call(&shared, p1);
        shared.send_interrupts();
        assert_eq!(interrupted(&mut lines), ["v1"]);
        turn_result(&shared, p1, "v1");
        assert!(shared.lock().has_turn(key));
        turn_delta(&shared, "v1", "LATE");
        turn_completed(&shared, "v1", "interrupted");
        assert!(!shared.lock().has_turn(key));
        assert!(take(&queue).is_empty());
        let (p2, _, mut answer) = waiting_turn(&shared, key);
        turn_result(&shared, p2, "v1");
        assert!(is_protocol_error(&mut answer));
    }

    /// Round 4, P2-1, orders A, B and D: a `turn/start` result that names a
    /// late turn (the input steered it, #10) is an error of the call. The
    /// parser does not wait for that turn, the late handling does not
    /// interrupt a turn of `prompt`, and the next prompt is not refused.
    #[test]
    fn a_turn_start_result_that_names_a_late_turn_is_an_error() {
        // A: the late result first. B: the late turn starts first. D: the
        // late turn waits in the early buffer of the prompt.
        for order in ["A", "B", "D"] {
            let guard = Duration::from_millis(100);
            let (shared, mut lines) = shared_late(guard);
            let (key, queue) = member_on_t(&shared);
            let (p1, _, _answer) = waiting_turn(&shared, key);
            end_call(&shared, p1);
            match order {
                "A" => {
                    turn_result(&shared, p1, "v1");
                    turn_started(&shared, "v1");
                }
                "B" => {
                    turn_started(&shared, "v1");
                    turn_result(&shared, p1, "v1");
                }
                _ => {}
            }
            // The next prompt comes after the guard of the late turn.
            std::thread::sleep(guard + Duration::from_millis(20));
            assert!(!shared.lock().has_turn(key), "{order}");
            let (p2, _, mut answer) = waiting_turn(&shared, key);
            if order == "D" {
                turn_started(&shared, "v1");
                turn_result(&shared, p1, "v1");
            }
            turn_result(&shared, p2, "v1");
            assert!(is_protocol_error(&mut answer), "{order}");
            turn_delta(&shared, "v1", "LATE");
            turn_completed(&shared, "v1", "interrupted");
            assert!(take(&queue).is_empty(), "{order}");
            assert!(!shared.lock().has_turn(key), "{order}");
            assert!(!interrupted(&mut lines).is_empty(), "{order}");
        }
    }

    /// Round 4, P2-1: a later `turn/start` steered the turn of a late
    /// `turn/start`, and its result came first. That turn is the turn of the
    /// prompt: the late result does not interrupt it, and it ends for the
    /// supervisor as Codex ends it.
    #[test]
    fn the_late_result_does_not_interrupt_a_turn_of_prompt() {
        let (shared, mut lines) = shared();
        let (key, queue) = member_on_t(&shared);
        let (p1, _, _answer) = waiting_turn(&shared, key);
        end_call(&shared, p1);
        let (p2, _, mut answer) = waiting_turn(&shared, key);
        turn_started(&shared, "v1");
        turn_result(&shared, p2, "v1");
        let turn = answer_turn(&mut answer);
        turn_result(&shared, p1, "v1");
        turn_completed(&shared, "v1", "completed");
        assert!(interrupted(&mut lines).is_empty());
        assert_eq!(
            shape(&take(&queue)),
            [format!("start {turn}"), format!("end {turn} Completed")]
        );
    }

    /// Round 4, P2-2: the guard of a late turn that does not end after its
    /// interrupt lasts the request limit, not the life of the record. Its
    /// events are still dropped after the guard.
    #[test]
    fn the_guard_of_a_late_turn_that_never_ends_lasts_the_request_limit() {
        let guard = Duration::from_millis(150);
        let (shared, _lines) = shared_late(guard);
        let (key, queue) = member_on_t(&shared);
        let (p1, _, _answer) = waiting_turn(&shared, key);
        end_call(&shared, p1);
        assert!(shared.lock().has_turn(key));
        turn_result(&shared, p1, "v1");
        turn_started(&shared, "v1");
        assert!(shared.lock().has_turn(key));
        std::thread::sleep(guard + Duration::from_millis(30));
        assert!(!shared.lock().has_turn(key));
        turn_delta(&shared, "v1", "LATE");
        turn_completed(&shared, "v1", "interrupted");
        assert!(take(&queue).is_empty());
        assert!(!shared.lock().members[&key].parser.has_turn());
    }

    /// Round 4, P2-2: the turn of `prompt` starts before its result. The
    /// result replays the buffer: the supervisor gets `TurnStarted`, the
    /// text and the end, in order.
    #[test]
    fn a_turn_that_starts_before_its_result_is_replayed_in_order() {
        let (shared, mut lines) = shared();
        let (key, queue) = member_on_t(&shared);
        let (p, input, mut answer) = waiting_turn(&shared, key);
        turn_started(&shared, "v");
        turn_delta(&shared, "v", "EARLY ");
        assert!(take(&queue).is_empty());
        turn_result(&shared, p, "v");
        let turn = answer_turn(&mut answer);
        turn_delta(&shared, "v", "LATER");
        turn_completed(&shared, "v", "completed");
        let got = take(&queue);
        assert_eq!(
            shape(&got),
            [
                format!("start {turn}"),
                "text EARLY ".to_owned(),
                "text LATER".to_owned(),
                format!("end {turn} Completed")
            ]
        );
        assert!(matches!(
            got.last(),
            Some(DriverEvent::TurnCompleted { inputs, .. }) if inputs == &[input]
        ));
        assert!(interrupted(&mut lines).is_empty());
    }

    /// Round 4, P3-2 and P3-3: the early buffer keeps its bound, also for a
    /// flood of `turn/started` and `turn/completed`. The notifications that
    /// it drops start an overflow episode at the replay: one counted marker,
    /// and `turn/interrupt` for the turn.
    #[test]
    fn the_early_buffer_keeps_its_bound_and_counts_what_it_drops() {
        let (shared, mut lines) = shared();
        let (key, queue) = member_on_t(&shared);
        let (p, _, mut answer) = waiting_turn(&shared, key);
        turn_started(&shared, "v");
        for _ in 0..10 {
            turn_started(&shared, "v");
        }
        for index in 0..300 {
            turn_delta(&shared, "v", &format!("{index} "));
        }
        turn_completed(&shared, "v", "completed");
        // Nothing after the end is kept.
        let big = "x".repeat(64 * 1024);
        for _ in 0..200 {
            note(
                &shared,
                "turn/completed",
                &json!({ "threadId": "t", "turn": { "id": "v", "items": [], "status": "completed", "error": { "message": big } } }),
            );
        }
        {
            let state = shared.lock();
            let early = &state.members[&key].early;
            // The start, 255 deltas, and the first end.
            assert_eq!(early.notes, MAX_EARLY_TURN_NOTES + 1);
            assert!(early.bytes <= MAX_EARLY_TURN_BYTES, "{}", early.bytes);
            assert_eq!(early.turns[0].lost, 45);
        }
        turn_result(&shared, p, "v");
        let turn = answer_turn(&mut answer);
        let got = shape(&take(&queue));
        assert_eq!(got.first(), Some(&format!("start {turn}")));
        assert_eq!(
            got.iter()
                .filter(|event| event.starts_with("text "))
                .count(),
            255
        );
        let marker = got.iter().position(|event| {
            event.starts_with("error ") && event.contains("45 events were dropped")
        });
        let end = got
            .iter()
            .position(|event| event.starts_with(&format!("end {turn}")));
        assert!(marker.is_some() && end.is_some() && marker < end, "{got:?}");
        assert_eq!(end, Some(got.len() - 1));
        assert_eq!(interrupted(&mut lines), ["v"]);
    }

    /// Round 4, P2-2: a notification whose `turnId` (not `turn.id`) is over
    /// the limit is skipped.
    #[test]
    fn a_long_turn_id_field_is_skipped() {
        let (shared, _lines) = shared();
        let (key, queue) = member_on_t(&shared);
        let long = "x".repeat(MAX_ID_BYTES + 1);
        note(
            &shared,
            "turn/started",
            &json!({ "threadId": "t", "turnId": long, "turn": { "id": "short", "items": [], "status": "inProgress", "error": null } }),
        );
        assert!(!shared.lock().members[&key].parser.has_turn());
        assert!(take(&queue).is_empty());
    }

    /// Round 4, P2-2: the handshake has its own limit, shorter than the
    /// request limit, and `wait_ready` guards it with that limit too. Both
    /// are a part of the 60 s of `START_LIMIT`.
    #[tokio::test(start_paused = true)]
    async fn the_handshake_and_its_wait_use_the_handshake_limit() {
        let options = CodexOptions {
            request_timeout: Duration::from_secs(30),
            handshake_timeout: Duration::from_secs(2),
            ..CodexOptions::default()
        };
        // Nobody sends the handshake result: `wait_ready` ends at its guard.
        let (shared, _lines) = shared_with(options.clone());
        let server = AppServer {
            shared: Arc::clone(&shared),
            pid: 0,
            peer: crate::drivers::fake::test_process_peer(),
        };
        let begin = tokio::time::Instant::now();
        assert!(matches!(
            server.wait_ready().await,
            Err(DriverError::Timeout(limit)) if limit == Duration::from_secs(3)
        ));
        assert!(begin.elapsed() < Duration::from_secs(4));
        drop(server);
        // No answer to `initialize`: the handshake fails at its limit.
        let (shared, _lines) = shared_with(options);
        let begin = tokio::time::Instant::now();
        handshake(Arc::clone(&shared)).await;
        assert!(begin.elapsed() < Duration::from_secs(3));
        assert!(matches!(
            *shared.ready.borrow(),
            Some(Err(HandshakeFailure::Timeout(limit))) if limit == Duration::from_secs(2)
        ));
    }

    /// A member bound to the thread `thread`, with its events open.
    fn member_on(shared: &Arc<Shared>, thread: &str) -> (MemberKey, Arc<EventQueue>) {
        let (key, queue) = add(shared);
        let mut state = shared.lock();
        state.bind_thread(key, &SessionId::from(thread)).unwrap();
        let member = state.members.get_mut(&key).unwrap();
        member.opening = false;
        member.queue.lock().hold_from = None;
        (key, queue)
    }

    /// Review of PR #157, P2-2: the late guard of one thread does not block
    /// the other members of the process: not a late `turn/start` with no
    /// result, and not a late turn that did not end.
    #[test]
    fn the_late_guard_of_a_thread_leaves_the_other_members_alone() {
        let (shared, _lines) = shared();
        let (key, _) = member_on_t(&shared);
        let (other, _) = member_on(&shared, "k");
        let (p1, _, _answer) = waiting_turn(&shared, key);
        end_call(&shared, p1);
        assert!(shared.lock().has_turn(key));
        assert!(!shared.lock().has_turn(other));
        turn_result(&shared, p1, "v1");
        turn_started(&shared, "v1");
        assert!(shared.lock().has_turn(key));
        assert!(!shared.lock().has_turn(other));
    }

    /// Review of PR #157, P2-2 and P3-3: a late turn that ended before it
    /// became known holds no guard, and the guard of a late `turn/start` with
    /// no result ends when its turn ended.
    #[test]
    fn a_late_turn_that_ended_holds_no_guard() {
        // The turn ended in the early buffer before the call ended.
        let (server, _lines) = shared();
        let (key, _) = member_on_t(&server);
        let (p1, _, _answer) = waiting_turn(&server, key);
        turn_started(&server, "v1");
        turn_completed(&server, "v1", "completed");
        end_call(&server, p1);
        assert!(!server.lock().has_turn(key));
        turn_result(&server, p1, "v1");
        assert!(!server.lock().has_turn(key));
        // The turn starts and ends after the call ended, before its result
        // (order B).
        let (shared, _lines) = shared();
        let (key, _) = member_on_t(&shared);
        let (p1, _, _answer) = waiting_turn(&shared, key);
        end_call(&shared, p1);
        turn_started(&shared, "v1");
        assert!(shared.lock().has_turn(key));
        turn_completed(&shared, "v1", "interrupted");
        assert!(!shared.lock().has_turn(key));
        // A known late turn that is marked again as ended loses its guard.
        let mut state = shared.lock();
        let thread = SessionId::from("t");
        state.mark_late(&thread, "v2".into(), false);
        assert!(state.late_guard(&thread).is_some());
        state.mark_late(&thread, "v2".into(), true);
        assert!(state.late_guard(&thread).is_none());
    }

    /// Review of PR #157, P2-2: the process keeps two late turns at the same
    /// time, on two threads and on one thread, and at most
    /// `MAX_LATE_CODEX_TURNS` in all.
    #[test]
    fn the_process_keeps_many_late_turns_up_to_its_cap() {
        let (shared, _lines) = shared();
        let mut state = shared.lock();
        let t = SessionId::from("t");
        let k = SessionId::from("k");
        state.mark_late(&t, "a".into(), false);
        state.mark_late(&k, "b".into(), false);
        state.mark_late(&t, "c".into(), false);
        assert!(state.is_late(&t, "a") && state.is_late(&k, "b") && state.is_late(&t, "c"));
        assert!(!state.is_late(&k, "a"));
        for index in 0..MAX_LATE_CODEX_TURNS + 6 {
            state.mark_late(&k, format!("x{index}"), false);
        }
        assert_eq!(state.late_codex.len(), MAX_LATE_CODEX_TURNS);
        // The oldest ones went first.
        assert!(!state.is_late(&t, "a"));
        assert!(state.is_late(&k, &format!("x{}", MAX_LATE_CODEX_TURNS + 5)));
    }

    /// Review of PR #157, P2-2: the early buffer keeps at most
    /// `MAX_EARLY_TURNS` turns.
    #[test]
    fn the_early_buffer_keeps_at_most_four_turns() {
        let (shared, _lines) = shared();
        let (key, _) = member_on_t(&shared);
        let (_p, _, _answer) = waiting_turn(&shared, key);
        for index in 0..MAX_EARLY_TURNS + 2 {
            let vendor = format!("v{index}");
            turn_started(&shared, &vendor);
            turn_completed(&shared, &vendor, "completed");
        }
        assert_eq!(
            shared.lock().members[&key].early.turns.len(),
            MAX_EARLY_TURNS
        );
    }

    /// Review of PR #157, P2-2: the 1 MiB bound of the early buffer, with
    /// large deltas. The drops at the end of the buffer (the turn still runs
    /// at the result) start the episode at the replay: the interrupt, then
    /// the marker with its cause, and the turn ends `Failed`.
    #[test]
    fn large_deltas_meet_the_byte_bound_and_drops_at_the_end_count() {
        let (shared, mut lines) = shared();
        let (key, queue) = member_on_t(&shared);
        let (p, _, mut answer) = waiting_turn(&shared, key);
        turn_started(&shared, "v");
        let big = "y".repeat(300 * 1024);
        for _ in 0..5 {
            turn_delta(&shared, "v", &big);
        }
        {
            let state = shared.lock();
            let early = &state.members[&key].early;
            assert!(early.bytes <= MAX_EARLY_TURN_BYTES, "{}", early.bytes);
            assert_eq!(early.notes, 4);
            assert_eq!(early.turns[0].lost, 2);
        }
        turn_result(&shared, p, "v");
        let turn = answer_turn(&mut answer);
        assert_eq!(interrupted(&mut lines), ["v"]);
        turn_completed(&shared, "v", "interrupted");
        let got = shape(&take(&queue));
        let texts = got
            .iter()
            .filter(|event| event.starts_with("text "))
            .count();
        assert_eq!(texts, 3);
        assert_eq!(
            got[got.len() - 2],
            "error Codex sent too many notifications before the turn/start result: 2 events \
             were dropped and 0 text parts were joined"
        );
        assert_eq!(got[got.len() - 1], format!("end {turn} Failed"));
    }

    /// Review of PR #157, P3-2: over the bound, the early buffer keeps a
    /// small copy of `turn/started` and `turn/completed`, and the turn still
    /// starts and ends for the supervisor.
    #[test]
    fn the_kept_turn_notes_over_the_bound_are_small_copies() {
        let (shared, _lines) = shared();
        let (key, queue) = member_on_t(&shared);
        let (p, _, mut answer) = waiting_turn(&shared, key);
        let huge = "e".repeat(2 * MAX_EARLY_TURN_BYTES);
        note(
            &shared,
            "turn/started",
            &json!({ "threadId": "t", "turn": { "id": "v", "items": [], "status": "inProgress", "error": { "message": huge } } }),
        );
        note(
            &shared,
            "turn/completed",
            &json!({ "threadId": "t", "turn": { "id": "v", "items": [], "status": "failed", "error": { "message": huge, "codexErrorInfo": "other", "additionalDetails": null } } }),
        );
        {
            let state = shared.lock();
            let early = &state.members[&key].early;
            assert!(early.bytes <= 2 * SMALL_NOTE_BYTES, "{}", early.bytes);
        }
        turn_result(&shared, p, "v");
        let turn = answer_turn(&mut answer);
        let got = shape(&take(&queue));
        assert_eq!(got.first(), Some(&format!("start {turn}")));
        assert_eq!(got.last(), Some(&format!("end {turn} Failed")));
    }

    /// Review of PR #157, P3-1: a turn that Codex started alone ended in the
    /// early buffer and took the late record. The real late turn then goes
    /// to the parser; its late result interrupts it, and its end reaches the
    /// parser, so that the thread has no turn after it.
    #[test]
    fn a_late_turn_that_the_parser_took_gets_its_interrupt() {
        let (shared, mut lines) = shared();
        let (key, _queue) = member_on_t(&shared);
        let (p1, _, _answer) = waiting_turn(&shared, key);
        end_call(&shared, p1);
        let (p2, _, mut answer) = waiting_turn(&shared, key);
        turn_started(&shared, "alone");
        turn_completed(&shared, "alone", "completed");
        turn_result(&shared, p2, "v2");
        answer_turn(&mut answer);
        turn_started(&shared, "v2");
        turn_completed(&shared, "v2", "completed");
        turn_started(&shared, "v1");
        assert!(shared.lock().members[&key].parser.has_turn());
        let _ = interrupted(&mut lines);
        turn_result(&shared, p1, "v1");
        assert_eq!(interrupted(&mut lines), ["v1"]);
        turn_completed(&shared, "v1", "interrupted");
        assert!(!shared.lock().members[&key].parser.has_turn());
    }

    /// Review of PR #157, P2-2: the default limits fit in the limits of the
    /// supervisor, with a margin. The readiness check (`codex login status`,
    /// `CHECK_LIMIT` of `cli_env::service`) takes at most 10 s of
    /// `START_LIMIT`.
    #[test]
    fn the_default_limits_fit_in_the_limits_of_the_supervisor() {
        use crate::supervisor::actor::{PROMPT_LIMIT, START_LIMIT};
        let options = CodexOptions::default();
        let margin = Duration::from_secs(5);
        let readiness = Duration::from_secs(10);
        let start =
            readiness + options.handshake_timeout + Duration::from_secs(1) + options.start_timeout;
        assert!(start + margin <= START_LIMIT, "{start:?}");
        assert!(options.thread_timeout < options.start_timeout);
        let prompt = options.late_wait + options.request_timeout;
        assert!(prompt + Duration::from_secs(1) < PROMPT_LIMIT, "{prompt:?}");
    }

    /// Review of PR #157, P2-1: a prompt that waits for the late guard sends
    /// its `turn/start` soon after the late turn ends, not at the end of the
    /// guard (the request limit).
    #[tokio::test]
    async fn the_end_of_a_late_turn_wakes_a_prompt_that_waits() {
        let options = CodexOptions {
            request_timeout: Duration::from_secs(30),
            late_wait: Duration::from_secs(10),
            ..CodexOptions::default()
        };
        let (shared, mut lines) = shared_with(options);
        let (key, _queue) = member_on_t(&shared);
        shared
            .lock()
            .mark_late(&SessionId::from("t"), "v1".into(), false);
        let server = AppServer {
            shared: Arc::clone(&shared),
            pid: 0,
            peer: crate::drivers::fake::test_process_peer(),
        };
        let input = InputId::new_v7();
        let call = server.start_turn(key, &input, json!({}), Duration::from_secs(30));
        tokio::pin!(call);
        // The prompt waits: no `turn/start` goes out.
        assert!(
            tokio::time::timeout(Duration::from_millis(200), &mut call)
                .await
                .is_err()
        );
        assert!(lines.try_recv().is_err());
        turn_completed(&shared, "v1", "interrupted");
        let begin = Instant::now();
        let sent = tokio::time::timeout(Duration::from_secs(2), async {
            tokio::select! {
                _ = &mut call => panic!("the call ended"),
                line = lines.recv() => line,
            }
        })
        .await;
        assert!(
            matches!(sent, Ok(Some(WriterMessage::Line(line))) if line.contains("turn/start")),
            "no turn/start in time"
        );
        assert!(begin.elapsed() < Duration::from_secs(2));
    }

    // Issue #166: the stale turns of the parser, the bounded wait of
    // `prompt`, and the P3 items of the review of PR #157.

    /// An `AppServer` handle on `shared`, with no process.
    fn server_on(shared: &Arc<Shared>) -> AppServer {
        AppServer {
            shared: Arc::clone(shared),
            pid: 0,
            peer: crate::drivers::fake::test_process_peer(),
        }
    }

    fn wait_options(late_wait: Duration) -> CodexOptions {
        CodexOptions {
            request_timeout: Duration::from_secs(30),
            late_wait,
            ..CodexOptions::default()
        }
    }

    /// Polls `call` until a `turn/start` goes out, at most `limit`. Returns
    /// the ID of that request, or `None` when the call ended first or at the
    /// limit. Other lines (for example `turn/interrupt`) are skipped.
    async fn turn_start_sent<F: Future>(
        mut call: std::pin::Pin<&mut F>,
        lines: &mut mpsc::UnboundedReceiver<WriterMessage>,
        limit: Duration,
    ) -> Option<u64> {
        let wait = async {
            loop {
                tokio::select! {
                    _ = &mut call => return None,
                    line = lines.recv() => {
                        let Some(WriterMessage::Line(line)) = line else {
                            return None;
                        };
                        let request: Value = serde_json::from_str(&line).unwrap();
                        if request["method"] == method::TURN_START {
                            return request["id"].as_u64();
                        }
                    }
                }
            }
        };
        tokio::time::timeout(limit, wait).await.ok().flatten()
    }

    /// The next line to the process, as JSON.
    fn next_request(lines: &mut mpsc::UnboundedReceiver<WriterMessage>) -> Value {
        let Ok(WriterMessage::Line(line)) = lines.try_recv() else {
            panic!("no line");
        };
        serde_json::from_str(&line).unwrap()
    }

    /// A turn of `prompt` on `t` with the Codex ID `vendor`: its result, its
    /// `turn/started`, then a `turn/completed` that the parser cannot read.
    /// The driver ends the turn by force (rule 2), and the Codex turn stays
    /// as a stale turn.
    fn forced_end(shared: &Arc<Shared>, key: MemberKey, vendor: &str) -> TurnId {
        let (p, _, mut answer) = waiting_turn(shared, key);
        turn_result(shared, p, vendor);
        let turn = answer_turn(&mut answer);
        turn_started(shared, vendor);
        turn_completed(shared, vendor, "weird");
        let state = shared.lock();
        let parser = &state.members[&key].parser;
        assert!(parser.is_busy() && !parser.has_turn(), "{parser:?}");
        turn
    }

    /// Review of PR #157, round 2, P3 (X1): the exit of the process wakes a
    /// `prompt` that waits for the late guard.
    #[tokio::test(start_paused = true)]
    async fn the_exit_of_the_process_wakes_a_prompt_that_waits() {
        let (shared, _lines) = shared_with(wait_options(Duration::from_secs(10)));
        let (key, _queue) = member_on_t(&shared);
        shared
            .lock()
            .mark_late(&SessionId::from("t"), "v1".into(), false);
        let server = server_on(&shared);
        let input = InputId::new_v7();
        let call = server.start_turn(key, &input, json!({}), Duration::from_secs(30));
        tokio::pin!(call);
        assert!(
            tokio::time::timeout(Duration::from_millis(200), &mut call)
                .await
                .is_err()
        );
        shared.finish(ExitInfo {
            code: Some(3),
            signal: None,
        });
        let result = tokio::time::timeout(Duration::from_secs(1), &mut call)
            .await
            .expect("the exit did not wake the prompt");
        assert!(
            matches!(result, Err(DriverError::Exited { code: Some(3) })),
            "{result:?}"
        );
    }

    /// Review of PR #157, round 2, P3 (X2): the late guard ends by time (the
    /// request limit) before `late_wait`, and the `prompt` that waits sends
    /// its `turn/start` then.
    #[tokio::test(start_paused = true)]
    async fn the_end_of_the_late_guard_by_time_wakes_a_prompt_that_waits() {
        let options = CodexOptions {
            request_timeout: Duration::from_secs(2),
            late_wait: Duration::from_secs(10),
            ..CodexOptions::default()
        };
        let (shared, mut lines) = shared_with(options);
        let (key, _queue) = member_on_t(&shared);
        shared
            .lock()
            .mark_late(&SessionId::from("t"), "v1".into(), false);
        let server = server_on(&shared);
        let input = InputId::new_v7();
        let begin = Instant::now();
        let call = server.start_turn(key, &input, json!({}), Duration::from_secs(30));
        tokio::pin!(call);
        let sent = turn_start_sent(call.as_mut(), &mut lines, Duration::from_secs(9)).await;
        assert!(sent.is_some(), "no turn/start before late_wait");
        let waited = begin.elapsed();
        assert!(
            waited >= Duration::from_secs(2) && waited < Duration::from_secs(3),
            "{waited:?}"
        );
    }

    /// Review of PR #157, round 2, P3 (X3): the late result (here an error
    /// answer: no turn) ends the late guard and wakes the `prompt` that
    /// waits.
    #[tokio::test(start_paused = true)]
    async fn the_late_result_wakes_a_prompt_that_waits() {
        let (shared, mut lines) = shared_with(wait_options(Duration::from_secs(10)));
        let (key, _queue) = member_on_t(&shared);
        let (p1, _, _answer) = waiting_turn(&shared, key);
        end_call(&shared, p1);
        let server = server_on(&shared);
        let input = InputId::new_v7();
        let call = server.start_turn(key, &input, json!({}), Duration::from_secs(30));
        tokio::pin!(call);
        assert!(
            turn_start_sent(call.as_mut(), &mut lines, Duration::from_millis(200))
                .await
                .is_none()
        );
        let begin = Instant::now();
        line(
            &shared,
            &json!({ "id": p1, "error": { "code": -32600, "message": "refused" } }),
        );
        let sent = turn_start_sent(call.as_mut(), &mut lines, Duration::from_secs(1)).await;
        assert!(sent.is_some(), "the late result did not wake the prompt");
        assert!(begin.elapsed() < Duration::from_secs(1));
    }

    /// Review of PR #157, round 2, P3: a turn of the driver itself gives
    /// `TurnRunning` at once, also when the late guard holds: a `turn/start`
    /// that waits for its result, and a turn of the parser. No request goes
    /// out.
    #[tokio::test(start_paused = true)]
    async fn a_turn_of_the_driver_gives_turn_running_at_once() {
        let (shared, mut lines) = shared_with(wait_options(Duration::from_secs(10)));
        let (key, _queue) = member_on_t(&shared);
        shared
            .lock()
            .mark_late(&SessionId::from("t"), "late".into(), false);
        let server = server_on(&shared);
        let (p, _, mut answer) = waiting_turn(&shared, key);
        for step in ["requested", "parser"] {
            if step == "parser" {
                turn_result(&shared, p, "v1");
                answer_turn(&mut answer);
            }
            let begin = Instant::now();
            let input = InputId::new_v7();
            let result = server
                .start_turn(key, &input, json!({}), Duration::from_secs(30))
                .await;
            assert!(
                matches!(result, Err(DriverError::TurnRunning)),
                "{step}: {result:?}"
            );
            assert_eq!(begin.elapsed(), Duration::ZERO, "{step}");
            assert!(lines.try_recv().is_err(), "{step}");
        }
    }

    /// Issue #166: a forced end (rule 2) gives `turn/interrupt` for the stale
    /// turn (rule 3). The next `prompt` waits for the stale turn: its end
    /// wakes the `prompt`, which then starts a new turn on the same thread.
    #[tokio::test(start_paused = true)]
    async fn after_a_forced_end_the_next_prompt_waits_for_the_stale_turn() {
        let (shared, mut lines) = shared_with(wait_options(Duration::from_secs(10)));
        let (key, queue) = member_on_t(&shared);
        let turn = forced_end(&shared, key, "v1");
        assert_eq!(interrupted(&mut lines), ["v1"]);
        let got = shape(&take(&queue));
        assert_eq!(got.first(), Some(&format!("start {turn}")));
        assert_eq!(got.last(), Some(&format!("end {turn} Failed")));
        let server = server_on(&shared);
        let input = InputId::new_v7();
        let call = server.start_turn(key, &input, json!({}), Duration::from_secs(30));
        tokio::pin!(call);
        // The stale turn runs: no `turn/start` goes out, it would steer it.
        assert!(
            turn_start_sent(call.as_mut(), &mut lines, Duration::from_millis(500))
                .await
                .is_none()
        );
        let begin = Instant::now();
        turn_completed(&shared, "v1", "interrupted");
        let Some(id) = turn_start_sent(call.as_mut(), &mut lines, Duration::from_secs(1)).await
        else {
            panic!("the end of the stale turn did not wake the prompt");
        };
        assert!(begin.elapsed() < Duration::from_secs(1));
        // The new turn is a turn of `prompt`, and it runs as usual.
        turn_result(&shared, id, "v2");
        let next = match call.await {
            Ok(Ok(next)) => next,
            other => panic!("{other:?}"),
        };
        turn_started(&shared, "v2");
        turn_completed(&shared, "v2", "completed");
        assert_eq!(
            shape(&take(&queue)),
            [format!("start {next}"), format!("end {next} Completed")]
        );
        // The end of the stale turn gave no event.
        assert!(!shared.lock().members[&key].parser.is_busy());
    }

    /// Issue #166, rule 3: a `turn/interrupt` of a stale turn that fails (`no
    /// active turn to interrupt`) makes the parser forget the turn, and wakes
    /// the `prompt` that waits.
    #[tokio::test(start_paused = true)]
    async fn a_failed_interrupt_of_a_stale_turn_wakes_the_prompt() {
        let (shared, mut lines) = shared_with(wait_options(Duration::from_secs(10)));
        let (key, _queue) = member_on_t(&shared);
        forced_end(&shared, key, "v1");
        let interrupt = next_request(&mut lines);
        assert_eq!(interrupt["method"], method::TURN_INTERRUPT);
        assert_eq!(interrupt["params"]["turnId"], "v1");
        let server = server_on(&shared);
        let input = InputId::new_v7();
        let call = server.start_turn(key, &input, json!({}), Duration::from_secs(30));
        tokio::pin!(call);
        assert!(
            turn_start_sent(call.as_mut(), &mut lines, Duration::from_millis(500))
                .await
                .is_none()
        );
        line(
            &shared,
            &json!({ "id": interrupt["id"], "error": { "code": -32600, "message": "no active turn to interrupt" } }),
        );
        let sent = turn_start_sent(call.as_mut(), &mut lines, Duration::from_secs(1)).await;
        assert!(
            sent.is_some(),
            "the failed interrupt did not wake the prompt"
        );
        // An interrupt of a turn that is not stale changes nothing.
        let mut state = shared.lock();
        state.interrupt_failed(&SessionId::from("t"), "other");
        assert!(!state.guard_changed);
    }

    /// Issue #166, rule 1: a stale turn that Codex does not end in
    /// `late_wait` is forgotten, and the `turn/start` goes out. When Codex
    /// still runs the turn, the input steers it (#10), the result names it,
    /// and `prompt` fails with that error.
    #[tokio::test(start_paused = true)]
    async fn a_stale_turn_that_does_not_end_is_forgotten_at_late_wait() {
        let (shared, mut lines) = shared_with(wait_options(Duration::from_secs(2)));
        let (key, queue) = member_on_t(&shared);
        forced_end(&shared, key, "v1");
        let _ = take(&queue);
        let server = server_on(&shared);
        let input = InputId::new_v7();
        let begin = Instant::now();
        let call = server.start_turn(key, &input, json!({}), Duration::from_secs(30));
        tokio::pin!(call);
        let Some(id) = turn_start_sent(call.as_mut(), &mut lines, Duration::from_secs(5)).await
        else {
            panic!("no turn/start at late_wait");
        };
        assert_eq!(begin.elapsed(), Duration::from_secs(2));
        assert!(!shared.lock().members[&key].parser.is_busy());
        turn_result(&shared, id, "v1");
        // The input steered the stale turn: it gets `turn/interrupt` again
        // (review of PR #177, P2-1).
        assert_eq!(interrupted(&mut lines), ["v1"]);
        let result = call.await;
        assert!(
            matches!(&result, Err(DriverError::Protocol(text)) if text.contains("already ended")),
            "{result:?}"
        );
        // The steered turn gives no event, and it ends as an ended turn.
        turn_completed(&shared, "v1", "completed");
        assert!(take(&queue).is_empty());
    }

    /// Issue #166, rule 6: the driver leaves with a stale turn that did not
    /// start. Its `turn/started` comes later, and it gets `turn/interrupt`
    /// then, as it does while the driver stays.
    #[test]
    fn a_stale_turn_that_did_not_start_gets_its_interrupt_at_its_start() {
        for leaves in [false, true] {
            let (shared, mut lines) = shared();
            let (key, _queue) = member_on_t(&shared);
            let (p, _, mut answer) = waiting_turn(&shared, key);
            turn_result(&shared, p, "v1");
            answer_turn(&mut answer);
            // A `turn/completed` with no turn ID: the parser cannot read it,
            // and only a forced end ends the waiting turn.
            note(
                &shared,
                "turn/completed",
                &json!({ "threadId": "t", "turn": {} }),
            );
            let stale = shared.lock().members[&key].parser.stale_turns();
            assert_eq!(stale.len(), 1);
            assert!(!stale[0].started);
            if leaves {
                drop_member(&shared, key);
            }
            // Codex refuses an interrupt before `turn/started` (#10).
            assert!(interrupted(&mut lines).is_empty());
            turn_started(&shared, "v1");
            assert_eq!(interrupted(&mut lines), ["v1"], "leaves: {leaves}");
            turn_completed(&shared, "v1", "interrupted");
            assert!(interrupted(&mut lines).is_empty());
            assert!(shared.lock().orphans.is_empty());
        }
    }

    // Issue #181: follow-ups of the review of PR #177.

    /// A turn of `prompt` on `t` with the Codex ID `vendor` that has its
    /// result and no `turn/started`. A `turn/completed` that the parser
    /// cannot read makes it a stale turn that did not start.
    fn unstarted_stale(shared: &Arc<Shared>, key: MemberKey, vendor: &str) {
        let (p, _, mut answer) = waiting_turn(shared, key);
        turn_result(shared, p, vendor);
        answer_turn(&mut answer);
        note(
            shared,
            "turn/completed",
            &json!({ "threadId": "t", "turn": {} }),
        );
        let stale = shared.lock().members[&key].parser.stale_turns();
        assert_eq!(stale.len(), 1);
        assert!(!stale[0].started);
    }

    /// P3-2 of the review of PR #177 (`knows_turn`): a stale turn that did
    /// not start gets its `turn/started` while a late record of the thread
    /// is open. It is a turn of the parser, not the late turn: its end
    /// reaches the parser, and the late record still knows the late turn.
    /// A later `turn/start` result names another turn, so only the stale
    /// clause of `knows_turn` knows the stale turn. (`prompt` waits for the
    /// stale turns; the test helpers do not.)
    #[test]
    fn a_stale_turn_that_starts_while_a_late_record_is_open_is_not_the_late_turn() {
        let (shared, mut lines) = shared();
        let (key, queue) = member_on_t(&shared);
        unstarted_stale(&shared, key, "v1");
        let _ = take(&queue);
        let (p2, _, mut answer) = waiting_turn(&shared, key);
        turn_result(&shared, p2, "v2");
        let turn = answer_turn(&mut answer);
        let (p3, _, _answer) = waiting_turn(&shared, key);
        end_call(&shared, p3);
        turn_started(&shared, "v1");
        assert_eq!(interrupted(&mut lines), ["v1"]);
        turn_completed(&shared, "v1", "interrupted");
        turn_started(&shared, "v2");
        turn_completed(&shared, "v2", "completed");
        assert!(!shared.lock().members[&key].parser.is_busy());
        assert!(shared.lock().open_late(&SessionId::from("t")).is_some());
        // The late turn starts: it gets its interrupt.
        turn_started(&shared, "v3");
        assert_eq!(interrupted(&mut lines), ["v3"]);
        turn_completed(&shared, "v3", "interrupted");
        assert!(!shared.lock().has_turn(key));
        assert_eq!(
            shape(&take(&queue)),
            [format!("start {turn}"), format!("end {turn} Completed")]
        );
    }

    /// P3-2 of the review of PR #177 (`late_result`): a late result that
    /// names a stale turn of the parser (the late `turn/start` steered it,
    /// #10). The turn stays with the parser: its end reaches the parser. A
    /// turn that started gets `turn/interrupt` again at the result; a turn
    /// that did not start gets it at its `turn/started`.
    #[test]
    fn a_late_result_that_names_a_stale_turn_leaves_it_with_the_parser() {
        for started in [true, false] {
            let (shared, mut lines) = shared();
            let (key, queue) = member_on_t(&shared);
            if started {
                forced_end(&shared, key, "v1");
            } else {
                unstarted_stale(&shared, key, "v1");
            }
            let _ = interrupted(&mut lines);
            let _ = take(&queue);
            let (p2, _, _answer) = waiting_turn(&shared, key);
            end_call(&shared, p2);
            turn_result(&shared, p2, "v1");
            if started {
                assert_eq!(interrupted(&mut lines), ["v1"]);
            } else {
                assert!(interrupted(&mut lines).is_empty());
                turn_started(&shared, "v1");
                assert_eq!(interrupted(&mut lines), ["v1"]);
            }
            turn_completed(&shared, "v1", "interrupted");
            let state = shared.lock();
            assert!(!state.members[&key].parser.is_busy(), "started: {started}");
            assert!(state.orphans.is_empty(), "started: {started}");
            drop(state);
            assert!(!shared.lock().has_turn(key), "started: {started}");
            assert!(take(&queue).is_empty());
        }
    }

    /// P3-4 (b) of the review of PR #177: at `late_wait`, a stale turn that
    /// did not start is forgotten by the parser, and it becomes an orphan.
    /// When it starts later, it gets `turn/interrupt`, and the turn of
    /// `prompt` runs as usual.
    #[tokio::test(start_paused = true)]
    async fn a_stale_turn_that_did_not_start_becomes_an_orphan_at_late_wait() {
        let (shared, mut lines) = shared_with(wait_options(Duration::from_secs(2)));
        let (key, queue) = member_on_t(&shared);
        unstarted_stale(&shared, key, "v1");
        let _ = take(&queue);
        let server = server_on(&shared);
        let input = InputId::new_v7();
        let call = server.start_turn(key, &input, json!({}), Duration::from_secs(30));
        tokio::pin!(call);
        let Some(id) = turn_start_sent(call.as_mut(), &mut lines, Duration::from_secs(5)).await
        else {
            panic!("no turn/start at late_wait");
        };
        assert_eq!(
            shared.lock().orphans,
            [(SessionId::from("t"), "v1".to_owned())]
        );
        turn_result(&shared, id, "v2");
        let turn = match call.await {
            Ok(Ok(turn)) => turn,
            other => panic!("{other:?}"),
        };
        turn_started(&shared, "v1");
        assert_eq!(interrupted(&mut lines), ["v1"]);
        assert!(shared.lock().orphans.is_empty());
        turn_started(&shared, "v2");
        turn_completed(&shared, "v1", "interrupted");
        turn_completed(&shared, "v2", "completed");
        assert_eq!(
            shape(&take(&queue)),
            [format!("start {turn}"), format!("end {turn} Completed")]
        );
    }

    /// P3-4 (a) of the review of PR #177: the stale turns of a driver that
    /// left hold its thread. A new driver that resumes the thread waits for
    /// their end (no `turn/start` that steers them, #10), and gets none of
    /// their events. Their end, or a failed `turn/interrupt`, frees the
    /// thread.
    #[test]
    fn the_stale_turns_of_a_driver_that_left_hold_the_thread() {
        for end in ["completed", "interrupt failed"] {
            let (shared, mut lines) = shared();
            let (old, _old_queue) = member_on_t(&shared);
            forced_end(&shared, old, "v1");
            let interrupt = next_request(&mut lines);
            assert_eq!(interrupt["params"]["turnId"], "v1");
            drop_member(&shared, old);
            assert!(interrupted(&mut lines).is_empty(), "{end}");
            let (new, queue) = member_on_t(&shared);
            assert!(shared.lock().has_turn(new), "{end}");
            turn_delta(&shared, "v1", "STALE");
            if end == "completed" {
                turn_completed(&shared, "v1", "interrupted");
            } else {
                line(
                    &shared,
                    &json!({ "id": interrupt["id"], "error": { "code": -32600, "message": "no active turn to interrupt" } }),
                );
            }
            assert!(!shared.lock().has_turn(new), "{end}");
            assert!(take(&queue).is_empty(), "{end}");
        }
    }

    /// A failed `turn/interrupt` of a late turn (not a stale turn of a driver
    /// that left) keeps the late guard: Codex refuses an interrupt before
    /// `turn/started` (#10), and the late turn can still start.
    #[test]
    fn a_failed_interrupt_of_a_late_turn_keeps_the_guard() {
        let (shared, mut lines) = shared();
        let (key, _queue) = member_on_t(&shared);
        let (p1, _, _answer) = waiting_turn(&shared, key);
        end_call(&shared, p1);
        turn_result(&shared, p1, "v1");
        let interrupt = next_request(&mut lines);
        assert_eq!(interrupt["params"]["turnId"], "v1");
        line(
            &shared,
            &json!({ "id": interrupt["id"], "error": { "code": -32600, "message": "no active turn to interrupt" } }),
        );
        assert!(shared.lock().has_turn(key));
    }

    /// Issue #190 (review of PR #187, P3-1): a late result names a stale
    /// turn of a driver that left, and the turn did not start. The interrupt
    /// at the result fails (Codex refuses it before `turn/started`, #10).
    /// The turn still holds the thread: the new driver must not steer it.
    /// Its `turn/started` gets the interrupt, and its end frees the thread.
    #[test]
    fn a_failed_interrupt_of_an_orphan_of_a_driver_that_left_keeps_the_guard() {
        let (shared, mut lines) = shared();
        let (old, _old_queue) = member_on_t(&shared);
        // A late `turn/start` p2 of the old driver.
        let (p2, _, _answer2) = waiting_turn(&shared, old);
        end_call(&shared, p2);
        // A live `turn/start` p3 gets the result `v`, with no `turn/started`.
        let (p3, _, mut answer3) = waiting_turn(&shared, old);
        turn_result(&shared, p3, "v");
        let _ = answer_turn(&mut answer3);
        // The old driver leaves: `v` is a stale turn that did not start.
        drop_member(&shared, old);
        assert!(interrupted(&mut lines).is_empty());
        let (new, queue) = member_on_t(&shared);
        assert!(shared.lock().has_turn(new));
        // The late result of p2 names `v` (p3 steered the turn of p2).
        turn_result(&shared, p2, "v");
        let interrupt = next_request(&mut lines);
        assert_eq!(interrupt["params"]["turnId"], "v");
        line(
            &shared,
            &json!({ "id": interrupt["id"], "error": { "code": -32600, "message": "no active turn to interrupt" } }),
        );
        assert!(shared.lock().has_turn(new), "the turn did not start");
        turn_started(&shared, "v");
        assert_eq!(interrupted(&mut lines), ["v"]);
        assert!(shared.lock().has_turn(new));
        turn_completed(&shared, "v", "interrupted");
        assert!(!shared.lock().has_turn(new));
        assert!(take(&queue).is_empty());
    }

    /// Review of PR #157, round 2, P3: a small copy of a `turn/completed` with
    /// the status `completed` gives a `Completed` turn: a copy with no
    /// `status` would fail the turn.
    #[test]
    fn a_small_copy_of_a_completed_turn_gives_a_completed_turn() {
        let (shared, _lines) = shared();
        let (key, queue) = member_on_t(&shared);
        let (p, _, mut answer) = waiting_turn(&shared, key);
        let huge = "i".repeat(2 * MAX_EARLY_TURN_BYTES);
        note(
            &shared,
            "turn/started",
            &json!({ "threadId": "t", "turn": { "id": "v", "items": [huge], "status": "inProgress", "error": null } }),
        );
        note(
            &shared,
            "turn/completed",
            &json!({ "threadId": "t", "turn": { "id": "v", "items": [huge], "status": "completed", "error": null } }),
        );
        {
            let state = shared.lock();
            let early = &state.members[&key].early;
            assert!(early.bytes <= 2 * SMALL_NOTE_BYTES, "{}", early.bytes);
        }
        turn_result(&shared, p, "v");
        let turn = answer_turn(&mut answer);
        assert_eq!(
            shape(&take(&queue)),
            [format!("start {turn}"), format!("end {turn} Completed")]
        );
    }

    /// Review of PR #157, round 2, P3: the small copy keeps `codexErrorInfo`
    /// next to a long `message`, whatever the order of the keys, so that a
    /// `LoginNeeded` kind is not lost. It keeps no other member of the error.
    #[test]
    fn the_small_copy_keeps_the_error_info_next_to_a_long_message() {
        let huge = "m".repeat(4 * SMALL_NOTE_BYTES);
        let info = json!({ "httpConnectionFailed": { "httpStatusCode": 401 } });
        let params = json!({ "threadId": "t", "turn": { "id": "v", "items": [], "status": "failed", "error": { "message": huge, "codexErrorInfo": info, "additionalDetails": huge } } });
        let copy = small_turn_note(&params);
        assert!(value_memory(&copy) <= SMALL_NOTE_BYTES);
        let error = &copy["turn"]["error"];
        assert_eq!(error["codexErrorInfo"], info);
        assert!(error["message"].as_str().unwrap().ends_with(CUT_MARK));
        assert!(error.get("additionalDetails").is_none());
        assert_eq!(copy["turn"]["status"], "failed");
        // The parser reads the copy as a login error.
        let mut parser = ThreadParser::new();
        parser
            .on_turn_start_result(&InputId::new_v7(), &json!({ "turn": { "id": "v" } }))
            .unwrap();
        parser
            .on_notification(
                "turn/started",
                &json!({ "threadId": "t", "turn": { "id": "v" } }),
            )
            .unwrap();
        let events = parser.on_notification("turn/completed", &copy).unwrap();
        assert!(
            events.iter().any(|event| matches!(
                event,
                DriverEvent::Error {
                    kind: ErrorKind::LoginNeeded,
                    ..
                }
            )),
            "{events:?}"
        );
        // An error that is not an object is bounded as a whole.
        let params = json!({ "turn": { "id": "v", "status": "failed", "error": huge } });
        let copy = small_turn_note(&params);
        assert!(value_memory(&copy["turn"]["error"]) <= SMALL_ERROR_BYTES);
    }

    /// Issue #166: the early buffer counts the method name of each kept
    /// notification in its bytes.
    #[test]
    fn the_early_buffer_counts_the_method_names() {
        let (shared, _lines) = shared();
        let (key, _queue) = member_on_t(&shared);
        let (_p, _, _answer) = waiting_turn(&shared, key);
        turn_started(&shared, "v");
        let params = json!({ "threadId": "t", "turnId": "v", "itemId": "i", "delta": "d" });
        note(&shared, "item/agentMessage/delta", &params);
        let state = shared.lock();
        let early = &state.members[&key].early;
        let notes = &early.turns[0].notes;
        assert_eq!(notes[0].0, "turn/started");
        assert_eq!(notes[1].0, "item/agentMessage/delta");
        let values: usize = notes.iter().map(|(_, value)| value_memory(value)).sum();
        let expected = values + "turn/started".len() + "item/agentMessage/delta".len();
        assert_eq!(early.bytes, expected);
        assert_eq!(early.turns[0].bytes, expected);
    }

    /// Review of PR #157, round 2, P3: one overflow episode with both causes,
    /// a slow supervisor and drops of the early buffer, gives one marker that
    /// names both.
    #[test]
    fn an_overflow_episode_with_both_causes_names_both() {
        let queue = queue(1_000_000, 2);
        let tool = |id: &str| DriverEvent::ToolCall {
            id: id.into(),
            name: "commandExecution".into(),
            input: json!({ "command": "x" }),
        };
        assert!(!queue.push(tool("a")));
        assert!(!queue.push(tool("b")));
        assert!(queue.push(tool("c")));
        assert!(!queue.lost(3));
        assert!(!queue.push(DriverEvent::Exited { code: None }));
        let got = take(&queue);
        let DriverEvent::Error { message, .. } = &got[2] else {
            panic!("{got:?}");
        };
        assert_eq!(
            message,
            "the supervisor read the events too slowly, and Codex sent too many notifications \
             before the turn/start result: 4 events were dropped and 0 text parts were joined"
        );
        assert_eq!(got.len(), 4);
    }

    // M3 (#275): approval requests, their answers and closes, interrupt,
    // and the C7 fallback.

    /// A member on `t` with a turn of `prompt` that runs: Codex turn `v1`.
    fn running_turn(shared: &Arc<Shared>) -> (MemberKey, Arc<EventQueue>, TurnId) {
        let (key, queue) = member_on_t(shared);
        let (id, _input, mut answer) = waiting_turn(shared, key);
        turn_result(shared, id, "v1");
        turn_started(shared, "v1");
        let turn = answer_turn(&mut answer);
        take(&queue);
        (key, queue, turn)
    }

    fn command_request(shared: &Arc<Shared>, id: Value, turn: &str, item: &str) {
        line(
            shared,
            &json!({ "id": id, "method": protocol::COMMAND_APPROVAL, "params": {
                "threadId": "t", "turnId": turn, "itemId": item, "kind": "command",
                "command": "/bin/zsh -lc 'touch a.txt'", "cwd": "/w",
                "reason": format!("why {item}"),
                "availableDecisions": ["accept",
                    { "acceptWithExecpolicyAmendment": { "execpolicy_amendment": ["touch"] } },
                    "cancel"] } }),
        );
    }

    fn resolved(shared: &Arc<Shared>, id: Value) {
        note(
            shared,
            protocol::SERVER_REQUEST_RESOLVED,
            &json!({ "threadId": "t", "requestId": id }),
        );
    }

    /// Each line of the writer, as JSON.
    fn written(lines: &mut mpsc::UnboundedReceiver<WriterMessage>) -> Vec<Value> {
        let mut out = Vec::new();
        while let Ok(WriterMessage::Line(text)) = lines.try_recv() {
            out.push(serde_json::from_str(&text).unwrap());
        }
        out
    }

    /// The decisions of the answer lines, by request `id`.
    fn decisions(lines: &[Value]) -> Vec<(Value, String)> {
        lines
            .iter()
            .filter_map(|line| {
                let decision = line.get("result")?.get("decision")?.as_str()?;
                Some((line["id"].clone(), decision.to_owned()))
            })
            .collect()
    }

    fn requests_of(events: &[DriverEvent]) -> Vec<PermissionRequest> {
        events
            .iter()
            .filter_map(|event| match event {
                DriverEvent::PermissionRequest(request) => Some((**request).clone()),
                _ => None,
            })
            .collect()
    }

    fn closed_of(events: &[DriverEvent]) -> Vec<String> {
        events
            .iter()
            .filter_map(|event| match event {
                DriverEvent::PermissionClosed { id } => Some(id.as_str().to_owned()),
                _ => None,
            })
            .collect()
    }

    /// Two requests open at once on one thread: each gives one event with
    /// the `key` with no `reason` and the note of a command, a repeat gives
    /// none, and each answer writes one decision. A second answer writes
    /// nothing. No answer is `acceptWithExecpolicyAmendment`.
    #[test]
    fn two_open_requests_give_two_events_and_each_answer_writes_once() {
        let (shared, mut lines) = shared();
        let server = server_on(&shared);
        let (key, queue, turn) = running_turn(&shared);
        written(&mut lines);
        command_request(&shared, json!(0), "v1", "i0");
        command_request(&shared, json!(1), "v1", "i1");
        command_request(&shared, json!(1), "v1", "i1");
        let requests = requests_of(&take(&queue));
        assert_eq!(requests.len(), 2);
        assert_eq!(requests[0].id.as_str(), "t/0");
        assert_eq!(requests[1].id.as_str(), "t/1");
        assert_eq!(requests[0].tool, "commandExecution");
        assert_eq!(
            requests[0].input,
            json!({ "command": "/bin/zsh -lc 'touch a.txt'", "cwd": "/w", "reason": "why i0" })
        );
        assert_eq!(
            requests[0].key,
            r#"{"command":"/bin/zsh -lc 'touch a.txt'","cwd":"/w","tool":"commandExecution"}"#
        );
        assert_eq!(
            requests[0].key, requests[1].key,
            "the reason is not in the key"
        );
        assert_eq!(requests[0].note.as_deref(), Some(protocol::COMMAND_NOTE));
        assert!(
            written(&mut lines).is_empty(),
            "a request waits for the human"
        );
        assert_eq!(shared.lock().members[&key].approvals[0].turn, turn);

        server
            .answer(key, &requests[1].id, ApprovalDecision::Accept, None)
            .unwrap();
        server
            .answer(key, &requests[0].id, ApprovalDecision::Decline, None)
            .unwrap();
        // A repeat and an unknown ID write nothing.
        server
            .answer(key, &requests[0].id, ApprovalDecision::Accept, None)
            .unwrap();
        server
            .answer(
                key,
                &PermissionId::from("t/9"),
                ApprovalDecision::Accept,
                None,
            )
            .unwrap();
        let out = written(&mut lines);
        assert_eq!(
            decisions(&out),
            [
                (json!(1), "accept".to_owned()),
                (json!(0), "decline".to_owned())
            ]
        );
        for line in &out {
            let text = line.to_string();
            assert!(!text.contains("acceptWithExecpolicyAmendment"), "{text}");
            assert!(!text.contains("acceptForSession"), "{text}");
        }
        // The close of an answered request gives no `PermissionClosed`.
        resolved(&shared, json!(0));
        resolved(&shared, json!(1));
        assert!(closed_of(&take(&queue)).is_empty());
        // No turn/steer for a deny with no reason.
        assert!(written(&mut lines).is_empty());
    }

    /// A close with no answer: `serverRequest/resolved`, the end of the turn
    /// (before its `TurnCompleted`), and the exit. No silence warning (no
    /// `Error`) while a request waits.
    #[test]
    fn a_request_closes_at_resolved_at_the_turn_end_and_at_the_exit() {
        let (shared, mut lines) = shared();
        let (key, queue, _turn) = running_turn(&shared);
        command_request(&shared, json!(0), "v1", "i0");
        command_request(&shared, json!(1), "v1", "i1");
        command_request(&shared, json!(2), "v1", "i2");
        resolved(&shared, json!(0));
        turn_completed(&shared, "v1", "completed");
        let events = take(&queue);
        assert!(
            !events
                .iter()
                .any(|event| matches!(event, DriverEvent::Error { .. }))
        );
        let shapes: Vec<String> = events
            .iter()
            .filter_map(|event| match event {
                DriverEvent::PermissionClosed { id } => Some(format!("closed {id}")),
                DriverEvent::TurnCompleted { .. } => Some("end".to_owned()),
                _ => None,
            })
            .collect();
        assert_eq!(shapes, ["closed t/0", "closed t/1", "closed t/2", "end"]);
        assert!(shared.lock().members[&key].approvals.is_empty());
        assert!(decisions(&written(&mut lines)).is_empty());

        // The exit closes each open request before `Exited`.
        let (id, _input, _answer) = waiting_turn(&shared, key);
        turn_result(&shared, id, "v2");
        turn_started(&shared, "v2");
        command_request(&shared, json!(3), "v2", "i3");
        take(&queue);
        shared.finish(ExitInfo {
            code: Some(1),
            signal: None,
        });
        let events = take(&queue);
        assert_eq!(closed_of(&events), ["t/3"]);
        assert!(matches!(events.last(), Some(DriverEvent::Exited { .. })));
    }

    /// A request that the driver cannot show gets an answer at once: a
    /// request of a turn that is not active, or of a thread with no driver
    /// (`cancel`), a file change with no known changes, an unreadable one.
    #[test]
    fn a_request_that_the_driver_cannot_show_gets_an_answer_at_once() {
        let (shared, mut lines) = shared();
        let (_key, queue, _turn) = running_turn(&shared);
        written(&mut lines);
        command_request(&shared, json!(0), "v-other", "i0");
        line(
            &shared,
            &json!({ "id": 1, "method": protocol::FILE_CHANGE_APPROVAL, "params": {
                "threadId": "t", "turnId": "v1", "itemId": "unknown-item",
                "reason": null, "grantRoot": null } }),
        );
        line(
            &shared,
            &json!({ "id": 2, "method": protocol::COMMAND_APPROVAL, "params": {
                "threadId": "t", "turnId": "v1", "itemId": "i2" } }),
        );
        line(
            &shared,
            &json!({ "id": 3, "method": protocol::COMMAND_APPROVAL, "params": {
                "threadId": "gone", "turnId": "v1", "itemId": "i3",
                "command": "ls", "cwd": "/w" } }),
        );
        assert!(requests_of(&take(&queue)).is_empty());
        assert_eq!(
            decisions(&written(&mut lines)),
            [
                (json!(0), "decline".to_owned()),
                (json!(1), "decline".to_owned()),
                (json!(2), "decline".to_owned()),
                (json!(3), "cancel".to_owned()),
            ]
        );
    }

    /// The file change request takes `changes` of its started item (C1 of
    /// #271: `reason` and `grantRoot` are `null`).
    #[test]
    fn a_file_change_request_shows_the_changes_of_its_started_item() {
        let (shared, mut lines) = shared();
        let (_key, queue, _turn) = running_turn(&shared);
        let changes = json!([{ "path": "/w/a.txt", "kind": { "type": "add" }, "diff": "hi\n" }]);
        note(
            &shared,
            "item/started",
            &json!({ "threadId": "t", "turnId": "v1", "item": { "type": "fileChange",
                "id": "f1", "changes": changes, "status": "inProgress" } }),
        );
        written(&mut lines);
        line(
            &shared,
            &json!({ "id": 0, "method": protocol::FILE_CHANGE_APPROVAL, "params": {
                "threadId": "t", "turnId": "v1", "itemId": "f1",
                "reason": null, "grantRoot": null } }),
        );
        let requests = requests_of(&take(&queue));
        assert_eq!(requests.len(), 1);
        assert_eq!(requests[0].tool, "fileChange");
        assert_eq!(requests[0].input, json!({ "changes": changes }));
        assert_eq!(
            requests[0].key,
            protocol::canonical_json(&json!({ "tool": "fileChange", "changes": changes }))
        );
        assert_eq!(requests[0].note, None);
        assert!(written(&mut lines).is_empty());
    }

    /// A deny with a reason: `decline`, then `turn/steer` with
    /// `expectedTurnId` when Codex closed the request. An interrupt drops a
    /// reason that did not go out yet.
    #[test]
    fn a_deny_reason_goes_with_turn_steer_and_an_interrupt_drops_it() {
        let (shared, mut lines) = shared();
        let server = server_on(&shared);
        let (key, queue, _turn) = running_turn(&shared);
        command_request(&shared, json!(0), "v1", "i0");
        command_request(&shared, json!(1), "v1", "i1");
        let requests = requests_of(&take(&queue));
        written(&mut lines);
        server
            .answer(
                key,
                &requests[0].id,
                ApprovalDecision::Decline,
                Some("not now"),
            )
            .unwrap();
        let out = written(&mut lines);
        assert_eq!(decisions(&out), [(json!(0), "decline".to_owned())]);
        assert_eq!(out.len(), 1, "the steer waits for the close");
        resolved(&shared, json!(0));
        let out = written(&mut lines);
        assert_eq!(out.len(), 1);
        assert_eq!(out[0]["method"], method::TURN_STEER);
        assert_eq!(out[0]["params"]["expectedTurnId"], "v1");
        assert_eq!(
            out[0]["params"]["input"][0]["text"],
            "The human denied the last request. Reason: not now"
        );
        // A second deny with a reason, then an interrupt before the close:
        // no steer goes out.
        server
            .answer(
                key,
                &requests[1].id,
                ApprovalDecision::Decline,
                Some("stop"),
            )
            .unwrap();
        server.interrupt(key).unwrap();
        resolved(&shared, json!(1));
        note(
            &shared,
            "item/completed",
            &json!({ "threadId": "t", "turnId": "v1", "item": { "type": "commandExecution",
                "id": "i1", "status": "declined" } }),
        );
        let methods: Vec<Value> = written(&mut lines)
            .into_iter()
            .filter_map(|line| line.get("method").cloned())
            .collect();
        assert_eq!(methods, [json!(method::TURN_INTERRUPT)]);
    }

    /// `turn/interrupt` goes out only after `turn/started`: an interrupt of a
    /// turn that did not start goes out at its start, and with no turn
    /// nothing goes out (a repeat is harmless).
    #[test]
    fn an_interrupt_goes_out_after_turn_started_only() {
        let (shared, mut lines) = shared();
        let server = server_on(&shared);
        let (key, _queue) = member_on_t(&shared);
        server.interrupt(key).unwrap();
        assert!(written(&mut lines).is_empty());
        let (id, _input, _answer) = waiting_turn(&shared, key);
        server.interrupt(key).unwrap();
        turn_result(&shared, id, "v1");
        assert!(interrupted(&mut lines).is_empty());
        turn_started(&shared, "v1");
        assert_eq!(interrupted(&mut lines), ["v1"]);
        turn_completed(&shared, "v1", "interrupted");
        server.interrupt(key).unwrap();
        assert!(written(&mut lines).is_empty());
    }

    /// The C7 fallback (design-m3 5.3): a request that gets no
    /// `serverRequest/resolved` after `turn/interrupt` gets `cancel` and
    /// `PermissionClosed`. A request that Codex closed gets nothing.
    #[tokio::test(start_paused = true)]
    async fn after_an_interrupt_each_request_that_stays_open_gets_cancel() {
        let (shared, mut lines) = shared();
        let server = server_on(&shared);
        let (key, queue, _turn) = running_turn(&shared);
        command_request(&shared, json!(0), "v1", "i0");
        command_request(&shared, json!(1), "v1", "i1");
        take(&queue);
        written(&mut lines);
        server.interrupt(key).unwrap();
        assert_eq!(interrupted(&mut lines), ["v1"]);
        // Codex closes one request at the interrupt, not the other.
        resolved(&shared, json!(0));
        assert_eq!(closed_of(&take(&queue)), ["t/0"]);
        tokio::time::sleep(shared.options.interrupt_cancel_after / 2).await;
        assert!(decisions(&written(&mut lines)).is_empty());
        tokio::time::sleep(shared.options.interrupt_cancel_after).await;
        while shared.tasks.live() > 0 {
            tokio::time::sleep(Duration::from_millis(1)).await;
        }
        assert_eq!(
            decisions(&written(&mut lines)),
            [(json!(1), "cancel".to_owned())]
        );
        assert_eq!(closed_of(&take(&queue)), ["t/1"]);
        assert!(shared.lock().members[&key].approvals.is_empty());
        turn_completed(&shared, "v1", "interrupted");
        // When Codex closes each request, the fallback answers nothing.
        let (id, _input, _answer) = waiting_turn(&shared, key);
        turn_result(&shared, id, "v2");
        turn_started(&shared, "v2");
        command_request(&shared, json!(2), "v2", "i2");
        server.interrupt(key).unwrap();
        resolved(&shared, json!(2));
        turn_completed(&shared, "v2", "interrupted");
        tokio::time::sleep(shared.options.interrupt_cancel_after * 2).await;
        let out = written(&mut lines);
        assert!(decisions(&out).is_empty(), "{out:?}");
    }

    /// A driver that leaves answers `cancel` to each request that waits.
    #[test]
    fn a_driver_that_leaves_cancels_its_open_requests() {
        let (shared, mut lines) = shared();
        let server = server_on(&shared);
        let (key, _queue, _turn) = running_turn(&shared);
        command_request(&shared, json!(0), "v1", "i0");
        written(&mut lines);
        server.remove_member(key);
        let out = written(&mut lines);
        assert_eq!(decisions(&out), [(json!(0), "cancel".to_owned())]);
        assert!(
            out.iter()
                .any(|line| line["method"] == method::TURN_INTERRUPT)
        );
    }

    /// `compact`: `thread/compact/start`, then the compaction turn gives
    /// `Compacted { Requested }` before the return and no turn events. A
    /// turn that runs gives `TurnRunning`.
    #[tokio::test]
    async fn compact_waits_for_the_end_of_the_compaction_turn() {
        let (shared, mut lines) = shared();
        let server = server_on(&shared);
        let (key, queue) = member_on_t(&shared);
        let compact = server.compact(key, Duration::from_secs(5), Duration::from_secs(5));
        tokio::pin!(compact);
        let request = tokio::select! {
            result = &mut compact => panic!("compact ended early: {result:?}"),
            Some(WriterMessage::Line(text)) = lines.recv() => {
                serde_json::from_str::<Value>(&text).unwrap()
            }
        };
        assert_eq!(request["method"], method::THREAD_COMPACT_START);
        assert_eq!(request["params"], json!({ "threadId": "t" }));
        // A prompt now gets `TurnRunning`.
        assert!(shared.lock().members[&key].has_turn());
        line(&shared, &json!({ "id": request["id"], "result": {} }));
        turn_started(&shared, "c1");
        note(
            &shared,
            "item/started",
            &json!({ "threadId": "t", "turnId": "c1", "item": { "type": "contextCompaction", "id": "x" } }),
        );
        note(
            &shared,
            "item/completed",
            &json!({ "threadId": "t", "turnId": "c1", "item": { "type": "contextCompaction", "id": "x" } }),
        );
        turn_completed(&shared, "c1", "completed");
        // `take` stands in for the forwarder; the flush mark answers when
        // the forwarder passes it.
        let forwarder = {
            let queue = Arc::clone(&queue);
            tokio::spawn(async move {
                let mut events = Vec::new();
                for _ in 0..200 {
                    {
                        let mut state = queue.lock();
                        while let Some((item, _)) = state.items.pop_front() {
                            match item {
                                Forward::Event(event) => events.push(event),
                                Forward::Flush(done) => {
                                    let _ = done.send(());
                                }
                            }
                        }
                    }
                    tokio::time::sleep(Duration::from_millis(5)).await;
                }
                events
            })
        };
        assert!(compact.await.is_ok());
        let events = forwarder.await.unwrap();
        assert!(matches!(
            events.as_slice(),
            [DriverEvent::Compacted {
                cause: crate::drivers::CompactionCause::Requested,
                ..
            }]
        ));
        assert!(!shared.lock().members[&key].has_turn());
        // A turn that runs refuses a compaction.
        let (_id, _input, _answer) = waiting_turn(&shared, key);
        assert!(matches!(
            server
                .compact(key, Duration::from_secs(1), Duration::from_secs(1))
                .await,
            Err(DriverError::TurnRunning)
        ));
    }

    /// Review of PR #292, P2-2: a request of a turn that got `interrupt`,
    /// that comes after the interrupt, gets `cancel` at once and no event.
    /// The next turn shows its requests again.
    #[test]
    fn a_request_of_an_interrupted_turn_gets_cancel_at_once() {
        let (shared, mut lines) = shared();
        let server = server_on(&shared);
        let (key, queue, _turn) = running_turn(&shared);
        server.interrupt(key).unwrap();
        assert_eq!(interrupted(&mut lines), ["v1"]);
        command_request(&shared, json!(7), "v1", "i7");
        assert!(requests_of(&take(&queue)).is_empty());
        assert_eq!(
            decisions(&written(&mut lines)),
            [(json!(7), "cancel".to_owned())]
        );
        turn_completed(&shared, "v1", "interrupted");
        take(&queue);
        let (id, _input, _answer) = waiting_turn(&shared, key);
        turn_result(&shared, id, "v2");
        turn_started(&shared, "v2");
        command_request(&shared, json!(8), "v2", "i8");
        assert_eq!(requests_of(&take(&queue)).len(), 1);
        assert!(decisions(&written(&mut lines)).is_empty());
    }

    /// The same for an interrupt that waited for `turn/started`.
    #[test]
    fn a_request_after_a_deferred_interrupt_gets_cancel_at_once() {
        let (shared, mut lines) = shared();
        let server = server_on(&shared);
        let (key, queue) = member_on_t(&shared);
        let (id, _input, _answer) = waiting_turn(&shared, key);
        server.interrupt(key).unwrap();
        turn_result(&shared, id, "v1");
        turn_started(&shared, "v1");
        assert_eq!(interrupted(&mut lines), ["v1"]);
        command_request(&shared, json!(3), "v1", "i3");
        assert!(requests_of(&take(&queue)).is_empty());
        assert_eq!(
            decisions(&written(&mut lines)),
            [(json!(3), "cancel".to_owned())]
        );
    }

    /// Review of PR #292, P3: an interrupt that waits for the start of a
    /// turn whose `turn/start` failed does not stop the next turn.
    #[test]
    fn a_failed_turn_start_drops_an_interrupt_that_waited_for_it() {
        let (shared, mut lines) = shared();
        let server = server_on(&shared);
        let (key, _queue) = member_on_t(&shared);
        let (id, _input, _answer) = waiting_turn(&shared, key);
        server.interrupt(key).unwrap();
        line(
            &shared,
            &json!({ "id": id, "error": { "code": -32600, "message": "no" } }),
        );
        assert!(!shared.lock().members[&key].interrupt_at_start);
        let (id, _input, _answer) = waiting_turn(&shared, key);
        turn_result(&shared, id, "v2");
        turn_started(&shared, "v2");
        assert!(interrupted(&mut lines).is_empty());
    }

    /// Review of PR #292, P3: a request line that the driver cannot parse
    /// gets `decline` when its head has the recorded shape; another line
    /// gets nothing.
    #[test]
    fn a_request_line_that_the_driver_cannot_parse_gets_decline() {
        let (shared, mut lines) = shared();
        let (_key, queue, _turn) = running_turn(&shared);
        written(&mut lines);
        shared.handle_line(&format!(
            "{{\"method\":\"{}\",\"id\":4,\"params\":{{\"threadId\":\"t\"",
            protocol::COMMAND_APPROVAL
        ));
        shared.handle_line("{\"method\":\"item/tool/requestUserInput\",\"id\":5,\"params\":");
        assert_eq!(
            decisions(&written(&mut lines)),
            [(json!(4), "decline".to_owned())]
        );
        assert!(take(&queue).is_empty());
    }

    #[tokio::test]
    async fn read_line_keeps_the_head_of_a_line_over_the_limit() {
        let long = format!("{}{}\nend", "a".repeat(300), "b".repeat(LONG_LINE_HEAD * 4));
        let out = lines(long.as_bytes(), LONG_LINE_HEAD * 2).await;
        assert_eq!(out[0], (Line::TooLong, b"a".repeat(LONG_LINE_HEAD)));
        assert_eq!(out[1], (Line::Complete, b"end".to_vec()));
    }

    /// Review of PR #292, P2-3: a file change whose kept `changes` the parse
    /// cut gets `decline` and no event.
    #[test]
    fn a_request_with_cut_changes_gets_decline() {
        let (shared, mut lines) = shared();
        let (_key, queue, _turn) = running_turn(&shared);
        note(
            &shared,
            "item/started",
            &json!({ "threadId": "t", "turnId": "v1", "item": { "type": "fileChange",
                "id": "f1", "changes": [{ "path": "/w/a" }, CUT_MARK] } }),
        );
        written(&mut lines);
        line(
            &shared,
            &json!({ "id": 0, "method": protocol::FILE_CHANGE_APPROVAL, "params": {
                "threadId": "t", "turnId": "v1", "itemId": "f1" } }),
        );
        assert!(requests_of(&take(&queue)).is_empty());
        assert_eq!(
            decisions(&written(&mut lines)),
            [(json!(0), "decline".to_owned())]
        );
    }

    // M4 (#323; `docs/design-m4.md`, sections 7.2 and 7.3): steer, the match
    // of its `userMessage` item, the errors of `turn/steer`, and the replays
    // of `codex-0.177.4/turn-control` (#315).

    fn steer_input(id: &str) -> TurnInput {
        TurnInput {
            id: InputId::from(id),
            text: format!("STEER-TEXT of {id}"),
        }
    }

    fn input_names(inputs: &[InputId]) -> String {
        inputs
            .iter()
            .map(InputId::as_str)
            .collect::<Vec<_>>()
            .join(",")
    }

    /// The start and the end of each turn, and each `InputsCancelled`.
    fn ends(events: &[DriverEvent]) -> Vec<String> {
        events
            .iter()
            .filter_map(|event| match event {
                DriverEvent::TurnStarted { .. } => Some("start".to_owned()),
                DriverEvent::TurnCompleted { stop, inputs, .. } => {
                    Some(format!("end {stop:?} {}", input_names(inputs)))
                }
                DriverEvent::InputsCancelled { inputs } => {
                    Some(format!("cancelled {}", input_names(inputs)))
                }
                _ => None,
            })
            .collect()
    }

    /// A turn of `prompt` on `thread` with the input `input` and the Codex
    /// ID `vendor`, started. Its events stay in the queue.
    fn prompted_on(shared: &Arc<Shared>, key: MemberKey, thread: &str, input: &str, vendor: &str) {
        let (reply, mut answer) = oneshot::channel();
        let id = {
            let mut state = shared.lock();
            let id = state.open_pending(Pending {
                kind: PendingKind::Turn {
                    member: key,
                    thread: SessionId::from(thread),
                    input: InputId::from(input),
                },
                reply,
            });
            state.members.get_mut(&key).unwrap().turn_requested = true;
            id
        };
        turn_result(shared, id, vendor);
        note(
            shared,
            "turn/started",
            &json!({ "threadId": thread, "turn": { "id": vendor, "items": [], "status": "inProgress", "error": null } }),
        );
        answer_turn(&mut answer);
    }

    /// The `item/started` and `item/completed` of a `userMessage` item.
    fn user_item(shared: &Arc<Shared>, thread: &str, vendor: &str, client: Value, id: &str) {
        for method in ["item/started", "item/completed"] {
            note(
                shared,
                method,
                &json!({ "threadId": thread, "turnId": vendor, "item": {
                    "type": "userMessage", "id": id, "clientId": client,
                    "content": [{ "type": "text", "text": "x", "text_elements": [] }] } }),
            );
        }
    }

    /// The `turn/steer` lines of the writer.
    fn steer_lines(lines: &mut mpsc::UnboundedReceiver<WriterMessage>) -> Vec<Value> {
        written(lines)
            .into_iter()
            .filter(|line| line["method"] == method::TURN_STEER)
            .collect()
    }

    fn error_answer(shared: &Arc<Shared>, id: &Value, message: &str) {
        line(
            shared,
            &json!({ "id": id, "error": { "code": -32600, "message": message } }),
        );
    }

    /// What a replay of `codex-0.177.4/turn-control` gives.
    struct TurnControl {
        events: Vec<DriverEvent>,
        /// Each `turn/steer` and `turn/interrupt` that the driver wrote, and
        /// the recorded request at the same place.
        requests: Vec<(Value, Value)>,
        /// The result of each steer, by `clientUserMessageId`.
        steers: Vec<(String, DriverResult<()>)>,
        compaction: Option<CompactionEnd>,
        shared: Arc<Shared>,
        key: MemberKey,
        queue: Arc<EventQueue>,
        lines: mpsc::UnboundedReceiver<WriterMessage>,
    }

    const TURN_CONTROL_THREAD: &str = "00000000-0000-7000-8000-000000000002";

    /// Replays `codex-0.177.4/turn-control` through the server, in the order
    /// of its `timeline.jsonl`, with the stdout lines `skip` (numbered from 1)
    /// removed. Each request of the recording is a call of the driver at the
    /// same place: `turn/start` is a `prompt` that waits for its result (the
    /// input `prompt-<recorded id>`), `turn/steer` is `AppServer::steer` with
    /// the recorded `clientUserMessageId` and text, `turn/interrupt` is
    /// `AppServer::interrupt`, and `thread/compact/start` is the compaction
    /// of the driver. The other requests have no caller. Each response goes
    /// to the request of the driver at its place.
    fn replay_turn_control(skip: &[usize]) -> TurnControl {
        use crate::drivers::codex::parser::test_support::{
            fixtures_root, stdin_messages, stdout_lines, version_dir_in,
        };
        let dir = version_dir_in(&fixtures_root(), "0.177.4")
            .unwrap()
            .join("turn-control");
        let stdin = stdin_messages(&dir);
        let stdout = stdout_lines(&dir);
        let timeline: Vec<Value> = std::fs::read_to_string(dir.join("timeline.jsonl"))
            .unwrap()
            .lines()
            .map(|line| serde_json::from_str(line).unwrap())
            .collect();
        let (shared, mut lines) = shared();
        let server = server_on(&shared);
        let (key, queue) = member_on(&shared, TURN_CONTROL_THREAD);
        // The recorded request ID, and the ID of the driver.
        let mut ids: HashMap<u64, u64> = HashMap::new();
        let mut requests = Vec::new();
        let mut steers = Vec::new();
        let mut answers = Vec::new();
        let mut compaction = None;
        for entry in &timeline {
            let number = usize::try_from(entry["line"].as_u64().unwrap()).unwrap();
            if entry["dir"] == "in" {
                let recorded = &stdin[number - 1];
                let Some(recorded_id) = recorded["id"].as_u64() else {
                    continue;
                };
                let params = &recorded["params"];
                match recorded["method"].as_str().unwrap() {
                    "turn/start" => {
                        let (reply, answer) = oneshot::channel();
                        let mut state = shared.lock();
                        let id = state.open_pending(Pending {
                            kind: PendingKind::Turn {
                                member: key,
                                thread: SessionId::from(TURN_CONTROL_THREAD),
                                input: InputId::from(format!("prompt-{recorded_id}")),
                            },
                            reply,
                        });
                        state.members.get_mut(&key).unwrap().turn_requested = true;
                        ids.insert(recorded_id, id);
                        answers.push(answer);
                    }
                    "turn/steer" => {
                        let input = TurnInput {
                            id: InputId::from(params["clientUserMessageId"].as_str().unwrap()),
                            text: params["input"][0]["text"].as_str().unwrap().to_owned(),
                        };
                        let result = server.steer(key, &input);
                        let out = written(&mut lines);
                        if result.is_ok() {
                            assert_eq!(out.len(), 1, "{out:?}");
                            ids.insert(recorded_id, out[0]["id"].as_u64().unwrap());
                        } else {
                            assert!(out.is_empty(), "a refused steer wrote {out:?}");
                        }
                        requests.extend(out.into_iter().map(|line| (line, recorded.clone())));
                        steers.push((input.id.as_str().to_owned(), result));
                    }
                    "turn/interrupt" => {
                        server.interrupt(key).unwrap();
                        let out = written(&mut lines);
                        assert_eq!(out.len(), 1, "{out:?}");
                        ids.insert(recorded_id, out[0]["id"].as_u64().unwrap());
                        requests.extend(out.into_iter().map(|line| (line, recorded.clone())));
                    }
                    "thread/compact/start" => {
                        let (done, end) = oneshot::channel();
                        let (reply, answer) = oneshot::channel();
                        let mut state = shared.lock();
                        let member = state.members.get_mut(&key).unwrap();
                        member.parser.expect_compaction();
                        member.compaction_done = Some(done);
                        let id = state.open_pending(Pending {
                            kind: PendingKind::Call,
                            reply,
                        });
                        ids.insert(recorded_id, id);
                        answers.push(answer);
                        compaction = Some(end);
                    }
                    _ => {}
                }
            } else {
                if skip.contains(&number) {
                    continue;
                }
                let mut message: Value = serde_json::from_str(&stdout[number - 1]).unwrap();
                if message.get("method").is_none()
                    && let Some(recorded_id) = message["id"].as_u64()
                {
                    // A response to a request with no caller in the replay
                    // gets an ID that no request has.
                    message["id"] = json!(
                        ids.get(&recorded_id)
                            .copied()
                            .unwrap_or(1_000_000 + recorded_id)
                    );
                }
                shared.handle_line(&message.to_string());
                let out = written(&mut lines);
                assert!(
                    out.iter().all(|line| line["method"] != method::TURN_START
                        && line["method"] != method::TURN_STEER),
                    "{out:?}"
                );
            }
        }
        let compaction = compaction.and_then(|mut end| end.try_recv().ok());
        TurnControl {
            events: take(&queue),
            requests,
            steers,
            compaction,
            shared,
            key,
            queue,
            lines,
        }
    }

    /// Acceptance of #323: the replay of `codex-0.177.4/turn-control` as it
    /// was recorded. Turn D: two steers, each with its item while a command
    /// runs: both in the `inputs` of the turn. Turn E: a steer whose item
    /// came, then an interrupt: the steer is in the `inputs` of the stopped
    /// turn ("kept", #315). Turn F: only its prompt. The steer at the start
    /// of the compaction turn: `NotSteerable`, and nothing is written. The
    /// late item of the command of turn E that comes during the compaction
    /// changes no later turn. Each request of the driver is the recorded one.
    #[test]
    fn the_turn_control_replay_keeps_each_steer_whose_item_came_before_the_end() {
        let mut replay = replay_turn_control(&[]);
        assert_eq!(
            ends(&replay.events),
            [
                "start",
                "end Completed prompt-4,l2-steer-1,l2-steer-2",
                "start",
                "end Interrupted prompt-7,l2-steer-3",
                "start",
                "end Completed prompt-11",
            ]
        );
        let results: Vec<(&str, bool)> = replay
            .steers
            .iter()
            .map(|(id, result)| (id.as_str(), result.is_ok()))
            .collect();
        assert_eq!(
            results,
            [
                ("l2-steer-1", true),
                ("l2-steer-2", true),
                ("l2-steer-3", true),
                ("l2-steer-4", false)
            ]
        );
        assert!(matches!(
            replay.steers[3].1,
            Err(DriverError::NotSteerable(_))
        ));
        // Each `turn/steer` and `turn/interrupt` has the recorded parameters:
        // `expectedTurnId` of the running turn, `clientUserMessageId` = the
        // input ID.
        assert_eq!(replay.requests.len(), 4);
        for (sent, recorded) in &replay.requests {
            assert_eq!(sent["method"], recorded["method"]);
            assert_eq!(sent["params"], recorded["params"]);
        }
        // The compaction ended well. Its turn gave no turn event; the late
        // result of the command of turn E is a `ToolResult` of its call.
        assert_eq!(replay.compaction, Some(Ok(())));
        let compacted = replay
            .events
            .iter()
            .position(|event| {
                matches!(
                    event,
                    DriverEvent::Compacted {
                        cause: crate::drivers::CompactionCause::Requested,
                        ..
                    }
                )
            })
            .unwrap();
        let late = replay
            .events
            .iter()
            .position(|event| matches!(event, DriverEvent::ToolResult { id, .. } if id.starts_with("exec-c55852a9")))
            .unwrap();
        let last_end = replay
            .events
            .iter()
            .rposition(|event| matches!(event, DriverEvent::TurnCompleted { .. }))
            .unwrap();
        assert!(last_end < late && late < compacted, "{:?}", replay.events);
        // A later turn is not changed: a repeat of the items of the steers of
        // turn E, of that turn and of the new turn, adds nothing to it.
        let thread = TURN_CONTROL_THREAD;
        prompted_on(&replay.shared, replay.key, thread, "prompt-g", "turn-g");
        let steer = server_on(&replay.shared).steer(replay.key, &steer_input("steer-g"));
        assert!(steer.is_ok());
        user_item(
            &replay.shared,
            thread,
            "01a275e0-f44f-7413-aeb2-2f9dac284a56",
            json!("l2-steer-3"),
            "late-1",
        );
        user_item(
            &replay.shared,
            thread,
            "turn-g",
            json!("l2-steer-3"),
            "late-2",
        );
        user_item(&replay.shared, thread, "turn-g", json!("steer-g"), "item-g");
        note(
            &replay.shared,
            "turn/completed",
            &json!({ "threadId": thread, "turn": { "id": "turn-g", "items": [], "status": "completed", "error": null } }),
        );
        assert_eq!(
            ends(&take(&replay.queue)),
            ["start", "end Completed prompt-g,steer-g"]
        );
        assert_eq!(steer_lines(&mut replay.lines).len(), 1);
    }

    /// Acceptance of #323: the same replay with the `userMessage` item of the
    /// steer of turn E removed (stdout lines 70 and 71). With no item before
    /// `turn/completed`, the steer may be lost: `InputsCancelled` comes before
    /// the `TurnCompleted` of the stopped turn, and the steer is not in its
    /// `inputs` (not seen on 0.177.4, design-m4 7.3).
    #[test]
    fn with_no_item_before_the_end_the_steer_of_a_stopped_turn_is_cancelled_first() {
        let replay = replay_turn_control(&[70, 71]);
        assert_eq!(
            ends(&replay.events),
            [
                "start",
                "end Completed prompt-4,l2-steer-1,l2-steer-2",
                "start",
                "cancelled l2-steer-3",
                "end Interrupted prompt-7",
                "start",
                "end Completed prompt-11",
            ]
        );
        assert_eq!(replay.compaction, Some(Ok(())));
    }

    /// Each error answer of `turn/steer` gives `InputsCancelled` for its
    /// input, one time: `no active turn to steer`, `expected active turn id`
    /// (#10), and the recorded `activeTurnNotSteerable` of codex-cli 0.177.4
    /// (#315). A steer with no item and no error is cancelled at the end of
    /// its turn, before the `TurnCompleted`. An error that comes after the end
    /// of the turn gives nothing more.
    #[test]
    fn each_error_of_turn_steer_gives_inputs_cancelled_once() {
        use crate::drivers::codex::parser::test_support::{
            fixtures_root, stdout_lines, version_dir_in,
        };
        let recorded_error: Value = {
            let dir = version_dir_in(&fixtures_root(), "0.177.4")
                .unwrap()
                .join("turn-control");
            let line = stdout_lines(&dir)
                .into_iter()
                .find(|line| line.contains("activeTurnNotSteerable"))
                .unwrap();
            serde_json::from_str(&line).unwrap()
        };
        let (shared, mut lines) = shared();
        let server = server_on(&shared);
        let (key, queue) = member_on_t(&shared);
        prompted_on(&shared, key, "t", "prompt", "v1");
        written(&mut lines);
        take(&queue);
        let mut ids = Vec::new();
        for name in [
            "no-turn",
            "wrong-turn",
            "compact",
            "started",
            "silent",
            "late-error",
        ] {
            server.steer(key, &steer_input(name)).unwrap();
            let sent = steer_lines(&mut lines);
            assert_eq!(sent.len(), 1);
            assert_eq!(sent[0]["params"]["expectedTurnId"], "v1");
            assert_eq!(sent[0]["params"]["clientUserMessageId"], name);
            ids.push(sent[0]["id"].clone());
        }
        error_answer(&shared, &ids[0], "no active turn to steer");
        error_answer(
            &shared,
            &ids[1],
            "expected active turn id `v0` but found `v1`",
        );
        let mut compact = recorded_error.clone();
        compact["id"] = ids[2].clone();
        line(&shared, &compact);
        // A repeat of an answer, and an answer of an unknown request, give
        // nothing.
        error_answer(&shared, &ids[0], "no active turn to steer");
        user_item(&shared, "t", "v1", json!("started"), "u-started");
        line(
            &shared,
            &json!({ "id": ids[4], "result": { "turnId": "v1" } }),
        );
        assert_eq!(
            ends(&take(&queue)),
            [
                "cancelled no-turn",
                "cancelled wrong-turn",
                "cancelled compact"
            ]
        );
        turn_completed(&shared, "v1", "completed");
        error_answer(&shared, &ids[5], "no active turn to steer");
        assert_eq!(
            ends(&take(&queue)),
            [
                "cancelled silent,late-error",
                "end Completed prompt,started"
            ]
        );
        // The kinds of the errors, from `codexErrorInfo` first.
        let parsed = |value: &Value| match protocol::parse_line(&value.to_string()) {
            Ok(Incoming::Response {
                result: Err(error), ..
            }) => error,
            other => panic!("{other:?}"),
        };
        assert_eq!(
            protocol::steer_refusal(&parsed(&recorded_error)),
            protocol::SteerRefusal::NotSteerable
        );
        for (message, kind) in [
            (
                "no active turn to steer",
                protocol::SteerRefusal::NoActiveTurn,
            ),
            (
                "expected active turn id `a` but found `b`",
                protocol::SteerRefusal::WrongTurn,
            ),
            ("something else", protocol::SteerRefusal::Other),
        ] {
            let error =
                parsed(&json!({ "id": 1, "error": { "code": -32600, "message": message } }));
            assert_eq!(protocol::steer_refusal(&error), kind);
        }
    }

    /// `NotSteerable` with nothing written when no turn of the driver can
    /// take the steer (design-m4 7.2): no thread, no turn, a `turn/start`
    /// with no result, a turn with no `turn/started`, a turn that Codex
    /// started alone, a compaction of the driver, a turn that ends after an
    /// interrupt, a late turn (design 5.5), and an input that the turn
    /// already has. After the exit: `Exited`.
    #[test]
    fn a_steer_that_no_turn_can_take_writes_nothing() {
        let not_steerable = |result: DriverResult<()>| {
            assert!(
                matches!(result, Err(DriverError::NotSteerable(_))),
                "{result:?}"
            );
        };
        let (shared, mut lines) = shared();
        let server = server_on(&shared);
        // No thread.
        let (unbound, _queue) = add(&shared);
        not_steerable(server.steer(unbound, &steer_input("a")));
        // No turn.
        let (key, queue) = member_on_t(&shared);
        not_steerable(server.steer(key, &steer_input("a")));
        // A `turn/start` with no result, then a result with no start.
        let (id, _input, mut answer) = waiting_turn(&shared, key);
        not_steerable(server.steer(key, &steer_input("a")));
        turn_result(&shared, id, "v1");
        answer_turn(&mut answer);
        not_steerable(server.steer(key, &steer_input("a")));
        turn_started(&shared, "v1");
        // The input of the turn itself, and a repeat of a steer.
        let prompt = shared.lock().members[&key].parser.active_turn().cloned();
        assert!(prompt.is_some());
        server.steer(key, &steer_input("b")).unwrap();
        not_steerable(server.steer(key, &steer_input("b")));
        // A turn that ends after an interrupt.
        server.interrupt(key).unwrap();
        not_steerable(server.steer(key, &steer_input("c")));
        turn_completed(&shared, "v1", "interrupted");
        assert_eq!(steer_lines(&mut lines).len(), 1);
        take(&queue);
        // A turn that Codex started alone.
        turn_started(&shared, "alone");
        not_steerable(server.steer(key, &steer_input("d")));
        turn_completed(&shared, "alone", "completed");
        // A compaction of the driver, also at its `turn/started`.
        shared
            .lock()
            .members
            .get_mut(&key)
            .unwrap()
            .parser
            .expect_compaction();
        not_steerable(server.steer(key, &steer_input("e")));
        turn_started(&shared, "compaction");
        not_steerable(server.steer(key, &steer_input("e")));
        turn_completed(&shared, "compaction", "completed");
        // A late turn: its `turn/start` call ended before its result. The
        // turn gets `turn/interrupt`, never a steer.
        let (id, _input, _answer) = waiting_turn(&shared, key);
        end_call(&shared, id);
        turn_started(&shared, "late");
        not_steerable(server.steer(key, &steer_input("f")));
        turn_result(&shared, id, "late");
        not_steerable(server.steer(key, &steer_input("f")));
        assert!(steer_lines(&mut lines).is_empty());
        // The exit.
        shared.finish(ExitInfo {
            code: Some(1),
            signal: None,
        });
        assert!(matches!(
            server.steer(key, &steer_input("g")),
            Err(DriverError::Exited { .. })
        ));
        assert!(
            !take(&queue)
                .iter()
                .any(|event| matches!(event, DriverEvent::InputsCancelled { .. }))
        );
    }

    /// A deny with a reason and a steered input in one turn (design-m3 5.3,
    /// design-m4 7.3). The reason goes with `turn/steer` and no
    /// `clientUserMessageId`; its item has `clientId: null` and is not an
    /// input. The steered input is matched by its `clientId` only.
    #[test]
    fn a_deny_reason_and_a_steered_input_in_one_turn_stay_apart() {
        let (shared, mut lines) = shared();
        let server = server_on(&shared);
        let (key, queue) = member_on_t(&shared);
        prompted_on(&shared, key, "t", "prompt", "v1");
        command_request(&shared, json!(0), "v1", "i0");
        let requests = requests_of(&take(&queue));
        server
            .answer(key, &requests[0].id, ApprovalDecision::Decline, Some("no"))
            .unwrap();
        resolved(&shared, json!(0));
        server.steer(key, &steer_input("urgent")).unwrap();
        server.steer(key, &steer_input("lost")).unwrap();
        let sent = steer_lines(&mut lines);
        assert_eq!(sent.len(), 3);
        assert!(sent[0]["params"].get("clientUserMessageId").is_none());
        assert_eq!(sent[1]["params"]["clientUserMessageId"], "urgent");
        // The item of the reason, then the item of the steer.
        user_item(&shared, "t", "v1", Value::Null, "u-reason");
        user_item(&shared, "t", "v1", json!("urgent"), "u-urgent");
        turn_completed(&shared, "v1", "completed");
        assert_eq!(
            ends(&take(&queue)),
            ["cancelled lost", "end Completed prompt,urgent"]
        );
    }

    /// All Codex members share one process. A steer, its error answer and an
    /// item with its `clientId` on another thread change only the turn of its
    /// own member.
    #[test]
    fn a_steer_touches_only_the_thread_of_its_member() {
        let (shared, mut lines) = shared();
        let server = server_on(&shared);
        let (a, a_queue) = member_on(&shared, "t");
        let (b, b_queue) = member_on(&shared, "u");
        prompted_on(&shared, a, "t", "prompt-a", "va");
        prompted_on(&shared, b, "u", "prompt-b", "vb");
        server.steer(a, &steer_input("steer-a")).unwrap();
        server.steer(b, &steer_input("steer-b")).unwrap();
        let sent = steer_lines(&mut lines);
        assert_eq!(sent[0]["params"]["threadId"], "t");
        assert_eq!(sent[1]["params"]["threadId"], "u");
        // The item of the steer of `a` on the thread of `b`, and an item of
        // `b` with the turn of `a`: no match.
        user_item(&shared, "u", "vb", json!("steer-a"), "x1");
        user_item(&shared, "u", "va", json!("steer-b"), "x2");
        user_item(&shared, "t", "va", json!("steer-a"), "x3");
        // The error of the steer of `b` cancels only that input.
        error_answer(&shared, &sent[1]["id"], "no active turn to steer");
        note(
            &shared,
            "turn/completed",
            &json!({ "threadId": "u", "turn": { "id": "vb", "items": [], "status": "completed", "error": null } }),
        );
        turn_completed(&shared, "va", "completed");
        assert_eq!(
            ends(&take(&a_queue)),
            ["start", "end Completed prompt-a,steer-a"]
        );
        assert_eq!(
            ends(&take(&b_queue)),
            ["start", "cancelled steer-b", "end Completed prompt-b"]
        );
    }

    /// The exit of the process ends each steered input one time: an input
    /// with its item is in the `inputs` of the failed turn, an input with no
    /// item gets `InputsCancelled` before it. A steer whose write fails ends
    /// with the error of the call only.
    #[test]
    fn an_exit_and_a_failed_write_end_each_steered_input_once() {
        let (shared, mut lines) = shared();
        let server = server_on(&shared);
        let (key, queue) = member_on_t(&shared);
        prompted_on(&shared, key, "t", "prompt", "v1");
        server.steer(key, &steer_input("seen")).unwrap();
        server.steer(key, &steer_input("unseen")).unwrap();
        user_item(&shared, "t", "v1", json!("seen"), "u1");
        assert_eq!(steer_lines(&mut lines).len(), 2);
        // The writer is gone: the steer fails, and its turn does not end it.
        drop(lines);
        assert!(matches!(
            server.steer(key, &steer_input("unwritten")),
            Err(DriverError::Exited { .. })
        ));
        shared.finish(ExitInfo {
            code: Some(1),
            signal: None,
        });
        let events = take(&queue);
        assert_eq!(
            ends(&events),
            ["start", "cancelled unseen", "end Failed prompt,seen"]
        );
        assert!(matches!(events.last(), Some(DriverEvent::Exited { .. })));
    }

    /// Review of PR #344, P2: at most `MAX_STEERED_INPUTS` steers wait for
    /// their item in one turn. The next one is `NotSteerable` and writes
    /// nothing; after one item, one more is accepted.
    #[test]
    fn at_most_the_limit_of_steers_wait_in_one_turn() {
        use crate::drivers::codex::parser::MAX_STEERED_INPUTS;
        let (shared, mut lines) = shared();
        let server = server_on(&shared);
        let (key, _queue) = member_on_t(&shared);
        prompted_on(&shared, key, "t", "prompt", "v1");
        for index in 0..MAX_STEERED_INPUTS {
            server
                .steer(key, &steer_input(&format!("s{index}")))
                .unwrap();
        }
        assert_eq!(steer_lines(&mut lines).len(), MAX_STEERED_INPUTS);
        assert!(matches!(
            server.steer(key, &steer_input("over")),
            Err(DriverError::NotSteerable(_))
        ));
        assert!(steer_lines(&mut lines).is_empty());
        user_item(&shared, "t", "v1", json!("s0"), "u0");
        server.steer(key, &steer_input("over")).unwrap();
        assert_eq!(steer_lines(&mut lines).len(), 1);
    }

    /// Review of PR #344, P2: a turn that got `turn/interrupt` after an
    /// overflow of the event queue is ending: a steer is `NotSteerable` and
    /// writes nothing. The supervisor does not see that interrupt.
    #[test]
    fn a_steer_after_an_overflow_interrupt_is_not_steerable() {
        let (shared, mut lines) = shared();
        let server = server_on(&shared);
        // A queue of one event: the first text delta after `TurnStarted` is
        // over the budget.
        let small = queue(8 * 1024 * 1024, 1);
        let key = {
            let mut state = shared.lock();
            let key = state.next_member;
            state.next_member += 1;
            state.members.insert(key, Member::new(Arc::clone(&small)));
            state.bind_thread(key, &SessionId::from("t")).unwrap();
            let member = state.members.get_mut(&key).unwrap();
            member.opening = false;
            member.queue.lock().hold_from = None;
            key
        };
        prompted_on(&shared, key, "t", "prompt", "v1");
        server.steer(key, &steer_input("before")).unwrap();
        assert_eq!(steer_lines(&mut lines).len(), 1);
        turn_delta(&shared, "v1", "over the budget");
        assert_eq!(interrupted(&mut lines), ["v1"]);
        assert!(matches!(
            server.steer(key, &steer_input("after")),
            Err(DriverError::NotSteerable(_))
        ));
        assert!(steer_lines(&mut lines).is_empty());
    }

    /// Review of PR #344, P3: a late error answer cancels its input only in
    /// the turn and on the thread of its steer. The supervisor never steers
    /// one input ID two times (design-m4 7.6, row 1); the driver does not
    /// depend on that.
    #[test]
    fn a_late_error_cancels_only_the_steer_of_its_turn_and_thread() {
        let (shared, mut lines) = shared();
        let server = server_on(&shared);
        let (key, queue) = member_on_t(&shared);
        prompted_on(&shared, key, "t", "p1", "v1");
        server.steer(key, &steer_input("x")).unwrap();
        let first = steer_lines(&mut lines)[0]["id"].clone();
        turn_completed(&shared, "v1", "completed");
        // The same input ID in the next turn: the late error of the first
        // steer does not cancel it.
        prompted_on(&shared, key, "t", "p2", "v2");
        server.steer(key, &steer_input("x")).unwrap();
        let second = steer_lines(&mut lines)[0]["id"].clone();
        error_answer(&shared, &first, "no active turn to steer");
        user_item(&shared, "t", "v2", json!("x"), "u2");
        turn_completed(&shared, "v2", "completed");
        assert_eq!(
            ends(&take(&queue)),
            [
                "start",
                "cancelled x",
                "end Completed p1",
                "start",
                "end Completed p2,x"
            ]
        );
        // The member opens the thread `t2`, and its turn there has the same
        // Codex turn ID. The late error of the steer on `t` changes nothing
        // on `t2`.
        {
            let mut state = shared.lock();
            state.bind_thread(key, &SessionId::from("t2")).unwrap();
            let member = state.members.get_mut(&key).unwrap();
            member.opening = false;
            member.queue.lock().hold_from = None;
        }
        prompted_on(&shared, key, "t2", "p3", "v2");
        server.steer(key, &steer_input("x")).unwrap();
        error_answer(&shared, &second, "no active turn to steer");
        user_item(&shared, "t2", "v2", json!("x"), "u3");
        note(
            &shared,
            "turn/completed",
            &json!({ "threadId": "t2", "turn": { "id": "v2", "items": [], "status": "completed", "error": null } }),
        );
        assert_eq!(ends(&take(&queue)), ["start", "end Completed p3,x"]);
    }
}
