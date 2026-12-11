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
//! 3. [`FakeControl::script`] by member ID, when the test makes the room before
//!    the supervisor runs.
//!
//! This module is public and is not behind `cfg(test)`, because integration
//! tests use it.

use std::collections::HashMap;
use std::path::Path;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError, Weak};
use std::thread::{self, ThreadId};

use async_trait::async_trait;
use serde_json::json;
use tokio::sync::{Notify, mpsc};
use tokio::task::AbortHandle;

use super::{
    AgentDriver, BusUrl, Capabilities, CredentialState, Decision, DriverContext, DriverError,
    DriverEvent, DriverFactory, DriverResult, ErrorKind, LaunchConfig, ModelInfo,
    ProviderDescriptor, SessionSummary, StartCheck, StopReason, TurnInput,
};
use crate::bus_mcp::{SERVER_NAME, ToolOutcome};
use crate::cli_env::AgentEnv;
use crate::model::{
    Effort, InputId, MemberId, MessageKind, PermissionId, PermissionPreset, ProviderId, Route,
    SessionId, TurnId,
};
use crate::state::{CoreToken, WeakCoreToken};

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
    /// Ends the turn with this stop reason. A turn with no `End` step ends
    /// with `Completed`. Each `Event` step after `End` sends its event after
    /// `TurnCompleted`, for example a late `ToolResult` (PRD 6.1). Another
    /// kind of step after `End` is a script error: it is a violation, and it
    /// does not run.
    End(StopReason),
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
    Compact(Option<String>),
    ListModels,
    ListSessions,
    AnswerPermission(PermissionId),
    SetModel(String),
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

impl FakeProvider {
    /// A fake provider with the ID `id` and the default descriptor.
    pub fn new(id: &str) -> (Arc<Self>, FakeControl) {
        Self::with_descriptor(ProviderDescriptor {
            id: ProviderId::from(id),
            display_name: "Fake",
            executable_name: "aichatrooms-fake-cli",
            version_args: &["--version"],
            help_args: &["--help"],
            required_flags: &[],
            undeclared_flags: &[],
            route_variables: &["AICHATROOMS_FAKE_API_KEY"],
            login_command: "aichatrooms-fake-cli login",
        })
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
        state.member(member).script = Some(ScriptRun::new(script));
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

    /// The result of `credential_state` from now on. The default is
    /// `Subscription`.
    pub fn set_credential_state(&self, state: CredentialState) {
        self.shared.lock().credential = state;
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
            if !state.alive() || state.turn.is_some() {
                return None;
            }
            state.turn = Some(RunningTurn {
                id: turn_id.clone(),
                inputs: Vec::new(),
                task: Some(handle),
                cli: true,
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
        fake_capabilities()
    }

    async fn credential_state(&self, _executable: &Path, _env: &AgentEnv) -> CredentialState {
        self.shared.lock().credential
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
            state.member(&ctx.member).live = Arc::downgrade(&live);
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
    bus: Option<Arc<dyn FakeBus>>,
    permits: HashMap<String, u32>,
    members: HashMap<MemberId, MemberFake>,
    order: Vec<MemberId>,
    violations: Vec<String>,
}

impl Default for SharedState {
    fn default() -> Self {
        Self {
            default_script: FakeScript::default(),
            text_scripts: Vec::new(),
            credential: CredentialState::Subscription,
            bus: None,
            permits: HashMap::new(),
            members: HashMap::new(),
            order: Vec::new(),
            violations: Vec::new(),
        }
    }
}

impl SharedState {
    fn member(&mut self, member: &MemberId) -> &mut MemberFake {
        self.members.entry(member.clone()).or_default()
    }

    /// The script run of the member. A member with no script takes the first
    /// text script that matches its instructions, else the default script.
    fn script_run(&mut self, member: &MemberId, instructions: &str) -> &mut ScriptRun {
        let has_script = self
            .members
            .get(member)
            .is_some_and(|fake| fake.script.is_some());
        if !has_script {
            let script = match self
                .text_scripts
                .iter()
                .position(|(text, _)| instructions.contains(text.as_str()))
            {
                Some(index) => self.text_scripts.remove(index).1,
                None => self.default_script.clone(),
            };
            self.member(member).script = Some(ScriptRun::new(script));
        }
        self.member(member)
            .script
            .get_or_insert_with(|| ScriptRun::new(FakeScript::default()))
    }
}

/// What the fake knows about one member.
#[derive(Default)]
struct MemberFake {
    script: Option<ScriptRun>,
    calls: Vec<FakeCall>,
    launches: Vec<LaunchConfig>,
    /// The last driver of the member.
    live: Weak<Live>,
}

/// A script and its progress.
struct ScriptRun {
    script: FakeScript,
    next_start: usize,
    next_resume: usize,
    next_turn: usize,
}

impl ScriptRun {
    fn new(script: FakeScript) -> Self {
        Self {
            script,
            next_start: 0,
            next_resume: 0,
            next_turn: 0,
        }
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
        for task in self.tasks.drain(..) {
            task.abort();
        }
    }
}

struct RunningTurn {
    id: TurnId,
    inputs: Vec<InputId>,
    task: Option<AbortHandle>,
    /// A turn that the CLI started by itself ([`FakeControl::cli_turn`]).
    cli: bool,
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

    /// Ends the turn `turn` with `stop`, if it still runs. Returns `false`
    /// when an interrupt, an exit or the drop ended it first.
    async fn complete(&self, turn: &TurnId, stop: StopReason) -> bool {
        self.send_with(|state| {
            if !SendGate::Turn(turn).permits(state) {
                return None;
            }
            let running = state.turn.take()?;
            Some(DriverEvent::TurnCompleted {
                turn_id: running.id,
                stop,
                inputs: running.inputs,
            })
        })
        .await
    }

    /// Ends the running turn with `Interrupted`. Nothing occurs with no turn.
    async fn interrupt(&self) {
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

    /// The exit of the process in a turn or in a resume: marks the driver as
    /// exited and sends `Exited`, in one step.
    async fn exit_now(&self, code: Option<i32>, own_turn: Option<&TurnId>) {
        self.send_with(|state| {
            if !state.mark_exited(code, own_turn) {
                return None;
            }
            state.exited_sent = true;
            Some(DriverEvent::Exited { code })
        })
        .await;
    }

    /// `FakeControl::exit`: a sync caller. The state changes at once, so that
    /// no later event passes. `Exited` goes out from a task, unless the driver
    /// is closed first.
    fn exit_from_outside(self: Arc<Self>, code: Option<i32>, guard: TaskGuard) -> bool {
        if !self.lock().mark_exited(code, None) {
            return false;
        }
        let Ok(runtime) = tokio::runtime::Handle::try_current() else {
            tracing::warn!("FakeControl::exit with no tokio runtime: no Exited event");
            return true;
        };
        let live = Arc::clone(&self);
        let task = runtime.spawn(async move {
            let _guard = guard;
            live.send_with(|state| {
                if state.closed {
                    return None;
                }
                state.exited_sent = true;
                Some(DriverEvent::Exited { code })
            })
            .await;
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

    /// `Exited` (or `NoSession` after `shutdown`) on a dead driver, else
    /// `Unsupported`: each call on a dead driver returns the same error.
    fn unsupported<T>(&mut self, what: &'static str) -> DriverResult<T> {
        self.check_alive()?;
        Err(DriverError::Unsupported(what))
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
        Ok(())
    }

    /// The recoverable errors before `SessionReady`, then `SessionReady`.
    async fn ready(&self, session: &SessionId, route: Route) {
        let noise = self
            .shared
            .lock()
            .member(&self.member)
            .script
            .as_ref()
            .map_or(0, |run| run.script.errors_before_ready);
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
        let turn = {
            let mut state = self.shared.lock();
            let run = state.script_run(&self.member, "");
            if std::mem::take(&mut self.first_turn_due) {
                run.script.first_turn.clone()
            } else {
                run.next_turn()
            }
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
            turn.steps,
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

/// The capabilities of each fake driver. Issue #273 adds the M3 steps.
fn fake_capabilities() -> Capabilities {
    Capabilities {
        resume: true,
        steer: true,
        effort_levels: Effort::ALL.to_vec(),
        ..Capabilities::default()
    }
}

#[async_trait]
impl AgentDriver for FakeDriver {
    fn capabilities(&self) -> Capabilities {
        fake_capabilities()
    }

    async fn list_models(&mut self) -> DriverResult<Vec<ModelInfo>> {
        self.enter(FakeCall::ListModels);
        let result = self.check_alive().map(|()| {
            vec![ModelInfo {
                id: FAKE_MODEL.to_owned(),
                display_name: "Fake model".to_owned(),
                is_default: true,
                effort_levels: Effort::ALL.to_vec(),
            }]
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

    async fn list_sessions(&mut self, _cwd: &Path) -> DriverResult<Vec<SessionSummary>> {
        self.enter(FakeCall::ListSessions);
        let result = self.unsupported("list_sessions");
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
        let result = self
            .check_alive()
            .and_then(|()| match self.live.lock().turn.as_mut() {
                Some(running) => {
                    running.inputs.push(input.id);
                    Ok(())
                }
                None => Err(DriverError::Protocol("no turn runs".to_owned())),
            });
        self.leave();
        result
    }

    async fn interrupt(&mut self) -> DriverResult<()> {
        self.enter(FakeCall::Interrupt);
        let result = self.check_alive();
        if result.is_ok() {
            self.live.interrupt().await;
        }
        self.leave();
        result
    }

    async fn compact(&mut self, keep: Option<String>) -> DriverResult<()> {
        self.enter(FakeCall::Compact(keep));
        let result = self.unsupported("compact");
        self.leave();
        result
    }

    async fn answer_permission(&mut self, id: PermissionId, _d: Decision) -> DriverResult<()> {
        self.enter(FakeCall::AnswerPermission(id));
        let result = self.unsupported("answer_permission");
        self.leave();
        result
    }

    async fn set_model(
        &mut self,
        model: Option<&str>,
        _effort: Option<Effort>,
    ) -> DriverResult<()> {
        // Issue #273 records the effort and `None` (the default of the CLI).
        self.enter(FakeCall::SetModel(model.unwrap_or_default().to_owned()));
        let result = self.unsupported("set_model");
        self.leave();
        result
    }

    async fn set_permission_preset(&mut self, preset: PermissionPreset) -> DriverResult<()> {
        self.enter(FakeCall::SetPermissionPreset(preset));
        let result = self.unsupported("set_permission_preset");
        self.leave();
        result
    }

    async fn describe_session(&mut self, id: &SessionId) -> DriverResult<SessionSummary> {
        self.enter(FakeCall::DescribeSession(id.clone()));
        let result = self.unsupported("describe_session");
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
    let gate = SendGate::Turn(&turn_id);
    let mut steps = steps.into_iter().enumerate();
    let mut stop = StopReason::Completed;
    for (index, step) in steps.by_ref() {
        let sent = match step {
            FakeStep::Text(text) => live.send(gate, DriverEvent::TextDelta { text }).await,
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
            FakeStep::Event(event) => live.send(gate, event).await,
            FakeStep::Wait(gate_name) => {
                wait_for(&shared, &gate_name).await;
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
                return;
            }
            FakeStep::End(reason) => {
                stop = reason;
                break;
            }
        };
        if !sent {
            return;
        }
    }
    if !live.complete(&turn_id, stop).await {
        return;
    }
    // The steps after `End`: only `Event` steps run.
    for (index, step) in steps {
        match step {
            FakeStep::Event(event) => {
                if !live.send(SendGate::Driver, event).await {
                    return;
                }
            }
            other => shared.violation(
                &member,
                format!("script error: step {index} ({other:?}) after End does not run"),
            ),
        }
    }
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
