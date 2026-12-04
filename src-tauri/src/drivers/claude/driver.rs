//! The Claude Code driver: one long-lived `claude` process for each agent
//! (PRD 2, D11; PRD 6.1, 6.2; `docs/design.md`, section 2.2).
//!
//! One [`Session`] is one process with four tasks:
//!
//! - The **process task** owns the `ChildControl`. It waits for the exit, or
//!   runs the stop procedure when a stop request comes. It publishes the exit
//!   status on a watch channel.
//! - The **stdout reader** reads lines of at most
//!   [`MAX_LINE_BYTES`](super::protocol::MAX_LINE_BYTES), gives each line to
//!   the [`StreamParser`], hands control replies to the call that waits for
//!   them, and sends the events. It watches the time limit of a running turn.
//!   At the end of stdout it waits for the exit status and sends
//!   `TurnCompleted { Failed }` for a running turn, then `Exited`.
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
use tokio::process::{ChildStderr, ChildStdin, ChildStdout};
use tokio::sync::{Notify, mpsc, oneshot, watch};
use tokio::task::JoinHandle;
use tokio::time::Instant;

use super::launch::{self, Launch, LaunchFiles, SessionArg};
use super::parser::{
    InitInfo, Parsed, RouteProblem, ServerState, StreamParser, bus_status, models_from_initialize,
    route_from_account,
};
use super::protocol::{
    ControlBody, ControlFailure, MAX_ERROR_BYTES, MAX_LINE_BYTES, control_request, plain_name,
    redact_bus_urls, truncate, user_message,
};
use crate::bus_mcp::SERVER_NAME;
use crate::cli_env::AgentEnv;
use crate::drivers::{
    AgentDriver, Capabilities, Decision, DriverContext, DriverError, DriverEvent, DriverResult,
    ErrorKind, LaunchConfig, ModelInfo, SessionSummary, StartCheck, StopReason, TurnInput,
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
const MAX_STDERR_LINE: usize = 8 * 1024;

/// The number of stderr lines that the driver keeps.
const STDERR_TAIL_LINES: usize = 8;

/// The time limits of the driver. Each wait for the CLI has one
/// (`docs/design.md`, section 2.2). The waits use tokio time, so a test with
/// a paused clock needs no real sleep.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Limits {
    /// The wait for the reply to one control request (`initialize`,
    /// `mcp_status`). The spikes measured about 0.2 s.
    pub control: Duration,
    /// The wait while the bus server is `pending` in the `mcp_status` reply.
    /// The default startup limit of an MCP server of the CLI is 30 s.
    pub bus_connect: Duration,
    /// The time between two `mcp_status` requests while the bus is `pending`.
    pub bus_poll: Duration,
    /// The wait for the write of one stdin line.
    pub write: Duration,
    /// The longest time with no stdout line while a turn runs. Then the
    /// driver stops the process: a lost `result` line must not keep the turn
    /// open for ever (PR #91, notes for #66).
    pub turn_stall: Duration,
    /// The wait from the end of stdout (or of stderr) to the exit status.
    pub exit_wait: Duration,
    /// The wait after `SIGTERM`, before the stop procedure kills.
    pub stop_grace: Duration,
    /// The longest time of a whole stop, `stop_grace` included.
    pub stop_limit: Duration,
}

impl Default for Limits {
    fn default() -> Self {
        Self {
            control: Duration::from_secs(30),
            bus_connect: Duration::from_secs(30),
            bus_poll: Duration::from_millis(200),
            write: Duration::from_secs(10),
            turn_stall: Duration::from_secs(20 * 60),
            exit_wait: Duration::from_secs(5),
            stop_grace: Duration::from_secs(3),
            stop_limit: Duration::from_secs(10),
        }
    }
}

// ---------------------------------------------------------------------------
// The shared state of one process
// ---------------------------------------------------------------------------

/// The state that the tasks of one process and the driver share.
struct Shared {
    events: mpsc::Sender<DriverEvent>,
    state: Mutex<State>,
    /// A turn started: the reader arms the time limit of the turn.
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
    /// The inputs of the running turn.
    turn_inputs: Vec<InputId>,
    /// An `Error` event for the running turn went out already.
    turn_error_sent: bool,
    /// The time of the last stdout line, or of the last prompt.
    last_activity: Option<Instant>,
    /// The process exited: its exit code.
    exited: Option<Option<i32>>,
    stderr: StderrFacts,
    /// Asks the process task to stop the process.
    stop: Option<mpsc::Sender<StopRequest>>,
}

/// What the stderr reader found.
#[derive(Default)]
struct StderrFacts {
    /// The last lines, each with the bus URL paths replaced and cut to
    /// [`MAX_ERROR_BYTES`].
    tail: VecDeque<String>,
    unknown_session: bool,
    session_in_use: bool,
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
    /// Puts an event in the outbox and returns its number.
    fn push(&mut self, event: DriverEvent) -> u64 {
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
    }

    /// Asks the process task to stop the process, with no wait.
    fn request_stop(&self) {
        if let Some(stop) = &self.stop {
            // A full or closed channel: a stop runs already, or the process
            // task ended.
            let _ = stop.try_send(StopRequest);
        }
    }
}

impl Shared {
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
struct StopRequest;

/// One line for stdin, and the channel of its result.
struct WriteRequest {
    line: String,
    done: oneshot::Sender<io::Result<()>>,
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

        let (stop_tx, stop_rx) = mpsc::channel(1);
        let (exit_tx, exit_rx) = watch::channel(None);
        let (write_tx, write_rx) = mpsc::channel(8);
        let shared = Arc::new(Shared {
            events: driver.events.clone(),
            state: Mutex::new(State {
                session_id: plan.session_id,
                stop: Some(stop_tx),
                ..State::default()
            }),
            turn_started: Notify::new(),
        });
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
        Ok(Session {
            shared,
            writer: write_tx,
            exit: exit_rx,
            tasks,
            _launch_dir: plan.launch_dir,
            next_request: 0,
        })
    }

    /// Writes one line to stdin, with the limit `limits.write`.
    async fn write_line(&self, line: String, limits: &Limits) -> DriverResult<()> {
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
        match tokio::time::timeout(limits.write, write).await {
            Ok(Ok(())) => Ok(()),
            Ok(Err(error)) => {
                tracing::debug!(%error, "claude: a stdin write failed");
                Err(self.write_error(error))
            }
            Err(_) => {
                tracing::warn!(
                    limit_ms = limits.write.as_millis(),
                    "claude: the CLI did not read its stdin in time"
                );
                self.shared.lock().request_stop();
                Err(DriverError::Timeout(limits.write))
            }
        }
    }

    fn write_error(&self, error: io::Error) -> DriverError {
        let state = self.shared.lock();
        match state.exited {
            Some(code) => DriverError::Exited { code },
            None => {
                state.request_stop();
                DriverError::Process(ProcessError::Io(error))
            }
        }
    }

    /// Sends one control request and waits for its reply.
    async fn control(
        &mut self,
        body: ControlBody,
        name: &'static str,
        limits: &Limits,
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
        let line = control_request(&request_id, body);
        if let Err(error) = self.write_line(line, limits).await {
            // A process that exits at its start breaks the pipe before the
            // reader knows the cause. The reader drops the waiter at the
            // exit, after it read stderr: wait for that, with a limit.
            let exited = tokio::time::timeout(limits.exit_wait, reply_rx).await;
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
        match tokio::time::timeout(limits.control, reply_rx).await {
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
                    limit_ms = limits.control.as_millis(),
                    "claude: the CLI did not answer a control request in time"
                );
                Err(DriverError::Timeout(limits.control))
            }
        }
    }

    /// The error of a call when the process exited. The stderr facts tell an
    /// unknown session and a login error apart from other exits.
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
        DriverError::Exited { code }
    }

    /// Closes the state, stops the process with its limit, and ends each
    /// task. The launch files go when the session is dropped.
    async fn shutdown(mut self, limits: &Limits) {
        self.shared.lock().close();
        let stopped = {
            self.shared.lock().request_stop();
            let mut exit = self.exit.clone();
            tokio::time::timeout(limits.stop_limit, exit.wait_for(Option::is_some))
                .await
                .is_ok()
        };
        if !stopped {
            tracing::warn!(
                limit_ms = limits.stop_limit.as_millis(),
                "claude: the process did not stop in time; it is killed"
            );
        }
        // The abort of the process task drops the `ChildControl`, which kills
        // a child that is still alive.
        for task in &self.tasks {
            task.abort();
        }
        for task in self.tasks.drain(..) {
            if tokio::time::timeout(Duration::from_secs(1), task)
                .await
                .is_err()
            {
                tracing::warn!("claude: a task of the driver did not end in time");
            }
        }
    }
}

// ---------------------------------------------------------------------------
// The tasks
// ---------------------------------------------------------------------------

/// Owns the child. Ends when the child exited, after a stop if one was
/// requested.
async fn watch_process(
    mut control: crate::process::ChildControl,
    mut stop: mpsc::Receiver<StopRequest>,
    exit: watch::Sender<Option<ExitInfo>>,
    grace: Duration,
) {
    let info = tokio::select! {
        info = control.wait() => info,
        _ = stop.recv() => control.stop(grace).await,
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
        let text = truncate(&redact_bus_urls(&text), MAX_ERROR_BYTES);
        tracing::debug!(line = %text.escape_debug(), cut = line.cut, "claude: stderr");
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

/// Reads stdout to its end, then ends the session.
async fn read_stdout(shared: Arc<Shared>, stdout: ChildStdout, mut reader: Reader) {
    let mut lines = LineReader::new(stdout, MAX_LINE_BYTES);
    loop {
        // The limit of a running turn, from the last stdout line.
        let deadline = {
            let state = shared.lock();
            match (state.parser.running_turn(), state.last_activity) {
                (Some(_), Some(last)) if state.ready && !state.turn_error_sent => {
                    Some(last + reader.limits.turn_stall)
                }
                _ => None,
            }
        };
        let stall = async {
            match deadline {
                Some(deadline) => tokio::time::sleep_until(deadline).await,
                None => std::future::pending().await,
            }
        };
        let line = tokio::select! {
            line = lines.next() => line,
            () = stall => {
                on_stall(&shared, &reader.limits);
                shared.flush().await;
                continue;
            }
            () = shared.turn_started.notified() => continue,
        };
        match line {
            Ok(Some(line)) => {
                if line.cut {
                    tracing::debug!(
                        bytes = line.total,
                        limit = MAX_LINE_BYTES,
                        "claude: ignored a stdout line that is too long"
                    );
                    continue;
                }
                match std::str::from_utf8(&line.bytes) {
                    Ok(text) => on_stdout_line(&shared, text),
                    Err(_) => tracing::debug!(
                        bytes = line.bytes.len(),
                        "claude: ignored a stdout line that is not UTF-8"
                    ),
                }
                shared.flush().await;
            }
            Ok(None) => break,
            Err(error) => {
                tracing::debug!(%error, "claude: cannot read stdout");
                break;
            }
        }
    }
    // stdout is closed. Wait for the end of stderr (its facts tell the cause
    // of a failure) and for the exit status, each with a limit.
    let limits = &reader.limits;
    let _ = tokio::time::timeout(limits.exit_wait, &mut reader.stderr_done).await;
    let mut info = tokio::time::timeout(limits.exit_wait, reader.exit.wait_for(Option::is_some))
        .await
        .ok()
        .and_then(|info| info.ok().and_then(|info| *info));
    if info.is_none() {
        tracing::warn!("claude: stdout closed, but the process did not exit; it is stopped");
        shared.lock().request_stop();
        info = tokio::time::timeout(limits.stop_limit, reader.exit.wait_for(Option::is_some))
            .await
            .ok()
            .and_then(|info| info.ok().and_then(|info| *info));
    }
    let code = info.and_then(|info| info.code);
    tracing::info!(member = %reader.member, ?code, "claude: the process exited");
    if let Some(dir) = &reader.launch_dir {
        remove_launch_dir(dir);
    }
    on_exit(&shared, code);
    shared.flush().await;
}

/// One stdout line: parse it, and act on each result under the state lock.
fn on_stdout_line(shared: &Shared, line: &str) {
    let mut state = shared.lock();
    state.last_activity = Some(Instant::now());
    if state.closed {
        return;
    }
    for parsed in state.parser.on_line(line) {
        match parsed {
            Parsed::Event(event) => {
                if matches!(event, DriverEvent::TurnCompleted { .. }) {
                    state.turn_inputs.clear();
                    state.turn_error_sent = false;
                }
                state.push(event);
            }
            Parsed::Init(info) => check_init(&mut state, &info),
            Parsed::Control(reply) => match state.pending.remove(&reply.request_id) {
                Some(waiter) => {
                    let _ = waiter.send(reply.outcome);
                }
                None => tracing::debug!(
                    request_id = %plain_name(&reply.request_id),
                    "claude: a control reply that no call waits for"
                ),
            },
            // M1 passes no permission route, so the CLI sends no
            // `can_use_tool` request (`docs/drivers.md`, "With no route: the
            // CLI denies"). The time limit of the turn covers a request that
            // nobody answers.
            Parsed::Request(request) => tracing::warn!(
                subtype = %request.subtype,
                "claude: the CLI sent a control request that the driver does not answer"
            ),
            Parsed::Invalid(error) => {
                tracing::debug!(%error, "claude: a stdout line has an unknown shape");
            }
            Parsed::Ignore => {}
        }
    }
}

/// The checks of each `system/init` (PR #91, notes for #66): the session ID,
/// the route signal and the MCP servers. A failed check ends the turn: the
/// driver sends an `Error` and stops the process. The restart then runs the
/// full start checks again.
fn check_init(state: &mut State, info: &InitInfo) {
    let problem = if state
        .session_id
        .as_ref()
        .is_some_and(|expected| *expected != info.session_id)
    {
        Some("The CLI reports a session ID that the driver did not open.")
    } else if !info.route_signal_ok {
        Some("The turn does not run on the subscription login (`system/init`).")
    } else if info
        .mcp_servers
        .iter()
        .any(|server| server.name != SERVER_NAME)
    {
        Some("An MCP server other than the bus started.")
    } else {
        None
    };
    let Some(problem) = problem else {
        return;
    };
    tracing::warn!(
        problem,
        "claude: a turn failed a check; the process is stopped"
    );
    if !state.ready {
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

/// The time limit of a running turn ended.
fn on_stall(shared: &Shared, limits: &Limits) {
    let mut state = shared.lock();
    if state.closed || state.parser.running_turn().is_none() || state.turn_error_sent {
        return;
    }
    tracing::warn!(
        limit_s = limits.turn_stall.as_secs(),
        "claude: the turn gave no output in its time limit; the process is stopped"
    );
    state.turn_error_sent = true;
    state.push(DriverEvent::Error {
        message: format!(
            "The CLI gave no output for {} s in a turn. The driver stopped it.",
            limits.turn_stall.as_secs()
        ),
        kind: ErrorKind::Other,
        recoverable: false,
    });
    state.request_stop();
}

/// The process exited. A running turn ends with `Failed`, then `Exited`
/// follows. A process that never got ready sends no event: `start` or
/// `resume` returns the error.
fn on_exit(shared: &Shared, code: Option<i32>) {
    let mut state = shared.lock();
    state.exited = Some(code);
    // Each call that waits for a control reply gets the exit.
    state.pending.clear();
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
        let inputs = std::mem::take(&mut state.turn_inputs);
        state.push(DriverEvent::TurnCompleted {
            turn_id,
            stop: StopReason::Failed,
            inputs,
        });
    } else if code != Some(0) && state.stderr.last_line().is_some() {
        state.push(DriverEvent::Error {
            message,
            kind,
            recoverable: false,
        });
    }
    let exited = state.parser.on_exit(code);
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
    /// The line was longer than the limit. `bytes` holds its start.
    cut: bool,
    /// The length of the whole line.
    total: usize,
}

/// Reads lines and keeps at most `max` bytes of each line. `next` is cancel
/// safe: its only await is `fill_buf`, and the bytes of a line that is not
/// complete stay in the reader.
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
            let room = self.max.saturating_sub(self.buf.len());
            self.buf.extend_from_slice(&part[..part.len().min(room)]);
            self.total = self.total.saturating_add(part.len());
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
    /// `shutdown` ran, or `start` or `resume` failed.
    closed: bool,
    /// A call runs. Still `true` at the next call: its future was dropped.
    in_call: bool,
    /// The future of a call was dropped. Only `shutdown` is valid now.
    abandoned: bool,
}

impl std::fmt::Debug for ClaudeDriver {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("ClaudeDriver")
            .field("member", &self.member)
            .field("opened", &self.opened)
            .field("closed", &self.closed)
            .finish_non_exhaustive()
    }
}

impl ClaudeDriver {
    /// The driver of one member. It starts no process.
    pub fn new(ctx: DriverContext, limits: Limits) -> Self {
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
            closed: false,
            in_call: false,
            abandoned: false,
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

    fn unsupported<T>(&mut self, what: &'static str) -> DriverResult<T> {
        self.enter()?;
        let result = self.check_alive().and(Err(DriverError::Unsupported(what)));
        self.leave();
        result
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
        let result = self.open_checked(cfg, session).await;
        if let Err(error) = &result {
            tracing::warn!(member = %self.member, %error, "claude: the start failed");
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
    ) -> DriverResult<()> {
        let (id, resume) = match session {
            SessionArg::New(id) => (id.clone(), None),
            SessionArg::Resume(id) => (id.clone(), Some(id.clone())),
        };
        let dir = self
            .scratch_dir
            .join(format!("claude-{}", uuid::Uuid::now_v7()));
        let files = LaunchFiles {
            mcp_config: dir.join(launch::MCP_CONFIG_FILE),
            instructions: dir.join(launch::INSTRUCTIONS_FILE),
        };
        // Each check of the configuration before the files and the process.
        let Launch { args, extra_env } = launch::launch(cfg, session, &files)?;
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
                resume.as_ref(),
            )
            .await?;
        let route = check_route(&reply)?;
        let models = models_from_initialize(&reply).map_err(|error| error.to_string());
        check_model(&models, cfg)?;
        self.models = Some(models);

        // 2. `mcp_status`: the bus is connected, and no other server runs.
        check_bus(session, &limits, resume.as_ref()).await?;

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
    /// `initialize` request. It opens no session and spends no turn.
    async fn probe_models(&mut self) -> DriverResult<Vec<ModelInfo>> {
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
        };
        let limits = self.limits.clone();
        // Kept in `self.session` while it runs, so that `shutdown` after a
        // dropped call stops it.
        self.session = Some(Session::spawn(self, plan).await?);
        let result = match self.session.as_mut() {
            Some(session) => session
                .control(ControlBody::Initialize, "initialize", &limits, None)
                .await
                .and_then(|reply| {
                    models_from_initialize(&reply)
                        .map_err(|error| DriverError::Protocol(error.to_string()))
                }),
            None => Err(DriverError::NoSession),
        };
        if let Some(session) = self.session.take() {
            session.shutdown(&limits).await;
        }
        result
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
        let line = user_message(&input.id, &input.text);
        let target = {
            let mut state = session.shared.lock();
            if !state.ready || state.closed {
                return Err(DriverError::NoSession);
            }
            if let Some(code) = state.exited {
                return Err(DriverError::Exited { code });
            }
            let turn_id = state.parser.on_prompt(&input.id)?;
            state.turn_inputs = vec![input.id.clone()];
            state.turn_error_sent = false;
            state.last_activity = Some(Instant::now());
            let target = state.push(DriverEvent::TurnStarted {
                turn_id: turn_id.clone(),
            });
            (turn_id, target)
        };
        let (turn_id, target) = target;
        session.shared.turn_started.notify_one();
        // `TurnStarted` goes out before the CLI has the input, so it comes
        // before each event of the turn.
        session.shared.flush_to(target).await;
        session.write_line(line, &self.limits).await?;
        tracing::debug!(member = %self.member, turn = %turn_id, "claude: the turn input is written");
        Ok(turn_id)
    }
}

/// The route from `account` of the `initialize` reply (PRD 5 (d)).
fn check_route(reply: &Value) -> DriverResult<Route> {
    match route_from_account(reply.get("account").unwrap_or(&Value::Null)) {
        Ok(route) => Ok(route),
        Err(RouteProblem::NoCredential) => Err(DriverError::LoginNeeded(LOGIN_MESSAGE.to_owned())),
        Err(problem) => Err(DriverError::StartCheck {
            check: StartCheck::Route,
            message: problem.to_string(),
        }),
    }
}

/// The model and the effort of the launch must be values of the model list
/// (PRD 6.3, design 2.2). With no model, the effort must be a level of the
/// default row.
fn check_model(models: &Result<Vec<ModelInfo>, String>, cfg: &LaunchConfig) -> DriverResult<()> {
    if cfg.model.is_none() && cfg.effort.is_none() {
        return Ok(());
    }
    let models = models.as_ref().map_err(|error| {
        DriverError::Protocol(format!("the model list of the CLI cannot be read: {error}"))
    })?;
    let row = match &cfg.model {
        Some(model) => models.iter().find(|row| row.id == *model).ok_or_else(|| {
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
    if let Some(effort) = cfg.effort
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

/// The `mcp_status` checks: no MCP server but the bus, and the bus is
/// connected. While the bus is `pending`, ask again until
/// `limits.bus_connect`.
async fn check_bus(
    session: &mut Session,
    limits: &Limits,
    resume: Option<&SessionId>,
) -> DriverResult<()> {
    let deadline = Instant::now() + limits.bus_connect;
    loop {
        let reply = session
            .control(ControlBody::McpStatus, "mcp_status", limits, resume)
            .await?;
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
            ServerState::Pending if Instant::now() < deadline => {
                tokio::time::sleep(limits.bus_poll).await;
                continue;
            }
            ServerState::Pending => format!(
                "the bus server still connects after {} s",
                limits.bus_connect.as_secs()
            ),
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

#[async_trait]
impl AgentDriver for ClaudeDriver {
    /// What this code does in M1 (design 2.2): resume, context usage, and
    /// the four effort levels. M3 sets the tested values of PRD 6.1.
    fn capabilities(&self) -> Capabilities {
        Capabilities {
            resume: true,
            reports_context_usage: true,
            effort_levels: Effort::ALL.to_vec(),
            ..Capabilities::default()
        }
    }

    async fn list_models(&mut self) -> DriverResult<Vec<ModelInfo>> {
        self.enter()?;
        let cached = match &self.models {
            Some(Ok(models)) => Some(Ok(models.clone())),
            Some(Err(error)) => Some(Err(DriverError::Protocol(format!(
                "the model list of the CLI cannot be read: {error}"
            )))),
            None => None,
        };
        let result = match (self.check_alive(), cached) {
            (Err(error), _) => Err(error),
            (Ok(()), Some(result)) => result,
            (Ok(()), None) if self.session.is_none() => self.probe_models().await,
            (Ok(()), None) => Err(DriverError::NoSession),
        };
        self.leave();
        result
    }

    async fn start(&mut self, cfg: &LaunchConfig) -> DriverResult<SessionId> {
        self.enter()?;
        let id = SessionId::new_v7();
        let result = self.open(cfg, SessionArg::New(&id)).await.map(|()| id);
        self.leave();
        result
    }

    async fn resume(&mut self, cfg: &LaunchConfig, id: &SessionId) -> DriverResult<()> {
        self.enter()?;
        let result = self.open(cfg, SessionArg::Resume(id)).await;
        self.leave();
        result
    }

    async fn list_sessions(&mut self, _cwd: &Path) -> DriverResult<Vec<SessionSummary>> {
        self.unsupported("list_sessions (M2)")
    }

    async fn prompt(&mut self, input: TurnInput) -> DriverResult<TurnId> {
        self.enter()?;
        let result = self.prompt_checked(input).await;
        self.leave();
        result
    }

    async fn steer(&mut self, _input: TurnInput) -> DriverResult<()> {
        self.unsupported("steer (M3)")
    }

    async fn interrupt(&mut self) -> DriverResult<()> {
        self.unsupported("interrupt (M3)")
    }

    async fn compact(&mut self, _keep: Option<String>) -> DriverResult<()> {
        self.unsupported("compact (M3)")
    }

    async fn answer_permission(&mut self, _id: PermissionId, _d: Decision) -> DriverResult<()> {
        self.unsupported("answer_permission (M3)")
    }

    async fn set_model(&mut self, _model: &str, _effort: Effort) -> DriverResult<()> {
        self.unsupported("set_model (M3)")
    }

    async fn set_permission_preset(&mut self, _preset: PermissionPreset) -> DriverResult<()> {
        self.unsupported("set_permission_preset (M3)")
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
}
