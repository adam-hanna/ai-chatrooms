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
//!   and the first `LoginNeeded` wait in one slot each, a turn that Codex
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
//! When the process exits, each member gets the events of
//! `ThreadParser::fail_active_turn` (`TurnCompleted { Failed }` for its turn),
//! and then `Exited`. Each open request fails with `DriverError::Exited`. The
//! factory starts a new process at the next `create`.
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
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError, Weak};
use std::time::Duration;

use serde_json::{Map, Value, json};
use tokio::io::{AsyncBufRead, AsyncBufReadExt, AsyncWriteExt, BufReader};
use tokio::process::{ChildStderr, ChildStdin, ChildStdout};
use tokio::sync::{Notify, mpsc, oneshot, watch};
use tokio::task::JoinHandle;
use tokio::time::Instant;

use super::parser::ThreadParser;
use super::protocol::{
    self, Incoming, MAX_LINE_BYTES, McpStartup, McpStartupState, PendingRequests, ProtocolError,
    RpcError, method, opened_thread, redact_bus_url, thread_id_of,
};
use crate::bus_mcp::SERVER_NAME;
use crate::drivers::{DriverError, DriverEvent, DriverResult, ErrorKind, StopReason};
use crate::model::{InputId, SessionId, TurnId};
use crate::process::{ChildControl, ChildSpec, ExitInfo, ManagedChild, ProcessSpawner};

/// `clientInfo.name` of `initialize`. Codex writes it as the `originator` of
/// each thread (#8).
const CLIENT_NAME: &str = "aichatrooms";

/// The method of `turn/interrupt` (#10). Issue #106 adds it to the codec.
const TURN_INTERRUPT: &str = "turn/interrupt";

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

/// The most Codex turns that wait for an interrupt after their driver left.
const MAX_ORPHAN_TURNS: usize = 64;

/// The most `turn/start` requests whose call ended before their result.
const MAX_LATE_TURNS: usize = 64;

/// The most late turns of one member that wait for their end.
const MAX_IGNORED_TURNS: usize = 16;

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
/// it (PR #132): `start` and `resume` end in `start_timeout` (the supervisor
/// waits 60 s), `prompt` in `request_timeout` (30 s), and `shutdown` in
/// `3 × stop_grace + 0.5 s` (4 s).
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
}

impl Default for CodexOptions {
    fn default() -> Self {
        Self {
            request_timeout: Duration::from_secs(20),
            thread_timeout: Duration::from_secs(40),
            start_timeout: Duration::from_secs(50),
            stop_grace: Duration::from_secs(1),
            credential_timeout: Duration::from_secs(10),
            max_line_bytes: MAX_LINE_BYTES,
            queue_bytes: 8 * 1024 * 1024,
            queue_events: 4096,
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
    dropped: u64,
    joined: u64,
    joined_bytes: usize,
    login: Option<DriverEvent>,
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
    /// Dropped over the budget: `ToolCall`, `ToolResult`, a recoverable
    /// `Error`.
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
            | DriverEvent::PermissionRequest { .. }
            | DriverEvent::PermissionClosed { .. } => Class::Keep,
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
                kind: ErrorKind::LoginNeeded,
                ..
            } => Class::Login,
            DriverEvent::Error {
                recoverable: false, ..
            } => Class::Fatal,
            DriverEvent::Error { .. }
            | DriverEvent::ToolCall { .. }
            | DriverEvent::ToolResult { .. } => Class::Droppable,
        }
    }

    /// `prompt` started this turn: its `TurnStarted` and its `TurnCompleted`
    /// always go in.
    fn prompted(&self, turn: TurnId) {
        Self::keep_turn(&mut self.lock(), turn);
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
        let first = !queue.overflow.active;
        queue.overflow.active = true;
        match (class, event) {
            (Class::TextDelta, DriverEvent::TextDelta { text }) => {
                let cap = self.join_cap();
                let joined_bytes = queue.overflow.joined_bytes;
                let hold_from = queue.hold_from;
                let len = queue.items.len();
                let joinable = hold_from.is_none_or(|start| len > start);
                let joined = joinable
                    && match queue.items.back_mut() {
                        Some((
                            Forward::Event(DriverEvent::TextDelta { text: last }),
                            last_size,
                        )) if joined_bytes + text.len() <= cap => {
                            last.push_str(&text);
                            *last_size += text.len();
                            true
                        }
                        _ => false,
                    };
                if joined {
                    queue.bytes += text.len();
                    queue.overflow.joined += 1;
                    queue.overflow.joined_bytes += text.len();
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
            (Class::OtherTurn, DriverEvent::TurnStarted { turn_id }) => {
                queue.dropped_turn = Some(turn_id);
                queue.overflow.dropped += 1;
            }
            _ => queue.overflow.dropped += 1,
        }
        first
    }

    /// Ends an overflow episode: one counted marker, then the slots.
    fn end_episode(&self, queue: &mut QueueState) {
        if !queue.overflow.active {
            return;
        }
        let overflow = std::mem::take(&mut queue.overflow);
        let marker = DriverEvent::Error {
            message: format!(
                "the supervisor read the events too slowly: {} events were dropped and {} \
                 text parts were joined",
                overflow.dropped, overflow.joined
            ),
            kind: ErrorKind::Other,
            recoverable: true,
        };
        let slots = [
            Some(marker),
            overflow.login,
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
}

/// Moves the events of one member to the event channel of its supervisor.
/// It reserves the capacity first, with no lock held, and then checks
/// `closed` and sends in one step under its lock: no event goes out after
/// [`MemberHandle::close`] returns.
async fn forward(queue: Arc<EventQueue>, events: mpsc::Sender<DriverEvent>) {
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

/// The memory of one event in the queue: its entry and the heap of its
/// texts and values, at their capacity.
pub fn event_memory(event: &DriverEvent) -> usize {
    const ENTRY: usize = std::mem::size_of::<(DriverEvent, usize)>();
    ENTRY
        + match event {
            DriverEvent::SessionReady { session_id, .. } => session_id.as_str().len(),
            DriverEvent::TurnStarted { turn_id } => turn_id.as_str().len(),
            DriverEvent::TextDelta { text } => text.capacity(),
            DriverEvent::ToolCall { id, name, input } => {
                id.capacity() + name.capacity() + value_memory(input)
            }
            DriverEvent::ToolResult { id, summary, .. } => id.capacity() + summary.capacity(),
            DriverEvent::PermissionRequest { id, tool, input } => {
                id.as_str().len() + tool.capacity() + value_memory(input)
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
            DriverEvent::Error { message, .. } => message.capacity(),
            DriverEvent::Usage { .. }
            | DriverEvent::Compacted { .. }
            | DriverEvent::Exited { .. } => 0,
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
            summary: cut_text(summary, MAX_TEXT_BYTES),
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
    /// The `turn/start` call ended before its result (a time limit, or a
    /// dropped call). Until its result comes, or until this time, a new
    /// `turn/start` would steer that turn.
    late_until: Option<Instant>,
    /// The Codex turns of such late results: they are not turns of the
    /// parser. They get `turn/interrupt` at their `turn/started`, and their
    /// events are dropped until their end. Each one stays until its time.
    ignored: Vec<(String, Instant)>,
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
}

impl Member {
    fn new(queue: Arc<EventQueue>) -> Self {
        Self {
            queue,
            thread: None,
            parser: ThreadParser::new(),
            opening: false,
            turn_requested: false,
            late_until: None,
            ignored: Vec::new(),
            last_vendor_turn: None,
            overflow_interrupted: None,
            overflow_turn: None,
            bus_startup: None,
            started_servers: Vec::new(),
        }
    }

    /// Forgets the thread, its events that wait, its turn and its parser.
    fn reset_thread(&mut self) {
        self.queue.discard_held();
        self.thread = None;
        self.opening = false;
        self.parser = ThreadParser::new();
        self.turn_requested = false;
        self.late_until = None;
        self.ignored.clear();
        self.last_vendor_turn = None;
        self.overflow_interrupted = None;
        self.overflow_turn = None;
        self.bus_startup = None;
        self.started_servers.clear();
    }

    /// Delivers one event. Returns the Codex turn to interrupt when this
    /// event starts an overflow episode.
    fn deliver(&mut self, event: DriverEvent) -> Option<(SessionId, String)> {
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
        let vendor = self.parser.active_vendor_turn()?.to_owned();
        if self.overflow_interrupted.as_deref() == Some(vendor.as_str()) {
            return None;
        }
        self.overflow_interrupted = Some(vendor.clone());
        self.overflow_turn = self.parser.active_turn().cloned();
        Some((self.thread.clone()?, vendor))
    }

    /// `true`: a turn of the thread did not end. A second `turn/start` would
    /// steer it (#10).
    fn has_turn(&mut self) -> bool {
        let now = Instant::now();
        if self.late_until.is_some_and(|until| now >= until) {
            self.late_until = None;
        }
        self.ignored.retain(|(_, until)| now < *until);
        self.turn_requested
            || self.late_until.is_some()
            || !self.ignored.is_empty()
            || self.parser.has_turn()
    }

    /// The Codex turn of a notification, when it is a late turn: its events
    /// are not events of the parser.
    fn is_ignored(&mut self, method: &str, params: &Value) -> bool {
        if self.ignored.is_empty() {
            return false;
        }
        let Some(vendor) = params.get("turnId").and_then(Value::as_str).or_else(|| {
            params
                .get("turn")
                .and_then(|turn| turn.get("id"))
                .and_then(Value::as_str)
        }) else {
            return false;
        };
        let Some(index) = self.ignored.iter().position(|(turn, _)| turn == vendor) else {
            return false;
        };
        if method == "turn/completed" {
            self.ignored.remove(index);
        }
        true
    }

    /// The Codex turn of the thread that runs or waits for `turn/started`,
    /// when the driver leaves.
    fn open_turn(&self) -> Option<OpenTurn> {
        let thread = self.thread.clone()?;
        if let Some(vendor) = self.parser.active_vendor_turn() {
            return Some(OpenTurn::Started(thread, vendor.to_owned()));
        }
        if self.parser.has_turn() {
            return Some(OpenTurn::Waiting(thread, self.last_vendor_turn.clone()?));
        }
        None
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

    /// The recovery rule of `ThreadParser`: after a parser error that blocks
    /// the thread, end the turn from outside.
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

/// The turn of a driver that leaves.
enum OpenTurn {
    Started(SessionId, String),
    /// The `turn/start` result came, `turn/started` did not: Codex refuses an
    /// interrupt now (#10).
    Waiting(SessionId, String),
}

/// What the client waits for.
enum PendingKind {
    Call,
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
/// `turn/interrupt` at its `turn/started`.
struct LateTurn {
    member: MemberKey,
    thread: SessionId,
    since: Instant,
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
    /// Codex turns of drivers that left, and late turns, that wait for
    /// `turn/started` to get `turn/interrupt`.
    orphans: Vec<(SessionId, String)>,
    /// The `turn/interrupt` requests to send after the lock is free.
    interrupts: Vec<(SessionId, String)>,
    /// The `turn/start` requests whose call ended before their result, by
    /// request ID. Each one stays at most `late_limit`.
    late_turns: HashMap<u64, LateTurn>,
    late_limit: Duration,
    /// A start status of a bus came.
    bus_status: bool,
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
            late_limit,
            bus_status: false,
        }
    }

    fn exit_error(&self) -> DriverError {
        DriverError::Exited {
            code: self.exit.and_then(|exit| exit.code),
        }
    }

    /// Keeps a `turn/start` whose call ended before its result. Its member
    /// keeps the `TurnRunning` guard until the result, or until the limit.
    fn add_late_turn(&mut self, id: u64, member: MemberKey, thread: SessionId) {
        let now = Instant::now();
        let limit = self.late_limit;
        self.late_turns
            .retain(|_, late| now.duration_since(late.since) < limit);
        if self.late_turns.len() >= MAX_LATE_TURNS {
            return;
        }
        if let Some(member) = self.members.get_mut(&member) {
            member.turn_requested = false;
            member.late_until = Some(now + limit);
        }
        self.late_turns.insert(
            id,
            LateTurn {
                member,
                thread,
                since: now,
            },
        );
    }

    /// The result of a late `turn/start`. Its turn is never a turn of the
    /// parser: it gets `turn/interrupt` at its `turn/started`, and the member
    /// drops its events.
    fn late_result(&mut self, late: LateTurn, result: Result<Value, RpcError>) {
        let vendor = result
            .ok()
            .and_then(|value| value.get("turn")?.get("id")?.as_str().map(str::to_owned));
        let limit = self.late_limit;
        if let Some(member) = self.members.get_mut(&late.member) {
            member.late_until = None;
            if let Some(vendor) = &vendor
                && member.thread.as_ref() == Some(&late.thread)
            {
                if member.ignored.len() >= MAX_IGNORED_TURNS {
                    member.ignored.remove(0);
                }
                member
                    .ignored
                    .push((vendor.clone(), Instant::now() + limit));
            }
        }
        if let Some(vendor) = vendor {
            self.add_orphan(late.thread, vendor);
        }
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
        let vendor = result
            .as_ref()
            .ok()
            .and_then(|value| value.get("turn"))
            .and_then(|turn| turn.get("id"))
            .and_then(Value::as_str)
            .map(str::to_owned);
        let Some(member) = self.members.get_mut(&key) else {
            // The driver left while the request ran: interrupt the turn when
            // it starts.
            if let Some(vendor) = vendor {
                self.add_orphan(thread, vendor);
            }
            return Err(Failure::Protocol("the driver is shut down".into()));
        };
        member.turn_requested = false;
        match result {
            Err(error) => Err(Failure::Rpc(error)),
            // A result that names a turn that already ended is an error.
            Ok(value) => {
                member.last_vendor_turn = vendor;
                let turn = member
                    .parser
                    .on_turn_start_result(input, &value)
                    .map_err(|error| Failure::Protocol(error.to_string()))?;
                member.queue.prompted(turn.clone());
                Ok(Answer::Turn(turn))
            }
        }
    }

    fn add_orphan(&mut self, thread: SessionId, vendor: String) {
        if self.orphans.len() >= MAX_ORPHAN_TURNS {
            self.orphans.remove(0);
        }
        self.orphans.push((thread, vendor));
    }

    /// The turn of a driver that leaves: interrupt it now, or when it starts.
    fn leave_turn(&mut self, turn: OpenTurn) {
        match turn {
            OpenTurn::Started(thread, vendor) => self.interrupts.push((thread, vendor)),
            OpenTurn::Waiting(thread, vendor) => self.add_orphan(thread, vendor),
        }
    }

    /// Routes one notification of a bound thread to its member.
    fn route(&mut self, key: MemberKey, method: &str, params: &Value) {
        let Some(member) = self.members.get_mut(&key) else {
            return;
        };
        if method == protocol::MCP_STARTUP_STATUS_UPDATED && member.note_server(params) {
            self.bus_status = true;
        }
        if member.is_ignored(method, params) {
            return;
        }
        let mut interrupts = Vec::new();
        match member.parser.on_notification(method, params) {
            Ok(events) => {
                for event in events {
                    interrupts.extend(member.deliver(event));
                }
            }
            Err(error) => interrupts.extend(member.on_parse_error(method, &error)),
        }
        self.interrupts.extend(interrupts);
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
    stop: watch::Sender<bool>,
    exited: watch::Sender<Option<ExitInfo>>,
    ready: watch::Sender<Option<Result<(), HandshakeFailure>>>,
    /// Changes at each start status of a bus server.
    startup: watch::Sender<u64>,
    tasks: TaskCounter,
    options: CodexOptions,
}

impl Shared {
    fn lock(&self) -> MutexGuard<'_, State> {
        self.state.lock().unwrap_or_else(PoisonError::into_inner)
    }

    fn write(&self, line: String) -> bool {
        self.writer.send(WriterMessage::Line(line)).is_ok()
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
            if state.exit.is_some() {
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
        match tokio::time::timeout(limit, answer).await {
            Ok(Ok(Ok(answer))) => Ok(Ok(answer)),
            Ok(Ok(Err(Failure::Rpc(error)))) => Ok(Err(error)),
            Ok(Ok(Err(Failure::Exited(code)))) => Err(DriverError::Exited { code }),
            Ok(Ok(Err(Failure::Protocol(text)))) => Err(DriverError::Protocol(text)),
            Ok(Err(_)) => Err(self.lock().exit_error()),
            Err(_) => {
                tracing::debug!(method, id, "Codex request timed out");
                Err(DriverError::Timeout(limit))
            }
        }
    }

    /// Sends a request and does not wait for its answer. The open request
    /// closes at the answer, at the request limit, or when the process ends.
    /// With no runtime (a drop outside the runtime), the request still goes
    /// out, and its open request closes at the answer or at the end of the
    /// process.
    fn send_detached(self: &Arc<Self>, method: &'static str, params: Value) {
        let (reply, answer) = oneshot::channel();
        let id = {
            let mut state = self.lock();
            if state.exit.is_some() {
                return;
            }
            state.open_pending(Pending {
                kind: PendingKind::Call,
                reply,
            })
        };
        if !self.write(protocol::request(id, method, params)) {
            self.lock().close_pending(id);
            return;
        }
        tracing::debug!(method, id, "Codex request sent with no wait");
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
            let params = json!({ "threadId": thread.as_str(), "turnId": vendor });
            self.send_detached(TURN_INTERRUPT, params);
        }
    }

    fn handle_line(self: &Arc<Self>, line: &str) {
        match protocol::parse_line(line) {
            Ok(Incoming::Response { id, result }) => self.on_response(id, result),
            Ok(Incoming::Notification { method, params }) => {
                self.on_notification(&method, &params);
            }
            Ok(Incoming::ServerRequest { id, method, .. }) => self.on_server_request(&id, &method),
            Err(error) => {
                tracing::debug!(%error, "Codex sent a line that is not a message; it is skipped");
            }
        }
        self.send_interrupts();
    }

    fn on_response(&self, id: u64, result: Result<Value, RpcError>) {
        let mut state = self.lock();
        let Some(Pending { kind, reply }) = state.close_pending(id) else {
            if let Some(late) = state.late_turns.remove(&id) {
                // Nobody waits for it, but the turn can run in Codex.
                state.late_result(late, result);
                return;
            }
            tracing::debug!(id, "a Codex response with no open request");
            return;
        };
        let answer = match kind {
            PendingKind::Call => result.map(Answer::Value).map_err(Failure::Rpc),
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
        drop(state);
        if bus_status {
            self.startup
                .send_modify(|count| *count = count.wrapping_add(1));
        }
        // The caller can be gone: a time limit, or a dropped call.
        let _ = reply.send(answer);
    }

    fn on_notification(&self, method: &str, params: &Value) {
        let Some(thread) = thread_id_of(params) else {
            tracing::trace!(
                method = short(method),
                "a Codex notification of the process"
            );
            return;
        };
        let mut state = self.lock();
        state.check_orphans(&thread, method, params);
        match state.threads.get(&thread).copied() {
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
        drop(state);
        if bus_status {
            self.startup
                .send_modify(|count| *count = count.wrapping_add(1));
        }
    }

    fn on_server_request(&self, id: &Value, method: &str) {
        // The M1 settings cause no request: the approval policy is `never`,
        // and the bus entry approves the bus tools (#9, #12).
        tracing::debug!(
            method = short(method),
            "Codex sent a request that M1 does not expect; it gets an error answer"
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
        for (_, pending) in state.pending.drain() {
            let _ = pending.reply.send(Err(Failure::Exited(info.code)));
        }
        state.open_starts = 0;
        state.early.clear();
        state.orphans.clear();
        state.interrupts.clear();
        state.late_turns.clear();
        let mut members: Vec<(MemberKey, Member)> = state.members.drain().collect();
        state.threads.clear();
        drop(state);
        members.sort_by_key(|(key, _)| *key);
        for (_, mut member) in members {
            // A thread that opens gets no event but `Exited`: its start or
            // resume call fails.
            member.queue.discard_held();
            // The turn of the thread ends with the process: `TurnCompleted {
            // Failed }`, and `TurnStarted` first for a turn that did not start.
            for event in member.parser.fail_active_turn() {
                member.deliver(event);
            }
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
        let (writer, lines) = mpsc::unbounded_channel();
        let shared = Arc::new(Shared {
            state: Mutex::new(State::new(options.request_timeout)),
            writer,
            stop: watch::Sender::new(false),
            exited: watch::Sender::new(None),
            ready: watch::Sender::new(None),
            startup: watch::Sender::new(0),
            tasks: tasks.clone(),
            options,
        });
        let writer_task = tasks.spawn(write_stdin(stdin, lines));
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
        Ok(Arc::new(Self { shared, pid }))
    }

    pub(crate) fn pid(&self) -> u32 {
        self.pid
    }

    /// `false` when the process ended, stops, or failed its handshake.
    pub(crate) fn is_usable(&self) -> bool {
        let handshake_failed = matches!(*self.shared.ready.borrow(), Some(Err(_)));
        !*self.shared.stop.borrow() && !handshake_failed && self.shared.lock().exit.is_none()
    }

    /// The exit code, when the process ended.
    pub(crate) fn exit_code(&self) -> Option<Option<i32>> {
        self.shared.lock().exit.map(|exit| exit.code)
    }

    /// Waits until `initialize` has its answer and `initialized` is sent.
    pub(crate) async fn wait_ready(&self) -> DriverResult<()> {
        let mut ready = self.shared.ready.subscribe();
        // The handshake request has its own limit. This one only guards it.
        let limit = self.shared.options.request_timeout + Duration::from_secs(1);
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
    pub(crate) fn add_member(
        &self,
        events: mpsc::Sender<DriverEvent>,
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
            state.members.insert(key, Member::new(Arc::clone(&queue)));
            key
        };
        let forwarder = self.shared.tasks.spawn(forward(Arc::clone(&queue), events));
        Ok(MemberHandle {
            key,
            forwarder: Some(forwarder),
            queue,
        })
    }

    /// Removes a driver. Its thread gets no more events. A turn of the thread
    /// gets `turn/interrupt`: at once when it runs, at its `turn/started`
    /// when it waits, and at its `turn/start` result when that result did not
    /// come. A dropped driver thus leaves no turn running in Codex.
    pub(crate) fn remove_member(&self, key: MemberKey) {
        let mut state = self.shared.lock();
        let Some(member) = state.members.remove(&key) else {
            return;
        };
        member.queue.end(true);
        if let Some(thread) = &member.thread {
            state.threads.remove(thread);
        }
        if let Some(turn) = member.open_turn() {
            state.leave_turn(turn);
        }
        drop(state);
        self.shared.send_interrupts();
    }

    /// Forgets the thread of a driver, for example after a failed start
    /// check. Its events that wait are dropped.
    pub(crate) fn close_thread(&self, key: MemberKey) {
        let mut state = self.shared.lock();
        let thread = state.members.get_mut(&key).and_then(|member| {
            let thread = member.thread.take();
            member.reset_thread();
            thread
        });
        if let Some(thread) = thread {
            state.threads.remove(&thread);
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
    /// the running turn (#10).
    pub(crate) async fn start_turn(
        &self,
        key: MemberKey,
        input: &InputId,
        params: Value,
        limit: Duration,
    ) -> DriverResult<Result<TurnId, RpcError>> {
        let thread = {
            let mut state = self.shared.lock();
            if state.exit.is_some() {
                return Err(state.exit_error());
            }
            let Some(member) = state.members.get_mut(&key) else {
                return Err(DriverError::Protocol("the driver is shut down".into()));
            };
            let Some(thread) = member.thread.clone() else {
                return Err(DriverError::NoSession);
            };
            if member.opening {
                return Err(DriverError::NoSession);
            }
            if member.has_turn() {
                return Err(DriverError::TurnRunning);
            }
            member.turn_requested = true;
            thread
        };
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
            // The request guard made a late turn of it: the guard of
            // `TurnRunning` stays until its result or its limit.
            Err(error) => Err(error),
        }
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
    let limit = shared.options.request_timeout;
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
            tracing::warn!(?failure, "the Codex app-server handshake failed");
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
            }
            Ok(Line::End) => return,
            Err(error) => {
                tracing::debug!(%error, "cannot read the stdout of the Codex app-server");
                return;
            }
        }
    }
}

async fn write_stdin(mut stdin: ChildStdin, mut lines: mpsc::UnboundedReceiver<WriterMessage>) {
    while let Some(message) = lines.recv().await {
        let WriterMessage::Line(line) = message else {
            break;
        };
        if let Err(error) = write_line(&mut stdin, &line).await {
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
    /// The line had more than the limit. It is skipped.
    TooLong,
    /// End of file.
    End,
}

/// Reads one line into `buffer`, and keeps at most `limit` bytes. A longer
/// line is read to its end and skipped, so the buffer never holds more than
/// `limit` bytes.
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
                buffer.clear();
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
                (Line::TooLong, Vec::new()),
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
        assert_eq!(out, vec![(Line::TooLong, Vec::new())]);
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
            stop: watch::Sender::new(false),
            exited: watch::Sender::new(None),
            ready: watch::Sender::new(None),
            startup: watch::Sender::new(0),
            tasks: TaskCounter::default(),
            options: CodexOptions::default(),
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
        shared.send_detached(TURN_INTERRUPT, json!({ "threadId": "t", "turnId": "v" }));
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
        shared.send_detached(TURN_INTERRUPT, json!({ "threadId": "t", "turnId": "w" }));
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
}
