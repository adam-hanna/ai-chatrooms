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
//!   the bounded event channel of the supervisor, and awaits each `send`. No
//!   event is dropped.
//! - **One stderr task** reads stderr, so that the pipe never fills.
//! - **One handshake task** sends `initialize` and `initialized` one time for
//!   each process.
//! - The state (open requests, members, threads) is behind one `std` mutex.
//!   No code holds it across an `.await`.
//!
//! When the process exits, each member gets the events of
//! `ThreadParser::fail_active_turn` (`TurnCompleted { Failed }` for its turn),
//! and then `Exited`. Each open request fails with
//! `DriverError::Exited`. The factory starts a new process at the next
//! `create`.
//!
//! The process stops when the last [`AppServer`] handle is dropped, or with
//! [`AppServer::stop`]: close stdin, wait, then `ChildControl::stop`.
//!
//! Logging: method names, request IDs and counts only. A line, a result, a
//! parameter or a stderr line is never logged above trace level. A line can
//! hold the bus URL with the member token, a message body, or the
//! configuration and the account of the user ("Never log" in
//! `docs/drivers.md`).

use std::collections::HashMap;
use std::future::Future;
use std::io;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::Duration;

use serde_json::{Value, json};
use tokio::io::{AsyncBufRead, AsyncBufReadExt, AsyncWriteExt, BufReader};
use tokio::process::{ChildStderr, ChildStdin, ChildStdout};
use tokio::sync::{mpsc, oneshot, watch};
use tokio::task::JoinHandle;

use super::parser::ThreadParser;
use super::protocol::{
    self, Incoming, MAX_LINE_BYTES, McpStartup, McpStartupState, PendingRequests, ProtocolError,
    RpcError, method, opened_thread, redact_bus_url, thread_id_of,
};
use crate::bus_mcp::SERVER_NAME;
use crate::drivers::{DriverError, DriverEvent, DriverResult, ErrorKind};
use crate::model::{InputId, SessionId, TurnId};
use crate::process::{ChildControl, ChildSpec, ExitInfo, ManagedChild, ProcessSpawner, QUIT_GRACE};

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

/// The limits of the Codex driver. The defaults are for the app. Tests make
/// them short.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CodexOptions {
    /// The limit of each request, but `thread/start` and `thread/resume`.
    pub request_timeout: Duration,
    /// The limit of `thread/start` and `thread/resume`. Codex starts the MCP
    /// servers of the thread in them.
    pub thread_timeout: Duration,
    /// The wait for an exit after stdin closes, and the wait of the graceful
    /// step of `ChildControl::stop`.
    pub stop_grace: Duration,
    /// The limit of `codex login status`.
    pub credential_timeout: Duration,
    /// The longest stdout line that the reader keeps. A longer line is
    /// skipped.
    pub max_line_bytes: usize,
}

impl Default for CodexOptions {
    fn default() -> Self {
        Self {
            request_timeout: Duration::from_secs(30),
            thread_timeout: Duration::from_secs(120),
            stop_grace: QUIT_GRACE,
            credential_timeout: Duration::from_secs(10),
            max_line_bytes: MAX_LINE_BYTES,
        }
    }
}

/// Counts the tasks that the factory and its servers started. A test reads
/// it to prove that no task leaks.
#[derive(Debug, Clone, Default)]
pub(crate) struct TaskCounter(Arc<AtomicUsize>);

impl TaskCounter {
    /// Spawns `future` on the current runtime. The count goes down when the
    /// task ends or is aborted.
    pub(crate) fn spawn<F>(&self, future: F) -> JoinHandle<()>
    where
        F: Future<Output = ()> + Send + 'static,
    {
        self.0.fetch_add(1, Ordering::SeqCst);
        let guard = TaskGuard(Arc::clone(&self.0));
        tokio::spawn(async move {
            let _guard = guard;
            future.await;
        })
    }

    /// The tasks that did not end.
    pub(crate) fn live(&self) -> usize {
        self.0.load(Ordering::SeqCst)
    }
}

struct TaskGuard(Arc<AtomicUsize>);

impl Drop for TaskGuard {
    fn drop(&mut self) {
        self.0.fetch_sub(1, Ordering::SeqCst);
    }
}

/// The key of one driver on the server.
pub(crate) type MemberKey = u64;

/// A started turn of a member at the time that its driver stops.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct RunningTurn {
    pub thread: SessionId,
    /// `turn.id` of Codex.
    pub vendor_turn: String,
}

/// What a driver holds of its member on the server.
pub(crate) struct MemberHandle {
    pub key: MemberKey,
    forwarder: Option<JoinHandle<()>>,
    /// `true`: the driver is shut down or dropped. The forwarder checks it and
    /// sends in one step under this lock (design 2.2).
    closed: Arc<Mutex<bool>>,
}

impl MemberHandle {
    /// No event goes to the supervisor after this returns.
    pub(crate) fn close(&mut self) -> Option<JoinHandle<()>> {
        *self.closed.lock().unwrap_or_else(PoisonError::into_inner) = true;
        let forwarder = self.forwarder.take()?;
        forwarder.abort();
        Some(forwarder)
    }
}

/// One item of the queue of a member.
enum Forward {
    Event(DriverEvent),
    /// Answered when each earlier item went to the supervisor.
    Flush(oneshot::Sender<()>),
}

/// One driver on the server.
struct Member {
    queue: mpsc::UnboundedSender<Forward>,
    thread: Option<SessionId>,
    parser: ThreadParser,
    /// `Some` while the thread opens: the events wait for `SessionReady`.
    held: Option<Vec<DriverEvent>>,
    /// From the send of `turn/start` to its result. `ThreadParser::has_turn`
    /// is `false` in that window.
    turn_requested: bool,
    /// The last start status of the bus server of the thread.
    bus_startup: Option<McpStartup>,
    /// The names of the other servers that sent a start status.
    started_servers: Vec<String>,
}

impl Member {
    fn new(queue: mpsc::UnboundedSender<Forward>) -> Self {
        Self {
            queue,
            thread: None,
            parser: ThreadParser::new(),
            held: None,
            turn_requested: false,
            bus_startup: None,
            started_servers: Vec::new(),
        }
    }

    /// Forgets the thread, its events that wait, its turn and its parser.
    fn reset_thread(&mut self) {
        self.thread = None;
        self.held = None;
        self.parser = ThreadParser::new();
        self.turn_requested = false;
        self.bus_startup = None;
        self.started_servers.clear();
    }

    fn deliver(&mut self, event: DriverEvent) {
        match &mut self.held {
            Some(held) => held.push(event),
            None => {
                // An error: the driver is gone, and nobody reads the events.
                let _ = self.queue.send(Forward::Event(event));
            }
        }
    }

    /// `true`: a turn of the thread did not end. A second `turn/start` would
    /// steer it (#10).
    fn has_turn(&self) -> bool {
        self.turn_requested || self.parser.has_turn()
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
    fn on_parse_error(&mut self, method: &str, error: &ProtocolError) {
        tracing::debug!(
            method = short(method),
            %error,
            "a Codex notification that the parser cannot read"
        );
        if !self.parser.is_blocked() {
            return;
        }
        let events = self.parser.fail_active_turn();
        if events.is_empty() {
            return;
        }
        self.deliver(DriverEvent::Error {
            message: "Codex sent a turn message that the driver cannot read; the turn ends".into(),
            kind: ErrorKind::Other,
            recoverable: false,
        });
        for event in events {
            self.deliver(event);
        }
    }
}

/// What the client waits for.
enum PendingKind {
    Call,
    /// `thread/start` or `thread/resume`: a result binds the thread to the
    /// member before the reader reads the next line.
    Open {
        member: MemberKey,
    },
    /// `turn/start`: the parser of the member reads the result.
    Turn {
        member: MemberKey,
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

struct State {
    pending: PendingRequests<Pending>,
    members: HashMap<MemberKey, Member>,
    threads: HashMap<SessionId, MemberKey>,
    next_member: MemberKey,
    exit: Option<ExitInfo>,
}

impl State {
    fn new() -> Self {
        Self {
            pending: PendingRequests::new(),
            members: HashMap::new(),
            threads: HashMap::new(),
            next_member: 1,
            exit: None,
        }
    }

    fn exit_error(&self) -> DriverError {
        DriverError::Exited {
            code: self.exit.and_then(|exit| exit.code),
        }
    }

    /// Binds the thread of a `thread/start` or `thread/resume` result to the
    /// member. Its events wait until `SessionReady`.
    fn bind(&mut self, key: MemberKey, result: &Value) -> Result<(), Failure> {
        // A result with no thread ID: the driver reads it and fails.
        let Ok(thread) = opened_thread(result) else {
            return Ok(());
        };
        if self
            .threads
            .get(&thread.id)
            .is_some_and(|owner| *owner != key)
        {
            return Err(Failure::Protocol(
                "the thread is open in another member of the process".into(),
            ));
        }
        let Some(member) = self.members.get_mut(&key) else {
            return Ok(());
        };
        if let Some(old) = member.thread.take() {
            self.threads.remove(&old);
        }
        member.reset_thread();
        member.thread = Some(thread.id.clone());
        member.held = Some(Vec::new());
        self.threads.insert(thread.id, key);
        Ok(())
    }

    fn turn_result(
        &mut self,
        key: MemberKey,
        input: &InputId,
        result: Result<Value, RpcError>,
    ) -> Result<Answer, Failure> {
        let Some(member) = self.members.get_mut(&key) else {
            return Err(Failure::Protocol("the driver is shut down".into()));
        };
        member.turn_requested = false;
        match result {
            Err(error) => Err(Failure::Rpc(error)),
            // A result that names a turn that already ended is an error.
            Ok(value) => member
                .parser
                .on_turn_start_result(input, &value)
                .map(Answer::Turn)
                .map_err(|error| Failure::Protocol(error.to_string())),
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
            state.pending.open(Pending { kind, reply })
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

    fn handle_line(&self, line: &str) {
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
    }

    fn on_response(&self, id: u64, result: Result<Value, RpcError>) {
        let mut state = self.lock();
        let Some(Pending { kind, reply }) = state.pending.close(id) else {
            tracing::debug!(id, "a Codex response with no open request");
            return;
        };
        let answer = match kind {
            PendingKind::Call => result.map(Answer::Value).map_err(Failure::Rpc),
            PendingKind::Open { member } => match result {
                Ok(value) => state.bind(member, &value).map(|()| Answer::Value(value)),
                Err(error) => Err(Failure::Rpc(error)),
            },
            PendingKind::Turn { member, input } => state.turn_result(member, &input, result),
        };
        drop(state);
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
        let Some(member) = state
            .threads
            .get(&thread)
            .copied()
            .and_then(|key| state.members.get_mut(&key))
        else {
            tracing::debug!(
                method = short(method),
                "a Codex notification of a thread with no member"
            );
            return;
        };
        let bus_status =
            method == protocol::MCP_STARTUP_STATUS_UPDATED && member.note_server(params);
        match member.parser.on_notification(method, params) {
            Ok(events) => {
                for event in events {
                    member.deliver(event);
                }
            }
            Err(error) => member.on_parse_error(method, &error),
        }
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
        let mut members: Vec<(MemberKey, Member)> = state.members.drain().collect();
        state.threads.clear();
        drop(state);
        members.sort_by_key(|(key, _)| *key);
        for (_, mut member) in members {
            // A thread that opens gets no event but `Exited`: its start or
            // resume call fails.
            member.held = None;
            // The turn of the thread ends with the process: `TurnCompleted {
            // Failed }`, and `TurnStarted` first for a turn that did not start.
            for event in member.parser.fail_active_turn() {
                member.deliver(event);
            }
            member.deliver(DriverEvent::Exited { code: info.code });
        }
        self.exited.send_replace(Some(info));
    }
}

/// Closes a request of the client when its call ends, also when the future
/// of the call is dropped.
struct OpenRequest<'a> {
    shared: &'a Shared,
    id: u64,
}

impl Drop for OpenRequest<'_> {
    fn drop(&mut self) {
        self.shared.lock().pending.close(self.id);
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
            state: Mutex::new(State::new()),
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
        let (queue, receiver) = mpsc::unbounded_channel();
        let key = {
            let mut state = self.shared.lock();
            if state.exit.is_some() {
                return Err(state.exit_error());
            }
            let key = state.next_member;
            state.next_member += 1;
            state.members.insert(key, Member::new(queue));
            key
        };
        let closed = Arc::new(Mutex::new(false));
        let forwarder = self
            .shared
            .tasks
            .spawn(forward(receiver, events, Arc::clone(&closed)));
        Ok(MemberHandle {
            key,
            forwarder: Some(forwarder),
            closed,
        })
    }

    /// Removes a driver. Its thread gets no more events. Returns its started
    /// turn, if one runs.
    pub(crate) fn remove_member(&self, key: MemberKey) -> Option<RunningTurn> {
        let mut state = self.shared.lock();
        let member = state.members.remove(&key)?;
        let thread = member.thread?;
        state.threads.remove(&thread);
        let vendor_turn = member.parser.active_vendor_turn()?.to_owned();
        Some(RunningTurn {
            thread,
            vendor_turn,
        })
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
        let held = member.held.take().unwrap_or_default();
        member.deliver(ready);
        for event in held {
            member.deliver(event);
        }
        let (done, flushed) = oneshot::channel();
        let _ = member.queue.send(Forward::Flush(done));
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

    /// `thread/start` or `thread/resume`. A result binds the thread to the
    /// driver `key`.
    pub(crate) async fn open_thread(
        &self,
        key: MemberKey,
        method: &'static str,
        params: Value,
        limit: Duration,
    ) -> DriverResult<Result<Value, RpcError>> {
        plain(
            self.shared
                .request(method, params, PendingKind::Open { member: key }, limit)
                .await?,
        )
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
        {
            let mut state = self.shared.lock();
            if state.exit.is_some() {
                return Err(state.exit_error());
            }
            let Some(member) = state.members.get_mut(&key) else {
                return Err(DriverError::Protocol("the driver is shut down".into()));
            };
            if member.thread.is_none() || member.held.is_some() {
                return Err(DriverError::NoSession);
            }
            if member.has_turn() {
                return Err(DriverError::TurnRunning);
            }
            member.turn_requested = true;
        }
        let kind = PendingKind::Turn {
            member: key,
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
            Err(error) => {
                if let Some(member) = self.shared.lock().members.get_mut(&key) {
                    member.turn_requested = false;
                }
                Err(error)
            }
        }
    }

    /// Sends `turn/interrupt` for a turn and does not wait for the answer.
    pub(crate) fn interrupt_detached(&self, turn: &RunningTurn) {
        let (reply, _answer) = oneshot::channel();
        let id = {
            let mut state = self.shared.lock();
            if state.exit.is_some() {
                return;
            }
            state.pending.open(Pending {
                kind: PendingKind::Call,
                reply,
            })
        };
        let params = json!({ "threadId": turn.thread.as_str(), "turnId": turn.vendor_turn });
        if self
            .shared
            .write(protocol::request(id, TURN_INTERRUPT, params))
        {
            // The answer finds no waiting caller: the reader drops it.
            tracing::debug!(id, "Codex turn/interrupt sent for a driver that stops");
        } else {
            self.shared.lock().pending.close(id);
        }
    }

    /// Stops the process: close stdin, wait, then `ChildControl::stop`.
    /// Returns when the process ended, or after a limit.
    pub(crate) async fn stop(self) {
        self.shared.stop.send_replace(true);
        let mut exited = self.shared.exited.subscribe();
        let grace = self.shared.options.stop_grace;
        let limit = grace * 3 + Duration::from_secs(1);
        if tokio::time::timeout(limit, exited.wait_for(Option::is_some))
            .await
            .is_err()
        {
            tracing::warn!(pid = self.pid, "the Codex app-server did not stop in time");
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

/// Moves the events of one member to the event channel of its supervisor.
/// It reserves the capacity first, with no lock held, and then checks
/// `closed` and sends in one step under its lock: no event goes out after
/// [`MemberHandle::close`] returns.
async fn forward(
    mut queue: mpsc::UnboundedReceiver<Forward>,
    events: mpsc::Sender<DriverEvent>,
    closed: Arc<Mutex<bool>>,
) {
    let mut open = true;
    while let Some(item) = queue.recv().await {
        match item {
            Forward::Event(event) => {
                if !open {
                    continue;
                }
                let Ok(permit) = events.reserve().await else {
                    open = false;
                    tracing::debug!("the supervisor closed the event channel");
                    continue;
                };
                let closed = closed.lock().unwrap_or_else(PoisonError::into_inner);
                if *closed {
                    return;
                }
                permit.send(event);
            }
            Forward::Flush(done) => {
                let _ = done.send(());
            }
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

    fn member() -> (Member, mpsc::UnboundedReceiver<Forward>) {
        let (queue, receiver) = mpsc::unbounded_channel();
        (Member::new(queue), receiver)
    }

    fn events(receiver: &mut mpsc::UnboundedReceiver<Forward>) -> Vec<DriverEvent> {
        let mut out = Vec::new();
        while let Ok(item) = receiver.try_recv() {
            if let Forward::Event(event) = item {
                out.push(event);
            }
        }
        out
    }

    #[test]
    fn a_blocked_turn_ends_one_time_with_an_error_and_the_next_turn_works() {
        let (mut member, mut receiver) = member();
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
        let got = events(&mut receiver);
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
                stop: crate::drivers::StopReason::Failed,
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
        assert!(events(&mut receiver).is_empty());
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

    #[test]
    fn a_held_event_waits_for_ready_and_a_start_status_names_only_other_servers() {
        let (mut member, mut receiver) = member();
        member.held = Some(Vec::new());
        member.deliver(DriverEvent::Exited { code: None });
        assert!(events(&mut receiver).is_empty());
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
}
