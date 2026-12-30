//! The Claude Code driver: one long-lived `claude` process for each agent
//! (PRD 2, D11; PRD 6.1, 6.2; `docs/design.md`, sections 2.2 and 5.4).
//!
//! One [`Session`] is one process with four tasks:
//!
//! - The **process task** owns the `ChildControl`. It waits for the exit, or
//!   runs the stop procedure when a stop request comes. It publishes the exit
//!   status on a watch channel.
//! - The **stdout reader** reads lines of at most
//!   [`MAX_LINE_BYTES`](super::protocol::MAX_LINE_BYTES), gives each line to
//!   the [`StreamParser`], hands control replies to the call that waits for
//!   them, and sends the events. It keeps the two timers of a running turn
//!   (PRD 8.6). When the process exits, it reads what stays in stdout for a
//!   short time, then sends `TurnCompleted { Failed }` for a running turn and
//!   `Exited`. It does not wait for the end of stdout: a process that the CLI
//!   started can keep a copy of it.
//! - The **stderr reader** reads each stderr line, logs it at debug level, and
//!   keeps a short tail and the facts that the driver needs (an unknown
//!   session, a login error). It never waits for the event channel, so stderr
//!   cannot block the CLI, and it keeps a fixed amount of text.
//! - The **writer** owns stdin and writes one complete line for each request.
//!   A dropped call future thus never leaves half a line on stdin.
//!
//! Events go out through one queue (the outbox) in the state. Each sender
//! pushes events under the state lock, and the state gives each event a
//! number. A flush reserves room in the channel with no lock held, then takes
//! the lock, checks the state and sends the first event of the queue in one
//! step. `Drop` and `shutdown` close the state under the same lock, so no
//! event goes out after they return (design 2.2, the drop rule). The queue
//! keeps the order in which the events were pushed, and the reader flushes
//! the events of one line before it reads the next line, so the reader stops
//! when the supervisor is slow, and no event is lost.
//!
//! M3 (`docs/design-m3.md`, section 5.2): the reader gives each
//! `can_use_tool` request to the supervisor and keeps it open until the
//! answer, a `control_cancel_request`, the end of the turn or the exit. It
//! denies by itself a request that it cannot read whole (#263). The driver
//! writes `interrupt`, the answers, `/compact`, `set_model`,
//! `set_permission_mode` and one `get_context_usage` request for each
//! process (and after `set_model`) to stdin. #458: one more
//! `get_context_usage` request goes out after each compaction with no turn,
//! and its reply gives the `Usage` after the compaction.
//!
//! The IDs that go to the CLI are UUIDv4, as in each spike: the session ID
//! and the `uuid` of each user message. The driver maps the `uuid` of a
//! message back to the `InputId` of the supervisor.
//!
//! No log line of this module holds a stdout line, a turn input, a tool
//! input, the bus URL or a value of the environment. stderr lines are logged
//! at debug level only, with each bus URL path replaced.

use std::collections::{HashMap, VecDeque};
use std::ffi::OsString;
use std::io;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::Duration;

use async_trait::async_trait;
use serde_json::Value;
use tokio::io::{AsyncBufReadExt, AsyncRead, AsyncWriteExt, BufReader};
use tokio::process::{ChildStderr, ChildStdin};
use tokio::sync::{Notify, mpsc, oneshot, watch};
use tokio::task::JoinHandle;
use tokio::time::Instant;

use super::launch::{self, Launch, LaunchFiles, SessionArg, permission_mode};
use super::parser::{
    InitInfo, LOST_LINE_PREFIX_BYTES, PERMISSION_REQUEST, Parsed, RouteProblem, ServerState,
    StreamParser, bus_status, models_from_initialize, route_from_account, split_mcp_servers,
};
use super::permissions::{
    NO_TURN_MESSAGE, TOO_LARGE_MESSAGE, UNREADABLE_MESSAGE, answer_payload, deny_payload,
    match_key, shell_request,
};
use super::protocol::{
    ControlBody, ControlFailure, ControlRequest, MAX_ERROR_BYTES, MAX_LINE_BYTES, ProtocolError,
    control_request, control_success, plain_name, redact_token_paths, truncate, user_message,
};
use super::sessions;
use crate::bus_mcp::{SERVER_NAME, with_peer_cause};
use crate::cli_env::AgentEnv;
use crate::drivers::{
    AgentDriver, BusPeer, BusUrl, Capabilities, Decision, DriverContext, DriverError, DriverEvent,
    DriverResult, ErrorKind, LaunchConfig, ModelInfo, ModelList, PeerProcess, PermissionRequest,
    SessionSummary, StartCheck, StopReason, TurnInput,
};
use crate::model::{
    Effort, InputId, MemberId, PermissionId, PermissionPreset, Route, SessionId, TurnId,
};
use crate::process::{ChildSpec, ExitInfo, GracefulSignal, ProcessError, ProcessSpawner};

/// The stderr text of a resume with an unknown session ID (`docs/drivers.md`,
/// "Results that are not a good turn").
const UNKNOWN_SESSION_TEXT: &str = "No conversation found with session ID";

/// The stderr text of a new session with an ID that the CLI knows.
const SESSION_IN_USE_TEXT: &str = "is already in use";

/// #490: the start of the stderr line of a CLI that refuses an option or its
/// value, for example `error: unknown option '--x'`. The CLI then ends before
/// it makes a session.
const OPTION_ERROR_START: &str = "error:";

/// The texts that mean "login needed" (PRD 6.1, `Error.kind`).
const LOGIN_TEXTS: &[&str] = &[
    "Not logged in",
    "Login expired",
    "Login reached its time limit",
];

/// The text of `DriverError::LoginNeeded`.
const LOGIN_MESSAGE: &str =
    "Claude Code needs a login. Run `claude auth login` in a terminal, then retry.";

/// The longest stderr line that the driver keeps, in bytes. The reader drops
/// the rest of a longer line.
pub const MAX_STDERR_LINE: usize = 8 * 1024;

/// The number of stderr lines that the driver keeps.
const STDERR_TAIL_LINES: usize = 8;

/// The prefix of the name of each launch directory in `scratch_dir`.
pub const LAUNCH_DIR_PREFIX: &str = "claude-";

/// The time limits of the driver. Each wait for the CLI has one
/// (`docs/design.md`, section 2.2). The waits use tokio time.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Limits {
    /// The longest time of a whole `start` or `resume`, the stop after a
    /// failed check not included. It is shorter than the limit of the
    /// supervisor (60 s), so that the specific error of a check reaches the
    /// supervisor. Each step below also gets at most what is left of it.
    pub open: Duration,
    /// The wait for the reply to one control request (`initialize`,
    /// `mcp_status`). The spikes measured about 0.2 s.
    pub control: Duration,
    /// The wait while the bus server is `pending` in the `mcp_status` reply.
    pub bus_connect: Duration,
    /// The time between two `mcp_status` requests while the bus is `pending`.
    pub bus_poll: Duration,
    /// The wait for the write of one stdin line.
    pub write: Duration,
    /// A running turn with no event for this time gets one warning, an
    /// `Error { recoverable: true }`. The turn is not stopped (PRD 8.6). A
    /// turn with a permission request that waits (`can_use_tool`, M3) gets
    /// none.
    pub silence_warning: Duration,
    /// After the driver could not read a stdout line of a running turn, and
    /// no later line gave an event or a request (the lost line can be the
    /// `result`), a silence of this time ends the turn: `Error { kind:
    /// OutputLost }`, a stop of the process, `TurnCompleted { Failed }` and
    /// `Exited` (PR #91, #170). The supervisor then resumes the session and
    /// sends the input again with a note. A turn with later lines has no
    /// other limit: it gets only the silence warning of PRD 8.6 (#170).
    pub lost_line: Duration,
    /// The most bytes that the lines kept from the drain after the exit hold
    /// together. The default is [`MAX_DRAIN_BYTES`].
    pub drain_bytes: usize,
    /// After the exit of the process, the time to read what stays in stdout
    /// and stderr. Only the reading counts, not the wait for the supervisor.
    /// A process that the CLI started can keep a copy of the pipes.
    pub exit_drain: Duration,
    /// After the end of stdout, the wait for the exit status.
    pub exit_wait: Duration,
    /// The wait after `SIGTERM`, before the stop procedure kills.
    pub stop_grace: Duration,
    /// The longest time of a whole stop, `stop_grace` included.
    pub stop_limit: Duration,
    /// M3: the wait for the end of a `/compact` step. The spikes measured
    /// 4 s to 6 s for a context of 11 000 tokens (#6).
    pub compact: Duration,
    /// M3, #458: after a requested compaction, the wait of `compact` for
    /// the reply to its `get_context_usage` request. The spikes measured
    /// 14 ms to 300 ms (#6). A late reply is not a failure of the
    /// compaction.
    pub context_after_compact: Duration,
}

impl Default for Limits {
    fn default() -> Self {
        Self {
            open: Duration::from_secs(40),
            control: Duration::from_secs(30),
            bus_connect: Duration::from_secs(30),
            bus_poll: Duration::from_millis(200),
            write: Duration::from_secs(10),
            silence_warning: Duration::from_secs(30 * 60),
            lost_line: Duration::from_secs(5 * 60),
            drain_bytes: MAX_DRAIN_BYTES,
            exit_drain: Duration::from_secs(1),
            exit_wait: Duration::from_secs(5),
            stop_grace: Duration::from_secs(3),
            stop_limit: Duration::from_secs(8),
            compact: Duration::from_secs(10 * 60),
            context_after_compact: Duration::from_secs(5),
        }
    }
}

/// A time for a log line or an error text: seconds, or milliseconds below
/// one second.
fn show(limit: Duration) -> String {
    if limit >= Duration::from_secs(1) {
        format!("{} s", limit.as_secs())
    } else {
        format!("{} ms", limit.as_millis())
    }
}

/// A new UUIDv4 from the random source of the OS. Each spike passed UUIDv4
/// to the CLI; UUIDv7 is not tested (#76).
fn new_v4() -> DriverResult<String> {
    let mut bytes = [0u8; 16];
    getrandom::fill(&mut bytes).map_err(|error| {
        DriverError::Process(ProcessError::Io(io::Error::other(error.to_string())))
    })?;
    Ok(uuid::Builder::from_random_bytes(bytes)
        .into_uuid()
        .hyphenated()
        .to_string())
}

// ---------------------------------------------------------------------------
// The shared state of one process
// ---------------------------------------------------------------------------

/// The state that the tasks of one process and the driver share.
struct Shared {
    events: mpsc::Sender<DriverEvent>,
    state: Mutex<State>,
    /// A turn started: the reader arms the timers of the turn.
    turn_started: Notify,
}

/// The reply of a control request: the payload, or the error of the CLI.
type ControlOutcome = Result<Value, ControlFailure>;

#[derive(Default)]
struct State {
    /// After `shutdown`, a drop, or a failed start: no event goes out.
    closed: bool,
    parser: StreamParser,
    /// Events that wait for room in the channel, with their numbers.
    outbox: VecDeque<(u64, DriverEvent)>,
    /// The number of the last pushed event.
    pushed: u64,
    /// The number of the last event that went out or was dropped.
    flushed: u64,
    /// The calls that wait for a control reply, by request ID.
    pending: HashMap<String, oneshot::Sender<ControlOutcome>>,
    /// The checks of `start` or `resume` passed, and `SessionReady` is out.
    ready: bool,
    /// The session ID that each `system/init` must have.
    session_id: Option<SessionId>,
    /// The `uuid` on stdin of the last prompt, and the input of the
    /// supervisor. It stays while the prompt waits for its turn (issue #201)
    /// and while that turn runs.
    wire_inputs: HashMap<InputId, InputId>,
    /// M4: the `uuid` on stdin of each steered input, and the input of the
    /// supervisor (`docs/design-m4.md`, section 7.2). An entry stays until
    /// its input ends: in the `inputs` of a `TurnCompleted`, in an
    /// `InputsCancelled`, or at the exit. A held steer keeps its entry over
    /// the end of the turn, until its own turn ends.
    steer_inputs: HashMap<InputId, InputId>,
    /// M4: the driver wrote an `interrupt` (or a `DenyAndStop` answer) that
    /// can still end a turn: the running turn, or the turn of a held steer.
    /// A steer then gets `NotSteerable` (the turn is ending). The end of a
    /// turn and a new prompt clear it.
    interrupt_sent: bool,
    /// M4: the route of the session (`DriverContext.route`). Each
    /// `system/init` must show it (`docs/design-m4.md`, section 6.3). `None`
    /// (a test state) checks the subscription route.
    route: Option<Route>,
    /// An `Error` event that ends the running turn went out already.
    turn_error_sent: bool,
    /// The time of the last event of the running turn, or of its prompt.
    last_event: Option<Instant>,
    /// The silence warning of the running turn went out, and no event came
    /// after it.
    silence_warned: bool,
    /// The time of the last stdout line.
    last_line: Option<Instant>,
    /// The driver could not read a stdout line of the running turn, and no
    /// later line of the turn gave an event or a request: the lost line can
    /// be the `result`.
    line_dropped: bool,
    /// The `can_use_tool` requests of the running turn that wait for an
    /// answer, in the order of arrival (M3). While one waits, the turn gets
    /// no silence warning (PRD 8.6).
    requests: Vec<OpenRequest>,
    /// The stdin of the process, for the answers that the reader writes by
    /// itself (#263). The driver writes its own lines through the session.
    writer: Option<mpsc::Sender<WriteRequest>>,
    /// M3: `maxTokens` of the last `get_context_usage` reply: the window
    /// that the CLI fills before it compacts (`docs/design-m3.md`, 5.2).
    window: Option<u64>,
    /// The `get_context_usage` request that waits for its reply. At most one
    /// waits: each reply goes to [`on_context_usage`].
    window_request: Option<ContextRequest>,
    /// A `get_context_usage` request is due after the next turn: the first
    /// turn of the process, and the first turn after `set_model`.
    window_due: bool,
    /// A turn ended since the request became due. The request goes out with
    /// the next prompt, at most one time (C6 of #271: each request makes the
    /// counting calls of the full form).
    turn_since_due: bool,
    /// `compact` waits for the `result` of its `/compact` step.
    compact: Option<oneshot::Sender<bool>>,
    /// `interrupt` came after the write of a prompt and before the start of
    /// its turn (#201): the reader sends the interrupt at the start.
    stop_pending: bool,
    /// The number of the last control request that the reader wrote.
    reader_requests: u64,
    /// The running turn had a `system/init` that passed its checks.
    init_seen: bool,
    /// A check before `SessionReady` failed: the reason for `start`.
    fatal: Option<&'static str>,
    /// #431: the bus URL of the session, for the mark of its bind slot
    /// (`BusPeer::refused`) in the check of a `system/init`. `None` for a
    /// process with no bus (the model probe).
    bus_url: Option<BusUrl>,
    /// The process exited: its exit code.
    exited: Option<Option<i32>>,
    stderr: StderrFacts,
    /// Asks the process task to stop the process.
    stop: Option<mpsc::Sender<StopRequest>>,
    /// The driver asked the process to stop (a failed check, a lost line, a
    /// broken stdin, a write time limit), or stdout ended. The process is
    /// going away: `prompt` refuses each new input with `Exited` and sends no
    /// `TurnStarted` (#153).
    stop_requested: bool,
}

/// What the stderr reader found.
#[derive(Default)]
struct StderrFacts {
    /// The last lines, each with the bus URL paths replaced and cut to
    /// [`MAX_ERROR_BYTES`].
    tail: VecDeque<String>,
    unknown_session: bool,
    session_in_use: bool,
    /// #490: an error line names `--thinking-display`.
    thinking_refused: bool,
    login_needed: bool,
}

impl StderrFacts {
    /// The last line with text.
    fn last_line(&self) -> Option<&str> {
        self.tail
            .iter()
            .rev()
            .map(|line| line.trim())
            .find(|line| !line.is_empty())
    }
}

impl State {
    /// Puts an event in the outbox and returns its number. An event of a
    /// running turn ends its silence.
    fn push(&mut self, event: DriverEvent) -> u64 {
        if self.parser.running_turn().is_some() {
            self.last_event = Some(Instant::now());
            self.silence_warned = false;
        }
        self.pushed += 1;
        self.outbox.push_back((self.pushed, event));
        self.pushed
    }

    /// No event goes out after this. Each call that waits for a control
    /// reply gets an error.
    fn close(&mut self) {
        self.closed = true;
        self.outbox.clear();
        self.flushed = self.pushed;
        self.pending.clear();
        self.compact = None;
        self.window_request = None;
        self.writer = None;
    }

    /// Asks the process task to stop the process, with no wait.
    fn request_stop(&mut self) {
        self.stop_requested = true;
        if let Some(stop) = &self.stop {
            // A full or closed channel: a stop runs already, or the process
            // task ended.
            let _ = stop.try_send(StopRequest {
                ends_itself: self.closed && self.parser.running_turn().is_none(),
            });
        }
    }

    /// The facts of a written prompt. Its turn starts at its
    /// `command_lifecycle` `started` line (issue #201). The silence of PRD
    /// 8.6 counts from the write.
    fn note_prompt(&mut self, input: InputId, wire: InputId) {
        self.end_measure();
        self.stop_pending = false;
        self.interrupt_sent = false;
        self.wire_inputs.clear();
        self.wire_inputs.insert(wire, input);
        self.last_event = Some(Instant::now());
        self.silence_warned = false;
    }

    /// The facts of a new turn that the parser started: the turn of a
    /// written prompt (issue #201), a turn that the CLI started by itself
    /// (#195), or a steered input that runs as a turn of its own (M3).
    fn begin_turn(&mut self) {
        self.end_measure();
        self.turn_error_sent = false;
        self.last_event = Some(Instant::now());
        self.silence_warned = false;
        self.line_dropped = false;
        self.requests.clear();
        self.init_seen = false;
    }

    /// #458: a turn comes. The `result` of that turn measures the context,
    /// so the reply of a waiting request after a compaction gives no
    /// `Usage` any more: it can come after that turn, with an older count.
    fn end_measure(&mut self) {
        if let Some(request) = self.window_request.as_mut() {
            request.measure = false;
        }
    }

    /// #458: a request after a compaction takes the place of the waiting
    /// request. A window request that waits is then due again, so that the
    /// next prompt asks for the window.
    fn replace_context_request(&mut self, request: ContextRequest) {
        if let Some(old) = self.window_request.replace(request)
            && old.window
        {
            self.window_due = true;
        }
    }

    /// The facts of a turn that ended. A written prompt that waits keeps its
    /// `uuid` (issue #201).
    fn end_turn(&mut self) {
        if self.parser.written_prompt().is_none() {
            self.wire_inputs.clear();
        }
        // Only a held steer still waits for its turn (M4).
        let held = self.parser.queued_inputs();
        self.steer_inputs.retain(|wire, _| held.contains(wire));
        self.interrupt_sent = false;
        self.turn_error_sent = false;
        self.silence_warned = false;
        self.line_dropped = false;
        self.requests.clear();
        self.init_seen = false;
        self.turn_since_due = true;
    }

    /// A line of the running turn is lost: it can be the `result`.
    fn line_lost(&mut self) {
        if self.parser.running_turn().is_some() {
            self.line_dropped = true;
        }
    }

    /// Sends `PermissionClosed` for each open request: the turn ended, or
    /// the process exited (`docs/design-m3.md`, section 5.1).
    fn close_requests(&mut self) {
        for request in std::mem::take(&mut self.requests) {
            self.push(DriverEvent::PermissionClosed {
                id: PermissionId::from(request.id),
            });
        }
    }

    /// The open request `id` ended with no answer of the driver. When no
    /// request waits any more, the silence of PRD 8.6 counts again from now.
    fn close_request(&mut self, id: &str) -> bool {
        let Some(position) = self.requests.iter().position(|open| open.id == id) else {
            return false;
        };
        self.requests.remove(position);
        self.push(DriverEvent::PermissionClosed {
            id: PermissionId::from(id),
        });
        true
    }

    /// Writes one answer line from the reader. It does not wait: the write
    /// task writes it after the lines before it.
    fn send_line(&self, line: String) {
        let Some(writer) = &self.writer else {
            return;
        };
        let (done, _) = oneshot::channel();
        match writer.try_send(WriteRequest { line, done }) {
            Ok(()) => {}
            Err(mpsc::error::TrySendError::Full(request)) => {
                if let Ok(handle) = tokio::runtime::Handle::try_current() {
                    let writer = writer.clone();
                    handle.spawn(async move {
                        let _ = writer.send(request).await;
                    });
                }
            }
            Err(mpsc::error::TrySendError::Closed(_)) => {
                tracing::debug!("claude: stdin is closed; an answer is not written");
            }
        }
    }

    /// Denies a `can_use_tool` request that the driver cannot give to the
    /// supervisor (#263). `warn`: also a recoverable `Error` with the text.
    fn deny_by_driver(&mut self, request_id: &str, message: &str, warn: bool) {
        self.send_line(control_success(request_id, &deny_payload(message)));
        if warn && self.ready {
            self.push(DriverEvent::Error {
                message: message.to_owned(),
                kind: ErrorKind::Other,
                recoverable: true,
            });
        }
    }

    /// The input of the supervisor for an input ID on stdin.
    fn input_of(&self, wire: InputId) -> InputId {
        self.wire_inputs
            .get(&wire)
            .or_else(|| self.steer_inputs.get(&wire))
            .cloned()
            .unwrap_or(wire)
    }

    /// The input of the supervisor for an input that ends now (M4): a
    /// steered input leaves the map, so that it ends one time.
    fn end_input(&mut self, wire: InputId) -> InputId {
        match self.steer_inputs.remove(&wire) {
            Some(input) => input,
            None => self.input_of(wire),
        }
    }

    /// The `InputsCancelled` of steered inputs on stdin, with the inputs of
    /// the supervisor (M4).
    fn push_cancelled(&mut self, wires: Vec<InputId>) {
        if wires.is_empty() {
            return;
        }
        let inputs = wires.into_iter().map(|wire| self.end_input(wire)).collect();
        tracing::debug!("claude: the CLI cancelled steered inputs that did not start");
        self.push(DriverEvent::InputsCancelled { inputs });
    }
}

impl Shared {
    fn new(events: mpsc::Sender<DriverEvent>, state: State) -> Self {
        Self {
            events,
            state: Mutex::new(state),
            turn_started: Notify::new(),
        }
    }

    fn lock(&self) -> MutexGuard<'_, State> {
        self.state.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// Sends the events of the outbox in order, up to the event `target`.
    /// It waits for room with no lock held, then checks the state and sends
    /// in one step under the lock. Returns `false` when the driver is closed
    /// or the supervisor dropped the channel.
    async fn flush_to(&self, target: u64) -> bool {
        loop {
            {
                let state = self.lock();
                if state.closed {
                    return false;
                }
                if state.flushed >= target || state.outbox.is_empty() {
                    return true;
                }
            }
            let Ok(permit) = self.events.reserve().await else {
                tracing::debug!("claude: the supervisor dropped the event channel");
                self.lock().close();
                return false;
            };
            let mut state = self.lock();
            if state.closed {
                return false;
            }
            // An unused permit gives its room back.
            if let Some((number, event)) = state.outbox.pop_front() {
                permit.send(event);
                state.flushed = number;
            }
        }
    }

    /// Sends each event that is in the outbox now.
    async fn flush(&self) -> bool {
        let target = self.lock().pushed;
        self.flush_to(target).await
    }
}

// ---------------------------------------------------------------------------
// One process
// ---------------------------------------------------------------------------

/// A request to the process task: run the stop procedure.
struct StopRequest {
    /// The driver closed stdin before the request ([`State::close`]: the
    /// stop of a session), and no turn runs: the CLI ends itself at the end
    /// of its input. Each other stop must end the process at once: a fault,
    /// a turn on a wrong route, and a stop while a turn runs (the CLI ends
    /// its turn first, which can take long).
    ends_itself: bool,
}

/// One line for stdin, and the channel of its result.
struct WriteRequest {
    line: String,
    done: oneshot::Sender<io::Result<()>>,
}

/// A `can_use_tool` request that waits for the answer of the supervisor.
struct OpenRequest {
    /// The `request_id`: the `PermissionId` of the request.
    id: String,
    /// The exact input: `allow` sends it back as `updatedInput`.
    input: Value,
    /// The `tool_use_id` of the call: its `ToolResult` closes the request.
    tool_use_id: Option<String>,
}

/// A `get_context_usage` request that waits for its reply (C6 of #271,
/// #458).
struct ContextRequest {
    /// The `request_id` of the request.
    id: String,
    /// The window request that was due (C6 of #271): its reply gives the
    /// window. A request after a compaction never changes the window: the
    /// value of `maxTokens` directly after a compaction is not tested (#6).
    window: bool,
    /// The request follows a compaction: the reply gives a `Usage` with
    /// `totalTokens` when no turn runs. A prompt or a new turn clears it
    /// ([`State::end_measure`]): a reply after that turn has an older count.
    measure: bool,
    /// `compact` waits for the reply. A drop of the sender (a newer request,
    /// the exit, the close) also ends the wait.
    done: Option<oneshot::Sender<()>>,
}

/// The private directory of the launch files. A drop removes it.
struct LaunchDir(PathBuf);

impl Drop for LaunchDir {
    fn drop(&mut self) {
        remove_launch_dir(&self.0);
    }
}

fn remove_launch_dir(dir: &Path) {
    match std::fs::remove_dir_all(dir) {
        Ok(()) => {}
        Err(error) if error.kind() == io::ErrorKind::NotFound => {}
        Err(error) => tracing::warn!(%error, "claude: cannot remove the launch directory"),
    }
}

/// Removes each launch directory that an earlier process of this member left
/// in `scratch_dir`, for example after a crash of the core. Before its first
/// process, a driver has no launch directory of its own, and the earlier
/// driver of the member is gone (design 4.2, "A new driver for each start").
fn remove_old_launch_dirs(scratch_dir: &Path) {
    let Ok(entries) = std::fs::read_dir(scratch_dir) else {
        return;
    };
    for entry in entries.flatten() {
        let name = entry.file_name();
        if name
            .to_str()
            .is_some_and(|name| name.starts_with(LAUNCH_DIR_PREFIX))
            && entry.file_type().is_ok_and(|kind| kind.is_dir())
        {
            tracing::debug!("claude: removed an old launch directory");
            remove_launch_dir(&entry.path());
        }
    }
}

/// One `claude` process and its tasks. A drop closes the state, aborts each
/// task (the abort of the process task drops the `ChildControl`, which stops
/// the child) and removes the launch files.
struct Session {
    shared: Arc<Shared>,
    writer: mpsc::Sender<WriteRequest>,
    exit: watch::Receiver<Option<ExitInfo>>,
    tasks: Vec<JoinHandle<()>>,
    /// Removed on a drop. The reader also removes it when the process exits.
    _launch_dir: Option<LaunchDir>,
    next_request: u64,
    /// #431: the record of this process for the peer check of the bus, bound
    /// to the token of the session at the spawn. `None` for a process with
    /// no bus (the model probe).
    peer: Option<Arc<PeerProcess>>,
}

impl Drop for Session {
    fn drop(&mut self) {
        self.shared.lock().close();
        for task in &self.tasks {
            task.abort();
        }
    }
}

/// What a new process needs.
struct SpawnPlan {
    args: Vec<OsString>,
    extra_env: Vec<(String, String)>,
    cwd: PathBuf,
    launch_dir: Option<LaunchDir>,
    session_id: Option<SessionId>,
    /// #431: the bus URL whose bind slot gets this process. `None` for a
    /// process with no bus (the model probe).
    bus_url: Option<BusUrl>,
}

/// The end of the wait for one step: the earlier of the step limit and the
/// deadline of `start`.
fn step_end(limit: Duration, deadline: Option<Instant>) -> (Instant, Duration) {
    let own = Instant::now() + limit;
    match deadline {
        Some(deadline) if deadline < own => {
            (deadline, deadline.saturating_duration_since(Instant::now()))
        }
        _ => (own, limit),
    }
}

impl Session {
    async fn spawn(driver: &ClaudeDriver, plan: SpawnPlan) -> DriverResult<Session> {
        let spec = ChildSpec {
            owner: driver.member.as_str().to_owned(),
            program: driver.executable.clone(),
            args: plan.args,
            env: Arc::clone(&driver.env),
            extra_env: plan.extra_env,
            cwd: plan.cwd,
            graceful: GracefulSignal::Term,
        };
        let child = driver.spawner.spawn(spec).await?;
        let pid = child.control.pid();
        tracing::info!(member = %driver.member, pid, "claude: the process started");
        // #431 (`docs/design-agent-identity.md`, section 7.2): each process
        // gets its own record, from the identity that `process/` recorded.
        let peer = plan
            .bus_url
            .as_ref()
            .map(|_| PeerProcess::new(child.control.identity()));

        let (stop_tx, stop_rx) = mpsc::channel(1);
        let (exit_tx, exit_rx) = watch::channel(None);
        let (write_tx, write_rx) = mpsc::channel(8);
        let shared = Arc::new(Shared::new(
            driver.events.clone(),
            State {
                session_id: plan.session_id,
                stop: Some(stop_tx),
                writer: Some(write_tx.clone()),
                window_due: true,
                route: Some(driver.route),
                // M4: a refusal of the API key is not a plain failed turn.
                parser: StreamParser::for_route(driver.route),
                bus_url: plan.bus_url.clone(),
                ..State::default()
            },
        ));
        let launch_dir = plan.launch_dir.as_ref().map(|dir| dir.0.clone());
        let (stderr_done_tx, stderr_done_rx) = oneshot::channel();
        let tasks = vec![
            tokio::spawn(watch_process(
                child.control,
                stop_rx,
                exit_tx,
                driver.limits.stop_grace,
            )),
            tokio::spawn(write_stdin(child.stdin, write_rx)),
            tokio::spawn(read_stderr(
                Arc::clone(&shared),
                child.stderr,
                stderr_done_tx,
            )),
            tokio::spawn(read_stdout(
                Arc::clone(&shared),
                child.stdout,
                Reader {
                    exit: exit_rx.clone(),
                    stderr_done: stderr_done_rx,
                    launch_dir,
                    limits: driver.limits.clone(),
                    member: driver.member.clone(),
                },
            )),
        ];
        let session = Session {
            shared,
            writer: write_tx,
            exit: exit_rx,
            tasks,
            _launch_dir: plan.launch_dir,
            next_request: 0,
            peer,
        };
        // #431: the bind, before the first `await` after the spawn. The bus
        // makes a request of the CLI wait for it (`BIND_WAIT`). A slot that
        // holds another live process refuses the bind: the drop of the
        // session then stops this process.
        if let (Some(url), Some(peer)) = (&plan.bus_url, &session.peer) {
            url.peer().bind(Arc::clone(peer))?;
        }
        Ok(session)
    }

    /// Writes one line to stdin, with the limit `limit`.
    async fn write_line(&self, line: String, limit: Duration) -> DriverResult<()> {
        let (done, result) = oneshot::channel();
        let write = async {
            self.writer
                .send(WriteRequest { line, done })
                .await
                .map_err(|_| io::Error::from(io::ErrorKind::BrokenPipe))?;
            result
                .await
                .map_err(|_| io::Error::from(io::ErrorKind::BrokenPipe))?
        };
        match tokio::time::timeout(limit, write).await {
            Ok(Ok(())) => Ok(()),
            Ok(Err(error)) => {
                tracing::debug!(%error, "claude: a stdin write failed");
                Err(self.write_error(error))
            }
            Err(_) => {
                tracing::warn!(
                    limit = %show(limit),
                    "claude: the CLI did not read its stdin in time"
                );
                self.shared.lock().request_stop();
                Err(DriverError::Timeout(limit))
            }
        }
    }

    /// Puts one line in the write queue with no await (a side call,
    /// design-m3 5.1). Once it returns `Ok`, the line goes to stdin also when
    /// the caller drops its future: a full queue hands the line to a task.
    /// `Err(())`: the write task is gone.
    fn queue_line(&self, line: String) -> Result<oneshot::Receiver<io::Result<()>>, ()> {
        let (done, result) = oneshot::channel();
        match self.writer.try_send(WriteRequest { line, done }) {
            Ok(()) => Ok(result),
            Err(mpsc::error::TrySendError::Full(request)) => {
                let writer = self.writer.clone();
                tokio::spawn(async move {
                    let _ = writer.send(request).await;
                });
                Ok(result)
            }
            Err(mpsc::error::TrySendError::Closed(_)) => Err(()),
        }
    }

    /// Waits for the write of a line of [`queue_line`](Self::queue_line),
    /// with the limit `limit`: the errors of [`write_line`](Self::write_line).
    async fn wait_written(
        &self,
        written: Result<oneshot::Receiver<io::Result<()>>, ()>,
        limit: Duration,
    ) -> DriverResult<()> {
        let broken = || io::Error::from(io::ErrorKind::BrokenPipe);
        let Ok(written) = written else {
            return Err(self.write_error(broken()));
        };
        match tokio::time::timeout(limit, written).await {
            Ok(Ok(Ok(()))) => Ok(()),
            Ok(Ok(Err(error))) => {
                tracing::debug!(%error, "claude: a stdin write failed");
                Err(self.write_error(error))
            }
            Ok(Err(_)) => Err(self.write_error(broken())),
            Err(_) => {
                tracing::warn!(
                    limit = %show(limit),
                    "claude: the CLI did not read its stdin in time"
                );
                self.shared.lock().request_stop();
                Err(DriverError::Timeout(limit))
            }
        }
    }

    fn write_error(&self, error: io::Error) -> DriverError {
        let mut state = self.shared.lock();
        match state.exited {
            Some(code) => DriverError::Exited { code },
            None => {
                state.request_stop();
                DriverError::Process(ProcessError::Io(error))
            }
        }
    }

    /// After a broken stdin: waits for the exit of the process, at most for
    /// `exit_wait` and `stop_limit` (the driver asked for a stop), and gives
    /// `Exited` with the exit code. With no exit in that time it still gives
    /// `Exited`: the CLI cannot read its stdin, and the supervisor drops the
    /// driver, which stops the process.
    async fn exit_of_broken_stdin(&self, limits: &Limits) -> DriverError {
        self.shared.lock().request_stop();
        let mut exit = self.exit.clone();
        let info = tokio::time::timeout(
            limits.exit_wait + limits.stop_limit,
            exit.wait_for(Option::is_some),
        )
        .await
        .ok()
        .and_then(|info| info.ok().and_then(|info| *info));
        DriverError::Exited {
            code: info.and_then(|info| info.code),
        }
    }

    /// Sends one control request and waits for its reply, for at most
    /// `limits.control` and at most to `deadline`.
    async fn control(
        &mut self,
        body: ControlBody,
        name: &'static str,
        limits: &Limits,
        deadline: Option<Instant>,
        resume: Option<&SessionId>,
    ) -> DriverResult<Value> {
        self.next_request += 1;
        let request_id = format!("{name}-{}", self.next_request);
        let (reply_tx, reply_rx) = oneshot::channel();
        {
            let mut state = self.shared.lock();
            if state.closed {
                return Err(DriverError::NoSession);
            }
            if state.exited.is_some() {
                drop(state);
                return Err(self.exit_error(resume));
            }
            state.pending.insert(request_id.clone(), reply_tx);
        }
        let (_, write_limit) = step_end(limits.write, deadline);
        let line = control_request(&request_id, body);
        if let Err(error) = self.write_line(line, write_limit).await {
            // A process that exits at its start breaks the pipe before the
            // reader knows the cause. The reader drops the waiter at the
            // exit, after it read stderr: wait for that, with a limit.
            let (end, _) = step_end(limits.exit_wait, deadline);
            let exited = tokio::time::timeout_at(end, reply_rx).await;
            let mut state = self.shared.lock();
            state.pending.remove(&request_id);
            if state.closed {
                return Err(DriverError::NoSession);
            }
            if matches!(exited, Ok(Err(_))) && state.exited.is_some() {
                drop(state);
                return Err(self.exit_error(resume));
            }
            return Err(error);
        }
        let (end, limit) = step_end(limits.control, deadline);
        match tokio::time::timeout_at(end, reply_rx).await {
            Ok(Ok(Ok(payload))) => Ok(payload),
            Ok(Ok(Err(failure))) => Err(DriverError::Protocol(format!(
                "the {name} request failed: {}",
                failure.message
            ))),
            // The reader ended: the process exited, or the driver closed.
            Ok(Err(_)) => {
                if self.shared.lock().closed {
                    Err(DriverError::NoSession)
                } else {
                    Err(self.exit_error(resume))
                }
            }
            Err(_) => {
                self.shared.lock().pending.remove(&request_id);
                tracing::warn!(
                    request = name,
                    limit = %show(limit),
                    "claude: the CLI did not answer a control request in time"
                );
                Err(DriverError::Timeout(limit))
            }
        }
    }

    /// #458: after a requested compaction, one `get_context_usage` request.
    /// The reader gives the reply to [`on_context_usage`], which pushes the
    /// `Usage` with `totalTokens`. The wait has its own time limit
    /// (`context_after_compact`). A failed write, a failed reply or a late
    /// reply is not a failure of the compaction: the `result` of the next
    /// turn then measures it. A late reply still gives the `Usage` when no
    /// turn comes.
    async fn measure_compaction(&self, limits: &Limits, member: &MemberId) {
        let id = match new_v4() {
            Ok(uuid) => format!("get_context_usage-{uuid}"),
            Err(_) => {
                tracing::debug!(member = %member, "claude: no ID for the context request after the compaction");
                return;
            }
        };
        let (done, replied) = oneshot::channel();
        let written = {
            let mut state = self.shared.lock();
            if state.closed || state.exited.is_some() || state.stop_requested {
                return;
            }
            state.replace_context_request(ContextRequest {
                id: id.clone(),
                window: false,
                measure: true,
                done: Some(done),
            });
            self.queue_line(control_request(&id, ControlBody::GetContextUsage))
        };
        if self.wait_written(written, limits.write).await.is_err() {
            tracing::debug!(member = %member, "claude: the context request after the compaction is not written");
            return;
        }
        match tokio::time::timeout(limits.context_after_compact, replied).await {
            Ok(Ok(())) => {
                tracing::debug!(member = %member, "claude: the context after the compaction is read");
            }
            Ok(Err(_)) => {
                tracing::debug!(member = %member, "claude: the context request after the compaction got no reply");
            }
            Err(_) => tracing::debug!(
                member = %member,
                limit = %show(limits.context_after_compact),
                "claude: the context reply after the compaction did not come in time"
            ),
        }
    }

    /// The error of a call when the process exited. The stderr facts and a
    /// failed check tell an unknown session, a login error and a check apart
    /// from other exits.
    fn exit_error(&self, resume: Option<&SessionId>) -> DriverError {
        let state = self.shared.lock();
        let code = state.exited.unwrap_or(None);
        if let Some(id) = resume
            && state.stderr.unknown_session
        {
            return DriverError::UnknownSession(id.as_str().to_owned());
        }
        if state.stderr.login_needed {
            return DriverError::LoginNeeded(LOGIN_MESSAGE.to_owned());
        }
        if state.stderr.session_in_use {
            return DriverError::Protocol(
                "the CLI reports that the new session ID is in use".to_owned(),
            );
        }
        if let Some(problem) = state.fatal {
            return DriverError::Protocol(problem.to_owned());
        }
        DriverError::Exited { code }
    }

    /// #490: the process ended, and it refused `--thinking-display`.
    fn refused_thinking(&self) -> bool {
        let state = self.shared.lock();
        state.exited.is_some() && state.stderr.thinking_refused
    }

    /// Closes the state, stops the process with its limit, and ends each
    /// task. The launch files go when the session is dropped.
    async fn shutdown(mut self, limits: &Limits) {
        {
            let mut state = self.shared.lock();
            state.close();
            state.request_stop();
        }
        let mut exit = self.exit.clone();
        let stopped = tokio::time::timeout(limits.stop_limit, exit.wait_for(Option::is_some))
            .await
            .is_ok();
        if !stopped {
            tracing::warn!(
                limit = %show(limits.stop_limit),
                "claude: the process did not stop in time; it is killed"
            );
        }
        // The abort of the process task drops the `ChildControl`, which kills
        // a child that is still alive.
        for task in &self.tasks {
            task.abort();
        }
        let end = Instant::now() + Duration::from_secs(1);
        for task in self.tasks.drain(..) {
            if tokio::time::timeout_at(end, task).await.is_err() {
                tracing::warn!("claude: a task of the driver did not end in time");
            }
        }
    }
}

// ---------------------------------------------------------------------------
// The tasks
// ---------------------------------------------------------------------------

/// Owns the child. Ends when the child exited, after a stop if one was
/// requested. A closed stop channel also stops: the driver is gone.
async fn watch_process(
    mut control: crate::process::ChildControl,
    mut stop: mpsc::Receiver<StopRequest>,
    exit: watch::Sender<Option<ExitInfo>>,
    grace: Duration,
) {
    let info = tokio::select! {
        info = control.wait() => info,
        request = stop.recv() => match request {
            // The stop of a session with no turn: the CLI ends itself at the
            // end of its input. On Windows, which has no graceful signal, the CLI gets
            // `grace` for that before the stop procedure.
            Some(StopRequest { ends_itself: true }) => {
                control.stop_after_end_request(grace).await
            }
            // Each other stop, and a driver that is gone: at once.
            _ => control.stop(grace).await,
        },
    };
    tracing::debug!(code = ?info.code, signal = ?info.signal, "claude: the process exited");
    exit.send_replace(Some(info));
}

/// Owns stdin. Writes each line with its line end in one write.
async fn write_stdin(mut stdin: ChildStdin, mut requests: mpsc::Receiver<WriteRequest>) {
    while let Some(request) = requests.recv().await {
        let mut bytes = request.line.into_bytes();
        bytes.push(b'\n');
        let result = match stdin.write_all(&bytes).await {
            Ok(()) => stdin.flush().await,
            Err(error) => Err(error),
        };
        let failed = result.is_err();
        let _ = request.done.send(result);
        if failed {
            break;
        }
    }
}

/// Reads stderr to its end. Keeps the tail and the facts. Never waits for the
/// event channel.
async fn read_stderr(shared: Arc<Shared>, stderr: ChildStderr, done: oneshot::Sender<()>) {
    let mut lines = LineReader::new(stderr, MAX_STDERR_LINE);
    loop {
        let line = match lines.next().await {
            Ok(Some(line)) => line,
            Ok(None) => break,
            Err(error) => {
                tracing::debug!(%error, "claude: cannot read stderr");
                break;
            }
        };
        let text = String::from_utf8_lossy(&line.bytes);
        let text = truncate(&redact_token_paths(&text), MAX_ERROR_BYTES);
        tracing::debug!(
            line = %text.escape_debug(),
            cut = line.cut,
            bytes = line.total,
            "claude: stderr"
        );
        let mut state = shared.lock();
        let facts = &mut state.stderr;
        if text.contains(UNKNOWN_SESSION_TEXT) {
            facts.unknown_session = true;
        }
        if text.contains(SESSION_IN_USE_TEXT) && text.contains("Session ID") {
            facts.session_in_use = true;
        }
        if LOGIN_TEXTS.iter().any(|login| text.contains(login)) {
            facts.login_needed = true;
        }
        if text.starts_with(OPTION_ERROR_START) && text.contains(launch::THINKING_DISPLAY_FLAG) {
            facts.thinking_refused = true;
        }
        if facts.tail.len() == STDERR_TAIL_LINES {
            facts.tail.pop_front();
        }
        facts.tail.push_back(text);
    }
    let _ = done.send(());
}

/// What the stdout reader needs besides the pipe.
struct Reader {
    exit: watch::Receiver<Option<ExitInfo>>,
    stderr_done: oneshot::Receiver<()>,
    launch_dir: Option<PathBuf>,
    limits: Limits,
    member: MemberId,
}

/// The next timer of a running turn, and what it does.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Timer {
    /// PRD 8.6: a warning after a silence, no stop.
    Silence,
    /// A line of the turn was lost, and the CLI is silent: stop the process,
    /// so that the supervisor resumes the session (#170).
    LostLine,
}

/// The earliest timer of the running turn, or of a written prompt whose turn
/// did not start (issue #201: the silence warning of PRD 8.6 also covers a
/// prompt that the CLI never starts).
fn next_timer(state: &State, limits: &Limits) -> Option<(Instant, Timer)> {
    if state.closed
        || !state.ready
        || (state.parser.running_turn().is_none() && state.parser.written_prompt().is_none())
    {
        return None;
    }
    // Only a lost line that no later line showed to be no `result` arms a
    // stop. Each other turn gets only the warning of PRD 8.6 (#170).
    let lost = match (state.line_dropped, state.last_line) {
        _ if state.turn_error_sent => None,
        (true, Some(last)) => Some((last + limits.lost_line, Timer::LostLine)),
        _ => None,
    };
    let silence = match state.last_event {
        Some(last) if !state.silence_warned && state.requests.is_empty() => {
            Some((last + limits.silence_warning, Timer::Silence))
        }
        _ => None,
    };
    match (lost, silence) {
        (Some(lost), Some(silence)) => Some(if lost.0 <= silence.0 { lost } else { silence }),
        (lost, silence) => lost.or(silence),
    }
}

/// What woke the stdout reader.
enum Step {
    Line(io::Result<Option<Line>>),
    Timer(Timer),
    /// The process exited (`true`), or its task is gone (`false`).
    Exit(bool),
    Again,
}

/// The most bytes that the lines kept from the drain after the exit hold
/// together (exactly: the line that does not fit is dropped).
pub const MAX_DRAIN_BYTES: usize = 2 * MAX_LINE_BYTES;

/// Reads stdout until it ends or the process exits, then ends the session.
/// Generic, so that a test can give a pipe with no process.
async fn read_stdout<R: AsyncRead + Unpin>(shared: Arc<Shared>, stdout: R, mut reader: Reader) {
    let mut lines = LineReader::new(stdout, MAX_LINE_BYTES);
    // The time at which the reader saw the exit.
    let mut exited_at: Option<Instant> = None;
    loop {
        let timer = next_timer(&shared.lock(), &reader.limits);
        let sleep = async {
            match timer {
                Some((at, _)) => tokio::time::sleep_until(at).await,
                None => std::future::pending().await,
            }
        };
        let exit = &mut reader.exit;
        // The exit comes first: after it the drain reads each line that
        // stays, so no line is lost, and the order is the same in each run.
        let step = tokio::select! {
            biased;
            exited = async { exit.wait_for(Option::is_some).await.is_ok() } => Step::Exit(exited),
            line = lines.next() => Step::Line(line),
            () = sleep => match timer {
                Some((_, timer)) => Step::Timer(timer),
                None => Step::Again,
            },
            () = shared.turn_started.notified() => Step::Again,
        };
        match step {
            Step::Line(Ok(Some(line))) => {
                on_line_bytes(&shared, &line);
                shared.flush().await;
            }
            Step::Line(Ok(None)) => break,
            Step::Line(Err(error)) => {
                tracing::debug!(%error, "claude: cannot read stdout");
                break;
            }
            Step::Timer(timer) => {
                on_timer(&shared, &reader.limits, timer);
                shared.flush().await;
            }
            Step::Exit(true) => {
                // A process that the CLI started can keep a copy of stdout,
                // so do not wait for its end. Read what stays in the pipe
                // with a limit on the reading only, then give each line to
                // the parser: the wait for the supervisor does not count.
                let now = Instant::now();
                exited_at = Some(now);
                let rest = drain(
                    &mut lines,
                    now + reader.limits.exit_drain,
                    reader.limits.drain_bytes,
                )
                .await;
                for line in &rest {
                    on_line_bytes(&shared, line);
                    shared.flush().await;
                }
                break;
            }
            // The process task is gone: no exit status will come.
            Step::Exit(false) => break,
            Step::Again => {}
        }
    }
    // The exit status. When stdout ended first, wait for it with a limit.
    // stdout is gone, so the driver can read no event of a new turn: a
    // `prompt` from now on gets `Exited` (#153). The flag sends no signal;
    // the stop below comes only when the process does not exit.
    shared.lock().stop_requested = true;
    let limits = &reader.limits;
    let mut info = *reader.exit.borrow();
    if info.is_none() {
        info = tokio::time::timeout(limits.exit_wait, reader.exit.wait_for(Option::is_some))
            .await
            .ok()
            .and_then(|info| info.ok().and_then(|info| *info));
    }
    if info.is_none() {
        tracing::warn!("claude: stdout closed, but the process did not exit; it is stopped");
        shared.lock().request_stop();
        info = tokio::time::timeout(limits.stop_limit, reader.exit.wait_for(Option::is_some))
            .await
            .ok()
            .and_then(|info| info.ok().and_then(|info| *info));
    }
    // stderr tells the cause of a failure. It gets the same short drain
    // from the exit: a process that the CLI started can keep a copy of it.
    let exited_at = exited_at.unwrap_or_else(Instant::now);
    let _ = tokio::time::timeout_at(exited_at + limits.exit_drain, &mut reader.stderr_done).await;
    let code = info.and_then(|info| info.code);
    tracing::info!(member = %reader.member, ?code, "claude: the process exited");
    if let Some(dir) = &reader.launch_dir {
        remove_launch_dir(dir);
    }
    on_exit(&shared, code);
    shared.flush().await;
}

/// The lines that stay in stdout after the exit: read until the end of
/// stdout, until `end`, or until the next line does not fit in `cap` bytes.
/// The lines that it keeps hold at most `cap` bytes together; the line that
/// does not fit is dropped (its loss shows as a failed turn at the exit).
async fn drain<R: AsyncRead + Unpin>(
    lines: &mut LineReader<R>,
    end: Instant,
    cap: usize,
) -> Vec<Line> {
    let mut rest = Vec::new();
    let mut bytes = 0_usize;
    while let Ok(Ok(Some(line))) = tokio::time::timeout_at(end, lines.next()).await {
        let total = bytes.saturating_add(line.bytes.len());
        if total > cap {
            tracing::debug!(cap, "claude: the drain after the exit is full");
            break;
        }
        bytes = total;
        rest.push(line);
    }
    rest
}

/// One line as it came from the pipe.
fn on_line_bytes(shared: &Shared, line: &Line) {
    if line.cut {
        tracing::debug!(
            bytes = line.total,
            limit = MAX_LINE_BYTES,
            "claude: a stdout line is too long; only its start is read"
        );
        // The reader kept only the start of the line. Its type tells if the
        // line can be the `result` (#170).
        let mut state = shared.lock();
        state.last_line = Some(Instant::now());
        if state.closed {
            return;
        }
        let parsed = state.parser.on_lost_line(
            &line.bytes,
            ProtocolError::TooLong {
                bytes: line.total,
                limit: MAX_LINE_BYTES,
            },
        );
        on_parsed(&mut state, parsed);
        return;
    }
    match std::str::from_utf8(&line.bytes) {
        Ok(text) => on_stdout_line(shared, text),
        Err(_) => {
            tracing::debug!(
                bytes = line.bytes.len(),
                "claude: ignored a stdout line that is not UTF-8"
            );
            mark_dropped(shared);
        }
    }
}

/// The driver could not read a stdout line. In a running turn the line can
/// be the `result`, so the timer of a lost line starts.
fn mark_dropped(shared: &Shared) {
    let mut state = shared.lock();
    state.last_line = Some(Instant::now());
    state.line_lost();
}

/// One stdout line: parse it, and act on each result under the state lock.
fn on_stdout_line(shared: &Shared, line: &str) {
    let mut state = shared.lock();
    state.last_line = Some(Instant::now());
    if state.closed {
        return;
    }
    let parsed = state.parser.on_line(line);
    on_parsed(&mut state, parsed);
}

/// Acts on the results of the parser for one line.
fn on_parsed(state: &mut State, parsed: Vec<Parsed>) {
    for parsed in parsed {
        match parsed {
            // No event goes out before `SessionReady` (design 2.2). Only a
            // turn gives events, and a turn before the session is ready is not
            // expected (#195): the start fails, and the process stops.
            Parsed::Event(event) if !state.ready => {
                if matches!(event, DriverEvent::TurnStarted { .. }) {
                    tracing::warn!("claude: the CLI started a turn before the session was ready");
                    state.fatal = Some("The CLI started a turn before the session was ready.");
                    state.request_stop();
                }
            }
            // M4: steered inputs that the CLI dropped. A `command_lifecycle`
            // or `control_response` line gives it, and such a line can come
            // after a lost `result`: it does not disarm the lost-line timer.
            Parsed::Event(DriverEvent::InputsCancelled { inputs }) => {
                state.push_cancelled(inputs);
            }
            Parsed::Event(DriverEvent::TurnCompleted {
                turn_id,
                stop,
                inputs,
            }) => {
                let inputs = inputs
                    .into_iter()
                    .map(|wire| state.end_input(wire))
                    .collect();
                let stop = verdict_of_turn(state, stop);
                // A request of the turn ends with the turn (5.1).
                state.close_requests();
                state.end_turn();
                state.push(DriverEvent::TurnCompleted {
                    turn_id,
                    stop,
                    inputs,
                });
            }
            // The parser started a turn: the turn of a written prompt at its
            // `started` line (issue #201), a turn that the CLI started by
            // itself (#195), or a steered input that runs as a turn of its
            // own (M3). It gets the facts of a new turn. Its `system/init`
            // comes after this event.
            Parsed::Event(DriverEvent::TurnStarted { turn_id }) => {
                state.begin_turn();
                state.push(DriverEvent::TurnStarted { turn_id });
                // Stop turn came before the turn started (design-m3 10.2):
                // the stop goes out now.
                if std::mem::take(&mut state.stop_pending) {
                    state.reader_requests += 1;
                    let request_id = format!("interrupt-at-start-{}", state.reader_requests);
                    state.parser.on_interrupt(&request_id);
                    state.interrupt_sent = true;
                    tracing::debug!("claude: the interrupt that waited for the start is written");
                    state.send_line(control_request(
                        &request_id,
                        ControlBody::Interrupt {
                            cancel_queued: true,
                        },
                    ));
                }
            }
            // M3: the meter of the turn gets the window of the CLI, when the
            // driver has it (`docs/design-m3.md`, section 5.2, "Context").
            Parsed::Event(DriverEvent::Usage {
                context_tokens,
                context_window,
                input,
                output,
            }) => {
                state.line_dropped = false;
                let context_window = context_window.or(state.window);
                state.push(DriverEvent::Usage {
                    context_tokens,
                    context_window,
                    input,
                    output,
                });
            }
            // #458: the meter after a compaction that the CLI did with no
            // turn (the idle compaction of the CLI; `docs/drivers.md`, #6).
            Parsed::Event(event @ DriverEvent::Compacted { .. }) => {
                state.line_dropped = false;
                state.push(event);
                ask_context_after_idle_compaction(state);
            }
            Parsed::Event(event) => {
                // A later event of the turn shows that the lost line was not
                // the `result` (review round 2 of PR #125). A
                // `command_lifecycle` or `control_response` line can come
                // after a lost `result`, and it gives no event.
                state.line_dropped = false;
                // The tool call of a request ended: the request ended too.
                let ended = match &event {
                    DriverEvent::ToolResult { id, .. } => state
                        .requests
                        .iter()
                        .find(|open| open.tool_use_id.as_deref() == Some(id.as_str()))
                        .map(|open| open.id.clone()),
                    _ => None,
                };
                if let Some(request) = ended {
                    state.close_request(&request);
                }
                state.push(event);
            }
            Parsed::Init(info) => check_init(state, &info),
            Parsed::Control(reply)
                if state
                    .window_request
                    .as_ref()
                    .is_some_and(|request| request.id == reply.request_id) =>
            {
                if let Some(request) = state.window_request.take() {
                    on_context_usage(state, reply.outcome, &request);
                    if let Some(done) = request.done {
                        let _ = done.send(());
                    }
                }
            }
            Parsed::Control(reply) => match state.pending.remove(&reply.request_id) {
                Some(waiter) => {
                    let _ = waiter.send(reply.outcome);
                }
                None => tracing::debug!(
                    request_id = %plain_name(&reply.request_id),
                    "claude: a control reply that no call waits for"
                ),
            },
            // M3: a permission request goes to the supervisor
            // (`docs/design-m3.md`, section 5.2). PRD 8.6: a permission
            // request that waits is not a silent turn.
            Parsed::Request(request) if request.subtype == PERMISSION_REQUEST => {
                on_permission_request(state, *request);
            }
            // Each other request keeps the silence warning: the driver
            // answers none, and the user must see the wait.
            Parsed::Request(request) => {
                tracing::warn!(
                    subtype = %request.subtype,
                    "claude: the CLI sent a control request that the driver does not answer"
                );
                if state.parser.running_turn().is_some() {
                    state.line_dropped = false;
                }
            }
            // C4 of #271: at an interrupt, the CLI ends a waiting request
            // with no answer.
            Parsed::CancelRequest(id) => {
                if state.parser.running_turn().is_some() {
                    state.line_dropped = false;
                }
                if state.close_request(&id) && state.requests.is_empty() {
                    state.last_event = Some(Instant::now());
                    state.silence_warned = false;
                }
            }
            // #263, decision 7: deny a request that is too large to read,
            // by its `request_id`, and warn.
            Parsed::OversizeRequest(id) => {
                tracing::warn!("claude: a permission request is too large to read; it is denied");
                if state.parser.running_turn().is_some() {
                    state.line_dropped = false;
                }
                state.deny_by_driver(&id, TOO_LARGE_MESSAGE, true);
            }
            Parsed::CommandDone { compacted } => {
                if let Some(waiter) = state.compact.take() {
                    let _ = waiter.send(compacted);
                }
            }
            Parsed::Invalid(error) => {
                tracing::debug!(%error, "claude: a stdout line has an unknown shape");
            }
            // The parser refused the whole line (#140): it can be the
            // `result` of the running turn.
            Parsed::Lost(error) => {
                tracing::debug!(%error, "claude: a stdout line is lost");
                state.line_lost();
            }
            // A line of events that was too large to read (#170): it is not
            // the `result`, and the turn runs, as a readable event shows.
            Parsed::LostEvents => {
                if state.parser.running_turn().is_some() {
                    state.line_dropped = false;
                    state.last_event = Some(Instant::now());
                    state.silence_warned = false;
                }
            }
            Parsed::Ignore => {}
        }
    }
}

/// A `can_use_tool` request of the CLI (M3; `docs/design-m3.md`, section
/// 5.2). The driver gives the supervisor at most one event for each
/// `request_id`. It denies by itself a request that it cannot give: no
/// running turn, an input that the parse cut, or no readable tool name or
/// input (#263). No log line holds the input.
fn on_permission_request(state: &mut State, request: ControlRequest) {
    if state.parser.running_turn().is_some() {
        state.line_dropped = false;
    }
    if state
        .requests
        .iter()
        .any(|open| open.id == request.request_id)
    {
        tracing::debug!("claude: a permission request came two times; the first one waits");
        return;
    }
    if !state.ready || state.parser.running_turn().is_none() {
        tracing::warn!("claude: a permission request with no running turn is denied");
        state.deny_by_driver(&request.request_id, NO_TURN_MESSAGE, false);
        return;
    }
    if request.input_cut {
        tracing::warn!("claude: a permission request is too large to read; it is denied");
        state.deny_by_driver(&request.request_id, TOO_LARGE_MESSAGE, true);
        return;
    }
    let (Some(tool), Some(input)) = (request.tool_name, request.input) else {
        tracing::warn!("claude: a permission request cannot be read; it is denied");
        state.deny_by_driver(&request.request_id, UNREADABLE_MESSAGE, true);
        return;
    };
    let key = match_key(&tool, &input);
    let shell = shell_request(&tool, &input);
    tracing::debug!(tool = %plain_name(&tool), "claude: a permission request waits");
    state.requests.push(OpenRequest {
        id: request.request_id.clone(),
        input: input.clone(),
        tool_use_id: request.tool_use_id,
    });
    state.push(DriverEvent::PermissionRequest(Box::new(
        PermissionRequest {
            id: PermissionId::from(request.request_id),
            tool,
            input,
            key,
            note: None,
            shell,
        },
    )));
}

/// A turn runs, or the CLI will start one: a written prompt waits for its
/// turn, or a held steer waits (M4). The `result` of that turn gives its
/// `Usage`.
fn turn_comes(state: &State) -> bool {
    state.parser.running_turn().is_some()
        || state.parser.written_prompt().is_some()
        || !state.parser.queued_inputs().is_empty()
}

/// #458: a `Compacted` event with no turn and no step of the driver. Only
/// the idle compaction of the CLI gives it (`docs/drivers.md`, #6: "docs,
/// not tested"). The reader sends one `get_context_usage` request, so that
/// the meter does not keep the value from before the compaction. A
/// compaction in a turn gets the `Usage` of the `result` of the turn, and
/// `compact` sends its own request after its step.
fn ask_context_after_idle_compaction(state: &mut State) {
    if turn_comes(state)
        || state.parser.command_pending()
        || state.compact.is_some()
        || state.stop_requested
        || state.closed
    {
        return;
    }
    state.reader_requests += 1;
    let id = format!("get_context_usage-idle-{}", state.reader_requests);
    tracing::debug!("claude: a compaction with no turn; the context usage is asked");
    // A request that waits gets no reply handler any more: its reply has
    // the state from before the compaction.
    state.replace_context_request(ContextRequest {
        id: id.clone(),
        window: false,
        measure: true,
        done: None,
    });
    state.send_line(control_request(&id, ControlBody::GetContextUsage));
}

/// The reply of `get_context_usage` (C6 of #271, #458). Each request goes
/// through this handler.
///
/// - Only the reply of the window request (`request.window`) gives the
///   window, `maxTokens`. The driver keeps it only when no `set_model` came
///   after the request (`turn_since_due`). A request after a compaction
///   never changes the window or `window_due`: the value of `maxTokens`
///   directly after a compaction is not tested, and before the first reply
///   of the model the CLI gives the model window (#6).
/// - After a compaction (`request.measure`), with no turn, the reply gives a
///   `Usage` with `totalTokens`: the context after the compaction, with the
///   known window. This `Usage` has no spend (`input` and `output` are 0).
///   The store keeps the spend of a turn only from the `Usage` of that
///   turn, and a `Usage` after the end of its turn is not stored.
///
/// The reply holds the setup lists of the session: the parse keeps only
/// `maxTokens` and `totalTokens`, and no log line holds the payload.
fn on_context_usage(state: &mut State, outcome: ControlOutcome, request: &ContextRequest) {
    let payload = match outcome {
        Ok(payload) => payload,
        Err(failure) => {
            tracing::debug!(
                code = failure.code.as_deref().unwrap_or("none"),
                "claude: the get_context_usage request failed"
            );
            return;
        }
    };
    if request.window {
        match payload
            .get("maxTokens")
            .and_then(Value::as_u64)
            .filter(|max| *max > 0)
        {
            Some(max) if state.turn_since_due => state.window = Some(max),
            Some(_) => {
                tracing::debug!("claude: the window reply came after set_model; it is not kept");
            }
            None => tracing::debug!("claude: the get_context_usage reply has no window"),
        }
    }
    if !request.measure {
        return;
    }
    let Some(total) = payload.get("totalTokens").and_then(Value::as_u64) else {
        tracing::debug!("claude: the get_context_usage reply has no token count");
        return;
    };
    if turn_comes(state) {
        tracing::debug!("claude: a turn runs; the Usage of its result measures the compaction");
        return;
    }
    state.push(DriverEvent::Usage {
        context_tokens: total,
        context_window: state.window,
        input: 0,
        output: 0,
    });
}

/// The checks of each `system/init` (PR #91, notes for #66): the session ID,
/// the route signal (M4: of the route of the session) and the MCP servers,
/// with the one list rule of the start
/// check (#140). A failed check ends the turn: the driver sends an `Error`
/// and stops the process, and the turn ends `Failed` ([`verdict_of_turn`]).
/// The restart then runs the full start checks again.
fn check_init(state: &mut State, info: &InitInfo) {
    let problem = if state
        .session_id
        .as_ref()
        .is_some_and(|expected| *expected != info.session_id)
    {
        Some("The CLI reports a session ID that the driver did not open.")
    } else if !info.route_signal(state.route.unwrap_or(Route::Subscription)) {
        // M4: signal 2 of each turn against the route of the session
        // (`docs/design-m4.md`, section 6.3).
        Some(match state.route {
            Some(Route::ApiKey) => "The turn does not run on the API key (`system/init`).",
            _ => "The turn does not run on the subscription login (`system/init`).",
        })
    } else {
        // The one rule of the start check and of this check (#140):
        // `read_mcp_servers` read the list, and `split_mcp_servers` splits it.
        match info.mcp_servers.as_deref() {
            None => Some("The MCP servers of the `system/init` cannot be read."),
            Some(servers) => match split_mcp_servers(servers, SERVER_NAME) {
                (_, others) if !others.is_empty() => {
                    Some("An MCP server other than the bus started.")
                }
                (None, _) => Some(
                    if state
                        .bus_url
                        .as_ref()
                        .is_some_and(|url| url.peer().refused())
                    {
                        INIT_BUS_REFUSED.as_str()
                    } else {
                        INIT_BUS_MISSING
                    },
                ),
                (Some(_), _) => None,
            },
        }
    };
    let Some(problem) = problem else {
        if state.parser.running_turn().is_some() {
            state.init_seen = true;
        }
        return;
    };
    tracing::warn!(
        problem,
        "claude: a turn failed a check; the process is stopped"
    );
    if !state.ready {
        state.fatal = Some(problem);
        state.request_stop();
        return;
    }
    if state.parser.running_turn().is_some() {
        state.turn_error_sent = true;
    }
    state.push(DriverEvent::Error {
        message: problem.to_owned(),
        kind: ErrorKind::Other,
        recoverable: false,
    });
    state.request_stop();
}

/// The stop reason of a turn that the CLI ended (#140). A turn whose checks
/// failed, or that had no readable `system/init` (the CLI sends one at the
/// start of each turn, `docs/drivers.md`, "Start and the session ID"), ends
/// `Failed`, also when its `result` says `Completed`: its checks did not pass,
/// so its deliveries must not count as done. The driver sends the `Error` if
/// none went out, and stops the process, as for each other failed check. The
/// rule does not depend on the order of the lines in the turn: an init that
/// comes after an event still counts.
fn verdict_of_turn(state: &mut State, stop: StopReason) -> StopReason {
    if !state.ready {
        return stop;
    }
    if !state.init_seen && !state.turn_error_sent {
        tracing::warn!("claude: a turn ended with no readable system/init; the process is stopped");
        state.turn_error_sent = true;
        state.push(DriverEvent::Error {
            message: "The turn had no readable `system/init`, so its checks did not run. \
                      The driver stopped the CLI."
                .to_owned(),
            kind: ErrorKind::Other,
            recoverable: false,
        });
        state.request_stop();
    }
    if state.turn_error_sent {
        StopReason::Failed
    } else {
        stop
    }
}

/// A timer of the running turn ended.
fn on_timer(shared: &Shared, limits: &Limits, timer: Timer) {
    let mut state = shared.lock();
    // The timer can be late: check it again under the lock.
    let now = Instant::now();
    match next_timer(&state, limits) {
        Some((at, current)) if current == timer && at <= now => {}
        _ => return,
    }
    match timer {
        Timer::Silence => {
            tracing::warn!(
                limit = %show(limits.silence_warning),
                "claude: the turn gave no event in its time; it continues"
            );
            state.push(DriverEvent::Error {
                message: format!(
                    "The turn gave no event for {}. It is not stopped.",
                    show(limits.silence_warning)
                ),
                kind: ErrorKind::Other,
                recoverable: true,
            });
            // After `push`: the warning is not an event that ends the silence.
            state.silence_warned = true;
        }
        Timer::LostLine => {
            tracing::warn!(
                limit = %show(limits.lost_line),
                "claude: a line of the turn was lost and the CLI is silent; the process is \
                 stopped, and the session resumes"
            );
            state.turn_error_sent = true;
            // `OutputLost`: the supervisor resumes the session and sends the
            // input again with a note (#170).
            state.push(DriverEvent::Error {
                message: format!(
                    "The driver could not read a line of the turn, and the CLI gave no \
                     output for {} after it. The driver stopped the CLI. The session \
                     resumes, and the input comes again.",
                    show(limits.lost_line)
                ),
                kind: ErrorKind::OutputLost,
                recoverable: false,
            });
            state.request_stop();
        }
    }
}

/// The process exited. A running turn ends with `Failed`, then `Exited`
/// follows. A process that never got ready sends no event: `start` or
/// `resume` returns the error.
fn on_exit(shared: &Shared, code: Option<i32>) {
    let mut state = shared.lock();
    state.exited = Some(code);
    // Each call that waits for a control reply gets the exit.
    state.pending.clear();
    state.compact = None;
    state.window_request = None;
    state.writer = None;
    state.stop_pending = false;
    state.stop = None;
    if state.closed || !state.ready {
        return;
    }
    let message = exit_message(&state.stderr, code);
    let kind = if state.stderr.login_needed {
        ErrorKind::LoginNeeded
    } else {
        ErrorKind::Other
    };
    if let Some(turn_id) = state.parser.running_turn().cloned() {
        if !state.turn_error_sent {
            state.push(DriverEvent::Error {
                message,
                kind,
                recoverable: false,
            });
        }
        // The requests of the turn end with the process (5.1).
        state.close_requests();
        // M4: the steered inputs that the CLI cancelled in this turn end
        // before the turn, as at a `result`. A steered input that still
        // waits ends with `Exited`.
        let dropped = state.parser.take_dropped();
        state.push_cancelled(dropped);
        let inputs = state
            .parser
            .running_inputs()
            .to_vec()
            .into_iter()
            .map(|wire| state.end_input(wire))
            .collect();
        state.push(DriverEvent::TurnCompleted {
            turn_id,
            stop: StopReason::Failed,
            inputs,
        });
        state.end_turn();
    } else if code != Some(0) && state.stderr.last_line().is_some() {
        state.push(DriverEvent::Error {
            message,
            kind,
            recoverable: false,
        });
    }
    state.close_requests();
    let exited = state.parser.on_exit(code);
    state.steer_inputs.clear();
    state.push(exited);
}

/// The text of the `Error` of an exit: the last stderr line, or the code.
fn exit_message(stderr: &StderrFacts, code: Option<i32>) -> String {
    let code = code.map_or_else(|| "none".to_owned(), |code| code.to_string());
    match stderr.last_line() {
        Some(line) => truncate(
            &format!("The CLI exited (code {code}): {line}"),
            MAX_ERROR_BYTES,
        ),
        None => format!("The CLI exited (code {code})."),
    }
}

// ---------------------------------------------------------------------------
// Bounded line reader
// ---------------------------------------------------------------------------

/// One line, without its line end.
struct Line {
    /// At most the limit of the reader.
    bytes: Vec<u8>,
    /// The line was longer than the limit. `bytes` holds only its start, at
    /// most [`LOST_LINE_PREFIX_BYTES`] (#170).
    cut: bool,
    /// The length of the whole line.
    total: usize,
}

/// Reads lines and keeps at most `max` bytes of each line. Of a line longer
/// than `max` it keeps only the start ([`LOST_LINE_PREFIX_BYTES`]), reads
/// the rest to the line end, and drops it (#170). `next` is cancel safe: its
/// only await is `fill_buf`, and the bytes of a line that is not complete
/// stay in the reader.
struct LineReader<R> {
    inner: BufReader<R>,
    max: usize,
    buf: Vec<u8>,
    total: usize,
}

impl<R: AsyncRead + Unpin> LineReader<R> {
    fn new(inner: R, max: usize) -> Self {
        Self {
            inner: BufReader::with_capacity(64 * 1024, inner),
            max,
            buf: Vec::new(),
            total: 0,
        }
    }

    async fn next(&mut self) -> io::Result<Option<Line>> {
        loop {
            let chunk = self.inner.fill_buf().await?;
            if chunk.is_empty() {
                if self.total == 0 {
                    return Ok(None);
                }
                return Ok(Some(self.take()));
            }
            let (part, used, end) = match chunk.iter().position(|byte| *byte == b'\n') {
                Some(at) => (&chunk[..at], at + 1, true),
                None => (chunk, chunk.len(), false),
            };
            // A line over the limit keeps no more bytes.
            let room = if self.total > self.max {
                0
            } else {
                self.max.saturating_sub(self.buf.len())
            };
            self.buf.extend_from_slice(&part[..part.len().min(room)]);
            self.total = self.total.saturating_add(part.len());
            if self.total > self.max && self.buf.len() > LOST_LINE_PREFIX_BYTES {
                self.buf.truncate(LOST_LINE_PREFIX_BYTES);
                self.buf.shrink_to_fit();
            }
            self.inner.consume(used);
            if end {
                return Ok(Some(self.take()));
            }
        }
    }

    fn take(&mut self) -> Line {
        let total = std::mem::take(&mut self.total);
        let mut bytes = std::mem::take(&mut self.buf);
        if bytes.last() == Some(&b'\r') && total == bytes.len() {
            bytes.pop();
        }
        Line {
            cut: total > self.max,
            bytes,
            total,
        }
    }
}

// ---------------------------------------------------------------------------
// The driver
// ---------------------------------------------------------------------------

/// The driver of one Claude Code member.
pub struct ClaudeDriver {
    member: MemberId,
    executable: PathBuf,
    env: Arc<AgentEnv>,
    spawner: Arc<dyn ProcessSpawner>,
    scratch_dir: PathBuf,
    events: mpsc::Sender<DriverEvent>,
    limits: Limits,
    session: Option<Session>,
    /// The model list of the `initialize` reply of the session.
    models: Option<Result<Vec<ModelInfo>, String>>,
    /// `start` or `resume` was called.
    opened: bool,
    /// The old launch directories of the member are removed.
    scratch_cleared: bool,
    /// `shutdown` ran, or `start` or `resume` failed.
    closed: bool,
    /// A call runs. Still `true` at the next call: its future was dropped.
    in_call: bool,
    /// The future of a call was dropped. Only `shutdown` is valid now.
    abandoned: bool,
    /// M3: the permission preset of the process (`set_permission_preset`).
    preset: PermissionPreset,
    /// M3: the model and the effort of the process (`set_model`). `None`:
    /// the default of the CLI.
    model: Option<String>,
    effort: Option<Effort>,
    /// A `set_model` failed after it sent a request: `model` and `effort`
    /// can differ from the process. Each later `set_model` then gives
    /// `RestartNeeded`.
    settings_unsure: bool,
    /// M4: the fallback model list of the catalog (`docs/design-m4.md`,
    /// section 5.2). The driver uses it only when the `initialize` reply has
    /// no model list that the parser can read.
    fallback_models: Vec<ModelInfo>,
    /// M4: the route that `ProviderService::ready` chose
    /// (`DriverContext.route`). The start check and the check of each turn
    /// compare the route of the CLI with it (`docs/design-m4.md`, 6.4).
    route: Route,
}

impl std::fmt::Debug for ClaudeDriver {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("ClaudeDriver")
            .field("member", &self.member)
            .field("opened", &self.opened)
            .field("closed", &self.closed)
            .field("fallback_models", &self.fallback_models.len())
            .field("route", &self.route)
            .finish_non_exhaustive()
    }
}

impl ClaudeDriver {
    /// The driver of one member. It starts no process. `fallback_models`
    /// comes from the catalog entry of the factory (`docs/design-m4.md`,
    /// section 5.2).
    pub fn new(ctx: DriverContext, limits: Limits, fallback_models: Vec<ModelInfo>) -> Self {
        Self {
            member: ctx.member,
            executable: ctx.executable,
            env: ctx.env,
            spawner: ctx.spawner,
            scratch_dir: ctx.scratch_dir,
            events: ctx.events,
            limits,
            session: None,
            models: None,
            opened: false,
            scratch_cleared: false,
            closed: false,
            in_call: false,
            abandoned: false,
            preset: PermissionPreset::FullAuto,
            model: None,
            effort: None,
            settings_unsure: false,
            fallback_models,
            route: ctx.route,
        }
    }

    /// Each call but `shutdown` starts with this. After a dropped call future
    /// only `shutdown` is valid (`docs/design.md`, section 2.2).
    fn enter(&mut self) -> DriverResult<()> {
        if self.in_call {
            self.abandoned = true;
        }
        if self.abandoned {
            return Err(DriverError::Protocol(
                "an earlier call was dropped; only shutdown is valid".to_owned(),
            ));
        }
        self.in_call = true;
        Ok(())
    }

    fn leave(&mut self) {
        self.in_call = false;
    }

    /// The start of a side call: `interrupt` and `answer_permission`
    /// (design-m3 5.1). The actor gives them a short limit
    /// (`SIDE_CALL_LIMIT`) and can drop their future at it. They put their
    /// line in the write queue with no await, so a drop loses no line, and
    /// they do not mark a running call: a dropped side call does not make
    /// the driver refuse later calls. A dropped main call still does.
    fn enter_side(&mut self) -> DriverResult<()> {
        if self.in_call {
            self.abandoned = true;
        }
        if self.abandoned {
            return Err(DriverError::Protocol(
                "an earlier call was dropped; only shutdown is valid".to_owned(),
            ));
        }
        Ok(())
    }

    /// `NoSession` after `shutdown` or a failed start, `Exited` after the
    /// exit of the process.
    fn check_alive(&self) -> DriverResult<()> {
        if self.closed {
            return Err(DriverError::NoSession);
        }
        if let Some(session) = &self.session
            && let Some(code) = session.shared.lock().exited
        {
            return Err(DriverError::Exited { code });
        }
        Ok(())
    }

    /// Removes the old launch directories of the member one time, before the
    /// first process of this driver.
    fn clear_scratch(&mut self) {
        if !self.scratch_cleared {
            self.scratch_cleared = true;
            remove_old_launch_dirs(&self.scratch_dir);
        }
    }

    /// `start` and `resume`: the process, then the checks of PRD 6.1, then
    /// `SessionReady`. A failure stops the process and closes the driver.
    async fn open(&mut self, cfg: &LaunchConfig, session: SessionArg<'_>) -> DriverResult<()> {
        if self.opened {
            return Err(DriverError::Protocol(
                "the driver opened a session already; make a new driver".to_owned(),
            ));
        }
        self.check_alive()?;
        self.opened = true;
        self.preset = cfg.permission_preset;
        self.model = cfg.model.clone();
        self.effort = cfg.effort;
        let deadline = Instant::now() + self.limits.open;
        let mut result = self.open_checked(cfg, session, deadline, true).await;
        // #490: this CLI refuses `--thinking-display`. One new start with no
        // option: the agent runs, and its thinking has no text.
        if result.is_err()
            && let Some(refused) = self.session.take_if(|session| session.refused_thinking())
        {
            tracing::info!(
                member = %self.member,
                "claude: this CLI does not know --thinking-display; the agent starts with no \
                 thinking summary"
            );
            refused.shutdown(&self.limits).await;
            result = self.open_checked(cfg, session, deadline, false).await;
        }
        if let Err(error) = &result {
            // Issue #471: the folder, with the home as `~`, and the kind of
            // the error. The text of the error can hold the text of the CLI
            // (`docs/drivers.md`, "Never log"), so only debug gets it.
            let folder = crate::logging::shown_path(&cfg.cwd);
            tracing::warn!(
                member = %self.member,
                %folder,
                kind = %error.variant_name(),
                "claude: the start failed"
            );
            tracing::debug!(member = %self.member, %folder, %error, "claude: the start failed");
            self.closed = true;
            if let Some(session) = self.session.take() {
                session.shutdown(&self.limits).await;
            }
        }
        result
    }

    async fn open_checked(
        &mut self,
        cfg: &LaunchConfig,
        session: SessionArg<'_>,
        deadline: Instant,
        thinking_display: bool,
    ) -> DriverResult<()> {
        let (id, resume) = match session {
            SessionArg::New(id) => (id.clone(), None),
            SessionArg::Resume(id) => (id.clone(), Some(id.clone())),
        };
        self.clear_scratch();
        let dir = self
            .scratch_dir
            .join(format!("{LAUNCH_DIR_PREFIX}{}", new_v4()?));
        let files = LaunchFiles {
            mcp_config: dir.join(launch::MCP_CONFIG_FILE),
            instructions: dir.join(launch::INSTRUCTIONS_FILE),
        };
        // Each check of the configuration before the files and the process.
        let mut built = launch::launch(cfg, session, &files)?;
        if thinking_display {
            built = built.with_thinking_display();
        }
        // #431, R3: loopback goes around a proxy.
        let Launch { args, extra_env } = built.with_loopback_no_proxy(&self.env);
        launch::write_launch_files(&dir, cfg).map_err(|error| {
            remove_launch_dir(&dir);
            DriverError::Process(ProcessError::Io(error))
        })?;
        let plan = SpawnPlan {
            args,
            extra_env,
            cwd: cfg.cwd.clone(),
            launch_dir: Some(LaunchDir(dir)),
            session_id: Some(id.clone()),
            bus_url: Some(cfg.bus_url.clone()),
        };
        // The session is stored before the first await of a check, so that
        // `shutdown` after a dropped call stops the process.
        self.session = Some(Session::spawn(self, plan).await?);
        let limits = self.limits.clone();
        let Some(session) = self.session.as_mut() else {
            return Err(DriverError::NoSession);
        };

        // 1. `initialize`: the route and the model list.
        let reply = session
            .control(
                ControlBody::Initialize,
                "initialize",
                &limits,
                Some(deadline),
                resume.as_ref(),
            )
            .await?;
        let route = check_route(&reply, self.route)?;
        let models = models_from_initialize(&reply).map_err(|error| error.to_string());
        check_model(&usable_models(&models, &self.fallback_models), cfg)?;
        self.models = Some(models);

        // 2. `mcp_status`: the bus is connected, and no other server runs.
        // #431: a failed bus check names the cause when the bus refused a
        // request of this CLI.
        check_bus(session, &limits, deadline, resume.as_ref())
            .await
            .map_err(|error| peer_cause(error, cfg.bus_url.peer()))?;
        // #431: the start check passed, before `SessionReady` and so before
        // the first turn of this process: only the process that connected
        // (or the leader) passes the bus from now.
        if let Some(peer) = &session.peer {
            peer.seal();
        }

        // 3. `SessionReady`, one time.
        let target = {
            let mut state = session.shared.lock();
            if state.closed {
                return Err(DriverError::NoSession);
            }
            if state.exited.is_some() {
                drop(state);
                return Err(session.exit_error(resume.as_ref()));
            }
            state.ready = true;
            state.push(DriverEvent::SessionReady {
                session_id: id.clone(),
                route,
            })
        };
        session.shared.flush_to(target).await;
        tracing::info!(member = %self.member, session = %id, "claude: the session is ready");
        Ok(())
    }

    /// The model list with no session: a short process that gets only the
    /// `initialize` request. It opens no session and spends no turn. The
    /// outer error: no reply; the inner error: a reply whose model list the
    /// parser cannot read (M4: the fallback list then applies).
    async fn probe_models(&mut self) -> DriverResult<Result<Vec<ModelInfo>, String>> {
        let args = [
            "-p",
            "--input-format",
            "stream-json",
            "--output-format",
            "stream-json",
            "--verbose",
            "--strict-mcp-config",
        ]
        .into_iter()
        .map(OsString::from)
        .collect();
        let plan = SpawnPlan {
            args,
            extra_env: vec![(launch::TOOL_SEARCH_VAR.to_owned(), "false".to_owned())],
            cwd: self.scratch_dir.clone(),
            launch_dir: None,
            session_id: None,
            bus_url: None,
        };
        let limits = self.limits.clone();
        let deadline = Instant::now() + limits.open;
        // Kept in `self.session` while it runs, so that `shutdown` after a
        // dropped call stops it.
        self.session = Some(Session::spawn(self, plan).await?);
        let result = match self.session.as_mut() {
            Some(session) => session
                .control(
                    ControlBody::Initialize,
                    "initialize",
                    &limits,
                    Some(deadline),
                    None,
                )
                .await
                .map(|reply| models_from_initialize(&reply).map_err(|error| error.to_string())),
            None => Err(DriverError::NoSession),
        };
        if let Some(session) = self.session.take() {
            session.shutdown(&limits).await;
        }
        result
    }

    /// The session of a call of M3 that needs an idle process: no turn runs,
    /// no steered input is held (M4), and no prompt waits for its turn (`docs/design-m3.md`, section 5.1:
    /// `set_model` and `set_permission_preset` are called only while no turn
    /// runs).
    fn idle_session(&mut self) -> DriverResult<&mut Session> {
        self.check_alive()?;
        let Some(session) = self.session.as_mut() else {
            return Err(DriverError::NoSession);
        };
        {
            let state = session.shared.lock();
            if !state.ready || state.closed {
                return Err(DriverError::NoSession);
            }
            if state.stop_requested {
                return Err(DriverError::Exited { code: None });
            }
            // M4: a held steer is the next turn of the CLI (design-m4 7.3).
            if state.parser.running_turn().is_some()
                || state.parser.written_prompt().is_some()
                || !state.parser.queued_inputs().is_empty()
            {
                return Err(DriverError::TurnRunning);
            }
        }
        Ok(session)
    }

    /// The scan of the transcript files (`sessions.rs`) on a blocking thread.
    /// It needs no process.
    async fn scan<T: Send + 'static>(
        &mut self,
        scan: impl FnOnce(&Path) -> DriverResult<T> + Send + 'static,
    ) -> DriverResult<T> {
        if self.closed {
            return Err(DriverError::NoSession);
        }
        let Some(projects) = sessions::projects_dir(&self.env) else {
            return Err(DriverError::Protocol(
                "the agent environment has no HOME and no CLAUDE_CONFIG_DIR".to_owned(),
            ));
        };
        tokio::task::spawn_blocking(move || scan(&projects))
            .await
            .map_err(|error| DriverError::Protocol(format!("the session scan failed: {error}")))?
    }

    /// `interrupt`: the control request with `cancel_queued: true` (#5). It
    /// returns after the write, and does not wait for the reply: the
    /// `TurnCompleted { Interrupted }` of the turn is the result (5.1). With
    /// no running turn it sends nothing, with one exception (M4,
    /// `docs/design-m4.md`, section 7.6, rows 18 and 21): a held steer waits
    /// for its turn. Then the request goes out, so that the CLI drops the
    /// steer (`InputsCancelled`) or stops its turn if that turn started.
    ///
    /// The reply lists the steered inputs that the CLI dropped: the parser
    /// ends each one (`StreamParser::on_interrupt`).
    async fn interrupt_checked(&mut self) -> DriverResult<()> {
        self.check_alive()?;
        let limits = self.limits.clone();
        let Some(session) = self.session.as_mut() else {
            return Err(DriverError::NoSession);
        };
        session.next_request += 1;
        let request_id = format!("interrupt-{}", session.next_request);
        let session = &*session;
        let written = {
            let mut state = session.shared.lock();
            if !state.ready || state.closed {
                return Err(DriverError::NoSession);
            }
            if state.parser.running_turn().is_none() {
                if state.parser.written_prompt().is_some() {
                    // The prompt is written and its turn did not start
                    // (#201): the reader sends the stop at the start.
                    state.stop_pending = true;
                    tracing::debug!(member = %self.member, "claude: the interrupt waits for the start of the turn");
                    return Ok(());
                }
                if state.parser.queued_inputs().is_empty() {
                    tracing::debug!(member = %self.member, "claude: an interrupt with no running turn sends nothing");
                    return Ok(());
                }
                tracing::debug!(member = %self.member, "claude: an interrupt for a held steer is written");
            }
            state.parser.on_interrupt(&request_id);
            state.interrupt_sent = true;
            session.queue_line(control_request(
                &request_id,
                ControlBody::Interrupt {
                    cancel_queued: true,
                },
            ))
        };
        session.wait_written(written, limits.write).await?;
        tracing::debug!(member = %self.member, "claude: the interrupt is written");
        Ok(())
    }

    /// `answer_permission`: one answer line for an open request. An `id`
    /// that is not open (closed, or answered) writes nothing (5.1).
    async fn answer_checked(&mut self, id: &PermissionId, decision: &Decision) -> DriverResult<()> {
        self.check_alive()?;
        let limits = self.limits.clone();
        let Some(session) = self.session.as_ref() else {
            return Err(DriverError::NoSession);
        };
        let line = {
            let mut state = session.shared.lock();
            if state.closed {
                return Err(DriverError::NoSession);
            }
            let Some(position) = state
                .requests
                .iter()
                .position(|open| open.id == id.as_str())
            else {
                tracing::debug!(member = %self.member, "claude: an answer to a request that is not open writes nothing");
                return Ok(());
            };
            // Out of the list before the write: a repeat after a time limit
            // writes nothing (5.1). A failed write asks the process to stop,
            // and the exit ends the turn.
            let open = state.requests.remove(position);
            if matches!(decision, Decision::DenyAndStop) {
                // The answer stops the turn (design-m3 10.2): no steer goes
                // into it any more (M4).
                state.interrupt_sent = true;
            }
            if state.requests.is_empty() {
                // The wait for the human does not count as silence.
                state.last_event = Some(Instant::now());
                state.silence_warned = false;
            }
            // The request leaves the list in the same step that queues its
            // answer: a drop of this call can lose neither (5.1).
            session.queue_line(control_success(
                &open.id,
                &answer_payload(decision, &open.input),
            ))
        };
        session.wait_written(line, limits.write).await?;
        tracing::debug!(member = %self.member, ?decision, "claude: the answer is written");
        Ok(())
    }

    /// `compact`: the user message `/compact <keep>` while the process is
    /// idle (#6). Success only with `compact_result: "success"` or
    /// `system/compact_boundary` before the `result` of the step. The
    /// `Compacted { Requested }` event goes out before the return. #458:
    /// after a good step, one `get_context_usage` request, and its `Usage`
    /// goes out after the `Compacted` event and before the return
    /// ([`Session::measure_compaction`]).
    async fn compact_checked(&mut self, keep: Option<String>) -> DriverResult<()> {
        let limits = self.limits.clone();
        // The keep text is one line: a line break in a slash command is not
        // tested.
        let keep = keep
            .map(|text| text.split_whitespace().collect::<Vec<_>>().join(" "))
            .filter(|text| !text.is_empty());
        let text = match keep {
            Some(keep) => format!("/compact {keep}"),
            None => "/compact".to_owned(),
        };
        let wire = InputId::from(new_v4()?);
        let line = user_message(&wire, &text);
        let member = self.member.clone();
        let session = self.idle_session()?;
        let (done, outcome) = oneshot::channel();
        {
            let mut state = session.shared.lock();
            state.parser.on_command();
            state.compact = Some(done);
        }
        if let Err(error) = session.write_line(line, limits.write).await {
            session.shared.lock().compact = None;
            return Err(match error {
                DriverError::Process(_) | DriverError::Exited { .. } => {
                    session.exit_of_broken_stdin(&limits).await
                }
                other => other,
            });
        }
        tracing::debug!(member = %member, "claude: the compact command is written");
        let result = match tokio::time::timeout(limits.compact, outcome).await {
            Ok(Ok(true)) => {
                session.measure_compaction(&limits, &member).await;
                Ok(())
            }
            Ok(Ok(false)) => Err(DriverError::Protocol(
                "the CLI did not compact the session".to_owned(),
            )),
            Ok(Err(_)) => {
                if session.shared.lock().closed {
                    Err(DriverError::NoSession)
                } else {
                    Err(session.exit_error(None))
                }
            }
            Err(_) => {
                let mut state = session.shared.lock();
                state.compact = None;
                state.parser.end_compaction();
                tracing::warn!(
                    limit = %show(limits.compact),
                    "claude: the compaction did not end in time"
                );
                Err(DriverError::Timeout(limits.compact))
            }
        };
        // The `Compacted` event of the step goes out before the return.
        session.shared.flush().await;
        result
    }

    /// `set_model` (#5): `set_model` and `apply_flag_settings`, then
    /// `get_settings` confirms the effort. `None` is the default of the CLI:
    /// only a new process with no flag has it (`RestartNeeded`).
    async fn set_model_checked(
        &mut self,
        model: Option<&str>,
        effort: Option<Effort>,
    ) -> DriverResult<()> {
        let limits = self.limits.clone();
        // An earlier change failed after the driver sent a request: the
        // driver does not know the model and the effort of the process any
        // more. A new process gets the full launch settings.
        if self.settings_unsure {
            self.idle_session()?;
            return Err(DriverError::RestartNeeded(
                "an earlier change of the model failed; the settings of the process are not known",
            ));
        }
        if (model.is_none() && self.model.is_some()) || (effort.is_none() && self.effort.is_some())
        {
            self.idle_session()?;
            return Err(DriverError::RestartNeeded(
                "the default model or effort of the CLI needs a new process",
            ));
        }
        let models = self
            .models
            .clone()
            .unwrap_or_else(|| Err("no model list".to_owned()));
        check_model_values(
            &usable_models(&models, &self.fallback_models),
            model,
            effort,
        )?;
        let model_changed = model.is_some() && model != self.model.as_deref();
        let effort_changed = effort.is_some() && (effort != self.effort || model_changed);
        self.idle_session()?;
        // Cleared only when each step succeeds (review round 1 of PR #291,
        // P2-2): the CLI can have the new model and the old effort.
        self.settings_unsure = model_changed || effort_changed;
        let session = self.idle_session()?;
        if let Some(model) = model.filter(|_| model_changed) {
            let reply = session
                .control(
                    ControlBody::SetModel {
                        model: model.to_owned(),
                    },
                    "set_model",
                    &limits,
                    None,
                    None,
                )
                .await?;
            if reply.get("model").and_then(Value::as_str).is_none() {
                return Err(DriverError::Protocol(
                    "the set_model reply has no model".to_owned(),
                ));
            }
        }
        if let Some(effort) = effort.filter(|_| effort_changed) {
            session
                .control(
                    ControlBody::SetEffort { effort },
                    "apply_flag_settings",
                    &limits,
                    None,
                    None,
                )
                .await?;
            // `apply_flag_settings` answers `success` also for a value that
            // it does not apply (#5). The reply of `get_settings` holds the
            // settings files of the user: the parse keeps only `applied`.
            let settings = session
                .control(
                    ControlBody::GetSettings,
                    "get_settings",
                    &limits,
                    None,
                    None,
                )
                .await?;
            let applied = settings
                .get("applied")
                .and_then(|applied| applied.get("effort"))
                .and_then(Value::as_str);
            if applied != Some(effort.as_str()) {
                return Err(DriverError::Protocol(
                    "the CLI did not apply the effort".to_owned(),
                ));
            }
        }
        if model_changed || effort_changed {
            let mut state = session.shared.lock();
            // The window of the new model comes after its first turn. The
            // meter keeps the old value until then (5.2).
            state.window_due = true;
            state.turn_since_due = false;
        }
        self.settings_unsure = false;
        if model_changed {
            self.model = model.map(str::to_owned);
        }
        if effort_changed {
            self.effort = effort;
        }
        tracing::info!(member = %self.member, model_changed, effort_changed, "claude: the model settings are changed");
        Ok(())
    }

    /// `set_permission_preset` (#7): `set_permission_mode` between Ask and
    /// Edit in worktree. A change to or from Full auto needs a launch flag
    /// (`RestartNeeded`).
    async fn set_preset_checked(&mut self, preset: PermissionPreset) -> DriverResult<()> {
        let limits = self.limits.clone();
        let current = self.preset;
        let session = self.idle_session()?;
        if preset == current {
            return Ok(());
        }
        if preset == PermissionPreset::FullAuto || current == PermissionPreset::FullAuto {
            return Err(DriverError::RestartNeeded(
                "a change to or from Full auto needs a new process",
            ));
        }
        let mode = permission_mode(preset);
        let reply = session
            .control(
                ControlBody::SetPermissionMode { mode },
                "set_permission_mode",
                &limits,
                None,
                None,
            )
            .await?;
        if reply.get("mode").and_then(Value::as_str) != Some(mode) {
            return Err(DriverError::Protocol(
                "the CLI did not apply the permission mode".to_owned(),
            ));
        }
        self.preset = preset;
        tracing::info!(member = %self.member, preset = preset.as_str(), "claude: the permission preset is changed");
        Ok(())
    }

    /// `steer` (`docs/design-m4.md`, sections 7.2 and 7.3): a further user
    /// line with a `uuid` (never `priority`) while a delivery turn runs. The
    /// CLI gives it to the running turn at the next tool boundary, or runs it
    /// as the next turn. The parser records the input before the write, and
    /// the line goes into the write queue in the same step, so a dropped call
    /// loses neither. The call returns after the write, with no wait for the
    /// CLI. The parser ends the input one time (`StreamParser::on_steer`).
    ///
    /// `NotSteerable`, with nothing written, when no turn can take the input:
    /// no running turn (also a held steer that waits for its turn), a slash
    /// command step of the driver, a turn that the CLI started by itself
    /// (#195; not tested, design-m4 7.2), or a turn that is ending (an
    /// interrupt or a `DenyAndStop` answer is written, a check of the turn
    /// failed, a line of the turn is lost, or the process is going away).
    ///
    /// No log line holds the text.
    async fn steer_checked(&mut self, input: TurnInput) -> DriverResult<()> {
        self.check_alive()?;
        let limits = self.limits.clone();
        let Some(session) = self.session.as_ref() else {
            return Err(DriverError::NoSession);
        };
        // The CLI runs an input that starts with `/` as a slash command, and
        // no turn takes it: the designed refusal of a steer that reaches no
        // turn (design-m4 7.6, row 11). The text of the supervisor starts
        // with `[marker`, so this does not occur.
        if input.text.trim_start().starts_with('/') {
            tracing::debug!(member = %self.member, "claude: a steered input that starts with `/` is refused");
            return Err(DriverError::NotSteerable(
                "the text starts with `/`, which the CLI runs as a slash command",
            ));
        }
        let wire = InputId::from(new_v4()?);
        let line = user_message(&wire, &input.text);
        let written = {
            let mut state = session.shared.lock();
            if !state.ready || state.closed {
                return Err(DriverError::NoSession);
            }
            if let Some(code) = state.exited {
                return Err(DriverError::Exited { code });
            }
            if let Some(info) = *session.exit.borrow() {
                return Err(DriverError::Exited { code: info.code });
            }
            let refusal = if state.parser.command_pending() {
                Some("a step of the driver runs")
            } else if state.parser.running_turn().is_none() {
                Some("no turn runs")
            } else if state.parser.running_turn_by_cli() {
                Some("the CLI started the turn by itself")
            } else if state.stop_requested
                || state.interrupt_sent
                || state.turn_error_sent
                || state.line_dropped
            {
                Some("the turn is ending")
            } else {
                None
            };
            if let Some(reason) = refusal {
                tracing::debug!(member = %self.member, reason, "claude: a steer is refused");
                return Err(DriverError::NotSteerable(reason));
            }
            state.parser.on_steer(&wire)?;
            state.steer_inputs.insert(wire, input.id);
            session.queue_line(line)
        };
        match session.wait_written(written, limits.write).await {
            Ok(()) => {}
            // The stdin pipe broke: the driver asked the process to stop, and
            // its exit ends the input (design-m4 7.6, row 13).
            Err(DriverError::Process(_)) => return Err(DriverError::Exited { code: None }),
            Err(error) => return Err(error),
        }
        tracing::debug!(member = %self.member, "claude: a steered input is written");
        Ok(())
    }

    async fn prompt_checked(&mut self, input: TurnInput) -> DriverResult<TurnId> {
        self.check_alive()?;
        let Some(session) = self.session.as_ref() else {
            return Err(DriverError::NoSession);
        };
        // The CLI runs an input that starts with `/` as a slash command, and
        // the turn then fails (PR #91).
        if input.text.trim_start().starts_with('/') {
            return Err(DriverError::Protocol(
                "a turn input must not start with `/`: the CLI runs it as a slash command"
                    .to_owned(),
            ));
        }
        // The `uuid` of the message is a UUIDv4, as in each spike.
        let wire = InputId::from(new_v4()?);
        let line = user_message(&wire, &input.text);
        let window_id = format!("get_context_usage-{}", new_v4()?);
        let mut window_line = None;
        let started = {
            let mut state = session.shared.lock();
            if !state.ready || state.closed {
                return Err(DriverError::NoSession);
            }
            if let Some(code) = state.exited {
                return Err(DriverError::Exited { code });
            }
            // The driver asked the process to stop, so the process is going
            // away and no CLI gets this input. `Exited` with no `TurnStarted`
            // lets the supervisor return the input with no attempt counted
            // (design 2.2, #150, #153).
            if state.stop_requested {
                tracing::debug!(member = %self.member, "claude: a prompt after a stop request is refused");
                return Err(DriverError::Exited { code: None });
            }
            // The process exited, and the reader has not yet ended the
            // session (it reads what stays in stdout for at most
            // `exit_drain`). No CLI can get the input.
            if let Some(info) = *session.exit.borrow() {
                tracing::debug!(member = %self.member, "claude: a prompt after the exit is refused");
                return Err(DriverError::Exited { code: info.code });
            }
            // The turn does not start here: the parser gives its
            // `TurnStarted` at the `command_lifecycle` `started` line of
            // `wire` (issue #201). The CLI can start a turn of its own in the
            // moment of this write; that turn is then a turn of the CLI, and
            // the prompt waits.
            match state.parser.on_prompt(&wire) {
                Ok(turn_id) => {
                    state.note_prompt(input.id.clone(), wire);
                    // M3: the window, at most one time after a turn (C6 of
                    // #271): after the first turn of the process, and after
                    // the first turn after `set_model`. The reply comes
                    // while this turn runs, and the `Usage` of a later
                    // turn has the window.
                    // A request after a compaction that waits gives nothing
                    // in this turn (`note_prompt` cleared its `measure`):
                    // this request replaces it, and its reply gives the
                    // window (#458).
                    if state.window_due
                        && state.turn_since_due
                        && state
                            .window_request
                            .as_ref()
                            .is_none_or(|request| !request.window)
                    {
                        state.window_due = false;
                        state.window_request = Some(ContextRequest {
                            id: window_id.clone(),
                            window: true,
                            measure: false,
                            done: None,
                        });
                        window_line =
                            Some(control_request(&window_id, ControlBody::GetContextUsage));
                    }
                    Ok(turn_id)
                }
                Err(error) => Err(error),
            }
        };
        let turn_id = match started {
            Ok(turn_id) => turn_id,
            Err(error) => {
                // A turn runs that the CLI started by itself (#195). Its
                // `TurnStarted` is in the outbox: send it before the refusal,
                // so that the supervisor reads that turn first (design 2.2).
                tracing::debug!(member = %self.member, "claude: a prompt while a turn of the CLI runs is refused");
                session.shared.flush().await;
                return Err(error);
            }
        };
        // The reader arms the silence timer of the written prompt.
        session.shared.turn_started.notify_one();
        let mut written = Ok(());
        if let Some(window_line) = window_line {
            written = session.write_line(window_line, self.limits.write).await;
        }
        if written.is_ok() {
            written = session.write_line(line, self.limits.write).await;
        }
        if let Err(error) = written {
            return Err(match error {
                // The stdin pipe broke: the process is dying, or it closed
                // its stdin and the driver asked it to stop. The CLI did not
                // get a whole line. Wait for the exit as `control` does, and
                // return `Exited`, so that the member restarts (#153).
                DriverError::Process(_) | DriverError::Exited { .. } => {
                    session.exit_of_broken_stdin(&self.limits).await
                }
                other => other,
            });
        }
        tracing::debug!(member = %self.member, turn = %turn_id, "claude: the turn input is written");
        Ok(turn_id)
    }
}

/// The route from `account` of the `initialize` reply (PRD 5 (d)), checked
/// against `expected`, the route of `DriverContext` (`docs/design-m4.md`,
/// section 6.4). No credential on the subscription route is a login that the
/// user must make; on the API-key route the key did not reach the CLI, a
/// failed route check.
fn check_route(reply: &Value, expected: Route) -> DriverResult<Route> {
    match route_from_account(reply.get("account").unwrap_or(&Value::Null), expected) {
        Ok(route) => Ok(route),
        Err(RouteProblem::NoCredential) if expected == Route::Subscription => {
            Err(DriverError::LoginNeeded(LOGIN_MESSAGE.to_owned()))
        }
        Err(problem) => Err(DriverError::StartCheck {
            check: StartCheck::Route,
            message: problem.to_string(),
        }),
    }
}

/// The model list that the driver uses: the list of the `initialize` reply,
/// or, when the parser cannot read it, the fallback list of the catalog
/// (`docs/design-m4.md`, section 5.2). With no fallback list the error stays:
/// the list fails closed, as in M1 to M3.
fn usable_models(
    models: &Result<Vec<ModelInfo>, String>,
    fallback: &[ModelInfo],
) -> Result<Vec<ModelInfo>, String> {
    match models {
        Ok(models) => Ok(models.clone()),
        Err(_) if !fallback.is_empty() => Ok(fallback.to_vec()),
        Err(error) => Err(error.clone()),
    }
}

/// The result of `list_models` for the list of an `initialize` reply:
/// `from_fallback: true` when the fallback list of the catalog replaces a
/// list that the parser cannot read. The log says so; it holds no model
/// value and no text of the reply.
fn model_list(
    models: Result<Vec<ModelInfo>, String>,
    fallback: &[ModelInfo],
    member: &MemberId,
) -> DriverResult<ModelList> {
    match models {
        Ok(models) => Ok(ModelList {
            models,
            from_fallback: false,
        }),
        Err(error) if !fallback.is_empty() => {
            tracing::debug!(%error, "claude: the model list of the initialize reply");
            tracing::info!(
                %member,
                count = fallback.len(),
                "claude: the model list of the CLI cannot be read; the fallback list of the \
                 catalog is in use"
            );
            Ok(ModelList {
                models: fallback.to_vec(),
                from_fallback: true,
            })
        }
        Err(error) => Err(DriverError::Protocol(format!(
            "the model list of the CLI cannot be read: {error}"
        ))),
    }
}

/// The model and the effort of the launch must be values of the model list
/// (PRD 6.3, design 2.2). With no model, the effort must be a level of the
/// default row.
fn check_model(models: &Result<Vec<ModelInfo>, String>, cfg: &LaunchConfig) -> DriverResult<()> {
    check_model_values(models, cfg.model.as_deref(), cfg.effort)
}

/// [`check_model`] for a model and an effort: the rule of the launch, also
/// for `set_model` (M3).
fn check_model_values(
    models: &Result<Vec<ModelInfo>, String>,
    model: Option<&str>,
    effort: Option<Effort>,
) -> DriverResult<()> {
    if model.is_none() && effort.is_none() {
        return Ok(());
    }
    let models = models.as_ref().map_err(|error| {
        DriverError::Protocol(format!("the model list of the CLI cannot be read: {error}"))
    })?;
    let row = match model {
        Some(model) => models.iter().find(|row| row.id == model).ok_or_else(|| {
            DriverError::InvalidConfig(format!(
                "the model {} is not in the model list of the CLI",
                plain_name(model)
            ))
        })?,
        None => match models.iter().find(|row| row.is_default) {
            Some(row) => row,
            None => return Ok(()),
        },
    };
    if let Some(effort) = effort
        && !row.effort_levels.contains(&effort)
    {
        return Err(DriverError::InvalidConfig(format!(
            "the model {} has no effort level {}",
            plain_name(&row.id),
            effort.as_str()
        )));
    }
    Ok(())
}

/// #431: the text of a failed check of a `system/init` with no bus.
const INIT_BUS_MISSING: &str = "The bus MCP server is not in the `system/init` of the turn.";

/// #431: [`INIT_BUS_MISSING`] with the cause, when the bus refused a request
/// of the CLI (`docs/design-agent-identity.md`, section 7.5).
static INIT_BUS_REFUSED: std::sync::LazyLock<String> =
    std::sync::LazyLock::new(|| with_peer_cause(INIT_BUS_MISSING.to_owned(), true));

/// #431: a failed bus check (`StartCheck::BusConnection`) with the cause and
/// the next step when the bus refused a request of this CLI (`peer` has the
/// mark). Each other error stays as it is.
fn peer_cause(error: DriverError, peer: &BusPeer) -> DriverError {
    match error {
        DriverError::StartCheck {
            check: StartCheck::BusConnection,
            message,
        } => DriverError::StartCheck {
            check: StartCheck::BusConnection,
            message: with_peer_cause(message, peer.refused()),
        },
        other => other,
    }
}

/// The `mcp_status` checks: no MCP server but the bus, and the bus is
/// connected. While the bus is `pending`, ask again until
/// `limits.bus_connect` or the deadline of `start`. A wait that ends while
/// the bus is `pending` is a failed bus check, not a time limit, so that the
/// supervisor gets the specific error.
async fn check_bus(
    session: &mut Session,
    limits: &Limits,
    deadline: Instant,
    resume: Option<&SessionId>,
) -> DriverResult<()> {
    let bus_deadline = (Instant::now() + limits.bus_connect).min(deadline);
    let still_pending = || DriverError::StartCheck {
        check: StartCheck::BusConnection,
        message: format!(
            "the bus server still connects after {}",
            show(limits.bus_connect.min(limits.open))
        ),
    };
    let mut pending = false;
    loop {
        let reply = match session
            .control(
                ControlBody::McpStatus,
                "mcp_status",
                limits,
                Some(if pending { bus_deadline } else { deadline }),
                resume,
            )
            .await
        {
            Ok(reply) => reply,
            Err(DriverError::Timeout(_)) if pending => return Err(still_pending()),
            Err(error) => return Err(error),
        };
        // The reply holds the member token in `config.url`: never log it.
        let status = bus_status(&reply, SERVER_NAME).map_err(|error| {
            DriverError::Protocol(format!("the mcp_status reply cannot be read: {error}"))
        })?;
        if !status.other_servers.is_empty() {
            return Err(DriverError::StartCheck {
                check: StartCheck::McpIsolation,
                message: format!(
                    "{} MCP server(s) other than the bus started",
                    status.other_servers.len()
                ),
            });
        }
        let message = match status.state {
            ServerState::Connected => return Ok(()),
            ServerState::Pending => {
                pending = true;
                if Instant::now() + limits.bus_poll >= bus_deadline {
                    return Err(still_pending());
                }
                tokio::time::sleep(limits.bus_poll).await;
                continue;
            }
            ServerState::Failed { error } => format!(
                "the bus server failed: {}",
                error.as_deref().unwrap_or("no reason")
            ),
            ServerState::NeedsAuth => "the bus server needs an authorization".to_owned(),
            ServerState::Missing => "the bus server is not in the list".to_owned(),
            ServerState::Other(state) => format!("the bus server has the state {state}"),
        };
        return Err(DriverError::StartCheck {
            check: StartCheck::BusConnection,
            message,
        });
    }
}

/// The tested values of PRD 6.1 (`docs/drivers.md`, "Capabilities";
/// `docs/design-m3.md`, section 5.1), with `interrupt: true`, and M4
/// `steer: true` (`docs/design-m4.md`, section 7.2; #5, #315). The factory
/// gives the same value.
pub(crate) fn claude_capabilities() -> Capabilities {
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
impl AgentDriver for ClaudeDriver {
    fn capabilities(&self) -> Capabilities {
        claude_capabilities()
    }

    async fn list_models(&mut self) -> DriverResult<ModelList> {
        self.enter()?;
        let result = match (self.check_alive(), self.models.clone()) {
            (Err(error), _) => Err(error),
            (Ok(()), Some(models)) => Ok(models),
            (Ok(()), None) if self.session.is_none() => self.probe_models().await,
            (Ok(()), None) => Err(DriverError::NoSession),
        };
        self.leave();
        // M4: the fallback list of the catalog replaces a list that the
        // parser cannot read (`docs/design-m4.md`, section 5.2). A CLI that
        // gives no reply is still an error.
        result.and_then(|models| model_list(models, &self.fallback_models, &self.member))
    }

    async fn start(&mut self, cfg: &LaunchConfig) -> DriverResult<SessionId> {
        self.enter()?;
        // The session ID is a UUIDv4, as in each spike.
        let result = match new_v4() {
            Ok(id) => {
                let id = SessionId::from(id);
                self.open(cfg, SessionArg::New(&id)).await.map(|()| id)
            }
            Err(error) => Err(error),
        };
        self.leave();
        result
    }

    async fn resume(&mut self, cfg: &LaunchConfig, id: &SessionId) -> DriverResult<()> {
        self.enter()?;
        let result = self.open(cfg, SessionArg::Resume(id)).await;
        self.leave();
        result
    }

    async fn list_sessions(&mut self, cwd: &Path) -> DriverResult<Vec<SessionSummary>> {
        self.enter()?;
        let cwd = cwd.to_path_buf();
        let result = self
            .scan(move |projects| sessions::list_sessions(projects, &cwd))
            .await;
        self.leave();
        result
    }

    async fn prompt(&mut self, input: TurnInput) -> DriverResult<TurnId> {
        self.enter()?;
        let result = self.prompt_checked(input).await;
        self.leave();
        result
    }

    /// M4 (`docs/design-m4.md`, section 7.2): a side call, as `interrupt`.
    async fn steer(&mut self, input: TurnInput) -> DriverResult<()> {
        self.enter_side()?;
        self.steer_checked(input).await
    }

    async fn interrupt(&mut self) -> DriverResult<()> {
        self.enter_side()?;
        self.interrupt_checked().await
    }

    async fn compact(&mut self, keep: Option<String>) -> DriverResult<()> {
        self.enter()?;
        let result = self.compact_checked(keep).await;
        self.leave();
        result
    }

    async fn answer_permission(&mut self, id: PermissionId, d: Decision) -> DriverResult<()> {
        self.enter_side()?;
        self.answer_checked(&id, &d).await
    }

    async fn set_model(&mut self, model: Option<&str>, effort: Option<Effort>) -> DriverResult<()> {
        self.enter()?;
        let result = self.set_model_checked(model, effort).await;
        self.leave();
        result
    }

    async fn describe_session(&mut self, id: &SessionId) -> DriverResult<SessionSummary> {
        self.enter()?;
        let id = id.clone();
        let result = self
            .scan(move |projects| sessions::describe_session(projects, &id))
            .await;
        self.leave();
        result
    }

    async fn set_permission_preset(&mut self, preset: PermissionPreset) -> DriverResult<()> {
        self.enter()?;
        let result = self.set_preset_checked(preset).await;
        self.leave();
        result
    }

    /// Stops the process with its limit, ends each task and removes the
    /// launch files. No event goes out after it returns. Safe to call two
    /// times, also after a dropped call future.
    async fn shutdown(&mut self) -> DriverResult<()> {
        self.in_call = true;
        self.closed = true;
        if let Some(session) = self.session.take() {
            session.shutdown(&self.limits).await;
            tracing::info!(member = %self.member, "claude: the driver is shut down");
        }
        self.in_call = false;
        Ok(())
    }
}

impl Drop for ClaudeDriver {
    /// The owner of the driver is gone. The session closes at once under the
    /// state lock, so no event goes out after `drop` returned. Each task is
    /// aborted: the process task drops the `ChildControl`, which stops the
    /// child. The launch files are removed.
    fn drop(&mut self) {
        self.session = None;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// #431: the check of a `system/init` with no bus names the cause only
    /// when the bus refused a request of the CLI, and a bus error of the
    /// start checks gets the cause only with the mark. Other errors stay.
    #[test]
    fn the_cause_of_a_refusal_comes_only_with_the_mark() {
        use crate::bus_mcp::PEER_REFUSED_CAUSE;
        assert!(INIT_BUS_REFUSED.starts_with(INIT_BUS_MISSING));
        assert!(INIT_BUS_REFUSED.ends_with(PEER_REFUSED_CAUSE));
        assert!(!INIT_BUS_MISSING.contains(PEER_REFUSED_CAUSE));
        let bus_error = || DriverError::StartCheck {
            check: StartCheck::BusConnection,
            message: "The bus MCP server is not connected".to_owned(),
        };
        let slot = BusPeer::default();
        let DriverError::StartCheck { message, .. } = peer_cause(bus_error(), &slot) else {
            panic!("a start check");
        };
        assert_eq!(message, "The bus MCP server is not connected");
        slot.mark_refused();
        let DriverError::StartCheck { message, .. } = peer_cause(bus_error(), &slot) else {
            panic!("a start check");
        };
        assert_eq!(
            message,
            format!("The bus MCP server is not connected. {PEER_REFUSED_CAUSE}")
        );
        let other = DriverError::StartCheck {
            check: StartCheck::McpIsolation,
            message: "another server".to_owned(),
        };
        let DriverError::StartCheck { message, .. } = peer_cause(other, &slot) else {
            panic!("a start check");
        };
        assert_eq!(message, "another server");
    }

    #[tokio::test]
    async fn the_line_reader_cuts_long_lines_and_keeps_short_ones() {
        let input: &[u8] = b"one\r\n0123456789abcdef\nlast";
        let mut lines = LineReader::new(input, 8);
        let first = lines.next().await.unwrap().unwrap();
        assert_eq!((first.bytes.as_slice(), first.cut), (&b"one"[..], false));
        let long = lines.next().await.unwrap().unwrap();
        assert_eq!(
            (long.bytes.as_slice(), long.cut, long.total),
            (&b"01234567"[..], true, 16)
        );
        let last = lines.next().await.unwrap().unwrap();
        assert_eq!((last.bytes.as_slice(), last.cut), (&b"last"[..], false));
        assert!(lines.next().await.unwrap().is_none());
        assert!(lines.next().await.unwrap().is_none());
    }

    /// Issue #170: of a line over the limit the reader keeps only the start,
    /// and reads the line to its end.
    #[tokio::test]
    async fn the_line_reader_keeps_only_the_start_of_a_cut_line() {
        let max = 3 * LOST_LINE_PREFIX_BYTES;
        let long: Vec<u8> = (0..5 * LOST_LINE_PREFIX_BYTES)
            .map(|n| b'a' + u8::try_from(n % 26).unwrap())
            .collect();
        let mut input = long.clone();
        input.extend_from_slice(b"\nnext\n");
        let mut lines = LineReader::new(input.as_slice(), max);
        let line = lines.next().await.unwrap().unwrap();
        assert!(line.cut);
        assert_eq!(line.total, long.len());
        assert_eq!(line.bytes, &long[..LOST_LINE_PREFIX_BYTES]);
        assert!(line.bytes.capacity() <= 2 * LOST_LINE_PREFIX_BYTES);
        let next = lines.next().await.unwrap().unwrap();
        assert_eq!((next.bytes.as_slice(), next.cut), (&b"next"[..], false));
    }

    #[test]
    fn an_exit_message_names_the_code_and_the_last_stderr_line() {
        let mut facts = StderrFacts::default();
        assert_eq!(exit_message(&facts, Some(1)), "The CLI exited (code 1).");
        facts.tail.push_back("Error: bad".to_owned());
        facts.tail.push_back("  ".to_owned());
        assert_eq!(
            exit_message(&facts, None),
            "The CLI exited (code none): Error: bad"
        );
    }

    #[test]
    fn the_ids_for_the_cli_are_uuid_v4() {
        let id = new_v4().unwrap();
        let parsed = uuid::Uuid::parse_str(&id).unwrap();
        assert_eq!(parsed.get_version_num(), 4);
        assert_eq!(id.len(), 36);
        assert_ne!(id, new_v4().unwrap());
    }

    /// #140: the verdict of the parser marks a lost line. Each line that the
    /// parser refuses as a whole is lost, also two objects on one line (which
    /// the first/last character check of #125 missed). A readable line and a
    /// blank line are not.
    #[tokio::test(start_paused = true)]
    async fn the_parser_verdict_marks_a_lost_line() {
        let doubled = format!("{}{}", result_line(), result_line());
        for line in [
            "not json",
            "[1, 2]",
            r#"{"type":"result""#,
            doubled.as_str(),
        ] {
            let (shared, _events, _stops) = turn_state(64);
            on_stdout_line(&shared, line);
            assert!(shared.lock().line_dropped, "{line}");
        }
        for line in [
            r#"{"type":"rate_limit_event"}"#,
            r#"{"type":"new_type"}"#,
            "   ",
        ] {
            let (shared, _events, _stops) = turn_state(64);
            on_stdout_line(&shared, line);
            assert!(!shared.lock().line_dropped, "{line}");
        }
    }

    #[test]
    fn show_prints_seconds_or_milliseconds() {
        assert_eq!(show(Duration::from_secs(1800)), "1800 s");
        assert_eq!(show(Duration::from_millis(300)), "300 ms");
    }

    fn models() -> Result<Vec<ModelInfo>, String> {
        Ok(vec![
            ModelInfo {
                id: "default".into(),
                display_name: "Default".into(),
                is_default: true,
                effort_levels: vec![Effort::Low, Effort::High],
            },
            ModelInfo {
                id: "old".into(),
                display_name: "Old".into(),
                is_default: false,
                effort_levels: vec![],
            },
        ])
    }

    fn cfg(model: Option<&str>, effort: Option<Effort>) -> LaunchConfig {
        LaunchConfig {
            launch_env: crate::model::LaunchEnv::Native,
            cwd: "/".into(),
            model: model.map(str::to_owned),
            effort,
            instructions: String::new(),
            bus_url: crate::drivers::BusUrl::new("http://127.0.0.1:1/mcp/x".into()),
            permission_preset: PermissionPreset::FullAuto,
            repo_trust: crate::model::RepoTrust::Trusted,
        }
    }

    #[test]
    fn the_model_and_the_effort_must_be_in_the_model_list() {
        assert!(check_model(&models(), &cfg(None, None)).is_ok());
        assert!(check_model(&models(), &cfg(Some("default"), Some(Effort::Low))).is_ok());
        assert!(check_model(&models(), &cfg(None, Some(Effort::High))).is_ok());
        for bad in [
            cfg(Some("missing"), None),
            cfg(Some("old"), Some(Effort::Low)),
            cfg(None, Some(Effort::Max)),
        ] {
            assert!(
                matches!(
                    check_model(&models(), &bad),
                    Err(DriverError::InvalidConfig(_))
                ),
                "{bad:?}"
            );
        }
        assert!(matches!(
            check_model(&Err("x".into()), &cfg(Some("default"), None)),
            Err(DriverError::Protocol(_))
        ));
        assert!(check_model(&Err("x".into()), &cfg(None, None)).is_ok());
    }

    // -----------------------------------------------------------------
    // The timers of a turn, on the state, with a paused clock
    // -----------------------------------------------------------------

    const SID: &str = "11111111-2222-4333-8444-555555555555";

    fn init_line() -> String {
        format!(
            r#"{{"type":"system","subtype":"init","session_id":"{SID}","apiKeySource":"none","served_by_anthropic":true,"mcp_servers":[{{"name":"room","status":"connected"}}],"capabilities":["msg_lifecycle_v1"]}}"#
        )
    }

    fn delta_line(text: &str) -> String {
        format!(
            r#"{{"type":"stream_event","event":{{"type":"content_block_delta","index":0,"delta":{{"type":"text_delta","text":"{text}"}}}},"session_id":"{SID}","parent_tool_use_id":null}}"#
        )
    }

    fn result_line() -> String {
        format!(
            r#"{{"type":"result","subtype":"success","is_error":false,"terminal_reason":"completed","num_turns":1,"result":"ok","session_id":"{SID}"}}"#
        )
    }

    fn lifecycle_line(wire: &str, state: &str) -> String {
        format!(
            r#"{{"type":"command_lifecycle","command_uuid":"{wire}","state":"{state}","session_id":"{SID}"}}"#
        )
    }

    /// The driver writes a prompt, and the CLI starts its turn at the
    /// `started` line (#201). The `TurnStarted` of the turn is taken out of
    /// the outbox.
    fn start_prompted_turn(state: &mut State, input: &str, wire: &str) {
        let wire_id = InputId::from(wire);
        state.parser.on_prompt(&wire_id).unwrap();
        state.note_prompt(InputId::from(input), wire_id);
        let parsed = state.parser.on_line(&lifecycle_line(wire, "started"));
        on_parsed(state, parsed);
        assert!(matches!(
            state.outbox.pop_back(),
            Some((_, DriverEvent::TurnStarted { .. }))
        ));
    }

    /// A ready session with a running turn, its event receiver and the
    /// receiver of its stop requests.
    fn turn_state(
        capacity: usize,
    ) -> (
        Arc<Shared>,
        mpsc::Receiver<DriverEvent>,
        mpsc::Receiver<StopRequest>,
    ) {
        let (events, receiver) = mpsc::channel(capacity);
        let (stop, stops) = mpsc::channel(1);
        let shared = Arc::new(Shared::new(
            events,
            State {
                ready: true,
                session_id: Some(SessionId::from(SID)),
                stop: Some(stop),
                ..State::default()
            },
        ));
        {
            let mut state = shared.lock();
            start_prompted_turn(&mut state, "input-1", "wire-1");
        }
        // Each turn of the CLI starts with a `system/init`.
        on_stdout_line(&shared, &init_line());
        assert!(shared.lock().init_seen);
        (shared, receiver, stops)
    }

    /// A ready session with a running turn that had no `system/init` yet.
    fn turn_without_init() -> (
        Shared,
        mpsc::Receiver<DriverEvent>,
        mpsc::Receiver<StopRequest>,
    ) {
        let (events, receiver) = mpsc::channel(64);
        let (stop, stops) = mpsc::channel(1);
        let shared = Shared::new(
            events,
            State {
                ready: true,
                session_id: Some(SessionId::from(SID)),
                stop: Some(stop),
                ..State::default()
            },
        );
        {
            let mut state = shared.lock();
            start_prompted_turn(&mut state, "input-1", "wire-1");
        }
        (shared, receiver, stops)
    }

    fn timer_kind(shared: &Shared, limits: &Limits) -> Option<Timer> {
        next_timer(&shared.lock(), limits).map(|(_, timer)| timer)
    }

    fn short_limits() -> Limits {
        Limits {
            silence_warning: Duration::from_secs(1800),
            lost_line: Duration::from_secs(300),
            ..Limits::default()
        }
    }

    /// Review round 2 of PR #125, P1-1: a stray line early in a turn, then
    /// events, then a long silence (a build): no stop, only the warning.
    #[tokio::test(start_paused = true)]
    async fn a_stray_line_then_events_then_silence_does_not_stop_the_turn() {
        let limits = short_limits();
        let (shared, _events, mut stops) = turn_state(64);
        on_stdout_line(&shared, &init_line());
        on_stdout_line(&shared, "a stray line that is not JSON");
        assert!(shared.lock().line_dropped);
        assert_eq!(timer_kind(&shared, &limits), Some(Timer::LostLine));
        on_stdout_line(&shared, &delta_line("more text"));
        assert!(!shared.lock().line_dropped);
        tokio::time::advance(limits.lost_line * 2).await;
        assert_eq!(timer_kind(&shared, &limits), Some(Timer::Silence));
        on_timer(&shared, &limits, Timer::LostLine);
        assert!(shared.lock().outbox.iter().all(|(_, event)| !matches!(
            event,
            DriverEvent::Error {
                recoverable: false,
                ..
            }
        )));
        assert!(stops.try_recv().is_err(), "no stop for a healthy turn");
        // A cut line (`mark_dropped`) is cleared by a later event too.
        mark_dropped(&shared);
        assert!(shared.lock().line_dropped);
        on_stdout_line(&shared, &delta_line("again"));
        assert!(!shared.lock().line_dropped);
    }

    /// A lost line at the end of the turn (the `result`): lines with no event
    /// (`command_lifecycle`, `control_response`) do not clear it, and the
    /// short limit ends the turn.
    #[tokio::test(start_paused = true)]
    async fn a_lost_line_at_the_end_of_the_turn_arms_the_short_limit() {
        let limits = short_limits();
        let (shared, _events, mut stops) = turn_state(64);
        on_stdout_line(&shared, &init_line());
        on_stdout_line(&shared, &delta_line("text"));
        on_stdout_line(&shared, r#"{"type":"result","is_error":false"#);
        // The timer counts from the last stdout line, not from the last
        // event (#140, R19): the clock moves before the lines with no event.
        tokio::time::advance(Duration::from_secs(10)).await;
        on_stdout_line(
            &shared,
            r#"{"type":"command_lifecycle","command_uuid":"wire-1","state":"completed"}"#,
        );
        tokio::time::advance(Duration::from_secs(10)).await;
        on_stdout_line(
            &shared,
            r#"{"type":"control_response","response":{"subtype":"success","request_id":"x-1","response":{}}}"#,
        );
        assert!(shared.lock().line_dropped);
        let last_line = shared.lock().last_line.unwrap();
        assert_eq!(last_line, Instant::now());
        assert!(shared.lock().last_event.unwrap() < last_line);
        let (at, timer) = next_timer(&shared.lock(), &limits).unwrap();
        assert_eq!((at, timer), (last_line + limits.lost_line, Timer::LostLine));
        // Not yet: the timer checks its time again under the lock.
        on_timer(&shared, &limits, Timer::LostLine);
        assert!(stops.try_recv().is_err());
        tokio::time::advance(limits.lost_line).await;
        on_timer(&shared, &limits, Timer::LostLine);
        assert!(stops.try_recv().is_ok(), "the process is stopped");
        let state = shared.lock();
        assert!(state.turn_error_sent);
        assert!(matches!(
            state.outbox.back(),
            Some((_, DriverEvent::Error { recoverable: false, message, .. }))
                if message.contains("could not read a line")
        ));
    }

    /// A cut line or a line that is not UTF-8 arms the timer (review round 2,
    /// N07). With no running turn it arms nothing.
    #[tokio::test(start_paused = true)]
    async fn mark_dropped_arms_the_timer_only_in_a_turn() {
        let limits = short_limits();
        let (shared, _events, _stops) = turn_state(64);
        mark_dropped(&shared);
        assert_eq!(timer_kind(&shared, &limits), Some(Timer::LostLine));
        shared.lock().end_turn();
        let (events, _receiver) = mpsc::channel(4);
        let idle = Shared::new(
            events,
            State {
                ready: true,
                ..State::default()
            },
        );
        mark_dropped(&idle);
        assert!(!idle.lock().line_dropped);
        assert_eq!(timer_kind(&idle, &limits), None);
    }

    /// Issue #201: a written prompt has the silence timer of PRD 8.6 before
    /// its turn starts. It keeps its `uuid` over a turn of the CLI, so that
    /// a later turn that lists it names the input of the supervisor: the
    /// turn of the CLI that takes it, or its own turn after `started`.
    #[tokio::test(start_paused = true)]
    async fn a_written_prompt_waits_over_a_turn_of_the_cli() {
        let limits = short_limits();
        for taken in [true, false] {
            let (events, _receiver) = mpsc::channel(64);
            let shared = Shared::new(
                events,
                State {
                    ready: true,
                    session_id: Some(SessionId::from(SID)),
                    ..State::default()
                },
            );
            {
                let mut state = shared.lock();
                let wire = InputId::from("wire-1");
                state.parser.on_prompt(&wire).unwrap();
                state.note_prompt(InputId::from("input-1"), wire);
            }
            assert_eq!(timer_kind(&shared, &limits), Some(Timer::Silence));
            assert!(
                outbox_kinds(&shared).is_empty(),
                "no TurnStarted at the write"
            );
            // The CLI starts its own turn before `started` of the prompt.
            on_stdout_line(&shared, &lifecycle_line("wire-1", "queued"));
            on_stdout_line(&shared, &init_line());
            if taken {
                on_stdout_line(&shared, &lifecycle_line("wire-1", "started"));
            }
            on_stdout_line(&shared, &result_line());
            if !taken {
                on_stdout_line(&shared, &lifecycle_line("wire-1", "started"));
                on_stdout_line(&shared, &init_line());
                on_stdout_line(&shared, &result_line());
            }
            let marks: Vec<(String, Vec<InputId>)> = shared
                .lock()
                .outbox
                .iter()
                .filter_map(|(_, event)| match event {
                    DriverEvent::TurnStarted { .. } => Some(("start".to_owned(), Vec::new())),
                    DriverEvent::TurnCompleted { stop, inputs, .. } => {
                        Some((format!("end {stop:?}"), inputs.clone()))
                    }
                    _ => None,
                })
                .collect();
            let input = vec![InputId::from("input-1")];
            let expected = if taken {
                vec![
                    ("start".to_owned(), Vec::new()),
                    ("end Completed".to_owned(), input),
                ]
            } else {
                vec![
                    ("start".to_owned(), Vec::new()),
                    ("end Completed".to_owned(), Vec::new()),
                    ("start".to_owned(), Vec::new()),
                    ("end Completed".to_owned(), input),
                ]
            };
            assert_eq!(marks, expected, "taken {taken}");
            assert!(shared.lock().wire_inputs.is_empty());
            assert_eq!(timer_kind(&shared, &limits), None);
        }
    }

    /// PRD 8.6: a permission request that waits stops the warning. Another
    /// request does not (review round 2, N01 and P3-2). A request also shows
    /// that a lost line was not the `result`.
    #[tokio::test(start_paused = true)]
    async fn only_a_permission_request_stops_the_silence_warning() {
        let limits = short_limits();
        for (subtype, warns) in [("can_use_tool", false), ("hook_callback", true)] {
            let (shared, _events, _stops) = turn_state(64);
            on_stdout_line(&shared, "lost");
            on_stdout_line(
                &shared,
                &format!(
                    r#"{{"type":"control_request","request_id":"r1","request":{{"subtype":"{subtype}","tool_name":"Bash","input":{{"command":"ls"}}}}}}"#
                ),
            );
            assert!(!shared.lock().line_dropped, "{subtype}");
            let kind = timer_kind(&shared, &limits);
            assert_eq!(kind == Some(Timer::Silence), warns, "{subtype}: {kind:?}");
        }
    }

    /// The silence counts from the last event, not from the prompt
    /// (review round 2, N04), and a second warning needs a new event and a
    /// new silence (N05).
    #[tokio::test(start_paused = true)]
    async fn the_silence_counts_from_the_last_event_and_warns_one_time() {
        let limits = short_limits();
        let (shared, _events, mut stops) = turn_state(64);
        tokio::time::advance(Duration::from_secs(600)).await;
        on_stdout_line(&shared, &delta_line("work"));
        let (at, timer) = next_timer(&shared.lock(), &limits).unwrap();
        assert_eq!(
            (at, timer),
            (Instant::now() + limits.silence_warning, Timer::Silence)
        );
        tokio::time::advance(limits.silence_warning).await;
        on_timer(&shared, &limits, Timer::Silence);
        {
            let state = shared.lock();
            assert!(matches!(
                state.outbox.back(),
                Some((
                    _,
                    DriverEvent::Error {
                        recoverable: true,
                        ..
                    }
                ))
            ));
            assert!(state.silence_warned);
        }
        assert_eq!(timer_kind(&shared, &limits), None, "one warning only");
        assert!(stops.try_recv().is_err(), "a warning stops nothing");
        on_stdout_line(&shared, &delta_line("more"));
        assert_eq!(timer_kind(&shared, &limits), Some(Timer::Silence));
    }

    /// Issue #170: no stop after 60 minutes, or after any time. A turn that
    /// lost a line and then printed more lines (a background task can print
    /// them after a lost `result`) gets only the silence warning of PRD 8.6,
    /// as each other turn, and the process lives.
    #[tokio::test(start_paused = true)]
    async fn a_turn_with_later_lines_is_never_stopped() {
        let limits = Limits::default();
        let (shared, _events, mut stops) = turn_state(64);
        on_stdout_line(&shared, "lost");
        mark_dropped(&shared);
        on_stdout_line(&shared, &delta_line("a background task"));
        assert!(!shared.lock().line_dropped);
        assert_eq!(timer_kind(&shared, &limits), Some(Timer::Silence));
        for _ in 0..10 {
            tokio::time::advance(Duration::from_secs(60 * 60)).await;
            if timer_kind(&shared, &limits) == Some(Timer::Silence) {
                on_timer(&shared, &limits, Timer::Silence);
            }
            on_timer(&shared, &limits, Timer::LostLine);
            assert!(
                stops.try_recv().is_err(),
                "a turn with later lines is stopped"
            );
        }
        // One warning, no error that ends the turn, and no timer is left.
        assert_eq!(outbox_kinds(&shared), ["text", "error true"]);
        assert_eq!(timer_kind(&shared, &limits), None);
        assert!(!shared.lock().turn_error_sent);
    }

    fn init_with_servers(servers: &str) -> String {
        format!(
            r#"{{"type":"system","subtype":"init","session_id":"{SID}","apiKeySource":"none","served_by_anthropic":true,"mcp_servers":{servers}}}"#
        )
    }

    /// The kinds of the events in the outbox, in order.
    fn outbox_kinds(shared: &Shared) -> Vec<String> {
        shared
            .lock()
            .outbox
            .iter()
            .map(|(_, event)| match event {
                DriverEvent::Error { recoverable, .. } => format!("error {recoverable}"),
                DriverEvent::TextDelta { .. } => "text".to_owned(),
                DriverEvent::TurnCompleted { stop, .. } => format!("end {stop:?}"),
                other => format!("{other:?}"),
            })
            .collect()
    }

    /// Review round 1 of PR #143, P1-1 and P2-3: one rule for the start check
    /// and the check of each turn. The bus with a second entry that cannot be
    /// read fails both, as do a list with no bus and a list that cannot be
    /// read. The turn then ends `Failed`, also when its `result` says
    /// `Completed`, with one `Error`.
    #[tokio::test(start_paused = true)]
    async fn an_unreadable_or_wrong_server_list_fails_both_checks() {
        let bus = r#"{"name":"room","status":"connected"}"#;
        let long = format!(r#"{{"name":"{}","status":"connected"}}"#, "m".repeat(300));
        let cases = [
            format!(r#"[{bus},{{"name":7,"status":"connected"}}]"#),
            format!(r#"[{bus},{{"name":"marker"}}]"#),
            format!(r#"[{bus},{{"name":"marker","status":{{"state":"connected"}}}}]"#),
            format!("[{bus},{long}]"),
            format!(r#"[{bus},{{"name":"marker","status":"connected"}}]"#),
            format!("[{bus},{bus}]"),
            "[]".to_owned(),
            r#"{"room":{"status":"connected"}}"#.to_owned(),
            r#"[{"name":"marker","status":"connected"}]"#.to_owned(),
        ];
        for servers in &cases {
            // The check of each turn.
            let (shared, _events, mut stops) = turn_state(64);
            on_stdout_line(&shared, &init_with_servers(servers));
            assert!(stops.try_recv().is_ok(), "{servers}");
            on_stdout_line(&shared, &delta_line("text"));
            on_stdout_line(&shared, &result_line());
            assert_eq!(
                outbox_kinds(&shared),
                ["error false", "text", "end Failed"],
                "{servers}"
            );
            // The start check: the same list in an `mcp_status` reply.
            let reply = super::super::protocol::parse_line(&format!(
                r#"{{"type":"control_response","response":{{"subtype":"success","request_id":"m","response":{{"mcpServers":{servers}}}}}}}"#
            ));
            let ready = match reply {
                Ok(super::super::protocol::Inbound::ControlResponse(reply)) => reply
                    .outcome
                    .ok()
                    .and_then(|payload| bus_status(&payload, SERVER_NAME).ok())
                    .is_some_and(|status| status.is_ready()),
                _ => false,
            };
            assert!(!ready, "the start check passes {servers}");
        }
        // The only list that passes both: the bus alone.
        let (shared, _events, mut stops) = turn_state(64);
        on_stdout_line(&shared, &init_with_servers(&format!("[{bus}]")));
        assert!(stops.try_recv().is_err());
    }

    /// Review round 1 of PR #143, P2-1, P2-2 and P3-1: the order of the lines
    /// does not matter. An init after an event of the turn still counts. A
    /// turn that ends with no readable init (here an init with a session ID
    /// longer than the parser keeps) fails, also when it has only a
    /// `result`, with one `Error` and a stop.
    #[tokio::test(start_paused = true)]
    async fn a_turn_fails_at_its_end_when_it_had_no_readable_init() {
        let long = "s".repeat(300);
        let refused = format!(
            r#"{{"type":"system","subtype":"init","session_id":"{long}","apiKeySource":"none","served_by_anthropic":true,"mcp_servers":[{{"name":"room","status":"connected"}}]}}"#
        );
        // A refused init, an event, then the result: the event stops nothing,
        // the end fails the turn.
        let (shared, _events, mut stops) = turn_without_init();
        on_stdout_line(&shared, &refused);
        on_stdout_line(&shared, &delta_line("text"));
        assert!(
            stops.try_recv().is_err(),
            "an event before an init is no failure"
        );
        on_stdout_line(&shared, &result_line());
        assert!(stops.try_recv().is_ok());
        assert_eq!(outbox_kinds(&shared), ["text", "error false", "end Failed"]);
        // A refused init and only a `result` (P3-1).
        let (shared, _events, mut stops) = turn_without_init();
        on_stdout_line(&shared, &refused);
        on_stdout_line(&shared, &result_line());
        assert!(stops.try_recv().is_ok());
        assert_eq!(outbox_kinds(&shared), ["error false", "end Failed"]);
        // An event, then a good init, then the result: the turn completes.
        let (shared, _events, mut stops) = turn_without_init();
        on_stdout_line(&shared, &delta_line("early"));
        on_stdout_line(&shared, &init_line());
        on_stdout_line(&shared, &result_line());
        assert!(stops.try_recv().is_err());
        assert_eq!(outbox_kinds(&shared), ["text", "end Completed"]);
    }

    /// Review round 2 of PR #143, P2-1: each turn needs its own readable
    /// init. Turn 1 has a good init and completes. Turn 2 on the same state
    /// has a refused init (or none): it ends `Failed`, with one `Error`. The
    /// init of turn 1 does not count for it (the resets of `init_seen` in
    /// `begin_turn` and `end_turn`).
    #[tokio::test(start_paused = true)]
    async fn a_second_turn_needs_its_own_init() {
        let long = "s".repeat(300);
        let refused = format!(
            r#"{{"type":"system","subtype":"init","session_id":"{long}","apiKeySource":"none","served_by_anthropic":true,"mcp_servers":[{{"name":"room","status":"connected"}}]}}"#
        );
        for second_init in [Some(refused.as_str()), None] {
            let (shared, _events, mut stops) = turn_state(64);
            on_stdout_line(&shared, &delta_line("one"));
            on_stdout_line(&shared, &result_line());
            assert_eq!(outbox_kinds(&shared), ["text", "end Completed"]);
            shared.lock().outbox.clear();
            {
                let mut state = shared.lock();
                start_prompted_turn(&mut state, "input-2", "wire-2");
            }
            if let Some(init) = second_init {
                on_stdout_line(&shared, init);
            }
            on_stdout_line(&shared, &delta_line("two"));
            assert!(stops.try_recv().is_err());
            on_stdout_line(&shared, &result_line());
            assert!(stops.try_recv().is_ok(), "{second_init:?}");
            assert_eq!(
                outbox_kinds(&shared),
                ["text", "error false", "end Failed"],
                "{second_init:?}"
            );
        }
    }

    /// A steered input that runs as a turn of its own (M3): the parser gives
    /// `TurnStarted`, then the new init comes. The new turn needs its own
    /// init, and the earlier init does not count for it: with an init it
    /// completes, with none it fails (review round 2 of PR #143, P3-1).
    #[tokio::test(start_paused = true)]
    async fn a_steered_turn_with_no_init_fails() {
        let (shared, _events, mut stops) = turn_state(64);
        shared
            .lock()
            .parser
            .on_steer(&InputId::from("wire-2"))
            .unwrap();
        on_stdout_line(&shared, &result_line());
        on_stdout_line(
            &shared,
            r#"{"type":"command_lifecycle","command_uuid":"wire-2","state":"started"}"#,
        );
        on_stdout_line(&shared, &delta_line("steered"));
        on_stdout_line(&shared, &result_line());
        assert!(stops.try_recv().is_ok());
        let kinds = outbox_kinds(&shared);
        assert_eq!(
            kinds.iter().filter(|kind| *kind == "end Failed").count(),
            1,
            "{kinds:?}"
        );
        assert_eq!(
            kinds.iter().filter(|kind| *kind == "end Completed").count(),
            1,
            "{kinds:?}"
        );
    }

    /// A steered input that runs as a turn of its own (M3): the parser gives
    /// `TurnStarted`, then the new init comes. The new turn needs its own
    /// init, and the earlier init does not count for it.
    #[tokio::test(start_paused = true)]
    async fn a_turn_that_the_cli_starts_needs_its_own_init() {
        let (shared, _events, mut stops) = turn_state(64);
        shared
            .lock()
            .parser
            .on_steer(&InputId::from("wire-2"))
            .unwrap();
        on_stdout_line(&shared, &result_line());
        on_stdout_line(
            &shared,
            r#"{"type":"command_lifecycle","command_uuid":"wire-2","state":"started"}"#,
        );
        assert!(!shared.lock().init_seen);
        on_stdout_line(&shared, &init_line());
        on_stdout_line(&shared, &result_line());
        assert!(stops.try_recv().is_err(), "no failure for a steered turn");
        let kinds = outbox_kinds(&shared);
        assert_eq!(
            kinds.iter().filter(|kind| *kind == "end Completed").count(),
            2,
            "{kinds:?}"
        );
    }

    /// Mutant C of the review: a failed init check gives one `Error` only,
    /// not a second one for "no readable init" at the end of the turn.
    #[tokio::test(start_paused = true)]
    async fn a_failed_init_check_gives_one_error() {
        // No good init before: the failed one is the only init of the turn.
        let (shared, _events, _stops) = turn_without_init();
        on_stdout_line(
            &shared,
            &init_with_servers(
                r#"[{"name":"room","status":"connected"},{"name":"marker","status":"connected"}]"#,
            ),
        );
        on_stdout_line(&shared, &delta_line("text"));
        on_stdout_line(&shared, &result_line());
        assert_eq!(outbox_kinds(&shared), ["error false", "text", "end Failed"]);
    }

    /// Review round 1 of PR #180, P3-3: a cut line of a type that gives
    /// events disarms the timer of an earlier lost line, as its readable
    /// form does. A cut line of another known type (`control_response`) does
    /// not: it can come after a lost `result`. A cut line of events is also
    /// an event: the silence counts from it, and a new warning can come
    /// (review round 2 of PR #180; issue #182).
    #[tokio::test(start_paused = true)]
    async fn a_cut_line_of_events_disarms_an_earlier_lost_line() {
        let limits = short_limits();
        let cut = |start: &str| Line {
            bytes: start.as_bytes().to_vec(),
            cut: true,
            total: MAX_LINE_BYTES + 1,
        };
        for (start, disarms) in [
            (r#"{"type":"assistant","message":{"content":"aa"#, true),
            (r#"{"type":"user","message":{"content":"aa"#, true),
            (r#"{"type":"stream_event","event":{"text":"aa"#, true),
            (r#"{"type":"control_response","response":{"x":"aa"#, false),
        ] {
            let (shared, _events, _stops) = turn_state(64);
            on_stdout_line(&shared, "lost");
            assert!(shared.lock().line_dropped);
            tokio::time::advance(Duration::from_secs(60)).await;
            // The warning of an earlier silence went out.
            shared.lock().silence_warned = true;
            on_line_bytes(&shared, &cut(start));
            assert_eq!(!shared.lock().line_dropped, disarms, "{start}");
            let expected = if disarms {
                Timer::Silence
            } else {
                Timer::LostLine
            };
            assert_eq!(timer_kind(&shared, &limits), Some(expected), "{start}");
            let state = shared.lock();
            assert_eq!(!state.silence_warned, disarms, "{start}");
            if disarms {
                // The silence counts from the cut line, not from before it.
                assert_eq!(
                    next_timer(&state, &limits),
                    Some((Instant::now() + limits.silence_warning, Timer::Silence)),
                    "{start}"
                );
            }
        }
    }

    /// Issue #170: a cut line keeps only its start, and the start decides.
    /// A known type that is not `result` arms nothing. A `result` with a
    /// readable start ends the turn with no stop. A start with no known type
    /// arms the lost-line timer, which ends the turn with `OutputLost`.
    #[tokio::test(start_paused = true)]
    async fn a_cut_line_is_judged_by_its_start() {
        let limits = short_limits();
        let cut = |start: &str| Line {
            bytes: start.as_bytes().to_vec(),
            cut: true,
            total: MAX_LINE_BYTES + 1,
        };
        // A known type that is not `result`.
        let (shared, _events, mut stops) = turn_state(64);
        on_line_bytes(
            &shared,
            &cut(r#"{"type":"assistant","message":{"content":"aaaa"#),
        );
        assert!(!shared.lock().line_dropped);
        assert_eq!(timer_kind(&shared, &limits), Some(Timer::Silence));
        // A `result` with a readable start.
        on_line_bytes(
            &shared,
            &cut(r#"{"type":"result","is_error":false,"terminal_reason":"completed","result":"aa"#),
        );
        assert_eq!(outbox_kinds(&shared), ["end Completed"]);
        assert!(stops.try_recv().is_err());
        // A start with no type: the timer stops the process with
        // `OutputLost`, one time.
        let (shared, _events, mut stops) = turn_state(64);
        on_line_bytes(&shared, &cut(r#"{"result":"aaaa"#));
        assert!(shared.lock().line_dropped);
        tokio::time::advance(limits.lost_line).await;
        on_timer(&shared, &limits, Timer::LostLine);
        assert!(stops.try_recv().is_ok(), "the process is stopped");
        assert!(matches!(
            shared.lock().outbox.back(),
            Some((
                _,
                DriverEvent::Error {
                    kind: ErrorKind::OutputLost,
                    recoverable: false,
                    ..
                }
            ))
        ));
        assert_ne!(timer_kind(&shared, &limits), Some(Timer::LostLine));
        on_timer(&shared, &limits, Timer::LostLine);
        assert_eq!(outbox_kinds(&shared), ["error false"]);
    }

    /// P3-4: `read_stdout` uses the drain cap of its limits, and the default
    /// is `MAX_DRAIN_BYTES`.
    #[tokio::test(start_paused = true)]
    async fn read_stdout_passes_its_drain_cap() {
        use tokio::io::AsyncWriteExt as _;
        assert_eq!(Limits::default().drain_bytes, MAX_DRAIN_BYTES);
        let limits = Limits {
            drain_bytes: 2 * delta_line("x").len(),
            ..Limits::default()
        };
        let mut rig = reader_rig(64, limits);
        let mut text = String::new();
        for _ in 0..5 {
            text += &(delta_line("x") + "\n");
        }
        rig.stdout.write_all(text.as_bytes()).await.unwrap();
        rig.exit.send_replace(exit_code(0));
        let mut deltas = 0;
        loop {
            match rig.events.recv().await.unwrap() {
                DriverEvent::TextDelta { .. } => deltas += 1,
                DriverEvent::Exited { .. } => break,
                _ => {}
            }
        }
        assert_eq!(deltas, 2);
        rig.task.await.unwrap();
        drop((rig.stdout, rig.stderr_done));
    }

    /// A spawner for the unit tests of the driver: no test here starts a
    /// process.
    struct NoSpawner;

    #[async_trait]
    impl ProcessSpawner for NoSpawner {
        async fn spawn(
            &self,
            _spec: ChildSpec,
        ) -> Result<crate::process::ManagedChild, ProcessError> {
            Err(ProcessError::NotImplemented("no process in a unit test"))
        }
    }

    /// A driver with a ready session and no process, its events, the stdin
    /// requests (when `writer_open`) and the exit watch that the test holds.
    type SessionRig = (
        ClaudeDriver,
        mpsc::Receiver<DriverEvent>,
        Option<mpsc::Receiver<WriteRequest>>,
        watch::Sender<Option<ExitInfo>>,
    );

    /// A driver with a ready session and no process: `writer_open` tells if
    /// stdin takes lines. The test holds the exit watch.
    fn driver_with_session(writer_open: bool, limits: Limits) -> SessionRig {
        let (events, receiver) = mpsc::channel(64);
        let mut driver = ClaudeDriver::new(
            DriverContext {
                member: MemberId::from("m"),
                executable: PathBuf::from("/nonexistent/claude"),
                env: Arc::new(AgentEnv::default()),
                spawner: Arc::new(NoSpawner),
                scratch_dir: PathBuf::from("/nonexistent/scratch"),
                events: events.clone(),
                route: Route::Subscription,
            },
            limits,
            Vec::new(),
        );
        let shared = Arc::new(Shared::new(
            events,
            State {
                ready: true,
                session_id: Some(SessionId::from(SID)),
                ..State::default()
            },
        ));
        let (writer, requests) = mpsc::channel(1);
        let requests = if writer_open {
            Some(requests)
        } else {
            drop(requests);
            None
        };
        let (exit_tx, exit) = watch::channel(None);
        driver.opened = true;
        driver.session = Some(Session {
            shared,
            writer,
            exit,
            tasks: Vec::new(),
            _launch_dir: None,
            next_request: 0,
            peer: None,
        });
        (driver, receiver, requests, exit_tx)
    }

    /// #195: a `system/init` with no running turn starts a turn that the CLI
    /// started by itself, with the facts of a new turn. A prompt while it
    /// runs returns `TurnRunning`, writes nothing to stdin, and its return
    /// comes after the `TurnStarted` of that turn is in the channel (design
    /// 2.2). The turn ends with no input, and the next prompt runs.
    #[tokio::test(start_paused = true)]
    async fn a_prompt_while_a_turn_of_the_cli_runs_is_refused_after_its_turn_started() {
        let (mut driver, mut events, requests, _exit) =
            driver_with_session(true, Limits::default());
        let Some(mut requests) = requests else {
            unreachable!()
        };
        let shared = driver
            .session
            .as_ref()
            .map(|session| Arc::clone(&session.shared))
            .unwrap();
        // The init is not flushed by a reader: only the prompt sends it.
        on_stdout_line(&shared, &init_line());
        on_stdout_line(&shared, &delta_line("the task ended"));
        assert!(shared.lock().init_seen);
        assert!(events.try_recv().is_err(), "nothing is flushed yet");
        let result = driver
            .prompt(TurnInput {
                id: InputId::from("i1"),
                text: "hello".to_owned(),
            })
            .await;
        assert!(
            matches!(result, Err(DriverError::TurnRunning)),
            "{result:?}"
        );
        assert!(requests.try_recv().is_err(), "nothing on stdin");
        let Ok(DriverEvent::TurnStarted { turn_id }) = events.try_recv() else {
            panic!("no TurnStarted before the refusal");
        };
        assert!(matches!(
            events.try_recv(),
            Ok(DriverEvent::TextDelta { .. })
        ));
        on_stdout_line(&shared, &result_line());
        shared.flush().await;
        assert_eq!(
            events.try_recv().ok(),
            Some(DriverEvent::TurnCompleted {
                turn_id,
                stop: StopReason::Completed,
                inputs: Vec::new(),
            })
        );
        assert!(shared.lock().parser.running_turn().is_none());
    }

    /// #153: after a stop request, `prompt` gives `Exited` and sends no
    /// `TurnStarted`; the input does not reach stdin.
    #[tokio::test(start_paused = true)]
    async fn a_prompt_after_a_stop_request_is_refused_with_no_turn() {
        let (mut driver, mut events, requests, _exit) =
            driver_with_session(true, Limits::default());
        let Some(mut requests) = requests else {
            unreachable!()
        };
        if let Some(session) = &driver.session {
            session.shared.lock().request_stop();
        }
        let result = driver
            .prompt(TurnInput {
                id: InputId::from("i1"),
                text: "hello".to_owned(),
            })
            .await;
        assert!(
            matches!(result, Err(DriverError::Exited { code: None })),
            "{result:?}"
        );
        assert!(events.try_recv().is_err(), "no TurnStarted");
        assert!(requests.try_recv().is_err(), "nothing on stdin");
        if let Some(session) = &driver.session {
            assert!(session.shared.lock().parser.running_turn().is_none());
        }
    }

    /// #153: a broken stdin at a prompt waits for the exit and gives
    /// `Exited` with its code. With no exit, the wait ends after `exit_wait`
    /// and `stop_limit`, and the result is still `Exited`.
    #[tokio::test(start_paused = true)]
    async fn a_broken_stdin_at_a_prompt_waits_for_the_exit() {
        let limits = Limits::default();
        let (mut driver, _events, _requests, exit) = driver_with_session(false, limits.clone());
        let exiter = tokio::spawn(async move {
            tokio::time::sleep(Duration::from_secs(2)).await;
            exit.send_replace(Some(ExitInfo {
                code: Some(3),
                signal: None,
            }));
            exit
        });
        let begin = Instant::now();
        let result = driver
            .prompt(TurnInput {
                id: InputId::from("i1"),
                text: "hello".to_owned(),
            })
            .await;
        assert!(
            matches!(result, Err(DriverError::Exited { code: Some(3) })),
            "{result:?}"
        );
        assert_eq!(Instant::now() - begin, Duration::from_secs(2));
        let _exit = exiter.await.unwrap();
        // The stop was requested: a later prompt is refused at once.
        if let Some(session) = &driver.session {
            assert!(session.shared.lock().stop_requested);
        }

        // No exit at all: `Exited` after the two limits.
        let (mut driver, _events, _requests, _exit) = driver_with_session(false, limits.clone());
        let begin = Instant::now();
        let result = driver
            .prompt(TurnInput {
                id: InputId::from("i1"),
                text: "hello".to_owned(),
            })
            .await;
        assert!(
            matches!(result, Err(DriverError::Exited { code: None })),
            "{result:?}"
        );
        assert_eq!(Instant::now() - begin, limits.exit_wait + limits.stop_limit);
    }

    /// Review round 1 of PR #155, P2-1: a prompt write that runs out of time
    /// stays `Timeout`, not `Exited`. The writer task still holds the line,
    /// so the CLI can still read it (duty (b) of design 2.2). The stop is
    /// requested.
    #[tokio::test(start_paused = true)]
    async fn a_prompt_write_that_times_out_stays_timeout() {
        let limits = Limits {
            write: Duration::from_secs(1),
            ..Limits::default()
        };
        let (mut driver, _events, requests, _exit) = driver_with_session(true, limits);
        let Some(mut requests) = requests else {
            unreachable!()
        };
        let result = driver
            .prompt(TurnInput {
                id: InputId::from("i1"),
                text: "hello there".to_owned(),
            })
            .await;
        assert!(
            matches!(result, Err(DriverError::Timeout(limit)) if limit == Duration::from_secs(1)),
            "{result:?}"
        );
        if let Some(session) = &driver.session {
            assert!(session.shared.lock().stop_requested);
        }
        // The line waits in the writer: it can still reach the CLI.
        let held = requests.try_recv().unwrap();
        assert!(held.line.contains("hello there"), "{}", held.line);
    }

    /// Review round 1 of PR #155, P3-2: after the exit of the process and
    /// before the reader ends the session, a prompt gets `Exited` with the
    /// exit code, and no `TurnStarted`.
    #[tokio::test(start_paused = true)]
    async fn a_prompt_after_the_exit_is_refused_before_the_reader_ends() {
        let (mut driver, mut events, requests, exit) = driver_with_session(true, Limits::default());
        let Some(mut requests) = requests else {
            unreachable!()
        };
        exit.send_replace(Some(ExitInfo {
            code: Some(5),
            signal: None,
        }));
        let result = driver
            .prompt(TurnInput {
                id: InputId::from("i1"),
                text: "hello".to_owned(),
            })
            .await;
        assert!(
            matches!(result, Err(DriverError::Exited { code: Some(5) })),
            "{result:?}"
        );
        assert!(events.try_recv().is_err(), "no TurnStarted");
        assert!(requests.try_recv().is_err(), "nothing on stdin");
    }

    /// Review round 1 of PR #155, P3-2: the end of stdout marks the process
    /// as going away at once, so a prompt in the wait for the exit status is
    /// refused.
    #[tokio::test(start_paused = true)]
    async fn the_end_of_stdout_refuses_later_prompts() {
        let rig = reader_rig(16, Limits::default());
        assert!(!rig.shared.lock().stop_requested);
        drop(rig.stdout);
        for _ in 0..20 {
            tokio::task::yield_now().await;
        }
        assert!(rig.shared.lock().stop_requested);
        // No exit yet: the reader still waits for it.
        assert!(!rig.task.is_finished());
        rig.exit.send_replace(exit_code(0));
        rig.task.await.unwrap();
        drop(rig.stderr_done);
    }

    /// #140, R11: after a broken pipe, `control` waits for the cause at most
    /// to the deadline of `start` (the 49 s bound), not `exit_wait`.
    #[tokio::test(start_paused = true)]
    async fn a_broken_pipe_waits_at_most_to_the_deadline() {
        let (events, _receiver) = mpsc::channel(4);
        let shared = Arc::new(Shared::new(
            events,
            State {
                ready: true,
                ..State::default()
            },
        ));
        let (writer, requests) = mpsc::channel(1);
        drop(requests);
        let (_exit_tx, exit) = watch::channel(None);
        let mut session = Session {
            shared,
            writer,
            exit,
            tasks: Vec::new(),
            _launch_dir: None,
            next_request: 0,
            peer: None,
        };
        let limits = Limits {
            exit_wait: Duration::from_secs(5),
            ..Limits::default()
        };
        let begin = Instant::now();
        let deadline = begin + Duration::from_secs(1);
        let error = session
            .control(
                ControlBody::Initialize,
                "initialize",
                &limits,
                Some(deadline),
                None,
            )
            .await
            .unwrap_err();
        assert!(matches!(error, DriverError::Process(_)), "{error:?}");
        assert_eq!(Instant::now(), deadline);
    }

    /// #140, R08: the drain keeps at most its cap, exactly.
    #[tokio::test(start_paused = true)]
    async fn the_drain_keeps_at_most_its_cap() {
        let input: &[u8] = b"123456789\n123456789\n123456789\n123456789\n";
        let mut lines = LineReader::new(input, 64);
        let rest = drain(&mut lines, Instant::now() + Duration::from_secs(1), 25).await;
        assert_eq!(rest.len(), 2);
        let mut lines = LineReader::new(input, 64);
        let rest = drain(&mut lines, Instant::now() + Duration::from_secs(1), 36).await;
        assert_eq!(rest.len(), 4);
    }

    /// A failed check of a `system/init` before `SessionReady` is the reason
    /// that `start` returns (review round 1, P3-4; round 2, N19).
    #[test]
    fn a_failed_init_check_before_ready_is_kept_as_the_reason() {
        let (events, _receiver) = mpsc::channel(4);
        let (stop, mut stops) = mpsc::channel(1);
        let shared = Shared::new(
            events,
            State {
                session_id: Some(SessionId::from("another")),
                stop: Some(stop),
                ..State::default()
            },
        );
        on_stdout_line(&shared, &init_line());
        let state = shared.lock();
        assert!(matches!(state.fatal, Some(reason) if reason.contains("session ID")));
        assert!(state.outbox.is_empty(), "no event before SessionReady");
        assert!(stops.try_recv().is_ok());
    }

    // -----------------------------------------------------------------
    // The end of the reader, with a pipe and no process
    // -----------------------------------------------------------------

    /// The reader with an in-memory pipe for stdout, and the exit status,
    /// the end of stderr and the events in the hands of the test.
    struct ReaderRig {
        shared: Arc<Shared>,
        stdout: tokio::io::DuplexStream,
        exit: watch::Sender<Option<ExitInfo>>,
        stderr_done: oneshot::Sender<()>,
        events: mpsc::Receiver<DriverEvent>,
        task: JoinHandle<()>,
    }

    fn reader_rig(capacity: usize, limits: Limits) -> ReaderRig {
        let (shared, events, _stops) = turn_state(capacity);
        let (stdout, pipe) = tokio::io::duplex(1 << 20);
        let (exit, exit_rx) = watch::channel(None);
        let (stderr_done, stderr_rx) = oneshot::channel();
        let task = tokio::spawn(read_stdout(
            Arc::clone(&shared),
            pipe,
            Reader {
                exit: exit_rx,
                stderr_done: stderr_rx,
                launch_dir: None,
                limits,
                member: MemberId::from("m"),
            },
        ));
        ReaderRig {
            shared,
            stdout,
            exit,
            stderr_done,
            events,
            task,
        }
    }

    fn exit_code(code: i32) -> Option<ExitInfo> {
        Some(ExitInfo {
            code: Some(code),
            signal: None,
        })
    }

    /// Review round 2, P2-1: the lines that stay in the pipe at the exit go
    /// to the supervisor, also when it is slow. The drain limit counts only
    /// the reading. The pipe stays open (a process that the CLI started
    /// holds it), so the reader must not wait for its end.
    #[tokio::test(start_paused = true)]
    async fn the_lines_left_at_the_exit_reach_a_slow_supervisor() {
        use tokio::io::AsyncWriteExt as _;
        let limits = Limits::default();
        let mut rig = reader_rig(1, limits.clone());
        let mut text = init_line() + "\n";
        for index in 0..40 {
            text += &(delta_line(&index.to_string()) + "\n");
        }
        text += &(result_line() + "\n");
        rig.stdout.write_all(text.as_bytes()).await.unwrap();
        // Let the reader fill the channel and wait in its flush.
        for _ in 0..20 {
            tokio::task::yield_now().await;
        }
        rig.exit.send_replace(exit_code(0));
        let begin = Instant::now();
        let mut got = Vec::new();
        while let Some(event) = tokio::time::timeout(Duration::from_secs(3600), rig.events.recv())
            .await
            .unwrap()
        {
            // A slow supervisor: much slower than the drain limit in total.
            tokio::time::sleep(Duration::from_millis(100)).await;
            let last = matches!(event, DriverEvent::Exited { .. });
            got.push(event);
            if last {
                break;
            }
        }
        let deltas = got
            .iter()
            .filter(|event| matches!(event, DriverEvent::TextDelta { .. }))
            .count();
        assert_eq!(deltas, 40, "{got:?}");
        assert!(
            got.iter().any(|event| matches!(
                event,
                DriverEvent::TurnCompleted {
                    stop: StopReason::Completed,
                    ..
                }
            )),
            "{got:?}"
        );
        assert_eq!(got.last(), Some(&DriverEvent::Exited { code: Some(0) }));
        assert!(Instant::now() - begin > limits.exit_drain * 2);
        rig.task.await.unwrap();
        drop((rig.stdout, rig.stderr_done));
    }

    /// Review round 2, P3-1: a process that holds only stderr delays the end
    /// by the one drain of 1 s from the exit, not by `exit_wait` (5 s).
    #[tokio::test(start_paused = true)]
    async fn an_orphan_that_holds_stderr_delays_the_end_by_the_drain_only() {
        let limits = Limits::default();
        for stdout_open in [false, true] {
            let mut rig = reader_rig(16, limits.clone());
            let begin = Instant::now();
            rig.exit.send_replace(exit_code(1));
            let stdout = if stdout_open {
                Some(rig.stdout)
            } else {
                drop(rig.stdout);
                None
            };
            let got = loop {
                let event = rig.events.recv().await.unwrap();
                if matches!(event, DriverEvent::Exited { .. }) {
                    break event;
                }
            };
            assert_eq!(got, DriverEvent::Exited { code: Some(1) });
            let took = Instant::now() - begin;
            assert!(
                took <= limits.exit_drain + Duration::from_millis(10),
                "stdout open: {stdout_open}: {took:?}"
            );
            rig.task.await.unwrap();
            drop((stdout, rig.stderr_done));
        }
    }

    /// The drop rule of design 2.2 for the outbox, with no process: a
    /// producer pushes and flushes on one worker, a consumer drains on
    /// another, and the test closes the state as `Drop` and `shutdown` do.
    /// After `close` returned, the test sends a marker on a clone of the
    /// sender. No event of the producer may come after the marker. A flush
    /// that checks the state and sends in two steps fails this test (review
    /// of PR #125, P2-4).
    #[tokio::test(flavor = "multi_thread", worker_threads = 4)]
    async fn no_event_goes_out_after_close_returned_under_stress() {
        const MARKER: &str = "marker";
        let mut late_rounds = Vec::new();
        for round in 0..20_000_u32 {
            let (events, mut receiver) = mpsc::channel(4);
            let shared = Arc::new(Shared::new(events.clone(), State::default()));
            let producer = tokio::spawn({
                let shared = Arc::clone(&shared);
                async move {
                    for index in 0..64 {
                        shared.lock().push(DriverEvent::TextDelta {
                            text: index.to_string(),
                        });
                        if !shared.flush().await {
                            return;
                        }
                    }
                }
            });
            let consumer = tokio::spawn(async move {
                let mut seen_marker = false;
                let mut late = 0_u32;
                while let Some(event) = receiver.recv().await {
                    match event {
                        DriverEvent::TextDelta { text } if text == MARKER => seen_marker = true,
                        _ if seen_marker => late += 1,
                        _ => {}
                    }
                }
                late
            });
            for _ in 0..(round % 13) {
                tokio::task::yield_now().await;
            }
            shared.lock().close();
            events
                .send(DriverEvent::TextDelta {
                    text: MARKER.to_owned(),
                })
                .await
                .unwrap();
            drop(events);
            producer.abort();
            let _ = producer.await;
            drop(shared);
            let late = consumer.await.unwrap();
            if late > 0 {
                late_rounds.push(round);
            }
        }
        assert!(
            late_rounds.is_empty(),
            "events after close in rounds {late_rounds:?}"
        );
    }

    // -----------------------------------------------------------------
    // M3 (#274): permission requests, interrupt, compact, the window
    // -----------------------------------------------------------------

    /// A driver with a ready session and no process, a running turn of the
    /// prompt `wire-1` with its `system/init`, the stdin requests, and the
    /// shared state. The reader writes its answers through `state.writer`.
    struct M3Rig {
        driver: ClaudeDriver,
        events: mpsc::Receiver<DriverEvent>,
        stdin: mpsc::Receiver<WriteRequest>,
        shared: Arc<Shared>,
        _exit: watch::Sender<Option<ExitInfo>>,
    }

    fn m3_rig(turn: bool) -> M3Rig {
        let (events, receiver) = mpsc::channel(64);
        let mut driver = ClaudeDriver::new(
            DriverContext {
                member: MemberId::from("m"),
                executable: PathBuf::from("/nonexistent/claude"),
                env: Arc::new(AgentEnv::default()),
                spawner: Arc::new(NoSpawner),
                scratch_dir: PathBuf::from("/nonexistent/scratch"),
                events: events.clone(),
                route: Route::Subscription,
            },
            Limits::default(),
            Vec::new(),
        );
        let (writer, stdin) = mpsc::channel(16);
        let shared = Arc::new(Shared::new(
            events,
            State {
                ready: true,
                session_id: Some(SessionId::from(SID)),
                writer: Some(writer.clone()),
                window_due: true,
                ..State::default()
            },
        ));
        if turn {
            start_prompted_turn(&mut shared.lock(), "input-1", "wire-1");
            on_stdout_line(&shared, &init_line());
        }
        let (exit_tx, exit) = watch::channel(None);
        driver.opened = true;
        driver.preset = PermissionPreset::Ask;
        driver.session = Some(Session {
            shared: Arc::clone(&shared),
            writer,
            exit,
            tasks: Vec::new(),
            _launch_dir: None,
            next_request: 0,
            peer: None,
        });
        M3Rig {
            driver,
            events: receiver,
            stdin,
            shared,
            _exit: exit_tx,
        }
    }

    impl M3Rig {
        /// The events in the outbox, in order.
        fn drain(&mut self) -> Vec<DriverEvent> {
            let mut state = self.shared.lock();
            let out: Vec<DriverEvent> = state.outbox.drain(..).map(|(_, event)| event).collect();
            state.flushed = state.pushed;
            drop(state);
            while self.events.try_recv().is_ok() {}
            out
        }

        fn line(&self, line: &str) {
            on_stdout_line(&self.shared, line);
        }

        /// The stdin lines that wait, each answered as written.
        fn written(&mut self) -> Vec<String> {
            let mut lines = Vec::new();
            while let Ok(request) = self.stdin.try_recv() {
                let _ = request.done.send(Ok(()));
                lines.push(request.line);
            }
            lines
        }
    }

    /// Runs a driver call that writes one line, and answers the write.
    async fn with_write<T>(
        stdin: &mut mpsc::Receiver<WriteRequest>,
        call: impl std::future::Future<Output = T>,
    ) -> (T, Vec<String>) {
        let mut lines = Vec::new();
        let mut call = std::pin::pin!(call);
        loop {
            tokio::select! {
                result = &mut call => {
                    while let Ok(request) = stdin.try_recv() {
                        let _ = request.done.send(Ok(()));
                        lines.push(request.line);
                    }
                    return (result, lines);
                }
                Some(request) = stdin.recv() => {
                    let _ = request.done.send(Ok(()));
                    lines.push(request.line);
                }
            }
        }
    }

    fn can_use_tool(id: &str, tool: &str, input: &Value, tool_use: &str) -> String {
        serde_json::json!({"type": "control_request", "request_id": id,
            "request": {"subtype": "can_use_tool", "tool_name": tool, "display_name": tool,
                "input": input, "description": "d", "tool_use_id": tool_use,
                "permission_suggestions": [{"type": "addRules", "behavior": "allow",
                    "destination": "localSettings"}]}})
        .to_string()
    }

    fn payload_of(line: &str) -> (String, Value) {
        let value: Value = serde_json::from_str(line).unwrap();
        assert_eq!(value["type"], "control_response", "{line}");
        assert_eq!(value["response"]["subtype"], "success", "{line}");
        (
            value["response"]["request_id"].as_str().unwrap().to_owned(),
            value["response"]["response"].clone(),
        )
    }

    fn interrupted_result() -> String {
        format!(
            r#"{{"type":"result","subtype":"error_during_execution","is_error":true,"terminal_reason":"aborted_streaming","num_turns":2,"session_id":"{SID}","permission_denials":[{{"tool_name":"Bash"}}]}}"#
        )
    }

    /// A request, its `PermissionRequest` with the key, Allow with the exact
    /// input, and a repeat that writes nothing. No answer holds
    /// `updatedPermissions`.
    #[tokio::test(start_paused = true)]
    async fn a_request_goes_out_with_its_key_and_allow_sends_the_exact_input() {
        let mut rig = m3_rig(true);
        rig.drain();
        let input = serde_json::json!({"command": "git commit -m x", "description": "Commit",
            "timeout": 9});
        rig.line(&can_use_tool("req-1", "Bash", &input, "toolu_1"));
        // The same request two times gives one event.
        rig.line(&can_use_tool("req-1", "Bash", &input, "toolu_1"));
        let events = rig.drain();
        let [DriverEvent::PermissionRequest(request)] = events.as_slice() else {
            panic!("{events:?}");
        };
        assert_eq!(request.id, PermissionId::from("req-1"));
        assert_eq!(request.tool, "Bash");
        assert_eq!(request.input, input);
        assert_eq!(
            request.key,
            r#"{"input":{"command":"git commit -m x"},"tool":"Bash"}"#
        );
        assert_eq!(request.note, None);
        assert!(
            rig.written().is_empty(),
            "the driver answers nothing by itself"
        );

        let (result, lines) = with_write(
            &mut rig.stdin,
            rig.driver
                .answer_permission(PermissionId::from("req-1"), Decision::Allow),
        )
        .await;
        result.unwrap();
        let [line] = lines.as_slice() else {
            panic!("{lines:?}")
        };
        let (id, payload) = payload_of(line);
        assert_eq!(id, "req-1");
        assert_eq!(
            payload,
            serde_json::json!({"behavior": "allow", "updatedInput": input})
        );
        assert!(!line.contains("updatedPermissions") && !line.contains("interrupt"));
        // A repeat, and an unknown ID: `Ok`, nothing written.
        for id in ["req-1", "req-unknown"] {
            let (result, lines) = with_write(
                &mut rig.stdin,
                rig.driver
                    .answer_permission(PermissionId::from(id), Decision::Allow),
            )
            .await;
            result.unwrap();
            assert!(lines.is_empty(), "{id}: {lines:?}");
        }
        // The answered request does not close at the end of the turn.
        rig.line(&result_line());
        let events = rig.drain();
        assert!(
            !events
                .iter()
                .any(|event| matches!(event, DriverEvent::PermissionClosed { .. })),
            "{events:?}"
        );
    }

    /// Two open requests (C4). Deny with a reason has no `interrupt`
    /// member; the other request closes at the `result` of the turn, before
    /// `TurnCompleted`.
    #[tokio::test(start_paused = true)]
    async fn two_open_requests_a_deny_and_a_close_at_the_result() {
        let mut rig = m3_rig(true);
        rig.drain();
        let a = serde_json::json!({"file_path": "/outside/a.txt"});
        let b = serde_json::json!({"file_path": "/outside/b.txt"});
        rig.line(&can_use_tool("req-a", "Read", &a, "toolu_a"));
        rig.line(&can_use_tool("req-b", "Read", &b, "toolu_b"));
        assert_eq!(rig.drain().len(), 2);
        assert_eq!(rig.shared.lock().requests.len(), 2);
        let (result, lines) = with_write(
            &mut rig.stdin,
            rig.driver.answer_permission(
                PermissionId::from("req-a"),
                Decision::Deny {
                    reason: Some("not that file".into()),
                },
            ),
        )
        .await;
        result.unwrap();
        let (_, payload) = payload_of(&lines[0]);
        assert_eq!(
            payload,
            serde_json::json!({"behavior": "deny", "message": "not that file"})
        );
        rig.line(&result_line());
        let events = rig.drain();
        assert!(
            matches!(
                events.as_slice(),
                [
                    DriverEvent::PermissionClosed { id },
                    DriverEvent::TurnCompleted { .. }
                ] if id.as_str() == "req-b"
            ),
            "{events:?}"
        );
        assert!(rig.shared.lock().requests.is_empty());
    }

    /// Stop turn (design-m3 10.2): `DenyAndStop` sends `interrupt: true`,
    /// the `aborted_streaming` result is `Interrupted`, and the interrupt
    /// after it sends nothing (no turn runs).
    #[tokio::test(start_paused = true)]
    async fn deny_and_stop_ends_the_turn_interrupted_and_a_late_interrupt_sends_nothing() {
        let mut rig = m3_rig(true);
        rig.drain();
        let input = serde_json::json!({"command": "touch c4-d.txt"});
        rig.line(&can_use_tool("req-s", "Bash", &input, "toolu_s"));
        rig.drain();
        let (result, lines) = with_write(
            &mut rig.stdin,
            rig.driver
                .answer_permission(PermissionId::from("req-s"), Decision::DenyAndStop),
        )
        .await;
        result.unwrap();
        let (_, payload) = payload_of(&lines[0]);
        assert_eq!(
            payload,
            serde_json::json!({"behavior": "deny", "message": "The human stopped this turn.",
                "interrupt": true})
        );
        rig.line(&interrupted_result());
        let events = rig.drain();
        assert!(
            matches!(
                events.as_slice(),
                [DriverEvent::TurnCompleted {
                    stop: StopReason::Interrupted,
                    ..
                }]
            ),
            "{events:?}"
        );
        let (result, lines) = with_write(&mut rig.stdin, rig.driver.interrupt()).await;
        result.unwrap();
        assert!(lines.is_empty(), "{lines:?}");
    }

    /// C4: an interrupt while a request waits. The interrupt is one control
    /// request with `cancel_queued: true`; `control_cancel_request` closes
    /// the request with no answer; the turn ends `Interrupted`.
    #[tokio::test(start_paused = true)]
    async fn an_interrupt_while_a_request_waits_closes_it_at_the_cancel() {
        let mut rig = m3_rig(true);
        rig.drain();
        let input = serde_json::json!({"command": "touch c4-c.txt"});
        rig.line(&can_use_tool("req-c", "Bash", &input, "toolu_c"));
        rig.drain();
        let (result, lines) = with_write(&mut rig.stdin, rig.driver.interrupt()).await;
        result.unwrap();
        let [line] = lines.as_slice() else {
            panic!("{lines:?}")
        };
        let value: Value = serde_json::from_str(line).unwrap();
        assert_eq!(value["type"], "control_request");
        assert_eq!(
            value["request"],
            serde_json::json!({"subtype": "interrupt", "cancel_queued": true})
        );
        rig.line(r#"{"type":"control_cancel_request","request_id":"req-c"}"#);
        rig.line(&format!(
            r#"{{"type":"control_response","response":{{"subtype":"success","request_id":{},"response":{{"still_queued":[],"cancelled":[]}}}}}}"#,
            value["request_id"]
        ));
        rig.line(&interrupted_result());
        let events = rig.drain();
        assert!(
            matches!(
                events.as_slice(),
                [
                    DriverEvent::PermissionClosed { id },
                    DriverEvent::TurnCompleted {
                        stop: StopReason::Interrupted,
                        ..
                    }
                ] if id.as_str() == "req-c"
            ),
            "{events:?}"
        );
        // The answer after the close writes nothing.
        let (result, lines) = with_write(
            &mut rig.stdin,
            rig.driver
                .answer_permission(PermissionId::from("req-c"), Decision::Allow),
        )
        .await;
        result.unwrap();
        assert!(lines.is_empty());
    }

    /// The exit of the process closes each open request before the failed
    /// end of the turn.
    #[tokio::test(start_paused = true)]
    async fn the_exit_closes_each_open_request() {
        let mut rig = m3_rig(true);
        rig.drain();
        rig.line(&can_use_tool(
            "req-x",
            "Write",
            &serde_json::json!({"file_path": "/a", "content": "c"}),
            "toolu_x",
        ));
        rig.drain();
        on_exit(&rig.shared, Some(1));
        let events = rig.drain();
        let kinds: Vec<&str> = events
            .iter()
            .map(|event| match event {
                DriverEvent::Error { .. } => "error",
                DriverEvent::PermissionClosed { .. } => "closed",
                DriverEvent::TurnCompleted { .. } => "end",
                DriverEvent::Exited { .. } => "exited",
                _ => "other",
            })
            .collect();
        assert_eq!(kinds, ["error", "closed", "end", "exited"], "{events:?}");
    }

    /// The tool result of the call of a request closes the request.
    #[tokio::test(start_paused = true)]
    async fn the_tool_result_of_a_request_closes_it() {
        let mut rig = m3_rig(true);
        rig.drain();
        rig.line(&can_use_tool(
            "req-t",
            "Bash",
            &serde_json::json!({"command": "ls"}),
            "toolu_t",
        ));
        rig.drain();
        rig.line(&format!(
            r#"{{"type":"user","message":{{"role":"user","content":[{{"type":"tool_result","tool_use_id":"toolu_t","is_error":true,"content":"x"}}]}},"parent_tool_use_id":null,"session_id":"{SID}"}}"#
        ));
        let events = rig.drain();
        assert!(
            matches!(
                events.as_slice(),
                [DriverEvent::PermissionClosed { id }, DriverEvent::ToolResult { .. }]
                    if id.as_str() == "req-t"
            ),
            "{events:?}"
        );
    }

    /// #263, decision 7: a request that is too large (a cut line with a
    /// readable `request_id`, or an input over the budget) is denied by its
    /// ID with the text of design-m3 5.2, and a recoverable `Error`
    /// follows. A request with no turn is denied with no `Error`. No answer
    /// of the driver holds `interrupt` or `updatedPermissions`.
    #[tokio::test(start_paused = true)]
    async fn a_request_that_the_driver_cannot_give_is_denied_by_its_id() {
        let mut rig = m3_rig(true);
        rig.drain();
        let head = br#"{"type":"control_request","request_id":"req-big","request":{"subtype":"can_use_tool","tool_name":"Write","input":{"content":"aaaa"#;
        on_line_bytes(
            &rig.shared,
            &Line {
                bytes: head.to_vec(),
                cut: true,
                total: MAX_LINE_BYTES + 1,
            },
        );
        let big = "y".repeat(crate::drivers::claude::protocol::MAX_KEPT_VALUE_BYTES + 10);
        rig.line(&can_use_tool(
            "req-cut",
            "Write",
            &serde_json::json!({"file_path": "/a", "content": big}),
            "toolu_cut",
        ));
        rig.line(r#"{"type":"control_request","request_id":"req-bad","request":{"subtype":"can_use_tool","input":{"a":1}}}"#);
        let events = rig.drain();
        assert_eq!(events.len(), 3, "{events:?}");
        for (event, text) in events.iter().zip([
            super::super::permissions::TOO_LARGE_MESSAGE,
            super::super::permissions::TOO_LARGE_MESSAGE,
            super::super::permissions::UNREADABLE_MESSAGE,
        ]) {
            assert_eq!(
                event,
                &DriverEvent::Error {
                    message: text.to_owned(),
                    kind: ErrorKind::Other,
                    recoverable: true,
                }
            );
        }
        let lines = rig.written();
        let answers: Vec<(String, Value)> = lines.iter().map(|line| payload_of(line)).collect();
        assert_eq!(
            answers,
            [
                (
                    "req-big".to_owned(),
                    serde_json::json!({"behavior": "deny", "message": super::super::permissions::TOO_LARGE_MESSAGE})
                ),
                (
                    "req-cut".to_owned(),
                    serde_json::json!({"behavior": "deny", "message": super::super::permissions::TOO_LARGE_MESSAGE})
                ),
                (
                    "req-bad".to_owned(),
                    serde_json::json!({"behavior": "deny", "message": super::super::permissions::UNREADABLE_MESSAGE})
                ),
            ]
        );
        assert!(rig.shared.lock().requests.is_empty());
        // No turn runs: a deny, and no event.
        rig.line(&result_line());
        rig.drain();
        rig.line(&can_use_tool(
            "req-idle",
            "Bash",
            &serde_json::json!({"command": "ls"}),
            "toolu_i",
        ));
        assert!(rig.drain().is_empty());
        let lines = rig.written();
        assert_eq!(payload_of(&lines[0]).0, "req-idle");
    }

    /// PRD 8.6 (5.1): no silence warning while a request waits; after the
    /// answer, the silence counts again from the answer.
    #[tokio::test(start_paused = true)]
    async fn the_silence_counts_again_after_the_answer() {
        let limits = short_limits();
        let mut rig = m3_rig(true);
        rig.line(&can_use_tool(
            "req-w",
            "Bash",
            &serde_json::json!({"command": "ls"}),
            "toolu_w",
        ));
        assert_eq!(timer_kind(&rig.shared, &limits), None);
        tokio::time::advance(limits.silence_warning * 2).await;
        assert_eq!(timer_kind(&rig.shared, &limits), None);
        let (result, _) = with_write(
            &mut rig.stdin,
            rig.driver
                .answer_permission(PermissionId::from("req-w"), Decision::Allow),
        )
        .await;
        result.unwrap();
        let next = next_timer(&rig.shared.lock(), &limits).unwrap();
        assert_eq!(next.1, Timer::Silence);
        assert!(next.0 >= Instant::now() + limits.silence_warning - Duration::from_secs(1));
    }

    /// C6: `get_context_usage` goes out at most one time: with the prompt
    /// after the first turn of the process. The `Usage` of a later turn has
    /// `maxTokens`; the first turn has no window.
    #[tokio::test(start_paused = true)]
    async fn the_window_is_asked_one_time_and_fills_later_usage() {
        let mut rig = m3_rig(false);
        let usage_turn = |rig: &mut M3Rig| {
            rig.line(&init_line());
            rig.line(&format!(
                r#"{{"type":"assistant","message":{{"id":"m1","model":"x","content":[],"usage":{{"input_tokens":10,"cache_read_input_tokens":20,"cache_creation_input_tokens":30,"output_tokens":1}}}},"parent_tool_use_id":null,"session_id":"{SID}"}}"#
            ));
            rig.line(&format!(
                r#"{{"type":"result","subtype":"success","is_error":false,"terminal_reason":"completed","num_turns":1,"session_id":"{SID}","usage":{{"input_tokens":10,"output_tokens":4,"cache_read_input_tokens":20,"cache_creation_input_tokens":30}}}}"#
            ));
            rig.drain()
                .into_iter()
                .find_map(|event| match event {
                    DriverEvent::Usage { context_window, .. } => Some(context_window),
                    _ => None,
                })
                .expect("a Usage")
        };
        let mut requests = Vec::new();
        let mut windows = Vec::new();
        for turn in 0..3 {
            let (result, lines) = with_write(
                &mut rig.stdin,
                rig.driver.prompt(TurnInput {
                    id: InputId::from(format!("in-{turn}")),
                    text: "hello".to_owned(),
                }),
            )
            .await;
            result.unwrap();
            let user: Value = serde_json::from_str(lines.last().unwrap()).unwrap();
            assert_eq!(user["type"], "user");
            for line in &lines[..lines.len() - 1] {
                let value: Value = serde_json::from_str(line).unwrap();
                assert_eq!(value["request"]["subtype"], "get_context_usage");
                requests.push(value["request_id"].as_str().unwrap().to_owned());
            }
            let wire = user["uuid"].as_str().unwrap().to_owned();
            rig.line(&lifecycle_line(&wire, "started"));
            if turn == 1 {
                // The reply comes while the second turn runs. It holds only
                // the counts after the parse.
                rig.line(&format!(
                    r#"{{"type":"control_response","response":{{"subtype":"success","request_id":"{}","response":{{"maxTokens":400000,"totalTokens":60,"memoryFiles":[{{"path":"/HOME/SECRET"}}]}}}}}}"#,
                    requests[0]
                ));
            }
            windows.push(usage_turn(&mut rig));
        }
        assert_eq!(requests.len(), 1, "{requests:?}");
        assert_eq!(windows, [None, Some(400_000), Some(400_000)]);
    }

    /// `/compact` (#6): success only with a boundary or `compact_result`
    /// before the `result`; the `Compacted { Requested }` event goes out
    /// before the return. A `/compact` that does nothing is an error.
    #[tokio::test(start_paused = true)]
    async fn compact_waits_for_its_result_and_needs_a_compaction() {
        // (compact_result, boundary): with no boundary, the driver gives the
        // `Compacted` event itself (review round 1 of PR #291, P3-2).
        for (compacts, boundary) in [(true, true), (true, false), (false, false)] {
            let mut rig = m3_rig(false);
            let shared = Arc::clone(&rig.shared);
            let feeder = async {
                // Wait for the write of the command.
                let line = next_write(&mut rig.stdin).await;
                let value: Value = serde_json::from_str(&line).unwrap();
                assert_eq!(value["message"]["content"], "/compact Keep the port.");
                if compacts {
                    on_stdout_line(
                        &shared,
                        &format!(
                            r#"{{"type":"system","subtype":"status","status":"compacting","session_id":"{SID}"}}"#
                        ),
                    );
                    on_stdout_line(
                        &shared,
                        &format!(
                            r#"{{"type":"system","subtype":"status","status":null,"compact_result":"success","session_id":"{SID}"}}"#
                        ),
                    );
                }
                on_stdout_line(&shared, &init_line());
                if boundary {
                    on_stdout_line(
                        &shared,
                        &format!(
                            r#"{{"type":"system","subtype":"compact_boundary","session_id":"{SID}","compact_metadata":{{"trigger":"manual","pre_tokens":11049}}}}"#
                        ),
                    );
                    on_stdout_line(
                        &shared,
                        &format!(
                            r#"{{"type":"user","message":{{"role":"user","content":"SUMMARY-TEXT"}},"parent_tool_use_id":null,"isSynthetic":true,"session_id":"{SID}"}}"#
                        ),
                    );
                }
                on_stdout_line(
                    &shared,
                    &format!(
                        r#"{{"type":"result","subtype":"success","is_error":false,"num_turns":0,"result":"","local_command":"compact","session_id":"{SID}"}}"#
                    ),
                );
                if compacts {
                    // #458: the context request after the step.
                    let line = next_write(&mut rig.stdin).await;
                    on_stdout_line(&shared, &context_reply(&line, 4748));
                }
            };
            let (result, ()) = tokio::join!(
                rig.driver.compact(Some("Keep\nthe port.".to_owned())),
                feeder
            );
            let events: Vec<DriverEvent> =
                std::iter::from_fn(|| rig.events.try_recv().ok()).collect();
            if compacts {
                result.unwrap();
                assert_eq!(
                    events,
                    [
                        DriverEvent::Compacted {
                            cause: crate::drivers::CompactionCause::Requested,
                            before_tokens: boundary.then_some(11049)
                        },
                        // No turn ran in this process: no window yet.
                        DriverEvent::Usage {
                            context_tokens: 4748,
                            context_window: None,
                            input: 0,
                            output: 0,
                        }
                    ]
                );
            } else {
                assert!(
                    matches!(result, Err(DriverError::Protocol(_))),
                    "{result:?}"
                );
                assert!(events.is_empty(), "{events:?}");
            }
            assert!(rig.shared.lock().parser.running_turn().is_none());
            // One request for the step, also with no boundary (#458).
            assert!(rig.written().is_empty(), "{compacts} {boundary}");
        }
    }

    /// The next stdin line, answered as written. A line that does not come
    /// fails the test after a limit (paused time moves to it), and does not
    /// hang it.
    async fn next_write(stdin: &mut mpsc::Receiver<WriteRequest>) -> String {
        let request = tokio::time::timeout(Duration::from_secs(60), stdin.recv())
            .await
            .expect("a stdin line in time")
            .expect("an open stdin");
        let _ = request.done.send(Ok(()));
        request.line
    }

    /// The reply of the CLI to the `get_context_usage` request `line`, with
    /// a setup list that the driver must not keep.
    fn context_reply(line: &str, total: u64) -> String {
        context_reply_with(line, total, 400_000)
    }

    fn context_reply_with(line: &str, total: u64, max: u64) -> String {
        let value: Value = serde_json::from_str(line).unwrap();
        assert_eq!(value["type"], "control_request", "{line}");
        assert_eq!(value["request"]["subtype"], "get_context_usage", "{line}");
        format!(
            r#"{{"type":"control_response","response":{{"subtype":"success","request_id":{},"response":{{"maxTokens":{max},"totalTokens":{total},"memoryFiles":[{{"path":"/HOME/SECRET"}}]}}}}}}"#,
            value["request_id"]
        )
    }

    fn compact_lines(trigger: &str) -> [String; 2] {
        [
            format!(
                r#"{{"type":"system","subtype":"status","status":"compacting","session_id":"{SID}"}}"#
            ),
            format!(
                r#"{{"type":"system","subtype":"compact_boundary","session_id":"{SID}","compact_metadata":{{"trigger":"{trigger}","pre_tokens":11100}}}}"#
            ),
        ]
    }

    /// The `/compact` step of the recording, with its `result`.
    fn compact_step(shared: &Shared) {
        for line in compact_lines("manual") {
            on_stdout_line(shared, &line);
        }
        on_stdout_line(
            shared,
            &format!(
                r#"{{"type":"result","subtype":"success","is_error":false,"num_turns":0,"result":"","local_command":"compact","session_id":"{SID}"}}"#
            ),
        );
    }

    /// A whole turn of the prompt `wire` with its `Usage` (60 tokens); the
    /// `context_window` of that `Usage`.
    fn usage_turn(rig: &mut M3Rig, wire: &str) -> Option<u64> {
        start_prompted_turn(&mut rig.shared.lock(), "input-u", wire);
        rig.line(&init_line());
        rig.line(&format!(
            r#"{{"type":"assistant","message":{{"id":"m-{wire}","model":"x","content":[],"usage":{{"input_tokens":10,"cache_read_input_tokens":20,"cache_creation_input_tokens":30,"output_tokens":1}}}},"parent_tool_use_id":null,"session_id":"{SID}"}}"#
        ));
        rig.line(&format!(
            r#"{{"type":"result","subtype":"success","is_error":false,"terminal_reason":"completed","num_turns":1,"session_id":"{SID}","usage":{{"input_tokens":10,"output_tokens":4,"cache_read_input_tokens":20,"cache_creation_input_tokens":30}}}}"#
        ));
        let usages: Vec<Option<u64>> = rig
            .drain()
            .into_iter()
            .filter_map(|event| match event {
                DriverEvent::Usage {
                    context_tokens: 60,
                    context_window,
                    ..
                } => Some(context_window),
                _ => None,
            })
            .collect();
        let [window] = usages.as_slice() else {
            panic!("{usages:?}")
        };
        *window
    }

    /// #458: after a requested compaction, one `get_context_usage` request
    /// goes out after the `result` of the step. Its `Usage` (the
    /// `totalTokens`, no spend) comes after `Compacted` and before
    /// `compact` returns. Review of PR #460, P2-1: the reply does not change
    /// a known window, also with another `maxTokens`; the `Usage` and each
    /// later `Usage` keep the known window. A second reply gives nothing.
    #[tokio::test(start_paused = true)]
    async fn compact_asks_the_context_after_its_step_and_keeps_the_window() {
        let mut rig = m3_rig(false);
        {
            // A turn of this process ended, and its window request was
            // answered.
            let mut state = rig.shared.lock();
            state.turn_since_due = true;
            state.window_due = false;
            state.window = Some(400_000);
        }
        let shared = Arc::clone(&rig.shared);
        let feeder = async {
            next_write(&mut rig.stdin).await;
            compact_step(&shared);
            let line = next_write(&mut rig.stdin).await;
            // The request goes out after the `result` of the step.
            assert!(!shared.lock().parser.command_pending());
            assert!(
                shared
                    .lock()
                    .outbox
                    .iter()
                    .any(|(_, event)| matches!(event, DriverEvent::Compacted { .. }))
            );
            on_stdout_line(&shared, &context_reply_with(&line, 4748, 1_000_000));
            line
        };
        let (result, line) = tokio::join!(rig.driver.compact(None), feeder);
        result.unwrap();
        let events: Vec<DriverEvent> = std::iter::from_fn(|| rig.events.try_recv().ok()).collect();
        assert_eq!(
            events,
            [
                DriverEvent::Compacted {
                    cause: crate::drivers::CompactionCause::Requested,
                    before_tokens: Some(11100)
                },
                DriverEvent::Usage {
                    context_tokens: 4748,
                    context_window: Some(400_000),
                    input: 0,
                    output: 0,
                }
            ]
        );
        assert!(rig.written().is_empty(), "one request for the compaction");
        {
            let state = rig.shared.lock();
            assert_eq!(state.window, Some(400_000));
            assert!(!state.window_due);
            assert!(state.window_request.is_none());
        }
        // A second reply to the same request gives no event.
        rig.line(&context_reply_with(&line, 4748, 1_000_000));
        assert!(rig.drain().is_empty());
        // A later turn keeps the known window, and sends no request.
        assert_eq!(usage_turn(&mut rig, "wire-2"), Some(400_000));
        assert!(rig.written().is_empty());
    }

    /// #458: a missing reply does not fail the compaction: `compact` returns
    /// `Ok` after its own time limit, with only `Compacted`. A late reply
    /// still gives the `Usage` while no turn comes, and a reply in a turn
    /// gives none (the `result` of the turn measures).
    #[tokio::test(start_paused = true)]
    async fn a_missing_context_reply_does_not_fail_the_compaction() {
        for late_in_turn in [false, true] {
            let mut rig = m3_rig(false);
            let shared = Arc::clone(&rig.shared);
            let feeder = async {
                next_write(&mut rig.stdin).await;
                compact_step(&shared);
                next_write(&mut rig.stdin).await
            };
            let started = Instant::now();
            let (result, line) = tokio::join!(rig.driver.compact(None), feeder);
            result.unwrap();
            assert!(started.elapsed() >= Limits::default().context_after_compact);
            let events: Vec<DriverEvent> =
                std::iter::from_fn(|| rig.events.try_recv().ok()).collect();
            assert!(
                matches!(events.as_slice(), [DriverEvent::Compacted { .. }]),
                "{events:?}"
            );
            if late_in_turn {
                start_prompted_turn(&mut rig.shared.lock(), "input-1", "wire-1");
                rig.drain();
            }
            rig.line(&context_reply(&line, 4748));
            let events = rig.drain();
            if late_in_turn {
                assert!(events.is_empty(), "{events:?}");
            } else {
                assert_eq!(
                    events,
                    [DriverEvent::Usage {
                        context_tokens: 4748,
                        context_window: None,
                        input: 0,
                        output: 0,
                    }]
                );
            }
            assert!(rig.written().is_empty());
        }
    }

    /// Review of PR #460, P2-2: a request after a compaction that gets no
    /// reply does not block the window request. The first turn ended, the
    /// window is not known yet, and `compact` gets no reply: the next prompt
    /// writes the window request before its user line, and that reply gives
    /// the window.
    #[tokio::test(start_paused = true)]
    async fn a_measure_request_with_no_reply_does_not_block_the_window_request() {
        let mut rig = m3_rig(false);
        rig.shared.lock().turn_since_due = true;
        let shared = Arc::clone(&rig.shared);
        let feeder = async {
            next_write(&mut rig.stdin).await;
            compact_step(&shared);
            next_write(&mut rig.stdin).await;
        };
        let (result, ()) = tokio::join!(rig.driver.compact(None), feeder);
        result.unwrap();
        assert!(rig.shared.lock().window_request.is_some(), "no reply came");
        rig.drain();
        let (result, lines) = with_write(
            &mut rig.stdin,
            rig.driver.prompt(TurnInput {
                id: InputId::from("in-1"),
                text: "hello".to_owned(),
            }),
        )
        .await;
        result.unwrap();
        let [window_line, user_line] = lines.as_slice() else {
            panic!("{lines:?}")
        };
        let user: Value = serde_json::from_str(user_line).unwrap();
        assert_eq!(user["type"], "user");
        rig.line(&context_reply(window_line, 60));
        let state = rig.shared.lock();
        assert_eq!(state.window, Some(400_000));
        assert!(!state.window_due);
        assert!(state.outbox.is_empty(), "the window reply gives no Usage");
    }

    /// Review of PR #460, P3-1: a prompt or a new turn ends the measure of a
    /// waiting request after a compaction. Its reply after that whole turn
    /// gives no `Usage` with the older count; the `result` of the turn gave
    /// the value.
    #[tokio::test(start_paused = true)]
    async fn a_reply_after_a_later_turn_gives_no_older_count() {
        let mut rig = m3_rig(true);
        rig.line(&result_line());
        rig.drain();
        // The idle compaction: the reader asks, and no reply comes yet.
        for line in compact_lines("auto") {
            rig.line(&line);
        }
        rig.drain();
        let lines = rig.written();
        let [line] = lines.as_slice() else {
            panic!("{lines:?}")
        };
        assert_eq!(usage_turn(&mut rig, "wire-2"), None);
        rig.line(&context_reply(line, 4748));
        let events = rig.drain();
        assert!(events.is_empty(), "{events:?}");
        assert!(rig.shared.lock().window_request.is_none());
    }

    /// #458: a compaction of the CLI in a running turn sends no request: the
    /// `result` of the turn gives the `Usage`. A compaction with no turn
    /// (the idle compaction of the CLI) sends one request, and its reply
    /// gives the `Usage` with the known window (none here), and leaves the
    /// window request due.
    #[tokio::test(start_paused = true)]
    async fn a_provider_compaction_asks_the_context_only_with_no_turn() {
        let mut rig = m3_rig(true);
        rig.drain();
        for line in compact_lines("auto") {
            rig.line(&line);
        }
        assert_eq!(
            rig.drain(),
            [DriverEvent::Compacted {
                cause: crate::drivers::CompactionCause::Provider,
                before_tokens: Some(11100)
            }]
        );
        assert!(rig.written().is_empty(), "no request in a turn");
        rig.line(&result_line());
        let events = rig.drain();
        assert!(
            events
                .iter()
                .any(|event| matches!(event, DriverEvent::TurnCompleted { .. })),
            "{events:?}"
        );
        assert!(rig.written().is_empty());

        // No turn runs now: the idle compaction.
        for line in compact_lines("auto") {
            rig.line(&line);
        }
        assert_eq!(rig.drain().len(), 1);
        let lines = rig.written();
        let [line] = lines.as_slice() else {
            panic!("{lines:?}")
        };
        rig.line(&context_reply(line, 5014));
        assert_eq!(
            rig.drain(),
            [DriverEvent::Usage {
                context_tokens: 5014,
                context_window: None,
                input: 0,
                output: 0,
            }]
        );
        {
            let state = rig.shared.lock();
            assert_eq!(state.window, None);
            assert!(state.window_due);
        }
        // One request for each compaction.
        rig.line(&context_reply(line, 5014));
        assert!(rig.drain().is_empty());
        assert!(rig.written().is_empty());
    }

    /// `set_model` and `set_permission_preset` need no turn; the default of
    /// the CLI and a change to or from Full auto need a new process.
    #[tokio::test(start_paused = true)]
    async fn restart_needed_for_the_cli_default_and_for_full_auto() {
        let mut rig = m3_rig(false);
        rig.driver.model = Some("haiku".to_owned());
        assert!(matches!(
            rig.driver.set_model(None, None).await,
            Err(DriverError::RestartNeeded(_))
        ));
        rig.driver.effort = Some(Effort::Low);
        assert!(matches!(
            rig.driver.set_model(Some("haiku"), None).await,
            Err(DriverError::RestartNeeded(_))
        ));
        assert!(matches!(
            rig.driver
                .set_permission_preset(PermissionPreset::FullAuto)
                .await,
            Err(DriverError::RestartNeeded(_))
        ));
        rig.driver.preset = PermissionPreset::FullAuto;
        assert!(matches!(
            rig.driver
                .set_permission_preset(PermissionPreset::Ask)
                .await,
            Err(DriverError::RestartNeeded(_))
        ));
        // The same preset is no change.
        rig.driver
            .set_permission_preset(PermissionPreset::FullAuto)
            .await
            .unwrap();
        assert!(rig.written().is_empty());
        // A running turn refuses each of them.
        start_prompted_turn(&mut rig.shared.lock(), "input-9", "wire-9");
        assert!(matches!(
            rig.driver
                .set_permission_preset(PermissionPreset::EditWorktree)
                .await,
            Err(DriverError::TurnRunning)
        ));
        assert!(matches!(
            rig.driver.compact(None).await,
            Err(DriverError::TurnRunning)
        ));
        assert_eq!(
            rig.driver.capabilities(),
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
        );
    }

    /// Review round 1 of PR #291, P1-1 (design-m3 5.1): the actor drops a
    /// side call at `SIDE_CALL_LIMIT`. The line is in the write queue, the
    /// driver refuses no later call, a repeat returns `Ok`, and the next
    /// prompt works.
    #[tokio::test(start_paused = true)]
    async fn a_dropped_side_call_loses_no_line_and_blocks_no_later_call() {
        let side_limit = Duration::from_secs(2);
        let mut rig = m3_rig(true);
        rig.drain();
        rig.line(&can_use_tool(
            "req-d",
            "Bash",
            &serde_json::json!({"command": "ls"}),
            "toolu_d",
        ));
        rig.drain();
        // The CLI does not read stdin: the actor drops each call.
        let dropped = tokio::time::timeout(
            side_limit,
            rig.driver
                .answer_permission(PermissionId::from("req-d"), Decision::DenyAndStop),
        )
        .await;
        assert!(dropped.is_err(), "{dropped:?}");
        assert!(rig.shared.lock().requests.is_empty());
        let dropped = tokio::time::timeout(side_limit, rig.driver.interrupt()).await;
        assert!(dropped.is_err(), "{dropped:?}");
        // Both lines are in the queue, in order.
        let queued = rig.written();
        assert_eq!(queued.len(), 2, "{queued:?}");
        assert!(queued[0].contains(r#""interrupt":true"#), "{}", queued[0]);
        assert!(
            queued[1].contains(r#""subtype":"interrupt""#),
            "{}",
            queued[1]
        );
        // A repeat of each returns `Ok`; the answer writes nothing.
        let (result, lines) = with_write(
            &mut rig.stdin,
            rig.driver
                .answer_permission(PermissionId::from("req-d"), Decision::DenyAndStop),
        )
        .await;
        result.unwrap();
        assert!(lines.is_empty(), "{lines:?}");
        let (result, _) = with_write(&mut rig.stdin, rig.driver.interrupt()).await;
        result.unwrap();
        // The turn ends; the next prompt works.
        rig.line(&interrupted_result());
        rig.drain();
        let (result, lines) = with_write(
            &mut rig.stdin,
            rig.driver.prompt(TurnInput {
                id: InputId::from("in-2"),
                text: "next".to_owned(),
            }),
        )
        .await;
        result.unwrap();
        assert!(lines.iter().any(|line| line.contains(r#""type":"user""#)));
    }

    /// P2-1: Stop turn between the write of a prompt and the `started` line
    /// of its turn (#201). The stop waits, and goes out at the start.
    #[tokio::test(start_paused = true)]
    async fn an_interrupt_before_the_start_of_the_turn_goes_out_at_the_start() {
        let mut rig = m3_rig(false);
        let (result, lines) = with_write(
            &mut rig.stdin,
            rig.driver.prompt(TurnInput {
                id: InputId::from("in-1"),
                text: "hello".to_owned(),
            }),
        )
        .await;
        result.unwrap();
        let user: Value = serde_json::from_str(lines.last().unwrap()).unwrap();
        let wire = user["uuid"].as_str().unwrap().to_owned();
        let (result, lines) = with_write(&mut rig.stdin, rig.driver.interrupt()).await;
        result.unwrap();
        assert!(lines.is_empty(), "{lines:?}");
        assert!(rig.shared.lock().stop_pending);
        rig.line(&lifecycle_line(&wire, "started"));
        let lines = rig.written();
        let [line] = lines.as_slice() else {
            panic!("{lines:?}")
        };
        let value: Value = serde_json::from_str(line).unwrap();
        assert_eq!(
            value["request"],
            serde_json::json!({"subtype": "interrupt", "cancel_queued": true})
        );
        assert!(!rig.shared.lock().stop_pending);
        rig.line(&init_line());
        rig.line(&interrupted_result());
        let events = rig.drain();
        assert!(
            matches!(
                events.last(),
                Some(DriverEvent::TurnCompleted {
                    stop: StopReason::Interrupted,
                    ..
                })
            ),
            "{events:?}"
        );
        // A stop with no prompt and no turn sends nothing and waits for
        // nothing.
        let (result, lines) = with_write(&mut rig.stdin, rig.driver.interrupt()).await;
        result.unwrap();
        assert!(lines.is_empty() && !rig.shared.lock().stop_pending);
    }

    /// P2-3: a failed write of an answer. The request leaves the list, no
    /// `PermissionClosed` goes out, and the driver asks the process to stop:
    /// the exit then ends the turn.
    #[tokio::test(start_paused = true)]
    async fn a_failed_answer_write_asks_for_a_stop() {
        let mut rig = m3_rig(true);
        let (stop, mut stops) = mpsc::channel(1);
        rig.shared.lock().stop = Some(stop);
        rig.drain();
        rig.line(&can_use_tool(
            "req-f",
            "Bash",
            &serde_json::json!({"command": "ls"}),
            "toolu_f",
        ));
        rig.drain();
        let stdin = &mut rig.stdin;
        let fail = async {
            let request = stdin.recv().await.unwrap();
            let _ = request
                .done
                .send(Err(io::Error::from(io::ErrorKind::BrokenPipe)));
        };
        let (result, ()) = tokio::join!(
            rig.driver
                .answer_permission(PermissionId::from("req-f"), Decision::Allow),
            fail
        );
        assert!(matches!(result, Err(DriverError::Process(_))), "{result:?}");
        assert!(rig.shared.lock().requests.is_empty());
        assert!(rig.shared.lock().stop_requested);
        assert!(stops.try_recv().is_ok(), "no stop request");
        assert!(rig.drain().is_empty());
        on_exit(&rig.shared, None);
        let events = rig.drain();
        assert!(
            !events
                .iter()
                .any(|event| matches!(event, DriverEvent::PermissionClosed { .. })),
            "{events:?}"
        );
        assert!(
            events.iter().any(|event| matches!(
                event,
                DriverEvent::TurnCompleted {
                    stop: StopReason::Failed,
                    ..
                }
            )),
            "{events:?}"
        );
    }

    // -----------------------------------------------------------------
    // M4 (#322): steer, the route of each turn, the fallback models
    // -----------------------------------------------------------------

    /// The directory of the fixture `turn-control/steer-l1` (2.1.341, #315).
    fn steer_l1_dir() -> PathBuf {
        Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("tests/fixtures/claude-2.1.341/turn-control/steer-l1")
    }

    fn fixture_lines(path: &Path) -> Vec<String> {
        std::fs::read_to_string(path)
            .unwrap()
            .lines()
            .filter(|line| !line.trim().is_empty())
            .map(str::to_owned)
            .collect()
    }

    /// The `uuid` of the one user line of `lines`.
    fn user_uuid(lines: &[String]) -> String {
        let users: Vec<Value> = lines
            .iter()
            .map(|line| serde_json::from_str::<Value>(line).unwrap())
            .filter(|value| value["type"] == "user")
            .collect();
        let [user] = users.as_slice() else {
            panic!("{lines:?}");
        };
        // Never `priority`: a steer waits for the next tool boundary.
        assert!(user.get("priority").is_none(), "{user}");
        user["uuid"].as_str().unwrap().to_owned()
    }

    /// The events of turns and of ended inputs, and each error.
    fn turn_events(events: &[DriverEvent]) -> Vec<DriverEvent> {
        events
            .iter()
            .filter(|event| {
                matches!(
                    event,
                    DriverEvent::TurnStarted { .. }
                        | DriverEvent::TurnCompleted { .. }
                        | DriverEvent::InputsCancelled { .. }
                        | DriverEvent::Error { .. }
                )
            })
            .cloned()
            .collect()
    }

    /// The acceptance replay of `turn-control/steer-l1` through the driver,
    /// in the recorded order of the stdin and stdout lines (`timeline.jsonl`).
    /// The driver writes each prompt, steer, answer and interrupt itself; the
    /// replay puts the IDs that the driver wrote in place of the recorded
    /// ones. Turn A: one `InputsCancelled` for the waiting steer only, then
    /// the stopped `TurnCompleted` with the prompt and the two started
    /// steers, although each of them gets `cancelled`. Turn B: the held
    /// steer runs as a turn with a new ID. No log line above debug holds a
    /// steered text.
    #[tokio::test(start_paused = true)]
    async fn the_steer_l1_replay_through_the_driver() {
        let logs = crate::logging::capture(tracing::Level::INFO);
        let dir = steer_l1_dir();
        let stdin: Vec<Value> = fixture_lines(&dir.join("stdin.jsonl"))
            .iter()
            .map(|line| serde_json::from_str(line).unwrap())
            .collect();
        let stdout = fixture_lines(&dir.join("stdout.jsonl"));
        let timeline = fixture_lines(&dir.join("timeline.jsonl"));
        let names = [
            "prompt-a", "steer-1", "steer-2", "steer-3", "prompt-b", "steer-4",
        ];
        let mut rig = m3_rig(false);
        let mut ids: Vec<(String, String)> = vec![(
            "00000000-0000-7000-8000-000000000001".to_owned(),
            SID.to_owned(),
        )];
        let mut users = 0;
        let mut prompts = Vec::new();
        let mut events = Vec::new();
        for entry in &timeline {
            let entry: Value = serde_json::from_str(entry).unwrap();
            let index = usize::try_from(entry["line"].as_u64().unwrap() - 1).unwrap();
            if entry["dir"] == "out" {
                let mut line = stdout[index].clone();
                for (recorded, ours) in &ids {
                    line = line.replace(recorded.as_str(), ours.as_str());
                }
                rig.line(&line);
                events.extend(rig.drain());
                continue;
            }
            let value = &stdin[index];
            match value["type"].as_str().unwrap() {
                "user" => {
                    let input = TurnInput {
                        id: InputId::from(names[users]),
                        text: value["message"]["content"].as_str().unwrap().to_owned(),
                    };
                    users += 1;
                    let running = rig.shared.lock().parser.running_turn().is_some();
                    let lines = if running {
                        let (result, lines) =
                            with_write(&mut rig.stdin, rig.driver.steer(input)).await;
                        result.unwrap();
                        lines
                    } else {
                        let (result, lines) =
                            with_write(&mut rig.stdin, rig.driver.prompt(input)).await;
                        prompts.push(result.unwrap());
                        lines
                    };
                    ids.push((
                        value["uuid"].as_str().unwrap().to_owned(),
                        user_uuid(&lines),
                    ));
                }
                "control_response" => {
                    let id = value["response"]["request_id"].as_str().unwrap();
                    let (result, lines) = with_write(
                        &mut rig.stdin,
                        rig.driver
                            .answer_permission(PermissionId::from(id), Decision::Allow),
                    )
                    .await;
                    result.unwrap();
                    assert_eq!(lines.len(), 1, "{lines:?}");
                }
                "control_request" => {
                    let (result, lines) = with_write(&mut rig.stdin, rig.driver.interrupt()).await;
                    result.unwrap();
                    let [line] = lines.as_slice() else {
                        panic!("{lines:?}");
                    };
                    let line: Value = serde_json::from_str(line).unwrap();
                    assert_eq!(line["request"]["cancel_queued"], true);
                    ids.push((
                        value["request_id"].as_str().unwrap().to_owned(),
                        line["request_id"].as_str().unwrap().to_owned(),
                    ));
                }
                other => panic!("stdin type {other}"),
            }
            events.extend(rig.drain());
        }
        assert_eq!(users, names.len());
        let turns = turn_events(&events);
        let input = |name: &str| InputId::from(name);
        let [
            DriverEvent::TurnStarted { turn_id: a },
            _,
            _,
            DriverEvent::TurnStarted { turn_id: b },
            _,
            DriverEvent::TurnStarted { turn_id: c },
            _,
        ] = turns.as_slice()
        else {
            panic!("{turns:?}");
        };
        assert_eq!(*a, prompts[0]);
        assert_eq!(*b, prompts[1]);
        assert!(c != a && c != b, "the held steer gets a new turn ID");
        assert_eq!(
            turns,
            [
                DriverEvent::TurnStarted { turn_id: a.clone() },
                DriverEvent::InputsCancelled {
                    inputs: vec![input("steer-3")]
                },
                DriverEvent::TurnCompleted {
                    turn_id: a.clone(),
                    stop: StopReason::Interrupted,
                    inputs: vec![input("prompt-a"), input("steer-1"), input("steer-2")],
                },
                DriverEvent::TurnStarted { turn_id: b.clone() },
                DriverEvent::TurnCompleted {
                    turn_id: b.clone(),
                    stop: StopReason::Completed,
                    inputs: vec![input("prompt-b")],
                },
                DriverEvent::TurnStarted { turn_id: c.clone() },
                DriverEvent::TurnCompleted {
                    turn_id: c.clone(),
                    stop: StopReason::Completed,
                    inputs: vec![input("steer-4")],
                },
            ]
        );
        {
            let state = rig.shared.lock();
            assert!(state.steer_inputs.is_empty());
            assert!(state.parser.queued_inputs().is_empty());
            assert!(!state.stop_requested);
        }
        let text = logs.text();
        for secret in ["PINEAPPLE", "MANGO", "LIME", "KIWI", "Urgent note"] {
            assert!(!text.contains(secret), "{secret} is in the log: {text}");
        }
    }

    /// A steer that no turn can take: `NotSteerable`, and nothing reaches
    /// stdin. No running turn, a turn of the CLI (#195), a slash command step
    /// of the driver, a turn that is ending, and a held steer that waits for
    /// its turn. After the exit: `Exited`.
    #[tokio::test(start_paused = true)]
    async fn a_steer_that_no_turn_can_take_writes_nothing() {
        let steer = |id: &str| TurnInput {
            id: InputId::from(id),
            text: "urgent".to_owned(),
        };
        let mut rig = m3_rig(false);
        let not_steerable = |result: DriverResult<()>| {
            assert!(
                matches!(result, Err(DriverError::NotSteerable(_))),
                "{result:?}"
            );
        };
        // No running turn.
        not_steerable(rig.driver.steer(steer("s0")).await);
        assert!(rig.written().is_empty());
        // A turn that the CLI started by itself.
        rig.line(&init_line());
        assert!(rig.shared.lock().parser.running_turn_by_cli());
        not_steerable(rig.driver.steer(steer("s1")).await);
        assert!(rig.written().is_empty());
        rig.line(&result_line());
        rig.drain();
        // A slash command step (`/compact`).
        rig.shared.lock().parser.on_command();
        not_steerable(rig.driver.steer(steer("s2")).await);
        assert!(rig.written().is_empty());
        rig.line(&result_line());
        rig.drain();
        // A delivery turn takes a steer; after the interrupt the turn is
        // ending.
        start_prompted_turn(&mut rig.shared.lock(), "input-2", "wire-2");
        rig.line(&init_line());
        let (result, lines) = with_write(&mut rig.stdin, rig.driver.steer(steer("s3"))).await;
        result.unwrap();
        let wire = user_uuid(&lines);
        let (result, lines) = with_write(&mut rig.stdin, rig.driver.interrupt()).await;
        result.unwrap();
        assert_eq!(lines.len(), 1);
        not_steerable(rig.driver.steer(steer("s4")).await);
        assert!(rig.written().is_empty());
        // The turn ends with no `result` that lists the steer: the CLI holds
        // it. No turn runs, so a steer is refused.
        rig.line(&result_line());
        let events = rig.drain();
        assert!(
            matches!(events.as_slice(), [DriverEvent::TurnCompleted { inputs, .. }]
                if inputs == &[InputId::from("input-2")]),
            "{events:?}"
        );
        not_steerable(rig.driver.steer(steer("s5")).await);
        assert!(rig.written().is_empty());
        // Stop turn while the steer is held: the interrupt goes out, and the
        // `cancelled` line ends the steer at once.
        let (result, lines) = with_write(&mut rig.stdin, rig.driver.interrupt()).await;
        result.unwrap();
        assert!(lines[0].contains(r#""cancel_queued":true"#), "{lines:?}");
        rig.line(&lifecycle_line(&wire, "cancelled"));
        assert_eq!(
            rig.drain(),
            [DriverEvent::InputsCancelled {
                inputs: vec![InputId::from("s3")]
            }]
        );
        assert!(rig.shared.lock().steer_inputs.is_empty());
        // Nothing waits now: an interrupt sends nothing.
        let (result, lines) = with_write(&mut rig.stdin, rig.driver.interrupt()).await;
        result.unwrap();
        assert!(lines.is_empty(), "{lines:?}");
        // A text that the CLI would run as a slash command.
        start_prompted_turn(&mut rig.shared.lock(), "input-3", "wire-3");
        rig.line(&init_line());
        let result = rig
            .driver
            .steer(TurnInput {
                id: InputId::from("s6"),
                text: "/compact".to_owned(),
            })
            .await;
        assert!(
            matches!(result, Err(DriverError::NotSteerable(_))),
            "{result:?}"
        );
        assert!(rig.written().is_empty());
        // The process is going away, then gone.
        rig.shared.lock().request_stop();
        not_steerable(rig.driver.steer(steer("s7")).await);
        rig._exit.send_replace(Some(ExitInfo {
            code: Some(2),
            signal: None,
        }));
        let result = rig.driver.steer(steer("s8")).await;
        assert!(
            matches!(result, Err(DriverError::Exited { code: Some(2) })),
            "{result:?}"
        );
        assert!(rig.written().is_empty());
    }

    /// A failed check of the turn, and a lost line, also end the turn: no
    /// steer goes in.
    #[tokio::test(start_paused = true)]
    async fn a_steer_into_a_failing_turn_is_not_steerable() {
        for mark in [0, 1] {
            let mut rig = m3_rig(true);
            {
                let mut state = rig.shared.lock();
                if mark == 0 {
                    state.turn_error_sent = true;
                } else {
                    state.line_lost();
                }
            }
            let result = rig
                .driver
                .steer(TurnInput {
                    id: InputId::from("s"),
                    text: "x".to_owned(),
                })
                .await;
            assert!(
                matches!(result, Err(DriverError::NotSteerable(_))),
                "{result:?}"
            );
            assert!(rig.written().is_empty());
        }
    }

    /// At an exit: a steer that the CLI cancelled in the turn ends with
    /// `InputsCancelled` before the failed `TurnCompleted`; a started steer
    /// is an input of that turn; a steer that waits ends with `Exited`. No
    /// input ends two times.
    #[tokio::test(start_paused = true)]
    async fn the_exit_ends_each_steered_input_one_time() {
        let mut rig = m3_rig(true);
        rig.drain();
        let mut wires = Vec::new();
        for id in ["s1", "s2", "s3"] {
            let (result, lines) = with_write(
                &mut rig.stdin,
                rig.driver.steer(TurnInput {
                    id: InputId::from(id),
                    text: format!("steer {id}"),
                }),
            )
            .await;
            result.unwrap();
            wires.push(user_uuid(&lines));
        }
        rig.line(&lifecycle_line(&wires[0], "cancelled"));
        rig.line(&lifecycle_line(&wires[2], "started"));
        assert!(rig.drain().is_empty());
        on_exit(&rig.shared, Some(1));
        let events = turn_events(&rig.drain());
        let ended: Vec<&DriverEvent> = events
            .iter()
            .filter(|event| !matches!(event, DriverEvent::Error { .. }))
            .collect();
        assert!(
            matches!(
                ended.as_slice(),
                [
                    DriverEvent::InputsCancelled { inputs: cancelled },
                    DriverEvent::TurnCompleted {
                        stop: StopReason::Failed,
                        inputs,
                        ..
                    },
                ] if cancelled == &[InputId::from("s1")]
                    && inputs == &[InputId::from("input-1"), InputId::from("s3")]
            ),
            "{events:?}"
        );
        assert!(rig.shared.lock().steer_inputs.is_empty());
    }

    fn init_with_source(source: &str) -> String {
        format!(
            r#"{{"type":"system","subtype":"init","session_id":"{SID}","apiKeySource":"{source}","served_by_anthropic":true,"mcp_servers":[{{"name":"room","status":"connected"}}],"capabilities":["msg_lifecycle_v1"]}}"#
        )
    }

    /// Signal 2 of each turn against the route of the session
    /// (`docs/design-m4.md`, section 6.3): a turn whose `system/init` does
    /// not show the route fails, and the process stops.
    #[tokio::test(start_paused = true)]
    async fn each_turn_is_checked_against_the_route_of_the_session() {
        let rows = [
            (Route::Subscription, "none", None),
            (
                Route::Subscription,
                "ANTHROPIC_API_KEY",
                Some("subscription"),
            ),
            (Route::Subscription, "apiKeyHelper", Some("subscription")),
            (Route::ApiKey, "ANTHROPIC_API_KEY", None),
            (Route::ApiKey, "none", Some("API key")),
            (Route::ApiKey, "apiKeyHelper", Some("API key")),
        ];
        for (route, source, problem) in rows {
            let (events, mut receiver) = mpsc::channel(64);
            let (stop, mut stops) = mpsc::channel(1);
            let shared = Shared::new(
                events,
                State {
                    ready: true,
                    session_id: Some(SessionId::from(SID)),
                    stop: Some(stop),
                    route: Some(route),
                    ..State::default()
                },
            );
            start_prompted_turn(&mut shared.lock(), "input-1", "wire-1");
            on_stdout_line(&shared, &init_with_source(source));
            shared.flush().await;
            let got: Vec<DriverEvent> = std::iter::from_fn(|| receiver.try_recv().ok()).collect();
            match problem {
                None => {
                    assert!(shared.lock().init_seen, "{route:?} {source}");
                    assert!(got.is_empty(), "{got:?}");
                    assert!(stops.try_recv().is_err());
                }
                Some(text) => {
                    assert!(
                        matches!(got.as_slice(), [DriverEvent::Error { message, recoverable: false, .. }]
                            if message.contains(text)),
                        "{route:?} {source}: {got:?}"
                    );
                    assert!(stops.try_recv().is_ok(), "{route:?} {source}");
                    // The turn ends failed at its `result`.
                    on_stdout_line(&shared, &result_line());
                    assert!(matches!(
                        shared.lock().outbox.back(),
                        Some((
                            _,
                            DriverEvent::TurnCompleted {
                                stop: StopReason::Failed,
                                ..
                            }
                        ))
                    ));
                }
            }
        }
    }

    /// The start check of each route (`docs/design-m4.md`, section 6.4).
    /// No credential is a login on the subscription route, and a failed route
    /// check on the API-key route.
    #[test]
    fn the_start_check_of_each_route() {
        let reply = |account: Value| serde_json::json!({ "account": account });
        let subscription = reply(serde_json::json!({"apiProvider": "firstParty",
            "email": "<email>", "subscriptionType": "<plan>"}));
        let key = reply(serde_json::json!({"apiProvider": "firstParty",
            "apiKeySource": "ANTHROPIC_API_KEY", "tokenSource": "claude.ai"}));
        let none = reply(serde_json::json!({"apiProvider": "firstParty", "tokenSource": "none"}));
        let helper = reply(serde_json::json!({"apiProvider": "firstParty",
            "apiKeySource": "apiKeyHelper", "tokenSource": "apiKeyHelper"}));
        let route_failed = |result: DriverResult<Route>| {
            assert!(
                matches!(
                    result,
                    Err(DriverError::StartCheck {
                        check: StartCheck::Route,
                        ..
                    })
                ),
                "{result:?}"
            );
        };
        assert_eq!(
            check_route(&subscription, Route::Subscription).unwrap(),
            Route::Subscription
        );
        route_failed(check_route(&subscription, Route::ApiKey));
        assert_eq!(check_route(&key, Route::ApiKey).unwrap(), Route::ApiKey);
        route_failed(check_route(&key, Route::Subscription));
        route_failed(check_route(&helper, Route::ApiKey));
        route_failed(check_route(&helper, Route::Subscription));
        assert!(matches!(
            check_route(&none, Route::Subscription),
            Err(DriverError::LoginNeeded(_))
        ));
        route_failed(check_route(&none, Route::ApiKey));
        // The text of a failure holds no account value.
        let Err(error) = check_route(&subscription, Route::ApiKey) else {
            unreachable!()
        };
        assert!(!format!("{error} {error:?}").contains("<email>"));
    }

    fn fallback() -> Vec<ModelInfo> {
        vec![ModelInfo {
            id: "fallback-a".to_owned(),
            display_name: "Fallback A".to_owned(),
            is_default: true,
            effort_levels: vec![Effort::Low],
        }]
    }

    /// A model list that the parser cannot read gives the fallback list of
    /// the catalog with `from_fallback: true` (`docs/design-m4.md`, section
    /// 5.2). With no fallback list the error stays. A readable list wins.
    #[tokio::test(start_paused = true)]
    async fn a_broken_model_list_gives_the_fallback_list() {
        let broken = models_from_initialize(&serde_json::json!({"models": "x"}))
            .map_err(|error| error.to_string());
        assert!(broken.is_err());
        let member = MemberId::from("m");
        assert_eq!(
            model_list(broken.clone(), &fallback(), &member).unwrap(),
            ModelList {
                models: fallback(),
                from_fallback: true
            }
        );
        assert!(matches!(
            model_list(broken.clone(), &[], &member),
            Err(DriverError::Protocol(_))
        ));
        let read = vec![ModelInfo {
            id: "cli-model".to_owned(),
            ..fallback()[0].clone()
        }];
        assert_eq!(
            model_list(Ok(read.clone()), &fallback(), &member).unwrap(),
            ModelList {
                models: read,
                from_fallback: false
            }
        );
        // The launch check and `set_model` accept a fallback model.
        check_model_values(
            &usable_models(&broken, &fallback()),
            Some("fallback-a"),
            Some(Effort::Low),
        )
        .unwrap();
        assert!(matches!(
            check_model_values(&usable_models(&broken, &[]), Some("fallback-a"), None),
            Err(DriverError::Protocol(_))
        ));
        // Through the driver: the list of the session.
        let mut rig = m3_rig(false);
        rig.driver.fallback_models = fallback();
        rig.driver.models = Some(broken);
        let list = rig.driver.list_models().await.unwrap();
        assert!(list.from_fallback);
        assert_eq!(list.models, fallback());
        rig.driver.fallback_models = Vec::new();
        assert!(matches!(
            rig.driver.list_models().await,
            Err(DriverError::Protocol(_))
        ));
    }

    /// P2-1 of the review of PR #343: while a steer is held (the next turn of
    /// the CLI), `compact`, `set_model` and `set_permission_preset` return
    /// `TurnRunning` and write nothing, as `prompt` does.
    #[tokio::test(start_paused = true)]
    async fn the_calls_of_an_idle_process_refuse_while_a_steer_is_held() {
        let mut rig = m3_rig(true);
        let (result, _) = with_write(
            &mut rig.stdin,
            rig.driver.steer(TurnInput {
                id: InputId::from("h"),
                text: "urgent".to_owned(),
            }),
        )
        .await;
        result.unwrap();
        rig.line(&result_line());
        rig.drain();
        assert_eq!(rig.shared.lock().parser.queued_inputs().len(), 1);
        assert!(matches!(
            rig.driver.compact(None).await,
            Err(DriverError::TurnRunning)
        ));
        assert!(matches!(
            rig.driver
                .set_permission_preset(PermissionPreset::EditWorktree)
                .await,
            Err(DriverError::TurnRunning)
        ));
        rig.driver.models = Some(Ok(fallback()));
        assert!(matches!(
            rig.driver
                .set_model(Some("fallback-a"), Some(Effort::Low))
                .await,
            Err(DriverError::TurnRunning)
        ));
        assert!(matches!(
            rig.driver
                .prompt(TurnInput {
                    id: InputId::from("p"),
                    text: "next".to_owned(),
                })
                .await,
            Err(DriverError::TurnRunning)
        ));
        assert!(rig.written().is_empty());
        assert!(!rig.shared.lock().parser.command_pending());
    }

    /// P3-4 of the review of PR #343: the accounting property of the parser,
    /// through the driver state (the `uuid` map, `end_turn`, `on_exit`).
    /// Each steer that the driver accepted ends exactly one time with the
    /// input ID of the supervisor: in a `TurnCompleted`, in an
    /// `InputsCancelled`, or at `Exited` (a steer that still waits).
    mod steer_property {
        use proptest::prelude::*;

        use super::*;

        #[derive(Debug, Clone)]
        enum Step {
            Prompt,
            Steer(u8),
            Started(u8),
            Cancelled(u8),
            Interrupt,
            Reply(u8),
            Result(u8),
            Aborted(u8),
            Exit,
        }

        fn step() -> impl Strategy<Value = Step> {
            prop_oneof![
                Just(Step::Prompt),
                (0u8..4).prop_map(Step::Steer),
                (0u8..4).prop_map(Step::Started),
                (0u8..4).prop_map(Step::Cancelled),
                Just(Step::Interrupt),
                (0u8..16).prop_map(Step::Reply),
                (0u8..16).prop_map(Step::Result),
                (0u8..16).prop_map(Step::Aborted),
                Just(Step::Exit),
            ]
        }

        fn steer_wire(k: u8) -> String {
            format!("wire-s{k}")
        }

        fn wires(mask: u8) -> Vec<String> {
            (0..4)
                .filter(|bit| mask & (1 << bit) != 0)
                .map(steer_wire)
                .collect()
        }

        fn new_state() -> Shared {
            let (events, _) = mpsc::channel(1);
            Shared::new(
                events,
                State {
                    ready: true,
                    session_id: Some(SessionId::from(SID)),
                    ..State::default()
                },
            )
        }

        proptest! {
            #![proptest_config(ProptestConfig::with_cases(256))]

            #[test]
            fn each_steer_ends_one_time_with_its_input(
                steps in proptest::collection::vec(step(), 0..40)
            ) {
                let mut shared = new_state();
                let mut accepted: Vec<InputId> = Vec::new();
                let mut ends: HashMap<InputId, usize> = HashMap::new();
                let mut prompts = 0;
                let mut interrupts = 0;
                let count = |events: Vec<DriverEvent>, ends: &mut HashMap<InputId, usize>| {
                    for event in events {
                        let inputs = match event {
                            DriverEvent::TurnCompleted { inputs, .. }
                            | DriverEvent::InputsCancelled { inputs } => inputs,
                            _ => continue,
                        };
                        for input in inputs {
                            prop_assert!(!input.as_str().starts_with("wire-"), "{input:?}");
                            if input.as_str().starts_with("steer-") {
                                *ends.entry(input).or_default() += 1;
                            }
                        }
                    }
                    Ok(())
                };
                for step in steps.iter().chain(std::iter::once(&Step::Exit)) {
                    let line = match step {
                        Step::Prompt => {
                            prompts += 1;
                            let mut state = shared.lock();
                            let wire = InputId::from(format!("wire-p{prompts}"));
                            if state.parser.on_prompt(&wire).is_ok() {
                                state.note_prompt(InputId::from(format!("p{prompts}")), wire.clone());
                                Some(lifecycle_line(wire.as_str(), "started"))
                            } else {
                                None
                            }
                        }
                        Step::Steer(k) => {
                            // The checks and the record of `steer_checked`.
                            let input = InputId::from(format!("steer-{k}"));
                            let mut state = shared.lock();
                            let steerable = state.parser.running_turn().is_some()
                                && !state.parser.running_turn_by_cli()
                                && !state.interrupt_sent;
                            if steerable && !accepted.contains(&input) {
                                let wire = InputId::from(steer_wire(*k));
                                state.parser.on_steer(&wire).unwrap();
                                state.steer_inputs.insert(wire, input.clone());
                                accepted.push(input);
                            }
                            None
                        }
                        Step::Started(k) => Some(lifecycle_line(&steer_wire(*k), "started")),
                        Step::Cancelled(k) => Some(lifecycle_line(&steer_wire(*k), "cancelled")),
                        Step::Interrupt => {
                            interrupts += 1;
                            let mut state = shared.lock();
                            state.parser.on_interrupt(&format!("int-{interrupts}"));
                            state.interrupt_sent = true;
                            None
                        }
                        Step::Reply(mask) => Some(serde_json::json!({"type": "control_response",
                            "response": {"subtype": "success",
                                "request_id": format!("int-{interrupts}"),
                                "response": {"cancelled": wires(*mask)}}}).to_string()),
                        Step::Result(mask) => Some(serde_json::json!({"type": "result",
                            "subtype": "success", "is_error": false,
                            "terminal_reason": "completed", "session_id": SID,
                            "user_message_uuids": wires(*mask)}).to_string()),
                        Step::Aborted(mask) => Some(serde_json::json!({"type": "result",
                            "subtype": "error_during_execution", "is_error": true,
                            "terminal_reason": "aborted_tools", "session_id": SID,
                            "user_message_uuids": wires(*mask)}).to_string()),
                        Step::Exit => {
                            // A steer that waits ends with `Exited`.
                            let waiting: Vec<InputId> = {
                                let state = shared.lock();
                                state
                                    .parser
                                    .queued_inputs()
                                    .iter()
                                    .map(|wire| state.input_of(wire.clone()))
                                    .collect()
                            };
                            for input in waiting {
                                *ends.entry(input).or_default() += 1;
                            }
                            on_exit(&shared, Some(1));
                            let events = shared.lock().outbox.drain(..).map(|(_, e)| e).collect();
                            count(events, &mut ends)?;
                            prop_assert!(shared.lock().steer_inputs.is_empty());
                            shared = new_state();
                            None
                        }
                    };
                    if let Some(line) = line {
                        on_stdout_line(&shared, &line);
                        // The turn needs its `system/init` for its checks.
                        let needs_init = {
                            let state = shared.lock();
                            state.parser.running_turn().is_some() && !state.init_seen
                        };
                        if needs_init {
                            on_stdout_line(&shared, &init_line());
                        }
                        let events = shared.lock().outbox.drain(..).map(|(_, e)| e).collect();
                        count(events, &mut ends)?;
                    }
                }
                for input in &accepted {
                    prop_assert_eq!(ends.get(input).copied(), Some(1), "{:?}", input);
                }
                for input in ends.keys() {
                    prop_assert!(accepted.contains(input), "{:?} ended, never steered", input);
                }
            }
        }
    }
}
