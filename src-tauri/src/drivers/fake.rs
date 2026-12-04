//! `FakeDriver`: a scripted driver with no process (`docs/design.md`,
//! section 9).
//!
//! A test makes a [`FakeProvider`] (a `DriverFactory`) and keeps its
//! [`FakeControl`]. The control gives each member a [`FakeScript`], lets a
//! [`FakeStep::Wait`] continue, simulates a crash, and lists each call of the
//! supervisor. No sleep is necessary: a `Wait` step and the control make each
//! interleaving exact.
//!
//! The driver keeps the contract of `drivers/mod.rs`:
//!
//! - `start` and `resume` send `SessionReady` before they return.
//! - `prompt` sends `TurnStarted` before it returns. A task then runs the
//!   steps of the turn and sends `TurnCompleted` one time, or `Exited`.
//! - `prompt` while a turn runs **panics**. Each test with the fake driver thus
//!   checks "one turn at a time".
//! - `Exited` is the last event. After it each call returns
//!   `DriverError::Exited`.
//!
//! This module is public and is not behind `cfg(test)`, because integration
//! tests use it.

use std::collections::HashMap;
use std::path::Path;
use std::sync::{Arc, Mutex, MutexGuard, PoisonError, Weak};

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
    /// Never returns.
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
}

/// The script of one member.
#[derive(Debug, Clone, PartialEq)]
pub struct FakeScript {
    pub start: FakeStart,
    pub resume: FakeResume,
    /// The first prompt after a successful `start` runs this turn.
    pub first_turn: FakeTurn,
    /// Used in order, one for each later prompt. The order continues over a
    /// new driver of the same member (after `Exited`).
    pub turns: Vec<FakeTurn>,
    /// Used when `turns` is empty.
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
            resume: FakeResume::Ok,
            first_turn: FakeTurn::default(),
            turns: Vec::new(),
            then: FakeTurn::default(),
        }
    }
}

/// The steps of one turn.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct FakeTurn {
    pub steps: Vec<FakeStep>,
}

impl FakeTurn {
    /// A turn with these steps.
    pub fn new(steps: Vec<FakeStep>) -> Self {
        Self { steps }
    }
}

/// One step of a turn.
#[derive(Debug, Clone, PartialEq)]
pub enum FakeStep {
    /// Sends `TextDelta`.
    Text(String),
    /// Calls the bus tool `send` through the [`FakeBus`], with `ToolCall` and
    /// `ToolResult` events.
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
    /// Ends the turn with this stop reason. The steps after it do not run. A
    /// turn with no `End` step ends with `Completed`.
    End(StopReason),
}

/// The bus that a fake agent calls. A test can give a fake bus, the tool
/// logic of the real bus, or an MCP client over HTTP.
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
    /// Gives the member this script. It replaces the default script and the
    /// progress of an earlier script. Give it before the member starts.
    pub fn script(&self, member: &MemberId, script: FakeScript) {
        let mut state = self.shared.lock();
        state.member(member).script = Some(ScriptRun::new(script));
    }

    /// The script of each member with no script of its own. A member takes
    /// a copy at its first `start` or `resume`.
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
    /// stops with no `TurnCompleted`, and the driver sends `Exited`. Nothing
    /// occurs when the member has no live driver.
    pub fn exit(&self, member: &MemberId, code: Option<i32>) {
        let live = self
            .shared
            .lock()
            .members
            .get(member)
            .and_then(|fake| fake.live.upgrade());
        if let Some(live) = live {
            live.exit(code, None);
        }
    }
}

#[async_trait]
impl DriverFactory for FakeProvider {
    fn descriptor(&self) -> &ProviderDescriptor {
        &self.descriptor
    }

    async fn credential_state(&self, _executable: &Path, _env: &AgentEnv) -> CredentialState {
        self.shared.lock().credential
    }

    async fn create(&self, ctx: DriverContext) -> DriverResult<Box<dyn AgentDriver>> {
        let live = Arc::new(Live {
            events: ctx.events,
            state: Mutex::new(LiveState::default()),
        });
        self.shared.lock().member(&ctx.member).live = Arc::downgrade(&live);
        Ok(Box::new(FakeDriver {
            member: ctx.member,
            shared: Arc::clone(&self.shared),
            live,
            bus_url: None,
            session: None,
            first_turn_due: false,
        }))
    }
}

/// The state that the provider, the control and the drivers share.
#[derive(Default)]
struct Shared {
    state: Mutex<SharedState>,
    /// Wakes each `Wait` step after a release.
    notify: Notify,
}

impl Shared {
    fn lock(&self) -> MutexGuard<'_, SharedState> {
        self.state.lock().unwrap_or_else(PoisonError::into_inner)
    }
}

struct SharedState {
    default_script: FakeScript,
    credential: CredentialState,
    bus: Option<Arc<dyn FakeBus>>,
    permits: HashMap<String, u32>,
    members: HashMap<MemberId, MemberFake>,
}

impl Default for SharedState {
    fn default() -> Self {
        Self {
            default_script: FakeScript::default(),
            credential: CredentialState::Subscription,
            bus: None,
            permits: HashMap::new(),
            members: HashMap::new(),
        }
    }
}

impl SharedState {
    fn member(&mut self, member: &MemberId) -> &mut MemberFake {
        self.members.entry(member.clone()).or_default()
    }

    /// The script run of the member. A member with no script takes a copy of
    /// the default script.
    fn script_run(&mut self, member: &MemberId) -> &mut ScriptRun {
        let default = self.default_script.clone();
        self.member(member)
            .script
            .get_or_insert_with(|| ScriptRun::new(default))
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

/// A script and the count of its `turns` that ran.
struct ScriptRun {
    script: FakeScript,
    next_turn: usize,
}

impl ScriptRun {
    fn new(script: FakeScript) -> Self {
        Self {
            script,
            next_turn: 0,
        }
    }

    fn next_turn(&mut self) -> FakeTurn {
        match self.script.turns.get(self.next_turn) {
            Some(turn) => {
                self.next_turn += 1;
                turn.clone()
            }
            None => self.script.then.clone(),
        }
    }
}

/// The part of one driver that its turn task and the control also use.
struct Live {
    events: mpsc::Sender<DriverEvent>,
    state: Mutex<LiveState>,
}

#[derive(Default)]
struct LiveState {
    turn: Option<RunningTurn>,
    /// `Some(code)` after `Exited`.
    exited: Option<Option<i32>>,
    /// After `shutdown`.
    closed: bool,
}

struct RunningTurn {
    id: TurnId,
    inputs: Vec<InputId>,
    task: Option<AbortHandle>,
}

impl Live {
    fn lock(&self) -> MutexGuard<'_, LiveState> {
        self.state.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// Ends the turn `turn` with `stop`, if it still runs. The caller that
    /// takes the turn sends the one `TurnCompleted`.
    async fn complete(&self, turn: &TurnId, stop: StopReason) {
        let inputs = {
            let mut state = self.lock();
            match &state.turn {
                Some(running) if &running.id == turn => {
                    state.turn.take().map(|running| running.inputs)
                }
                _ => None,
            }
        };
        if let Some(inputs) = inputs {
            self.send(DriverEvent::TurnCompleted {
                turn_id: turn.clone(),
                stop,
                inputs,
            })
            .await;
        }
    }

    /// The process exits: the running turn stops with no `TurnCompleted`, and
    /// `Exited` is the last event. `own_turn` is the turn of a caller that is
    /// the turn task itself, which must not abort itself.
    fn exit(&self, code: Option<i32>, own_turn: Option<&TurnId>) {
        {
            let mut state = self.lock();
            if state.exited.is_some() || state.closed {
                return;
            }
            state.exited = Some(code);
            if let Some(running) = state.turn.take()
                && Some(&running.id) != own_turn
                && let Some(task) = running.task
            {
                task.abort();
            }
        }
        self.send_last(DriverEvent::Exited { code });
    }

    async fn send(&self, event: DriverEvent) {
        if self.events.send(event).await.is_err() {
            tracing::debug!("the supervisor dropped the event channel");
        }
    }

    /// Sends the last event without a wait when the channel has room, else
    /// from a task.
    fn send_last(&self, event: DriverEvent) {
        match self.events.try_send(event) {
            Ok(()) | Err(mpsc::error::TrySendError::Closed(_)) => {}
            Err(mpsc::error::TrySendError::Full(event)) => {
                let events = self.events.clone();
                match tokio::runtime::Handle::try_current() {
                    Ok(runtime) => {
                        runtime.spawn(async move {
                            let _ = events.send(event).await;
                        });
                    }
                    Err(_) => tracing::warn!("no runtime: the fake Exited event is lost"),
                }
            }
        }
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
}

impl FakeDriver {
    fn record(&self, call: FakeCall) {
        self.shared.lock().member(&self.member).calls.push(call);
    }

    /// Fails after `Exited` and after `shutdown`.
    fn check_alive(&self) -> DriverResult<()> {
        let state = self.live.lock();
        if let Some(code) = state.exited {
            return Err(DriverError::Exited { code });
        }
        if state.closed {
            return Err(DriverError::NoSession);
        }
        Ok(())
    }

    /// Records the launch and checks the model.
    fn launch(&mut self, cfg: &LaunchConfig) -> DriverResult<()> {
        self.shared
            .lock()
            .member(&self.member)
            .launches
            .push(cfg.clone());
        self.check_alive()?;
        if let Some(model) = &cfg.model
            && model != FAKE_MODEL
        {
            return Err(DriverError::InvalidConfig(format!(
                "the model {model} is not in the model list"
            )));
        }
        self.bus_url = Some(cfg.bus_url.clone());
        Ok(())
    }
}

#[async_trait]
impl AgentDriver for FakeDriver {
    fn capabilities(&self) -> Capabilities {
        Capabilities {
            resume: true,
            steer: true,
            effort_levels: Effort::ALL.to_vec(),
            ..Capabilities::default()
        }
    }

    async fn list_models(&mut self) -> DriverResult<Vec<ModelInfo>> {
        self.record(FakeCall::ListModels);
        Ok(vec![ModelInfo {
            id: FAKE_MODEL.to_owned(),
            display_name: "Fake model".to_owned(),
            is_default: true,
            effort_levels: Effort::ALL.to_vec(),
        }])
    }

    async fn start(&mut self, cfg: &LaunchConfig) -> DriverResult<SessionId> {
        self.record(FakeCall::Start);
        self.launch(cfg)?;
        let start = self
            .shared
            .lock()
            .script_run(&self.member)
            .script
            .start
            .clone();
        match start {
            FakeStart::Ok { route } => {
                let session = SessionId::new_v7();
                self.live
                    .send(DriverEvent::SessionReady {
                        session_id: session.clone(),
                        route,
                    })
                    .await;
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

    async fn resume(&mut self, cfg: &LaunchConfig, id: &SessionId) -> DriverResult<()> {
        self.record(FakeCall::Resume(id.clone()));
        self.launch(cfg)?;
        let script = self.shared.lock().script_run(&self.member).script.clone();
        match script.resume {
            FakeResume::Ok => {
                let route = match script.start {
                    FakeStart::Ok { route } => route,
                    _ => Route::Subscription,
                };
                self.live
                    .send(DriverEvent::SessionReady {
                        session_id: id.clone(),
                        route,
                    })
                    .await;
                self.session = Some(id.clone());
                self.first_turn_due = false;
                Ok(())
            }
            FakeResume::UnknownSession => Err(DriverError::UnknownSession(id.to_string())),
            FakeResume::Fail => Err(DriverError::Protocol("the fake resume failed".to_owned())),
        }
    }

    async fn list_sessions(&mut self, _cwd: &Path) -> DriverResult<Vec<SessionSummary>> {
        self.record(FakeCall::ListSessions);
        Err(DriverError::Unsupported("list_sessions"))
    }

    #[allow(
        clippy::panic,
        reason = "docs/design.md, section 9: the fake driver panics on a second turn, so that each test checks one turn at a time."
    )]
    async fn prompt(&mut self, input: TurnInput) -> DriverResult<TurnId> {
        self.record(FakeCall::Prompt(input.text.clone()));
        self.check_alive()?;
        if self.session.is_none() {
            return Err(DriverError::NoSession);
        }
        let turn = {
            let mut state = self.shared.lock();
            let run = state.script_run(&self.member);
            if std::mem::take(&mut self.first_turn_due) {
                run.script.first_turn.clone()
            } else {
                run.next_turn()
            }
        };
        let turn_id = TurnId::new_v7();
        {
            let mut state = self.live.lock();
            if let Some(running) = &state.turn {
                panic!(
                    "FakeDriver: prompt while the turn {} runs (one turn at a time)",
                    running.id
                );
            }
            state.turn = Some(RunningTurn {
                id: turn_id.clone(),
                inputs: vec![input.id],
                task: None,
            });
        }
        self.live
            .send(DriverEvent::TurnStarted {
                turn_id: turn_id.clone(),
            })
            .await;
        let task = tokio::spawn(run_turn(
            Arc::clone(&self.shared),
            Arc::clone(&self.live),
            self.bus_url.clone(),
            turn_id.clone(),
            turn,
        ));
        let mut state = self.live.lock();
        if let Some(running) = state.turn.as_mut()
            && running.id == turn_id
        {
            running.task = Some(task.abort_handle());
        }
        Ok(turn_id)
    }

    async fn steer(&mut self, input: TurnInput) -> DriverResult<()> {
        self.record(FakeCall::Steer(input.text.clone()));
        self.check_alive()?;
        match self.live.lock().turn.as_mut() {
            Some(running) => {
                running.inputs.push(input.id);
                Ok(())
            }
            None => Err(DriverError::Protocol("no turn runs".to_owned())),
        }
    }

    async fn interrupt(&mut self) -> DriverResult<()> {
        self.record(FakeCall::Interrupt);
        self.check_alive()?;
        let running = self.live.lock().turn.take();
        if let Some(running) = running {
            if let Some(task) = running.task {
                task.abort();
            }
            self.live
                .send(DriverEvent::TurnCompleted {
                    turn_id: running.id,
                    stop: StopReason::Interrupted,
                    inputs: running.inputs,
                })
                .await;
        }
        Ok(())
    }

    async fn compact(&mut self, keep: Option<String>) -> DriverResult<()> {
        self.record(FakeCall::Compact(keep));
        Err(DriverError::Unsupported("compact"))
    }

    async fn answer_permission(&mut self, id: PermissionId, _d: Decision) -> DriverResult<()> {
        self.record(FakeCall::AnswerPermission(id));
        Err(DriverError::Unsupported("answer_permission"))
    }

    async fn set_model(&mut self, model: &str, _effort: Effort) -> DriverResult<()> {
        self.record(FakeCall::SetModel(model.to_owned()));
        Err(DriverError::Unsupported("set_model"))
    }

    async fn set_permission_preset(&mut self, preset: PermissionPreset) -> DriverResult<()> {
        self.record(FakeCall::SetPermissionPreset(preset));
        Err(DriverError::Unsupported("set_permission_preset"))
    }

    async fn shutdown(&mut self) -> DriverResult<()> {
        self.record(FakeCall::Shutdown);
        let mut state = self.live.lock();
        state.closed = true;
        if let Some(running) = state.turn.take()
            && let Some(task) = running.task
        {
            task.abort();
        }
        Ok(())
    }
}

/// Runs the steps of one turn. The task ends the turn one time: with
/// `TurnCompleted`, or with `Exited` for an `Exit` step.
async fn run_turn(
    shared: Arc<Shared>,
    live: Arc<Live>,
    bus_url: Option<BusUrl>,
    turn_id: TurnId,
    turn: FakeTurn,
) {
    for (index, step) in turn.steps.into_iter().enumerate() {
        match step {
            FakeStep::Text(text) => live.send(DriverEvent::TextDelta { text }).await,
            FakeStep::Send { to, body, kind } => {
                let mut args = json!({ "to": to, "body": body });
                if let Some(kind) = kind {
                    args["kind"] = json!(kind.as_str());
                }
                call_tool(
                    &shared,
                    &live,
                    bus_url.as_ref(),
                    &turn_id,
                    index,
                    "send",
                    args,
                )
                .await;
            }
            FakeStep::Tool { tool, args } => {
                call_tool(
                    &shared,
                    &live,
                    bus_url.as_ref(),
                    &turn_id,
                    index,
                    &tool,
                    args,
                )
                .await;
            }
            FakeStep::Wait(gate) => wait_for(&shared, &gate).await,
            FakeStep::Error {
                message,
                kind,
                recoverable,
            } => {
                live.send(DriverEvent::Error {
                    message,
                    kind,
                    recoverable,
                })
                .await;
            }
            FakeStep::Exit(code) => {
                live.exit(code, Some(&turn_id));
                return;
            }
            FakeStep::End(stop) => {
                live.complete(&turn_id, stop).await;
                return;
            }
        }
    }
    live.complete(&turn_id, StopReason::Completed).await;
}

/// Calls one bus tool with a `ToolCall` and a `ToolResult` event.
async fn call_tool(
    shared: &Shared,
    live: &Live,
    bus_url: Option<&BusUrl>,
    turn_id: &TurnId,
    index: usize,
    tool: &str,
    args: serde_json::Value,
) {
    let id = format!("{turn_id}-{index}");
    live.send(DriverEvent::ToolCall {
        id: id.clone(),
        name: format!("mcp__{SERVER_NAME}__{tool}"),
        input: args.clone(),
    })
    .await;
    let bus = shared.lock().bus.clone();
    let (ok, summary) = match (bus, bus_url) {
        (Some(bus), Some(url)) => match bus.call(url, tool, args).await {
            Ok(value) => (true, value.to_string()),
            Err(error) => (false, error.message),
        },
        _ => (false, "the fake provider has no bus".to_owned()),
    };
    live.send(DriverEvent::ToolResult { id, ok, summary }).await;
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
mod tests {
    use std::path::PathBuf;
    use std::time::Duration;

    use super::*;
    use crate::bus_mcp::ToolError;
    use crate::model::LaunchEnv;
    use crate::process::{ChildSpec, ManagedChild, ProcessError, ProcessSpawner};

    /// A spawner that the fake driver never calls.
    struct NoSpawner;

    #[async_trait]
    impl ProcessSpawner for NoSpawner {
        async fn spawn(&self, _spec: ChildSpec) -> Result<ManagedChild, ProcessError> {
            Err(ProcessError::NotImplemented("no spawner in this test"))
        }
    }

    /// A bus that records each call and answers with a fixed `seq`.
    #[derive(Default)]
    struct RecordingBus {
        calls: Mutex<Vec<(String, String, serde_json::Value)>>,
    }

    #[async_trait]
    impl FakeBus for RecordingBus {
        async fn call(&self, url: &BusUrl, tool: &str, args: serde_json::Value) -> ToolOutcome {
            self.calls
                .lock()
                .unwrap()
                .push((url.expose().to_owned(), tool.to_owned(), args));
            if tool == "send" {
                Ok(json!({ "seq": 1, "delivered_to": ["reviewer"] }))
            } else {
                Err(ToolError::new("unknown tool"))
            }
        }
    }

    const URL: &str = "http://127.0.0.1:1/mcp/token";

    fn cfg() -> LaunchConfig {
        LaunchConfig {
            launch_env: LaunchEnv::Native,
            cwd: PathBuf::from("/repo"),
            model: None,
            effort: None,
            instructions: "card".into(),
            bus_url: BusUrl::new(URL.to_owned()),
            permission_preset: PermissionPreset::FullAuto,
        }
    }

    fn member() -> MemberId {
        MemberId::from("impl")
    }

    fn input(text: &str) -> TurnInput {
        TurnInput {
            id: InputId::new_v7(),
            text: text.to_owned(),
        }
    }

    struct Harness {
        provider: Arc<FakeProvider>,
        control: FakeControl,
        events: mpsc::Receiver<DriverEvent>,
        driver: Box<dyn AgentDriver>,
    }

    async fn harness(script: FakeScript) -> Harness {
        let (provider, control) = FakeProvider::new("fake");
        control.script(&member(), script);
        let (driver, events) = driver(&provider).await;
        Harness {
            provider,
            control,
            events,
            driver,
        }
    }

    async fn driver(
        provider: &FakeProvider,
    ) -> (Box<dyn AgentDriver>, mpsc::Receiver<DriverEvent>) {
        let (tx, rx) = mpsc::channel(crate::drivers::EVENT_CHANNEL_CAPACITY);
        let driver = provider
            .create(DriverContext {
                member: member(),
                executable: PathBuf::from("/bin/false"),
                env: Arc::new(AgentEnv::default()),
                spawner: Arc::new(NoSpawner),
                scratch_dir: PathBuf::from("/tmp"),
                events: tx,
            })
            .await
            .unwrap();
        (driver, rx)
    }

    async fn next(events: &mut mpsc::Receiver<DriverEvent>) -> DriverEvent {
        tokio::time::timeout(Duration::from_secs(5), events.recv())
            .await
            .expect("an event in time")
            .expect("the channel is open")
    }

    /// Receives events until a `TurnCompleted` or `Exited`, and returns them.
    async fn until_end(events: &mut mpsc::Receiver<DriverEvent>) -> Vec<DriverEvent> {
        let mut seen = Vec::new();
        loop {
            let event = next(events).await;
            let end = matches!(
                event,
                DriverEvent::TurnCompleted { .. } | DriverEvent::Exited { .. }
            );
            seen.push(event);
            if end {
                return seen;
            }
        }
    }

    /// Lets the turn task run, then tells if an event is waiting.
    async fn nothing_waits(events: &mut mpsc::Receiver<DriverEvent>) -> bool {
        for _ in 0..50 {
            tokio::task::yield_now().await;
        }
        events.try_recv().is_err()
    }

    async fn started(h: &mut Harness) -> SessionId {
        let session = h.driver.start(&cfg()).await.unwrap();
        assert_eq!(
            next(&mut h.events).await,
            DriverEvent::SessionReady {
                session_id: session.clone(),
                route: Route::Subscription
            }
        );
        session
    }

    #[tokio::test]
    async fn a_script_runs_in_order_and_send_calls_the_fake_bus() {
        let script = FakeScript {
            first_turn: FakeTurn::new(vec![
                FakeStep::Text("hel".into()),
                FakeStep::Text("lo".into()),
                FakeStep::Send {
                    to: vec!["reviewer".into()],
                    body: "please review".into(),
                    kind: Some(MessageKind::Task),
                },
                FakeStep::Error {
                    message: "slow".into(),
                    kind: ErrorKind::Other,
                    recoverable: true,
                },
            ]),
            ..FakeScript::default()
        };
        let mut h = harness(script).await;
        let bus = Arc::new(RecordingBus::default());
        h.control.bus(bus.clone());
        started(&mut h).await;

        let first = input("first turn");
        let turn = h.driver.prompt(first.clone()).await.unwrap();
        let events = until_end(&mut h.events).await;
        let id = format!("{turn}-2");
        assert_eq!(
            events,
            vec![
                DriverEvent::TurnStarted {
                    turn_id: turn.clone()
                },
                DriverEvent::TextDelta { text: "hel".into() },
                DriverEvent::TextDelta { text: "lo".into() },
                DriverEvent::ToolCall {
                    id: id.clone(),
                    name: "mcp__room__send".into(),
                    input: json!({ "to": ["reviewer"], "body": "please review", "kind": "task" }),
                },
                DriverEvent::ToolResult {
                    id,
                    ok: true,
                    summary: json!({ "seq": 1, "delivered_to": ["reviewer"] }).to_string(),
                },
                DriverEvent::Error {
                    message: "slow".into(),
                    kind: ErrorKind::Other,
                    recoverable: true
                },
                DriverEvent::TurnCompleted {
                    turn_id: turn,
                    stop: StopReason::Completed,
                    inputs: vec![first.id],
                },
            ]
        );
        let calls = bus.calls.lock().unwrap().clone();
        assert_eq!(
            calls,
            vec![(
                URL.to_owned(),
                "send".to_owned(),
                json!({ "to": ["reviewer"], "body": "please review", "kind": "task" })
            )]
        );
    }

    #[tokio::test]
    async fn the_first_turn_then_the_turns_in_order_then_the_rest() {
        let turn = |text: &str| FakeTurn::new(vec![FakeStep::Text(text.into())]);
        let script = FakeScript {
            first_turn: turn("first"),
            turns: vec![turn("one"), turn("two")],
            then: turn("then"),
            ..FakeScript::default()
        };
        let mut h = harness(script).await;
        started(&mut h).await;
        let mut texts = Vec::new();
        for _ in 0..5 {
            h.driver.prompt(input("x")).await.unwrap();
            for event in until_end(&mut h.events).await {
                if let DriverEvent::TextDelta { text } = event {
                    texts.push(text);
                }
            }
        }
        assert_eq!(texts, ["first", "one", "two", "then", "then"]);
    }

    #[tokio::test]
    async fn wait_stops_the_turn_until_release() {
        let script = FakeScript {
            first_turn: FakeTurn::new(vec![
                FakeStep::Wait("gate".into()),
                FakeStep::Text("after".into()),
            ]),
            ..FakeScript::default()
        };
        let mut h = harness(script).await;
        started(&mut h).await;
        h.driver.prompt(input("x")).await.unwrap();
        assert!(matches!(
            next(&mut h.events).await,
            DriverEvent::TurnStarted { .. }
        ));
        assert!(nothing_waits(&mut h.events).await, "the turn waits");
        // Another gate does not release it.
        h.control.release("other");
        assert!(nothing_waits(&mut h.events).await, "the turn still waits");

        h.control.release("gate");
        let events = until_end(&mut h.events).await;
        assert_eq!(
            events[0],
            DriverEvent::TextDelta {
                text: "after".into()
            }
        );
        assert!(matches!(
            events[1],
            DriverEvent::TurnCompleted {
                stop: StopReason::Completed,
                ..
            }
        ));
    }

    #[tokio::test]
    async fn a_release_before_the_wait_is_kept() {
        let script = FakeScript {
            first_turn: FakeTurn::new(vec![FakeStep::Wait("gate".into())]),
            ..FakeScript::default()
        };
        let mut h = harness(script).await;
        h.control.release("gate");
        started(&mut h).await;
        h.driver.prompt(input("x")).await.unwrap();
        let events = until_end(&mut h.events).await;
        assert!(matches!(
            events.last(),
            Some(DriverEvent::TurnCompleted { .. })
        ));
    }

    #[tokio::test]
    async fn exit_sends_exited_and_no_turn_completed() {
        let script = FakeScript {
            first_turn: FakeTurn::new(vec![
                FakeStep::Text("a".into()),
                FakeStep::Exit(Some(1)),
                FakeStep::Text("never".into()),
            ]),
            ..FakeScript::default()
        };
        let mut h = harness(script).await;
        started(&mut h).await;
        h.driver.prompt(input("x")).await.unwrap();
        let events = until_end(&mut h.events).await;
        assert!(matches!(events[0], DriverEvent::TurnStarted { .. }));
        assert_eq!(events[1], DriverEvent::TextDelta { text: "a".into() });
        assert_eq!(events[2], DriverEvent::Exited { code: Some(1) });
        assert_eq!(events.len(), 3);
        assert!(
            nothing_waits(&mut h.events).await,
            "Exited is the last event"
        );
        assert!(matches!(
            h.driver.prompt(input("y")).await,
            Err(DriverError::Exited { code: Some(1) })
        ));
    }

    #[tokio::test]
    async fn control_exit_stops_a_waiting_turn_with_exited() {
        let script = FakeScript {
            first_turn: FakeTurn::new(vec![FakeStep::Wait("never".into())]),
            ..FakeScript::default()
        };
        let mut h = harness(script).await;
        started(&mut h).await;
        h.driver.prompt(input("x")).await.unwrap();
        assert!(matches!(
            next(&mut h.events).await,
            DriverEvent::TurnStarted { .. }
        ));
        h.control.exit(&member(), None);
        assert_eq!(
            next(&mut h.events).await,
            DriverEvent::Exited { code: None }
        );
        assert!(nothing_waits(&mut h.events).await);
        // A release after the crash gives no event.
        h.control.release("never");
        assert!(nothing_waits(&mut h.events).await);
    }

    #[tokio::test]
    #[should_panic(expected = "one turn at a time")]
    async fn prompt_in_a_running_turn_panics() {
        let script = FakeScript {
            first_turn: FakeTurn::new(vec![FakeStep::Wait("gate".into())]),
            ..FakeScript::default()
        };
        let mut h = harness(script).await;
        started(&mut h).await;
        h.driver.prompt(input("one")).await.unwrap();
        let _ = h.driver.prompt(input("two")).await;
    }

    #[tokio::test]
    async fn interrupt_ends_the_turn_with_interrupted_and_its_steered_inputs() {
        let script = FakeScript {
            first_turn: FakeTurn::new(vec![FakeStep::Wait("gate".into())]),
            ..FakeScript::default()
        };
        let mut h = harness(script).await;
        started(&mut h).await;
        let first = input("one");
        let steered = input("urgent");
        let turn = h.driver.prompt(first.clone()).await.unwrap();
        h.driver.steer(steered.clone()).await.unwrap();
        h.driver.interrupt().await.unwrap();
        let events = until_end(&mut h.events).await;
        assert_eq!(
            events.last(),
            Some(&DriverEvent::TurnCompleted {
                turn_id: turn,
                stop: StopReason::Interrupted,
                inputs: vec![first.id, steered.id],
            })
        );
        // The aborted task sends nothing more, also after a release.
        h.control.release("gate");
        assert!(nothing_waits(&mut h.events).await);
        // An interrupt with no running turn returns Ok and gives no event.
        h.driver.interrupt().await.unwrap();
        assert!(nothing_waits(&mut h.events).await);
        // The member is idle again: the next prompt does not panic.
        h.driver.prompt(input("two")).await.unwrap();
    }

    #[tokio::test]
    async fn end_sets_the_stop_reason() {
        let script = FakeScript {
            first_turn: FakeTurn::new(vec![
                FakeStep::End(StopReason::Failed),
                FakeStep::Text("never".into()),
            ]),
            ..FakeScript::default()
        };
        let mut h = harness(script).await;
        started(&mut h).await;
        h.driver.prompt(input("x")).await.unwrap();
        let events = until_end(&mut h.events).await;
        assert_eq!(events.len(), 2);
        assert!(matches!(
            events[1],
            DriverEvent::TurnCompleted {
                stop: StopReason::Failed,
                ..
            }
        ));
    }

    #[tokio::test]
    async fn calls_lists_each_call_and_launches_each_config() {
        let mut h = harness(FakeScript::default()).await;
        assert!(h.control.calls(&member()).is_empty());
        h.driver.list_models().await.unwrap();
        let session = started(&mut h).await;
        h.driver.prompt(input("first turn text")).await.unwrap();
        until_end(&mut h.events).await;
        assert!(matches!(
            h.driver.compact(None).await,
            Err(DriverError::Unsupported("compact"))
        ));
        h.driver.shutdown().await.unwrap();
        h.driver.shutdown().await.unwrap();

        // A new driver of the same member resumes the session.
        let (mut driver, mut events) = driver(&h.provider).await;
        driver.resume(&cfg(), &session).await.unwrap();
        assert!(matches!(
            next(&mut events).await,
            DriverEvent::SessionReady { .. }
        ));

        assert_eq!(
            h.control.calls(&member()),
            vec![
                FakeCall::ListModels,
                FakeCall::Start,
                FakeCall::Prompt("first turn text".into()),
                FakeCall::Compact(None),
                FakeCall::Shutdown,
                FakeCall::Shutdown,
                FakeCall::Resume(session),
            ]
        );
        let launches = h.control.launches(&member());
        assert_eq!(launches.len(), 2);
        assert_eq!(launches[1].bus_url.expose(), URL);
    }

    #[tokio::test]
    async fn start_and_resume_follow_the_script() {
        for (start, expected) in [
            (FakeStart::LoginNeeded, "login"),
            (FakeStart::StartCheck(StartCheck::BusConnection), "check"),
        ] {
            let mut h = harness(FakeScript {
                start,
                ..FakeScript::default()
            })
            .await;
            let error = h.driver.start(&cfg()).await.unwrap_err();
            match expected {
                "login" => assert!(matches!(error, DriverError::LoginNeeded(_))),
                _ => assert!(matches!(
                    error,
                    DriverError::StartCheck {
                        check: StartCheck::BusConnection,
                        ..
                    }
                )),
            }
            assert!(nothing_waits(&mut h.events).await, "no SessionReady");
        }

        let mut h = harness(FakeScript {
            resume: FakeResume::UnknownSession,
            ..FakeScript::default()
        })
        .await;
        let error = h
            .driver
            .resume(&cfg(), &SessionId::from("s"))
            .await
            .unwrap_err();
        assert!(matches!(error, DriverError::UnknownSession(id) if id == "s"));

        // A model that is not in the list is refused.
        let mut h = harness(FakeScript::default()).await;
        let mut other = cfg();
        other.model = Some("other".into());
        assert!(matches!(
            h.driver.start(&other).await,
            Err(DriverError::InvalidConfig(_))
        ));
        other.model = Some(FAKE_MODEL.into());
        h.driver.start(&other).await.unwrap();

        // A hanging start does not return.
        let mut h = harness(FakeScript {
            start: FakeStart::Hang,
            ..FakeScript::default()
        })
        .await;
        assert!(
            tokio::time::timeout(Duration::from_millis(50), h.driver.start(&cfg()))
                .await
                .is_err()
        );
    }

    #[tokio::test]
    async fn the_default_script_and_the_credential_state_come_from_the_control() {
        let (provider, control) = FakeProvider::new("fake");
        assert_eq!(provider.descriptor().id, ProviderId::from("fake"));
        let env = AgentEnv::default();
        assert_eq!(
            provider.credential_state(Path::new("/x"), &env).await,
            CredentialState::Subscription
        );
        control.set_credential_state(CredentialState::LoginNeeded);
        assert_eq!(
            provider.credential_state(Path::new("/x"), &env).await,
            CredentialState::LoginNeeded
        );

        control.default_script(FakeScript {
            start: FakeStart::Ok {
                route: Route::ApiKey,
            },
            ..FakeScript::default()
        });
        let (mut driver, mut events) = driver(&provider).await;
        driver.start(&cfg()).await.unwrap();
        assert!(matches!(
            next(&mut events).await,
            DriverEvent::SessionReady {
                route: Route::ApiKey,
                ..
            }
        ));
    }

    #[tokio::test]
    async fn a_driver_moves_into_a_spawned_task() {
        let (provider, control) = FakeProvider::new("fake");
        let (mut driver, mut events) = driver(&provider).await;
        // `Box<dyn AgentDriver>` is `Send`, and so is each future of the trait.
        let task = tokio::spawn(async move {
            let session = driver.start(&cfg()).await.unwrap();
            driver.prompt(input("x")).await.unwrap();
            (driver, session)
        });
        let (_driver, session) = task.await.unwrap();
        assert!(
            matches!(next(&mut events).await, DriverEvent::SessionReady { session_id, .. } if session_id == session)
        );
        let end = until_end(&mut events).await;
        assert!(matches!(
            end.last(),
            Some(DriverEvent::TurnCompleted { .. })
        ));
        assert_eq!(control.calls(&member()).len(), 2);
        // A factory is shared as `Arc<dyn DriverFactory>`.
        let factory: Arc<dyn DriverFactory> = provider;
        assert_eq!(factory.descriptor().display_name, "Fake");
    }
}
