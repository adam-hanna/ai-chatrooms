//! Tests of the supervisor: the member actor and the manager (issue #72;
//! `docs/design.md`, sections 4.1 to 4.4; PRD 7.4, 8.1, 8.2, 8.6).
//!
//! Each test runs the real hub actor and the real store on a temporary
//! database, the manager of the supervisor, `FakeProvider` with scripts, a
//! fake `BusEndpoints` and a `FakeBus` that posts to the hub as the member. No
//! test needs a real CLI, and no test sleeps: the time is a `ManualClock`, a
//! `Wait` step holds a turn, and a test waits for a condition with each event
//! of the core (`Harness::eventually`). Each wait has a limit of real time so
//! that a failure ends the test with a message and does not hang.
//!
//! The provider service is the real `ProviderService` over the fake
//! factory, with `ProviderOptions::for_fake_providers` (no CLI runs).
//!
//! The supervisor talks to the real hub through a proxy (`HubProxy`) that can
//! fail or hold a command on demand. A store failure comes from a SQLite
//! trigger on a second connection.

use std::collections::{BTreeMap, HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU32, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use ai_chatrooms::bus_mcp::{BusEndpoints, BusError, MemberRef, ToolError, ToolOutcome};
use ai_chatrooms::cli_env::{AgentEnv, ProviderOptions, ProviderService};
use ai_chatrooms::clock::{ManualClock as WallManual, SystemClock, WallClock};
use ai_chatrooms::drivers::fake::{
    FakeBus, FakeCall, FakeControl, FakeProvider, FakeResume, FakeScript, FakeStart, FakeStep,
    FakeTurn,
};
use ai_chatrooms::drivers::{
    AgentDriver, BusUrl, Capabilities, CredentialState, Decision, DriverContext, DriverError,
    DriverEvent, DriverFactory, DriverResult, ModelList, PlanStatus, PlanStep, ProviderDescriptor,
    SessionSummary, StartCheck, StopReason, TurnInput,
};
use ai_chatrooms::events::{EventSink, UiEvent};
use ai_chatrooms::hub::{HubCommand, HubError, HubHandle, PostOrigin, TurnBatch, TurnItem};
use ai_chatrooms::model::{
    ActivityEvent, ActivityKind, CatchUp, CatchUpKind, Delivery, DeliveryState, Effort, Hold,
    HoldReason, MemberErrorKind, MemberId, MemberKind, MemberState, MemberStatus, MessageDraft,
    MessageKind, NewAgent, NewRoom, PermissionId, PermissionPreset, ProviderId, RepoTrust, Room,
    RoomAction, RoomId, RoomSettings, Route, SessionId, SessionOrigin, TurnEventKind, TurnId,
    TurnState, TurnTrigger,
};
use ai_chatrooms::process::{ProcessManager, ProcessSpawner};
use ai_chatrooms::state::{Core, CoreParts};
use ai_chatrooms::store::{DATABASE_FILE, Store, StoreError};
use ai_chatrooms::supervisor::actor::{Clock, Limits, ManualClock, Workspace};
use ai_chatrooms::supervisor::card::{first_turn_text, render_instructions_with};
use ai_chatrooms::supervisor::manager::{
    ACTOR_FAILED_TEXT, SupervisorOptions, spawn_supervisor_with,
};
use ai_chatrooms::supervisor::turn_input::{MARKER_BYTES, TurnMarker, render_turn_input};
use ai_chatrooms::supervisor::{
    SupervisorDeps, SupervisorError, SupervisorHandle, supervisor_channel,
};
use ai_chatrooms::worktree::trust::trust_root;
use async_trait::async_trait;
use serde_json::json;
use tempfile::TempDir;
use tokio::sync::{oneshot, watch};
use tokio::task::JoinHandle;

/// The longest real time that a test waits for one condition.
const WAIT: Duration = Duration::from_secs(30);
const FAKE: &str = "fake";
/// The longest real time between two checks of a condition that no event
/// signals. It changes only how fast a test sees such a change, never what it
/// sees.
const RECHECK: Duration = Duration::from_millis(25);

// ---------------------------------------------------------------------------
// Progress: each part of the harness bumps it, and `eventually` waits for it.
// ---------------------------------------------------------------------------

#[derive(Clone)]
struct Progress(Arc<watch::Sender<u64>>);

impl Progress {
    fn new() -> Self {
        Self(Arc::new(watch::Sender::new(0)))
    }

    fn bump(&self) {
        self.0.send_modify(|count| *count = count.wrapping_add(1));
    }
}

/// An event sink that keeps the events and bumps the progress.
struct Sink {
    events: Mutex<Vec<UiEvent>>,
    progress: Progress,
}

impl EventSink for Sink {
    fn emit(&self, event: UiEvent) {
        self.events.lock().unwrap().push(event);
        self.progress.bump();
    }
}

impl Sink {
    fn events(&self) -> Vec<UiEvent> {
        self.events.lock().unwrap().clone()
    }

    fn activity(&self, member: &MemberId) -> Vec<ActivityEvent> {
        self.events()
            .into_iter()
            .filter_map(|event| match event {
                UiEvent::Activity(activity) if activity.member_id == *member => Some(activity),
                _ => None,
            })
            .collect()
    }

    /// The states of the member in its `MemberChanged` events, with each
    /// repeat removed.
    fn states(&self, member: &MemberId) -> Vec<MemberState> {
        let mut states: Vec<MemberState> = Vec::new();
        for event in self.events() {
            if let UiEvent::MemberChanged(view) = event
                && view.id == *member
                && states.last() != Some(&view.state)
            {
                states.push(view.state);
            }
        }
        states
    }
}

// ---------------------------------------------------------------------------
// The moderators: the faults of a test spare them.
// ---------------------------------------------------------------------------

/// M5 (`docs/design-m5.md`, section 13.1): each room has a moderator, and
/// its actor runs next to the actors of the agents. The faults of this file
/// (of the bus, the factory, the driver and the hub proxy) are for the
/// agents of a test, so they spare the moderator. The proxy adds each member
/// that sends `UpgradeRoomOf`: the actor of a moderator sends it first,
/// before it issues a bus URL, makes a driver or claims (section 13.6).
#[derive(Default)]
struct Moderators(Mutex<std::collections::HashSet<MemberId>>);

impl Moderators {
    fn add(&self, member: &MemberId) {
        self.0.lock().unwrap().insert(member.clone());
    }

    fn contains(&self, member: &MemberId) -> bool {
        self.0.lock().unwrap().contains(member)
    }
}

// ---------------------------------------------------------------------------
// The bus: tokens in memory, and the tool `send` through the real hub.
// ---------------------------------------------------------------------------

struct TestBus {
    hub: HubHandle,
    progress: Progress,
    moderators: Arc<Moderators>,
    state: Mutex<BusState>,
    /// Bumped at each call of the tool `members`, for the slow store test.
    members_calls: AtomicUsize,
    /// The count of `issue` calls that fail.
    fail_issues: AtomicU32,
}

#[derive(Default)]
struct BusState {
    next: u64,
    tokens: HashMap<String, MemberRef>,
    issued: Vec<(MemberId, BusUrl)>,
    revoked: Vec<MemberId>,
}

impl TestBus {
    fn issued(&self, member: &MemberId) -> Vec<BusUrl> {
        let state = self.state.lock().unwrap();
        state
            .issued
            .iter()
            .filter(|(owner, _)| owner == member)
            .map(|(_, url)| url.clone())
            .collect()
    }

    fn revoked(&self, member: &MemberId) -> usize {
        let state = self.state.lock().unwrap();
        state
            .revoked
            .iter()
            .filter(|owner| *owner == member)
            .count()
    }

    fn resolve(&self, url: &BusUrl) -> Option<MemberRef> {
        let token = url.expose().rsplit('/').next()?;
        self.state.lock().unwrap().tokens.get(token).cloned()
    }
}

impl BusEndpoints for TestBus {
    /// As the bus server: a token path in the token format, and each live
    /// token of this bus also with no path (issue #361).
    fn redact(&self, text: &str) -> String {
        let mut text = ai_chatrooms::bus_mcp::tokens::redact_token_paths(text);
        for token in self.state.lock().unwrap().tokens.keys() {
            text = text.replace(token.as_str(), ai_chatrooms::bus_mcp::tokens::TOKEN_MARK);
        }
        text
    }

    fn issue(&self, member: &MemberRef) -> Result<BusUrl, BusError> {
        if !self.moderators.contains(&member.member) && take_one(&self.fail_issues) {
            self.progress.bump();
            return Err(BusError::NoRandom("a test fault".to_owned()));
        }
        let url = {
            let mut state = self.state.lock().unwrap();
            state
                .tokens
                .retain(|_, owner| owner.member != member.member);
            state.next += 1;
            let token = format!("token{}", state.next);
            state.tokens.insert(token.clone(), member.clone());
            let url = BusUrl::new(format!("http://127.0.0.1:1/mcp/{token}"));
            state.issued.push((member.member.clone(), url.clone()));
            url
        };
        self.progress.bump();
        Ok(url)
    }

    fn revoke(&self, member: &MemberId) {
        {
            let mut state = self.state.lock().unwrap();
            state.tokens.retain(|_, owner| owner.member != *member);
            state.revoked.push(member.clone());
        }
        self.progress.bump();
    }
}

#[async_trait]
impl FakeBus for TestBus {
    async fn call(&self, url: &BusUrl, tool: &str, args: serde_json::Value) -> ToolOutcome {
        self.progress.bump();
        let Some(member) = self.resolve(url) else {
            return Err(ToolError::new("unknown token"));
        };
        match tool {
            "send" => {
                let to = args["to"]
                    .as_array()
                    .map(|names| {
                        names
                            .iter()
                            .filter_map(|name| name.as_str().map(str::to_owned))
                            .collect()
                    })
                    .unwrap_or_default();
                let kind = args["kind"].as_str().and_then(|kind| kind.parse().ok());
                let draft = MessageDraft {
                    to,
                    body: args["body"].as_str().unwrap_or_default().to_owned(),
                    kind,
                    reply_to: None,
                    urgent: false,
                };
                let receipt = self
                    .hub
                    .post(PostOrigin::Member(member.member), draft)
                    .await
                    .map_err(|error| ToolError::new(error.to_string()))?;
                Ok(json!({
                    "seq": receipt.seq,
                    "delivered_to": receipt.delivered_to,
                    "to_human": receipt.to_human,
                }))
            }
            // M5 (`docs/design-m5.md`, section 7.2): the gate decisions of
            // the moderator, through the real hub.
            "allow" | "redirect" | "refuse" => {
                let names = |key: &str| {
                    args[key]
                        .as_array()
                        .map(|names| {
                            names
                                .iter()
                                .filter_map(|name| name.as_str().map(str::to_owned))
                                .collect()
                        })
                        .unwrap_or_default()
                };
                let reason = args["reason"].as_str().map(str::to_owned);
                let draft = match tool {
                    "allow" => ai_chatrooms::model::DecisionDraft::Allow,
                    "redirect" => ai_chatrooms::model::DecisionDraft::Redirect {
                        to: names("to"),
                        reason,
                    },
                    _ => ai_chatrooms::model::DecisionDraft::Refuse { reason },
                };
                let seq = args["seq"].as_i64().unwrap_or_default();
                let receipt = self
                    .hub
                    .decide(PostOrigin::Member(member.member), member.room, seq, draft)
                    .await
                    .map_err(|error| ToolError::new(error.to_string()))?;
                Ok(json!({ "seq": seq, "receipt": format!("{receipt:?}") }))
            }
            "members" => {
                self.members_calls.fetch_add(1, Ordering::SeqCst);
                self.progress.bump();
                Ok(json!({ "members": [] }))
            }
            _ => Ok(json!({})),
        }
    }
}

// ---------------------------------------------------------------------------
// The provider factory: the fake with failures on demand.
// ---------------------------------------------------------------------------

/// A factory over `FakeProvider` with failures on demand:
/// - `fail_creates`: `create` fails.
/// - `hold_creates`: `create` waits until the test sets it to `false`.
/// - `panic_prompts`: `prompt` panics (a panic in the actor task).
/// - `hang_prompts`: `prompt` never returns and starts no turn.
/// - `stall_prompts`: `prompt` runs the turn of the fake, then never returns.
/// - `flush_on_shutdown`: `shutdown` first sends this many events and waits
///   for room for each one (a driver that flushes its reader).
///
/// Each driver also checks the rule "after a dropped call, only `shutdown`"
/// for the calls that it does not pass to the fake (the fake checks the
/// calls that it gets), and puts each break in `violations`.
struct TestFactory {
    inner: Arc<FakeProvider>,
    /// The driver of a moderator is the fake with no fault.
    moderators: Arc<Moderators>,
    fail_creates: AtomicU32,
    hold_creates: watch::Sender<bool>,
    knobs: Arc<DriverKnobs>,
}

#[derive(Default)]
struct DriverKnobs {
    panic_prompts: AtomicU32,
    hang_prompts: AtomicU32,
    stall_prompts: AtomicU32,
    flush_on_shutdown: AtomicUsize,
    /// `shutdown` fails with a text that holds the bus URL (a CLI error
    /// text can hold it).
    shutdown_error_with_url: AtomicBool,
    /// `start` sends `Exited`, waits until the actor took it from the
    /// channel, sets `exit_taken`, and never returns.
    exit_in_start: AtomicU32,
    /// A stalled `prompt` sends `Exited` when the test sets this, waits
    /// until the actor took it, and sets `exit_taken`.
    exit_in_stall: AtomicBool,
    exit_taken: AtomicBool,
    /// `prompt` does not reach the fake: the process exits before the turn
    /// begins (`Exited`, then `DriverError::Exited`), as after a failed check
    /// of a real driver (issue #150).
    exit_before_turn: AtomicU32,
    /// `prompt` does not reach the fake and returns `DriverError::TurnRunning`
    /// (issue #161): the driver sees a turn that the supervisor did not
    /// start, for example a late Codex turn on the same thread.
    turn_running: AtomicU32,
    /// A broken stdin at a prompt (design 5.4, the PR #163 review): the
    /// prompt does not reach the fake. The driver sends `TurnStarted`,
    /// `TurnCompleted { Failed }` and `Exited`, then `prompt` returns
    /// `DriverError::Exited`. The actor can take the result before or after
    /// the `Exited` event.
    fail_after_turn: AtomicU32,
    violations: Mutex<Vec<String>>,
}

impl TestFactory {
    fn violations(&self) -> Vec<String> {
        self.knobs.violations.lock().unwrap().clone()
    }
}

#[async_trait]
impl DriverFactory for TestFactory {
    fn descriptor(&self) -> &ProviderDescriptor {
        self.inner.descriptor()
    }

    async fn credential_state(
        &self,
        executable: &Path,
        env: &AgentEnv,
        spawner: &dyn ProcessSpawner,
    ) -> CredentialState {
        self.inner.credential_state(executable, env, spawner).await
    }

    async fn create(&self, ctx: DriverContext) -> DriverResult<Box<dyn AgentDriver>> {
        if self.moderators.contains(&ctx.member) {
            return self.inner.create(ctx).await;
        }
        let mut hold = self.hold_creates.subscribe();
        let _ = hold.wait_for(|held| !*held).await;
        if take_one(&self.fail_creates) {
            return Err(DriverError::Protocol("create failed (test)".to_owned()));
        }
        let events = ctx.events.clone();
        let member = ctx.member.clone();
        let inner = self.inner.create(ctx).await?;
        Ok(Box::new(TestDriver {
            inner,
            member,
            events,
            knobs: Arc::clone(&self.knobs),
            dropped: Arc::new(AtomicBool::new(false)),
            bus_url: None,
            exited: false,
        }))
    }

    fn capabilities(&self) -> ai_chatrooms::drivers::Capabilities {
        ai_chatrooms::drivers::Capabilities::default()
    }
}

/// A driver over a fake driver (see `TestFactory`).
struct TestDriver {
    inner: Box<dyn AgentDriver>,
    member: MemberId,
    events: tokio::sync::mpsc::Sender<DriverEvent>,
    knobs: Arc<DriverKnobs>,
    /// A call future of this driver was dropped while it waited here.
    dropped: Arc<AtomicBool>,
    /// The bus URL of the last launch.
    bus_url: Option<String>,
    /// A call of this driver returned `Exited`. Each later call except
    /// `shutdown` breaks design 2.2, "Calls after `Exited`".
    exited: bool,
}

/// Sets the flag when the future that holds it is dropped before its end.
struct DropFlag(Arc<AtomicBool>);

impl Drop for DropFlag {
    fn drop(&mut self) {
        self.0.store(true, Ordering::SeqCst);
    }
}

impl TestDriver {
    fn check(&self, call: &str) {
        if self.exited {
            self.knobs.violations.lock().unwrap().push(format!(
                "{}: {call} after a call returned Exited (only shutdown is valid)",
                self.member
            ));
        }
        if self.dropped.load(Ordering::SeqCst) {
            self.knobs.violations.lock().unwrap().push(format!(
                "{}: {call} after a dropped call (only shutdown is valid)",
                self.member
            ));
        }
    }
}

/// The process exits during a call that does not return: `Exited`, then a
/// wait until the actor took it from the channel. The actor gives an event
/// to the machine before it polls the call again.
async fn exit_and_wait(events: &tokio::sync::mpsc::Sender<DriverEvent>, knobs: &DriverKnobs) {
    let _ = events.send(DriverEvent::Exited { code: Some(1) }).await;
    while events.capacity() < events.max_capacity() {
        tokio::task::yield_now().await;
    }
    knobs.exit_taken.store(true, Ordering::SeqCst);
}

fn take_one(counter: &AtomicU32) -> bool {
    counter
        .try_update(Ordering::SeqCst, Ordering::SeqCst, |n| n.checked_sub(1))
        .is_ok()
}

#[async_trait]
impl AgentDriver for TestDriver {
    fn capabilities(&self) -> Capabilities {
        self.inner.capabilities()
    }
    async fn list_models(&mut self) -> DriverResult<ModelList> {
        self.check("list_models");
        self.inner.list_models().await
    }
    async fn start(
        &mut self,
        cfg: &ai_chatrooms::drivers::LaunchConfig,
    ) -> DriverResult<SessionId> {
        self.check("start");
        self.bus_url = Some(cfg.bus_url.expose().to_owned());
        if take_one(&self.knobs.exit_in_start) {
            let _flag = DropFlag(Arc::clone(&self.dropped));
            exit_and_wait(&self.events, &self.knobs).await;
            std::future::pending::<()>().await;
        }
        self.inner.start(cfg).await
    }
    async fn resume(
        &mut self,
        cfg: &ai_chatrooms::drivers::LaunchConfig,
        id: &SessionId,
    ) -> DriverResult<()> {
        self.check("resume");
        self.bus_url = Some(cfg.bus_url.expose().to_owned());
        self.inner.resume(cfg, id).await
    }
    async fn list_sessions(&mut self, cwd: &Path) -> DriverResult<Vec<SessionSummary>> {
        self.check("list_sessions");
        self.inner.list_sessions(cwd).await
    }
    async fn prompt(&mut self, input: TurnInput) -> DriverResult<TurnId> {
        self.check("prompt");
        if take_one(&self.knobs.panic_prompts) {
            panic!("a test panic in the member actor");
        }
        if take_one(&self.knobs.hang_prompts) {
            let _flag = DropFlag(Arc::clone(&self.dropped));
            std::future::pending::<()>().await;
        }
        if take_one(&self.knobs.exit_before_turn) {
            exit_and_wait(&self.events, &self.knobs).await;
            return Err(DriverError::Exited { code: Some(1) });
        }
        if take_one(&self.knobs.turn_running) {
            return Err(DriverError::TurnRunning);
        }
        if take_one(&self.knobs.fail_after_turn) {
            let turn_id = TurnId::from(format!("broken-{}", input.id.as_str()));
            let events = [
                DriverEvent::TurnStarted {
                    turn_id: turn_id.clone(),
                },
                DriverEvent::TurnCompleted {
                    turn_id,
                    stop: StopReason::Failed,
                    inputs: vec![input.id.clone()],
                },
            ];
            for event in events {
                let _ = self.events.send(event).await;
            }
            // The real driver waits for the exit, so the actor reads the
            // turn events first. Then the result and `Exited` are both
            // ready, and the `select!` of the actor takes either one first.
            while self.events.capacity() < self.events.max_capacity() {
                tokio::task::yield_now().await;
            }
            let _ = self.events.send(DriverEvent::Exited { code: None }).await;
            self.exited = true;
            return Err(DriverError::Exited { code: None });
        }
        let stall = take_one(&self.knobs.stall_prompts);
        let result = self.inner.prompt(input).await;
        if stall {
            let _flag = DropFlag(Arc::clone(&self.dropped));
            // The test sets `exit_in_stall` before the limit of the call, or
            // never.
            let mut waits = 0u32;
            while waits < 100_000 {
                if self.knobs.exit_in_stall.swap(false, Ordering::SeqCst) {
                    exit_and_wait(&self.events, &self.knobs).await;
                    break;
                }
                waits += 1;
                tokio::task::yield_now().await;
            }
            std::future::pending::<()>().await;
        }
        result
    }
    async fn steer(&mut self, input: TurnInput) -> DriverResult<()> {
        self.check("steer");
        self.inner.steer(input).await
    }
    async fn interrupt(&mut self) -> DriverResult<()> {
        self.check("interrupt");
        self.inner.interrupt().await
    }
    async fn compact(&mut self, keep: Option<String>) -> DriverResult<()> {
        self.check("compact");
        self.inner.compact(keep).await
    }
    async fn answer_permission(&mut self, id: PermissionId, d: Decision) -> DriverResult<()> {
        self.check("answer_permission");
        self.inner.answer_permission(id, d).await
    }
    async fn set_model(&mut self, model: Option<&str>, effort: Option<Effort>) -> DriverResult<()> {
        self.check("set_model");
        self.inner.set_model(model, effort).await
    }
    async fn set_permission_preset(&mut self, preset: PermissionPreset) -> DriverResult<()> {
        self.check("set_permission_preset");
        self.inner.set_permission_preset(preset).await
    }
    async fn shutdown(&mut self) -> DriverResult<()> {
        let flush = self.knobs.flush_on_shutdown.swap(0, Ordering::SeqCst);
        for index in 0..flush {
            let event = DriverEvent::Error {
                message: format!("flushed at shutdown {index}"),
                kind: ai_chatrooms::drivers::ErrorKind::Other,
                recoverable: true,
            };
            if self.events.send(event).await.is_err() {
                break;
            }
        }
        let result = self.inner.shutdown().await;
        if self.knobs.shutdown_error_with_url.load(Ordering::SeqCst) {
            let url = self.bus_url.clone().unwrap_or_default();
            return Err(DriverError::Protocol(format!(
                "the CLI failed to reach {url}"
            )));
        }
        result
    }

    async fn describe_session(
        &mut self,
        _id: &ai_chatrooms::model::SessionId,
    ) -> ai_chatrooms::drivers::DriverResult<ai_chatrooms::drivers::SessionSummary> {
        Err(ai_chatrooms::drivers::DriverError::Unsupported(
            "describe_session",
        ))
    }
}

// ---------------------------------------------------------------------------
// The hub proxy: fails or holds a command of the supervisor on demand.
// ---------------------------------------------------------------------------

/// A claim that the proxy holds: the test answers it.
type HeldClaim = (
    MemberId,
    ai_chatrooms::model::InputId,
    oneshot::Sender<Result<ai_chatrooms::hub::Claim, HubError>>,
);

#[derive(Default)]
struct HubFaults {
    /// The count of commands of each kind that fail before they reach the hub.
    fail: Mutex<HashMap<&'static str, u32>>,
    /// Hold the next claim: the test answers it.
    hold_claim: AtomicBool,
    held: Mutex<Option<HeldClaim>>,
    /// Hold each finish: the proxy never answers it.
    hold_finishes: AtomicBool,
    held_finishes: Mutex<Vec<oneshot::Sender<Result<(), HubError>>>>,
    /// The count of commands of each kind that reached the proxy.
    seen: Mutex<HashMap<&'static str, u32>>,
}

impl HubFaults {
    fn fail(&self, kind: &'static str, count: u32) {
        self.fail.lock().unwrap().insert(kind, count);
    }

    fn seen(&self, kind: &'static str) -> u32 {
        self.seen.lock().unwrap().get(kind).copied().unwrap_or(0)
    }

    fn take_failure(&self, kind: &'static str) -> bool {
        *self.seen.lock().unwrap().entry(kind).or_insert(0) += 1;
        let mut fail = self.fail.lock().unwrap();
        match fail.get_mut(kind) {
            Some(count) if *count > 0 => {
                *count -= 1;
                true
            }
            _ => false,
        }
    }
}

fn injected() -> HubError {
    HubError::Store(StoreError::Corrupt("a test fault".to_owned()))
}

fn spawn_hub_proxy(
    real: HubHandle,
    faults: Arc<HubFaults>,
    moderators: Arc<Moderators>,
    progress: Progress,
) -> HubHandle {
    let (proxy, mut rx) = HubHandle::channel(256);
    tokio::spawn(async move {
        while let Some(command) = rx.recv().await {
            match command {
                // The commands of a moderator pass with no fault.
                HubCommand::ClaimDeliveries {
                    member,
                    input,
                    reply,
                } if moderators.contains(&member) => {
                    let _ = reply.send(real.claim_deliveries(member, input).await);
                }
                HubCommand::FinishInputs {
                    member,
                    inputs,
                    turn,
                    outcome,
                    reply,
                } if moderators.contains(&member) => {
                    let _ = reply.send(real.finish_inputs(member, inputs, turn, outcome).await);
                }
                HubCommand::SetMemberStatus {
                    member,
                    status,
                    reply,
                } if moderators.contains(&member) => {
                    let _ = reply.send(real.set_member_status(member, status).await);
                }
                HubCommand::ClaimDeliveries {
                    member,
                    input,
                    reply,
                } => {
                    if faults.take_failure("claim") {
                        let _ = reply.send(Err(injected()));
                    } else if faults.hold_claim.swap(false, Ordering::SeqCst) {
                        *faults.held.lock().unwrap() = Some((member, input, reply));
                    } else {
                        let answer = real.claim_deliveries(member, input).await;
                        let _ = reply.send(answer);
                    }
                }
                HubCommand::FinishInputs {
                    member,
                    inputs,
                    turn,
                    outcome,
                    reply,
                } => {
                    if faults.take_failure("finish") {
                        let _ = reply.send(Err(injected()));
                    } else if faults.hold_finishes.load(Ordering::SeqCst) {
                        faults.held_finishes.lock().unwrap().push(reply);
                    } else {
                        let answer = real.finish_inputs(member, inputs, turn, outcome).await;
                        let _ = reply.send(answer);
                    }
                }
                HubCommand::SetMemberStatus {
                    member,
                    status,
                    reply,
                } => {
                    if faults.take_failure("status") {
                        let _ = reply.send(Err(injected()));
                    } else {
                        let answer = real.set_member_status(member, status).await;
                        let _ = reply.send(answer);
                    }
                }
                HubCommand::Post {
                    origin,
                    draft,
                    reply,
                } => {
                    let _ = reply.send(real.post(origin, draft).await);
                }
                HubCommand::CreateRoom { spec, reply } => {
                    let _ = reply.send(real.create_room(spec).await);
                }
                HubCommand::Shutdown { reply } => {
                    real.shutdown().await;
                    let _ = reply.send(());
                }
                // M5 (`docs/design-m5.md`, section 13.6): the actor of the
                // moderator calls it before each launch.
                HubCommand::UpgradeRoomOf { member, reply } => {
                    moderators.add(&member);
                    let _ = reply.send(real.upgrade_room_of(member).await);
                }
                // The other M2 commands: the supervisor sends none of them.
                other => panic!("the supervisor sent an M2 hub command: {other:?}"),
            }
            progress.bump();
        }
    });
    proxy
}

// ---------------------------------------------------------------------------
// The harness
// ---------------------------------------------------------------------------

#[derive(Default)]
struct Config {
    /// The data directory of an earlier harness, to start again on it.
    dir: Option<TempDir>,
    /// Each pair: a text of the agent prompt, and its script.
    scripts: Vec<(String, FakeScript)>,
    default_script: Option<FakeScript>,
    /// Start no manager: the test only makes rooms.
    no_supervisor: bool,
    credential: Option<CredentialState>,
    /// The wall clock of the hub, of the store and of the wake timers of the
    /// supervisor. `None`: the system time.
    wall: Option<Arc<WallManual>>,
    /// The worktree step of the start. `None`: git.
    workspace: Option<Arc<dyn Workspace>>,
    /// Do not make the folder of the repository (#471: a missing working
    /// directory at the start of the core).
    no_repo: bool,
}

struct Harness {
    dir: Option<TempDir>,
    repo: PathBuf,
    store: Store,
    hub: HubHandle,
    supervisor: SupervisorHandle,
    /// Ends when the manager task ends by itself.
    manager: Option<oneshot::Receiver<bool>>,
    /// The test called `Core::abort`.
    aborted: bool,
    core: Core,
    sink: Arc<Sink>,
    progress: Progress,
    clock: ManualClock,
    bus: Arc<TestBus>,
    fake: FakeControl,
    factory: Arc<TestFactory>,
    spawner: Arc<ProcessManager>,
    faults: Arc<HubFaults>,
}

fn prompt_of(name: &str) -> String {
    format!("prompt-of-agent-{name}.")
}

impl Harness {
    async fn new() -> Self {
        Self::start(Config::default()).await
    }

    async fn start(config: Config) -> Self {
        let dir = config.dir.unwrap_or_else(|| tempfile::tempdir().unwrap());
        let repo = dir.path().join("repo");
        if !config.no_repo {
            std::fs::create_dir_all(&repo).unwrap();
        }
        // The store stamps its rows with the wall clock of the hub: one time
        // source for the hub and the rows.
        let path = dir.path().join(DATABASE_FILE);
        let store = match &config.wall {
            Some(wall) => Store::open_with_clock(&path, Arc::clone(wall) as Arc<dyn WallClock>)
                .await
                .unwrap(),
            None => Store::open(&path).await.unwrap(),
        };
        let mut writer = store.take_hub_writer().unwrap();
        // Startup step 3 (design 4.4).
        writer.recover().await.unwrap();
        store.supervisor().close_open_turns().await.unwrap();
        let progress = Progress::new();
        let sink = Arc::new(Sink {
            events: Mutex::new(Vec::new()),
            progress: progress.clone(),
        });
        let (supervisor, supervisor_rx) = supervisor_channel();
        let events: Arc<dyn EventSink> = sink.clone();
        let link: Arc<dyn ai_chatrooms::hub::SupervisorLink> = if config.no_supervisor {
            Arc::new(NoLink)
        } else {
            Arc::new(supervisor.clone())
        };
        let (hub, hub_task) = match &config.wall {
            Some(wall) => ai_chatrooms::hub::spawn_hub_with(
                writer,
                store.clone(),
                link,
                Arc::clone(&events),
                ai_chatrooms::hub::HubOptions {
                    clock: Arc::clone(wall) as Arc<dyn WallClock>,
                },
            ),
            None => ai_chatrooms::hub::spawn_hub(writer, store.clone(), link, Arc::clone(&events)),
        };
        let faults = Arc::new(HubFaults::default());
        let moderators = Arc::new(Moderators::default());
        let proxy = spawn_hub_proxy(
            hub.clone(),
            Arc::clone(&faults),
            Arc::clone(&moderators),
            progress.clone(),
        );

        let (inner, fake) = FakeProvider::new(FAKE);
        if let Some(script) = config.default_script {
            fake.default_script(script);
        }
        for (text, script) in config.scripts {
            fake.script_for_text(&text, script);
        }
        if let Some(credential) = config.credential {
            fake.set_credential_state(credential);
        }
        let factory = Arc::new(TestFactory {
            inner,
            moderators: Arc::clone(&moderators),
            fail_creates: AtomicU32::new(0),
            hold_creates: watch::Sender::new(false),
            knobs: Arc::new(DriverKnobs::default()),
        });
        let bus = Arc::new(TestBus {
            hub: hub.clone(),
            progress: progress.clone(),
            moderators,
            state: Mutex::new(BusState::default()),
            members_calls: AtomicUsize::new(0),
            fail_issues: AtomicU32::new(0),
        });
        fake.bus(bus.clone());
        let service = ProviderService::start_with(
            vec![factory.clone() as Arc<dyn DriverFactory>],
            store.clone(),
            Arc::clone(&events),
            ProcessManager::without_watchdog(store.process_log()),
            ProviderOptions::for_fake_providers(BTreeMap::new(), &[ProviderId::from(FAKE)]),
        )
        .await;
        let parts = CoreParts::new(
            "test",
            "0",
            store.clone(),
            hub.clone(),
            supervisor.clone(),
            Arc::clone(&service),
            Arc::clone(&events),
        )
        .with_task(hub_task);
        let token = parts.token();
        let mut parts = parts;
        fake.hold_core_token(token.downgrade());
        let clock = ManualClock::new();
        // Only the supervisor holds clones of it: its count shows when each
        // task of the supervisor ended.
        let spawner = ProcessManager::without_watchdog(store.process_log());
        let manager = if config.no_supervisor {
            None
        } else {
            // A spawner of its own: the count of `spawner` shows when each
            // task of the supervisor ended.
            let git = Arc::new(ai_chatrooms::worktree::Git::new(
                service.env(),
                ProcessManager::without_watchdog(store.process_log()),
            ));
            let deps = SupervisorDeps {
                git,
                store: store.clone(),
                hub: proxy,
                providers: service,
                bus: bus.clone(),
                spawner: Arc::clone(&spawner) as Arc<dyn ProcessSpawner>,
                events: Arc::clone(&events),
                scratch_root: dir.path().join("scratch"),
                core_token: token,
            };
            let mut options = SupervisorOptions::new(
                Arc::new(clock.clone()) as Arc<dyn Clock>,
                Limits::default(),
            );
            if let Some(wall) = &config.wall {
                options = options.with_wall_clock(Arc::clone(wall) as Arc<dyn WallClock>);
            }
            if let Some(workspace) = &config.workspace {
                options = options.with_workspace(Arc::clone(workspace));
            }
            let manager = spawn_supervisor_with(supervisor_rx, deps, options);
            // The core owns the manager task, so that `Core::abort` aborts
            // it. The test learns when it ended by itself.
            let (done, ended) = oneshot::channel();
            let guard = AbortOnDrop(manager);
            parts = parts.with_task(tokio::spawn(async move {
                let mut guard = guard;
                let result = (&mut guard.0).await;
                let _ = done.send(result.is_ok());
            }));
            Some(ended)
        };
        let core = Core::from_parts(parts);
        Self {
            dir: Some(dir),
            repo,
            store,
            hub,
            supervisor,
            manager,
            aborted: false,
            core,
            sink,
            progress,
            clock,
            bus,
            fake,
            factory,
            spawner,
            faults,
        }
    }

    /// Waits until `check` is true. Each event of the core checks it again.
    /// A change that sends no event (a store write of the actor, a call of the
    /// fake) is seen at the next check, at the latest after [`RECHECK`].
    async fn eventually(&self, what: &str, mut check: impl AsyncFnMut() -> bool) {
        let deadline = tokio::time::Instant::now() + WAIT;
        loop {
            let mut progress = self.progress.0.subscribe();
            if check().await {
                return;
            }
            assert!(
                tokio::time::Instant::now() < deadline,
                "no progress while the test waits for: {what}"
            );
            let _ = tokio::time::timeout(RECHECK, progress.changed()).await;
        }
    }

    /// Waits until a sleep of the clock waits whose time left makes `matches`
    /// true.
    async fn wait_sleep(&self, matches: impl Fn(Duration) -> bool) {
        tokio::time::timeout(WAIT, self.clock.wait_for_sleep(matches))
            .await
            .expect("no sleep of the clock with this time left");
    }

    /// Makes a running room with these agents.
    async fn room(&self, agents: &[&str]) -> (Room, HashMap<String, MemberId>) {
        self.room_with(agents, |_| {}).await
    }

    async fn room_with(
        &self,
        agents: &[&str],
        edit: impl Fn(&mut NewAgent),
    ) -> (Room, HashMap<String, MemberId>) {
        self.room_with_settings(agents, edit, |_| {}).await
    }

    async fn room_with_settings(
        &self,
        agents: &[&str],
        edit: impl Fn(&mut NewAgent),
        edit_settings: impl Fn(&mut RoomSettings),
    ) -> (Room, HashMap<String, MemberId>) {
        let mut settings = RoomSettings {
            duplicate_window_secs: 0,
            ..RoomSettings::default()
        };
        edit_settings(&mut settings);
        let spec = NewRoom {
            full_auto: false,
            name: format!("room-{}", uuid_like()),
            brief: "the brief of the room".to_owned(),
            repo_path: self.repo.to_string_lossy().into_owned(),
            agents: agents
                .iter()
                .map(|name| {
                    let mut agent = NewAgent {
                        about: String::new(),
                        name: (*name).to_owned(),
                        role: "worker".to_owned(),
                        provider: ProviderId::from(FAKE),
                        model: None,
                        effort: None,
                        prompt: prompt_of(name),
                        is_moderator: false,
                        worktree: false,
                        permission_preset: ai_chatrooms::model::PermissionPreset::FullAuto,
                        context_policy: None,
                        compact_threshold: None,
                    };
                    edit(&mut agent);
                    agent
                })
                .collect(),
            base_branch: None,
            // Some tests post the same body two times on purpose. The
            // duplicate check (PRD 7.5, #220) has its own tests.
            settings,
            // M5 (`docs/design-m5.md`, section 13.1): each room has a
            // moderator. The fake moderator allows each gate item.
            moderator: Some(ai_chatrooms::model::NewModerator {
                name: MODERATOR.to_owned(),
                settings: ai_chatrooms::model::ModeratorSettings {
                    about: String::new(),
                    provider: ProviderId::from(FAKE),
                    model: None,
                    effort: None,
                    prompt: prompt_of(MODERATOR),
                    context_policy: None,
                    compact_threshold: None,
                },
            }),
        };
        let snapshot = self.hub.create_room(spec).await.unwrap();
        let ids = snapshot
            .members
            .iter()
            .map(|member| (member.name.clone(), member.id.clone()))
            .collect();
        let room = self.store.room(&snapshot.room.id).await.unwrap().unwrap();
        (room, ids)
    }

    async fn post(&self, room: &RoomId, to: &str, body: &str) -> i64 {
        let draft = MessageDraft {
            to: vec![to.to_owned()],
            body: body.to_owned(),
            kind: None,
            reply_to: None,
            urgent: false,
        };
        self.hub
            .post(PostOrigin::Human { room: room.clone() }, draft)
            .await
            .unwrap()
            .seq
    }

    async fn status(&self, member: &MemberId) -> MemberStatus {
        self.store.member(member).await.unwrap().unwrap().status
    }

    async fn state_is(&self, member: &MemberId, state: MemberState) -> bool {
        self.status(member).await.state == state
    }

    /// Waits until the store holds the state. The hub writes a status before
    /// it emits `MemberChanged`, so one hub round trip follows: then the
    /// event of that write is in the sink too.
    async fn wait_state(&self, member: &MemberId, state: MemberState) {
        self.eventually(&format!("the member is {}", state.as_str()), async || {
            self.state_is(member, state).await
        })
        .await;
        self.hub_round_trip().await;
    }

    /// Each delivery of the room, in `seq` order.
    async fn deliveries(&self, room: &RoomId) -> Vec<Delivery> {
        let mut all = Vec::new();
        for message in self
            .store
            .messages(room, Some(0), 10_000, None)
            .await
            .unwrap()
        {
            all.extend(self.store.deliveries(room, message.seq).await.unwrap());
        }
        all
    }

    async fn delivery(&self, room: &RoomId, seq: i64, member: &MemberId) -> Delivery {
        self.store
            .deliveries(room, seq)
            .await
            .unwrap()
            .into_iter()
            .find(|delivery| delivery.recipient == *member)
            .unwrap()
    }

    async fn wait_delivery(
        &self,
        room: &RoomId,
        seq: i64,
        member: &MemberId,
        state: DeliveryState,
    ) {
        self.eventually(
            &format!("delivery #{seq} is {}", state.as_str()),
            async || self.delivery(room, seq, member).await.state == state,
        )
        .await;
        // The hub writes, then emits: the events of that write are out
        // after one more hub command.
        self.hub_round_trip().await;
    }

    async fn all_settled(&self, room: &RoomId) -> bool {
        self.deliveries(room)
            .await
            .iter()
            .all(|delivery| matches!(delivery.state, DeliveryState::Done | DeliveryState::Failed))
    }

    fn calls(&self, member: &MemberId) -> Vec<FakeCall> {
        self.fake.calls(member)
    }

    fn prompts(&self, member: &MemberId) -> Vec<String> {
        self.calls(member)
            .into_iter()
            .filter_map(|call| match call {
                FakeCall::Prompt(text) => Some(text),
                _ => None,
            })
            .collect()
    }

    /// Waits for the activity `TurnStarted` of the n-th turn (from 1).
    async fn wait_turn_started(&self, member: &MemberId, count: usize) {
        self.eventually(&format!("turn {count} started"), async || {
            self.sink
                .activity(member)
                .iter()
                .filter(|activity| activity.kind == ActivityKind::TurnStarted)
                .count()
                >= count
        })
        .await;
    }

    /// One round trip through the hub: each command queued before it is
    /// handled (PR #114, test exactness).
    async fn hub_round_trip(&self) {
        let _ = self.store.rooms().await;
        let _ = self
            .hub
            .set_member_status(
                MemberId::from("no-such-member"),
                MemberStatus::new(MemberState::Idle),
            )
            .await;
    }

    /// Stops the supervisor and checks the end state: the manager ended (its
    /// `JoinSet` is empty), no task of the fake runs, and the fake saw no
    /// break of the contract. The store stays open for reads.
    async fn stop(&mut self) {
        let running = self.manager.is_some() && !self.aborted;
        tokio::time::timeout(WAIT, self.supervisor.shutdown())
            .await
            .expect("Shutdown of the supervisor did not return");
        if running {
            // `Shutdown` answers only after each task of the `JoinSet` ended:
            // only the harness and the manager itself still hold the context.
            assert!(
                Arc::strong_count(&self.spawner) <= 2,
                "an actor task still runs when Shutdown returns"
            );
            // `Shutdown` answers only after each actor shut its driver down
            // (#74 stops the hub after it).
            for member in self.fake.members() {
                assert_eq!(
                    self.fake.calls(&member).last(),
                    Some(&FakeCall::Shutdown),
                    "{member}: the driver is not shut down when Shutdown returns"
                );
            }
        }
        if let Some(manager) = self.manager.take() {
            let ended = tokio::time::timeout(WAIT, manager)
                .await
                .expect("the manager did not end");
            if !self.aborted {
                // The manager answers `Shutdown` only after its `JoinSet` is
                // empty, and then returns.
                assert_eq!(ended, Ok(true), "the manager did not end by itself");
                // Each actor task ended: no task holds the context.
                assert_eq!(
                    Arc::strong_count(&self.spawner),
                    1,
                    "a task of the supervisor still runs"
                );
            }
        }
        self.hub_round_trip().await;
        tokio::time::timeout(WAIT, self.core.abort())
            .await
            .expect("Core::abort did not return: a task holds a token");
        assert_eq!(self.fake.live_tasks(), 0, "a task of the fake still runs");
        assert_eq!(self.fake.violations(), Vec::<String>::new());
        assert_eq!(self.factory.violations(), Vec::<String>::new());
    }

    /// [`Self::stop`], then closes the store. Returns the data directory.
    async fn finish(mut self) -> TempDir {
        self.stop().await;
        self.store.close().await;
        self.dir.take().unwrap()
    }
}

/// Aborts the task when dropped.
struct AbortOnDrop(JoinHandle<()>);

impl Drop for AbortOnDrop {
    fn drop(&mut self) {
        self.0.abort();
    }
}

/// A link that drops each signal: a hub with no supervisor.
struct NoLink;

impl ai_chatrooms::hub::SupervisorLink for NoLink {
    fn member_added(&self, _member: MemberId) {}
    fn wake(&self, _member: MemberId) {}
    fn stop_member(&self, _member: MemberId, _end_session: bool) {}
}

/// M5: the name of the moderator of each room of [`Harness::room`].
const MODERATOR: &str = "moderator";

fn uuid_like() -> String {
    ai_chatrooms::model::InputId::new_v7().to_string()
}

fn turn(steps: Vec<FakeStep>) -> FakeTurn {
    FakeTurn::new(steps)
}

fn wait(gate: &str) -> FakeStep {
    FakeStep::Wait(gate.to_owned())
}

fn send(to: &str, body: &str) -> FakeStep {
    FakeStep::Send {
        to: vec![to.to_owned()],
        body: body.to_owned(),
        kind: None,
    }
}

fn script(turns: Vec<FakeTurn>) -> FakeScript {
    FakeScript {
        turns,
        ..FakeScript::default()
    }
}

fn config_for(name: &str, script: FakeScript) -> Config {
    Config {
        scripts: vec![(prompt_of(name), script)],
        ..Config::default()
    }
}

/// The marker of a turn input: the text between `[marker ` and `]`.
fn marker_of(text: &str) -> TurnMarker {
    let hex = text
        .strip_prefix("[marker ")
        .and_then(|rest| rest.split_once(']'))
        .map(|(marker, _)| marker)
        .unwrap();
    let mut bytes = [0u8; MARKER_BYTES];
    for (index, byte) in bytes.iter_mut().enumerate() {
        *byte = u8::from_str_radix(&hex[index * 2..index * 2 + 2], 16).unwrap();
    }
    TurnMarker::from_bytes(bytes)
}

fn human_item(seq: i64, body: &str) -> TurnItem {
    TurnItem {
        seq,
        from_name: "human".to_owned(),
        from_kind: MemberKind::Human,
        kind: MessageKind::Message,
        reply_to: None,
        body: body.to_owned(),
        routing: Default::default(),
    }
}

// ---------------------------------------------------------------------------
// Start sequence (PRD 8.2)
// ---------------------------------------------------------------------------

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_new_member_starts_prompts_the_first_turn_and_becomes_idle() {
    let first = FakeTurn::new(vec![wait("first")]);
    let h = Harness::start(config_for(
        "a",
        FakeScript {
            first_turn: first,
            ..FakeScript::default()
        },
    ))
    .await;
    let (_, ids) = h.room(&["a"]).await;
    let a = &ids["a"];
    h.wait_turn_started(a, 1).await;
    // The first turn runs: the member is still `starting`, and the session row
    // is written at its `TurnStarted`.
    assert_eq!(h.status(a).await.state, MemberState::Starting);
    let session = h
        .store
        .supervisor()
        .open_session_of(a)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(session.origin, SessionOrigin::Started);
    assert_eq!(session.route, Some(Route::Subscription));
    assert_eq!(
        h.calls(a),
        [
            FakeCall::Start,
            FakeCall::Prompt(first_turn_text().to_owned())
        ]
    );
    h.fake.release("first");
    h.wait_state(a, MemberState::Idle).await;
    let status = h.status(a).await;
    assert_eq!(status.route, Some(Route::Subscription));
    assert_eq!(status.error, None);
    // `starting` is stored by `create_room`: the actor sends only `idle`.
    assert_eq!(h.sink.states(a), [MemberState::Idle]);
    let turns = h.store.supervisor().turns_of(a).await.unwrap();
    assert_eq!(turns.len(), 1);
    assert_eq!(turns[0].trigger, TurnTrigger::Start);
    assert_eq!(turns[0].state, TurnState::Completed);
    assert_eq!(turns[0].input, first_turn_text());
    assert_eq!(turns[0].session, session.id);
    h.finish().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_first_turn_that_does_not_start_writes_no_session_row() {
    let h = Harness::start(config_for(
        "a",
        FakeScript {
            first_turn: FakeTurn::rejected(),
            ..FakeScript::default()
        },
    ))
    .await;
    let (_, ids) = h.room(&["a"]).await;
    let a = &ids["a"];
    h.wait_state(a, MemberState::Error).await;
    assert_eq!(
        h.status(a).await.error.unwrap().kind,
        MemberErrorKind::Other
    );
    assert_eq!(h.store.supervisor().open_session_of(a).await.unwrap(), None);
    h.finish().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn the_launch_config_holds_the_instructions_the_cwd_full_auto_and_the_issued_url() {
    let h = Harness::new().await;
    let (room, ids) = h.room(&["a", "b"]).await;
    let a = &ids["a"];
    h.wait_state(a, MemberState::Idle).await;
    let launches = h.fake.launches(a);
    assert_eq!(launches.len(), 1);
    let launch = &launches[0];
    let member = h.store.member(a).await.unwrap().unwrap();
    let roster = h.store.members(&room.id).await.unwrap();
    // M5 (`docs/design-m5.md`, section 11.1): the card marker is new at
    // each render, so the test renders with the marker of the launch.
    assert_eq!(
        launch.instructions,
        render_instructions_with(
            &room,
            &member,
            &roster,
            &card_marker_of(&launch.instructions)
        )
        .0
    );
    assert!(launch.instructions.contains(&prompt_of("a")));
    assert_eq!(launch.cwd, h.repo);
    assert_eq!(launch.permission_preset, PermissionPreset::FullAuto);
    assert_eq!(launch.model, None);
    assert_eq!(h.bus.issued(a), std::slice::from_ref(&launch.bus_url));
    assert!(h.bus.resolve(&launch.bus_url).is_some());
    h.finish().await;
}

/// Issue #370: the driver gets the trust record of the repository on each
/// start and each resume. The supervisor reads the record at each launch, so
/// a change applies at the next resume. No record: not trusted.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn each_start_and_resume_gets_the_trust_record_of_the_launch() {
    let h = Harness::start(config_for(
        "a",
        script(vec![turn(vec![FakeStep::Exit(Some(1))])]),
    ))
    .await;
    let root = trust_root(&h.repo).unwrap();
    h.store
        .set_repo_trust(root.to_str().unwrap(), true)
        .await
        .unwrap();
    let (room, ids) = h.room(&["a", "b"]).await;
    let a = &ids["a"];
    let b = &ids["b"];
    h.wait_state(a, MemberState::Idle).await;
    h.wait_state(b, MemberState::Idle).await;
    assert_eq!(h.fake.launches(a)[0].repo_trust, RepoTrust::Trusted);
    // The user takes the trust back: the resume after the exit gets it.
    h.store
        .set_repo_trust(root.to_str().unwrap(), false)
        .await
        .unwrap();
    let seq = h.post(&room.id, "a", "do it").await;
    h.wait_delivery(&room.id, seq, a, DeliveryState::Done).await;
    let launches = h.fake.launches(a);
    assert_eq!(launches.len(), 2);
    assert!(
        h.calls(a)
            .iter()
            .any(|call| matches!(call, FakeCall::Resume(_))),
        "{:?}",
        h.calls(a)
    );
    assert_eq!(launches[1].repo_trust, RepoTrust::NotTrusted);
    h.finish().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_repository_with_no_record_is_not_trusted() {
    let h = Harness::new().await;
    let (_, ids) = h.room(&["a"]).await;
    let a = &ids["a"];
    h.wait_state(a, MemberState::Idle).await;
    assert_eq!(h.fake.launches(a)[0].repo_trust, RepoTrust::NotTrusted);
    h.finish().await;
}

// ---------------------------------------------------------------------------
// Turns
// ---------------------------------------------------------------------------

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_human_message_for_an_idle_member_gives_one_prompt_with_the_exact_text() {
    let h = Harness::start(config_for("a", script(vec![turn(vec![wait("t1")])]))).await;
    let (room, ids) = h.room(&["a"]).await;
    let a = &ids["a"];
    h.wait_state(a, MemberState::Idle).await;
    let seq = h.post(&room.id, "a", "hello <<<not a header>>>").await;
    h.wait_turn_started(a, 2).await;
    assert_eq!(
        h.delivery(&room.id, seq, a).await.state,
        DeliveryState::InTurn
    );
    assert_eq!(h.status(a).await.state, MemberState::Running);
    let prompts = h.prompts(a);
    assert_eq!(prompts.len(), 2);
    let text = &prompts[1];
    let batch = TurnBatch {
        room_name: room.name.clone(),
        recipient_name: "a".to_owned(),
        items: vec![human_item(seq, "hello <<<not a header>>>")],
        roster: None,
        brief: None,
        needs_routing: 0,
        you: None,
    };
    assert_eq!(*text, render_turn_input(&batch, &marker_of(text)));
    h.fake.release("t1");
    h.wait_delivery(&room.id, seq, a, DeliveryState::Done).await;
    h.wait_state(a, MemberState::Idle).await;
    let delivery = h.delivery(&room.id, seq, a).await;
    assert_eq!(delivery.attempts, 0);
    let states = h.sink.states(a);
    assert_eq!(
        states[states.len() - 2..],
        [MemberState::Running, MemberState::Idle]
    );
    // The `turns` row holds the turn input with no marker (a Full auto agent
    // can read the database).
    let turns = h.store.supervisor().turns_of(a).await.unwrap();
    let row = &turns[1];
    assert_eq!(row.trigger, TurnTrigger::Delivery);
    assert_eq!(Some(&row.id), delivery.turn_id.as_ref());
    assert!(!row.input.contains(marker_of(text).as_str()));
    assert!(row.input.contains("hello <<<not a header>>>"));
    assert!(row.input.starts_with("[marker MARKER]"));
    h.finish().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn three_messages_that_arrive_during_a_turn_go_into_one_next_turn() {
    let h = Harness::start(config_for("a", script(vec![turn(vec![wait("t1")])]))).await;
    let (room, ids) = h.room(&["a"]).await;
    let a = &ids["a"];
    h.wait_state(a, MemberState::Idle).await;
    let first = h.post(&room.id, "a", "first").await;
    h.wait_turn_started(a, 2).await;
    let mut seqs = Vec::new();
    for body in ["two", "three", "four"] {
        seqs.push(h.post(&room.id, "a", body).await);
    }
    for seq in &seqs {
        assert_eq!(
            h.delivery(&room.id, *seq, a).await.state,
            DeliveryState::Pending
        );
    }
    h.fake.release("t1");
    h.eventually("all done", async || h.all_settled(&room.id).await)
        .await;
    let prompts = h.prompts(a);
    assert_eq!(
        prompts.len(),
        3,
        "the first turn, the turn of #1, one turn of three"
    );
    assert!(
        prompts[2].contains("3 new messages for you"),
        "{}",
        prompts[2]
    );
    let delivery = h.delivery(&room.id, first, a).await;
    let later: HashSet<_> = futures_collect(seqs.iter().map(|seq| h.delivery(&room.id, *seq, a)))
        .await
        .into_iter()
        .map(|delivery| delivery.turn_id)
        .collect();
    assert_eq!(later.len(), 1, "the three are in one turn");
    assert!(!later.contains(&delivery.turn_id));
    h.finish().await;
}

async fn futures_collect<F: std::future::Future>(
    futures: impl Iterator<Item = F>,
) -> Vec<F::Output> {
    let mut out = Vec::new();
    for future in futures {
        out.push(future.await);
    }
    out
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn one_turn_at_a_time_with_twenty_messages_that_arrive_during_turns() {
    let busy = turn(vec![
        FakeStep::Text("working".into()),
        FakeStep::Text(" more".into()),
    ]);
    let h = Harness::start(config_for(
        "a",
        FakeScript {
            then: busy,
            ..FakeScript::default()
        },
    ))
    .await;
    let (room, ids) = h.room(&["a"]).await;
    let a = ids["a"].clone();
    h.wait_state(&a, MemberState::Idle).await;
    let hub = h.hub.clone();
    let room_id = room.id.clone();
    let poster = tokio::spawn(async move {
        for index in 0..20 {
            let draft = MessageDraft {
                to: vec!["a".to_owned()],
                body: format!("message {index}"),
                kind: None,
                reply_to: None,
                urgent: false,
            };
            hub.post(
                PostOrigin::Human {
                    room: room_id.clone(),
                },
                draft,
            )
            .await
            .unwrap();
            tokio::task::yield_now().await;
        }
    });
    poster.await.unwrap();
    h.eventually("all 20 done", async || {
        let deliveries = h.deliveries(&room.id).await;
        deliveries.len() == 20 && deliveries.iter().all(|d| d.state == DeliveryState::Done)
    })
    .await;
    // The activity alternates: no turn starts before the last one completed.
    let mut open = false;
    for activity in h.sink.activity(&a) {
        match activity.kind {
            ActivityKind::TurnStarted => {
                assert!(!open, "a turn started while a turn ran");
                open = true;
            }
            ActivityKind::TurnCompleted => {
                assert!(open);
                open = false;
            }
            _ => {}
        }
    }
    h.finish().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn the_core_loop_two_agents_pass_messages_both_ways() {
    let a_script = script(vec![
        turn(vec![send("b", "please review")]),
        turn(vec![FakeStep::Text("thanks".into())]),
    ]);
    let b_script = script(vec![turn(vec![send("a", "looks good")])]);
    let h = Harness::start(Config {
        scripts: vec![(prompt_of("a"), a_script), (prompt_of("b"), b_script)],
        ..Config::default()
    })
    .await;
    let (room, ids) = h.room(&["a", "b"]).await;
    let (a, b) = (&ids["a"], &ids["b"]);
    h.wait_state(a, MemberState::Idle).await;
    h.wait_state(b, MemberState::Idle).await;
    h.post(&room.id, "a", "write the code").await;
    h.eventually("three messages, all done", async || {
        h.store
            .messages(&room.id, Some(0), 100, None)
            .await
            .unwrap()
            .len()
            == 3
            && h.all_settled(&room.id).await
    })
    .await;
    let messages = h
        .store
        .messages(&room.id, Some(0), 100, None)
        .await
        .unwrap();
    assert_eq!(
        messages.iter().map(|m| m.seq).collect::<Vec<_>>(),
        [1, 2, 3]
    );
    assert_eq!(messages[1].from, *a);
    assert_eq!(messages[1].to, std::slice::from_ref(b));
    assert_eq!(messages[1].body, "please review");
    assert_eq!(messages[2].from, *b);
    assert_eq!(messages[2].to, std::slice::from_ref(a));
    for delivery in h.deliveries(&room.id).await {
        assert_eq!(delivery.state, DeliveryState::Done);
    }
    h.eventually("a had its second turn", async || h.prompts(a).len() == 3)
        .await;
    assert!(h.prompts(a)[2].contains("looks good"));
    assert!(h.prompts(b)[1].contains("please review"));
    h.finish().await;
}

// ---------------------------------------------------------------------------
// Exits and restarts (PRD 8.6)
// ---------------------------------------------------------------------------

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn an_exit_in_a_turn_resumes_and_the_next_turn_carries_the_same_messages() {
    let h = Harness::start(config_for(
        "a",
        script(vec![turn(vec![FakeStep::Exit(Some(1))])]),
    ))
    .await;
    let (room, ids) = h.room(&["a"]).await;
    let a = &ids["a"];
    h.wait_state(a, MemberState::Idle).await;
    let session = h
        .store
        .supervisor()
        .open_session_of(a)
        .await
        .unwrap()
        .unwrap();
    let seq = h.post(&room.id, "a", "do it").await;
    h.wait_delivery(&room.id, seq, a, DeliveryState::Done).await;
    let delivery = h.delivery(&room.id, seq, a).await;
    assert_eq!(delivery.attempts, 1);
    let calls = h.calls(a);
    assert!(
        calls.contains(&FakeCall::Resume(session.vendor.clone())),
        "{calls:?}"
    );
    let prompts = h.prompts(a);
    assert_eq!(prompts.len(), 3);
    assert!(prompts[1].contains(&format!("#{seq} from \"human\"")));
    assert!(prompts[2].contains(&format!("#{seq} from \"human\"")));
    // The old bus URL does not work after the restart.
    let issued = h.bus.issued(a);
    assert_eq!(issued.len(), 2);
    assert!(h.bus.resolve(&issued[0]).is_none());
    assert!(h.bus.resolve(&issued[1]).is_some());
    assert!(h.bus.revoked(a) >= 1);
    let outcome = h
        .bus
        .call(&issued[0], "send", json!({"to": ["human"], "body": "x"}))
        .await;
    assert!(outcome.is_err());
    // The same session row stays open.
    let after = h
        .store
        .supervisor()
        .open_session_of(a)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(after.id, session.id);
    let turns = h.store.supervisor().turns_of(a).await.unwrap();
    assert_eq!(
        turns.iter().map(|t| t.state).collect::<Vec<_>>(),
        [
            TurnState::Completed,
            TurnState::Failed,
            TurnState::Completed
        ]
    );
    h.finish().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn three_exits_for_one_message_fail_it_and_the_member_does_not_loop() {
    let exit = || turn(vec![FakeStep::Exit(None)]);
    let h = Harness::start(config_for("a", script(vec![exit(), exit(), exit()]))).await;
    let (room, ids) = h.room(&["a"]).await;
    let a = &ids["a"];
    h.wait_state(a, MemberState::Idle).await;
    let seq = h.post(&room.id, "a", "crash me").await;
    h.wait_delivery(&room.id, seq, a, DeliveryState::Failed)
        .await;
    h.wait_state(a, MemberState::Idle).await;
    h.hub_round_trip().await;
    let delivery = h.delivery(&room.id, seq, a).await;
    assert_eq!(delivery.attempts, 3);
    let resumes = h
        .calls(a)
        .iter()
        .filter(|call| matches!(call, FakeCall::Resume(_)))
        .count();
    assert_eq!(resumes, 3);
    assert_eq!(
        h.prompts(a).len(),
        4,
        "the first turn and three turns of the message"
    );
    // A failed delivery shows in the timeline.
    let failed_event = h.sink.events().into_iter().any(|event| {
        matches!(event, UiEvent::MessageAppended(view) if view.seq == seq && view.failed_for == [a.clone()])
    });
    assert!(failed_event);
    h.finish().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn an_exit_during_the_automatic_resume_gives_error_and_retry_starts_again() {
    let h = Harness::start(config_for(
        "a",
        FakeScript {
            turns: vec![turn(vec![FakeStep::Exit(Some(2))])],
            resumes: vec![FakeResume::Exited(Some(2))],
            ..FakeScript::default()
        },
    ))
    .await;
    let (room, ids) = h.room(&["a"]).await;
    let a = &ids["a"];
    h.wait_state(a, MemberState::Idle).await;
    let seq = h.post(&room.id, "a", "go").await;
    h.wait_state(a, MemberState::Error).await;
    let status = h.status(a).await;
    assert_eq!(status.error.unwrap().kind, MemberErrorKind::ProcessExited);
    h.hub_round_trip().await;
    let delivery = h.delivery(&room.id, seq, a).await;
    assert_eq!(delivery.state, DeliveryState::Pending);
    assert_eq!(delivery.attempts, 1);
    h.supervisor.retry(a.clone()).await.unwrap();
    h.wait_delivery(&room.id, seq, a, DeliveryState::Done).await;
    h.wait_state(a, MemberState::Idle).await;
    h.finish().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn exits_of_an_idle_member_restart_it_until_the_limit() {
    let h = Harness::new().await;
    let (_, ids) = h.room(&["a"]).await;
    let a = &ids["a"];
    h.wait_state(a, MemberState::Idle).await;
    for round in 1..=3 {
        h.eventually("the driver is live", async || h.fake.exit(a, Some(round)))
            .await;
        h.eventually("the resume", async || {
            h.calls(a)
                .iter()
                .filter(|call| matches!(call, FakeCall::Resume(_)))
                .count()
                == round as usize
        })
        .await;
        h.wait_state(a, MemberState::Idle).await;
    }
    // Three restarts with no completed turn: the next exit gives `error`.
    h.eventually("the driver is live", async || h.fake.exit(a, Some(9)))
        .await;
    h.wait_state(a, MemberState::Error).await;
    assert_eq!(
        h.status(a).await.error.unwrap().kind,
        MemberErrorKind::ProcessExited
    );
    // Retry resets the count.
    h.supervisor.retry(a.clone()).await.unwrap();
    h.wait_state(a, MemberState::Idle).await;
    h.finish().await;
}

/// Issue #150: the process exits after the driver took the prompt and before
/// the turn began. The agent never got the message, so no attempt counts.
/// Three such exits use the three automatic restarts; the next prompt runs,
/// and the message is `done` with no attempt.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn exits_before_the_turn_began_count_no_attempt() {
    let h = Harness::new().await;
    let (room, ids) = h.room(&["a"]).await;
    let a = &ids["a"];
    h.wait_state(a, MemberState::Idle).await;
    h.factory.knobs.exit_before_turn.store(3, Ordering::SeqCst);
    let seq = h.post(&room.id, "a", "do it").await;
    h.wait_delivery(&room.id, seq, a, DeliveryState::Done).await;
    let delivery = h.delivery(&room.id, seq, a).await;
    assert_eq!(
        delivery.attempts, 0,
        "an exit before the turn counts no attempt"
    );
    assert_eq!(h.factory.knobs.exit_before_turn.load(Ordering::SeqCst), 0);
    let resumes = h
        .calls(a)
        .iter()
        .filter(|call| matches!(call, FakeCall::Resume(_)))
        .count();
    assert_eq!(resumes, 3);
    h.wait_state(a, MemberState::Idle).await;
    h.finish().await;
}

/// Issue #161: `TurnRunning` from `prompt` costs no attempt. Each one drops
/// the driver and resumes it; then the message runs and is `done` with 0
/// attempts.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn turn_running_from_prompt_counts_no_attempt_and_restarts() {
    let h = Harness::new().await;
    let (room, ids) = h.room(&["a"]).await;
    let a = &ids["a"];
    h.wait_state(a, MemberState::Idle).await;
    h.factory.knobs.turn_running.store(3, Ordering::SeqCst);
    let seq = h.post(&room.id, "a", "do it").await;
    h.wait_delivery(&room.id, seq, a, DeliveryState::Done).await;
    assert_eq!(
        h.delivery(&room.id, seq, a).await.attempts,
        0,
        "TurnRunning counts no attempt"
    );
    assert_eq!(h.factory.knobs.turn_running.load(Ordering::SeqCst), 0);
    let resumes = h
        .calls(a)
        .iter()
        .filter(|call| matches!(call, FakeCall::Resume(_)))
        .count();
    assert_eq!(resumes, 3);
    h.wait_state(a, MemberState::Idle).await;
    h.finish().await;
}

/// Issue #161: a driver that always gives `TurnRunning` cannot loop for
/// ever: the restart bound ends it in `error`, with no attempt counted.
/// Retry then runs the message.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_driver_that_always_gives_turn_running_ends_in_error_with_no_attempt() {
    let h = Harness::new().await;
    let (room, ids) = h.room(&["a"]).await;
    let a = &ids["a"];
    h.wait_state(a, MemberState::Idle).await;
    let many = 100;
    h.factory.knobs.turn_running.store(many, Ordering::SeqCst);
    let seq = h.post(&room.id, "a", "do it").await;
    h.wait_state(a, MemberState::Error).await;
    let error = h.status(a).await.error.unwrap();
    // No process stopped: the kind is `Other`, and the text names no part
    // of the app.
    assert_eq!(error.kind, MemberErrorKind::Other);
    assert!(
        error.message.contains("busy with an earlier turn"),
        "{}",
        error.message
    );
    h.hub_round_trip().await;
    let delivery = h.delivery(&room.id, seq, a).await;
    assert_eq!(
        (delivery.state, delivery.attempts),
        (DeliveryState::Pending, 0)
    );
    // One prompt, and one after each of the three automatic restarts.
    let prompts = many - h.factory.knobs.turn_running.load(Ordering::SeqCst);
    assert_eq!(prompts, 4);
    h.factory.knobs.turn_running.store(0, Ordering::SeqCst);
    h.supervisor.retry(a.clone()).await.unwrap();
    h.wait_delivery(&room.id, seq, a, DeliveryState::Done).await;
    assert_eq!(h.delivery(&room.id, seq, a).await.attempts, 0);
    h.finish().await;
}

/// The PR #163 review: at a broken stdin, the result `Err(Exited)` of
/// `prompt` can come between `TurnCompleted { Failed }` and `Exited`. In each
/// order the member counts one attempt, restarts, and makes no call on the
/// driver that exited (the test driver records such a call as a violation).
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn an_exited_prompt_after_its_turn_failed_gets_no_call_on_that_driver() {
    let h = Harness::new().await;
    let (room, ids) = h.room(&["a"]).await;
    let a = &ids["a"];
    h.wait_state(a, MemberState::Idle).await;
    for round in 0..4 {
        h.factory.knobs.fail_after_turn.store(1, Ordering::SeqCst);
        let seq = h.post(&room.id, "a", &format!("do it {round}")).await;
        h.wait_delivery(&room.id, seq, a, DeliveryState::Done).await;
        assert_eq!(h.factory.knobs.fail_after_turn.load(Ordering::SeqCst), 0);
        assert_eq!(
            h.delivery(&room.id, seq, a).await.attempts,
            1,
            "the turn began, so one attempt counts"
        );
        h.wait_state(a, MemberState::Idle).await;
        assert_eq!(h.factory.violations(), Vec::<String>::new());
    }
    h.finish().await;
}

/// Issue #150: a driver that always exits before its turn begins costs no
/// attempt, and the restart bound still ends the loop in `error`. Retry then
/// starts again, and the message runs.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_driver_that_always_exits_before_the_turn_ends_in_error_with_no_attempt() {
    let h = Harness::new().await;
    let (room, ids) = h.room(&["a"]).await;
    let a = &ids["a"];
    h.wait_state(a, MemberState::Idle).await;
    let many = 100;
    h.factory
        .knobs
        .exit_before_turn
        .store(many, Ordering::SeqCst);
    let seq = h.post(&room.id, "a", "do it").await;
    h.wait_state(a, MemberState::Error).await;
    assert_eq!(
        h.status(a).await.error.unwrap().kind,
        MemberErrorKind::ProcessExited
    );
    h.hub_round_trip().await;
    let delivery = h.delivery(&room.id, seq, a).await;
    assert_eq!(
        (delivery.state, delivery.attempts),
        (DeliveryState::Pending, 0)
    );
    // One prompt, and one after each of the three automatic restarts.
    let prompts = many - h.factory.knobs.exit_before_turn.load(Ordering::SeqCst);
    assert_eq!(prompts, 4);
    h.factory.knobs.exit_before_turn.store(0, Ordering::SeqCst);
    h.supervisor.retry(a.clone()).await.unwrap();
    h.wait_delivery(&room.id, seq, a, DeliveryState::Done).await;
    assert_eq!(h.delivery(&room.id, seq, a).await.attempts, 0);
    h.finish().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn an_exit_in_the_first_turn_restarts_with_start_because_no_row_is_durable() {
    let h = Harness::start(config_for(
        "a",
        FakeScript {
            first_turn: turn(vec![FakeStep::Exit(Some(1))]),
            ..FakeScript::default()
        },
    ))
    .await;
    let (_, ids) = h.room(&["a"]).await;
    let a = &ids["a"];
    h.wait_state(a, MemberState::Idle).await;
    // The first turn started, so its session is durable: the restart resumes.
    let calls = h.calls(a);
    assert_eq!(calls[0], FakeCall::Start);
    assert_eq!(
        calls[2],
        FakeCall::Shutdown,
        "the exited driver is shut down"
    );
    assert!(matches!(calls[3], FakeCall::Resume(_)), "{calls:?}");
    h.finish().await;
}

// ---------------------------------------------------------------------------
// Start failures (design 7)
// ---------------------------------------------------------------------------

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn start_that_returns_login_needed_waits_for_retry_and_counts_no_attempt() {
    let h = Harness::start(config_for(
        "a",
        FakeScript {
            starts: vec![FakeStart::LoginNeeded],
            ..FakeScript::default()
        },
    ))
    .await;
    let (room, ids) = h.room(&["a"]).await;
    let a = &ids["a"];
    h.wait_state(a, MemberState::Error).await;
    assert_eq!(
        h.status(a).await.error.unwrap().kind,
        MemberErrorKind::LoginNeeded
    );
    let seq = h.post(&room.id, "a", "waiting").await;
    h.hub_round_trip().await;
    let delivery = h.delivery(&room.id, seq, a).await;
    assert_eq!(
        (delivery.state, delivery.attempts),
        (DeliveryState::Pending, 0)
    );
    assert!(h.prompts(a).is_empty(), "no turn starts");
    // The user logs in and clicks Retry.
    h.supervisor.retry(a.clone()).await.unwrap();
    h.wait_delivery(&room.id, seq, a, DeliveryState::Done).await;
    assert_eq!(h.delivery(&room.id, seq, a).await.attempts, 0);
    h.finish().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_provider_that_needs_a_login_makes_no_driver_until_retry() {
    let h = Harness::start(Config {
        credential: Some(CredentialState::LoginNeeded),
        ..Config::default()
    })
    .await;
    let (room, ids) = h.room(&["a"]).await;
    let a = &ids["a"];
    h.wait_state(a, MemberState::Error).await;
    let error = h.status(a).await.error.unwrap();
    assert_eq!(error.kind, MemberErrorKind::LoginNeeded);
    assert!(
        error.message.contains("aichatrooms-fake-cli login"),
        "{}",
        error.message
    );
    assert!(h.fake.members().is_empty(), "no driver is made");
    let seq = h.post(&room.id, "a", "hello").await;
    h.fake.set_credential_state(CredentialState::Subscription);
    h.supervisor.retry(a.clone()).await.unwrap();
    h.wait_delivery(&room.id, seq, a, DeliveryState::Done).await;
    h.finish().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_provider_that_is_not_found_gives_provider_not_found_and_no_driver() {
    let h = Harness::new().await;
    let (_, ids) = h
        .room_with(&["a"], |agent| agent.provider = ProviderId::from("missing"))
        .await;
    let a = &ids["a"];
    h.wait_state(a, MemberState::Error).await;
    assert_eq!(
        h.status(a).await.error.unwrap().kind,
        MemberErrorKind::ProviderNotFound
    );
    // The moderator of the fake provider has its driver; `a` has none.
    assert!(!h.fake.members().contains(a));
    h.finish().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn each_start_error_gives_its_member_error() {
    let cases: Vec<(&str, FakeScript, MemberErrorKind)> = vec![
        (
            "check",
            FakeScript {
                starts: vec![FakeStart::StartCheck(StartCheck::BusConnection)],
                ..FakeScript::default()
            },
            MemberErrorKind::StartCheckFailed,
        ),
        (
            "login",
            FakeScript {
                starts: vec![FakeStart::LoginNeeded],
                ..FakeScript::default()
            },
            MemberErrorKind::LoginNeeded,
        ),
    ];
    for (name, script, kind) in cases {
        let h = Harness::start(config_for(name, script)).await;
        let (_, ids) = h.room(&[name]).await;
        let member = &ids[name];
        h.wait_state(member, MemberState::Error).await;
        assert_eq!(h.status(member).await.error.unwrap().kind, kind, "{name}");
        // The driver is shut down and the token revoked.
        h.eventually("the revoke", async || h.bus.revoked(member) == 1)
            .await;
        assert_eq!(h.calls(member), [FakeCall::Start, FakeCall::Shutdown]);
        h.supervisor.retry(member.clone()).await.unwrap();
        h.wait_state(member, MemberState::Idle).await;
        h.finish().await;
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_model_that_is_not_in_the_list_gives_other() {
    let h = Harness::new().await;
    let (_, ids) = h
        .room_with(&["a"], |agent| {
            agent.model = Some("no-such-model".to_owned())
        })
        .await;
    let a = &ids["a"];
    h.wait_state(a, MemberState::Error).await;
    let error = h.status(a).await.error.unwrap();
    assert_eq!(error.kind, MemberErrorKind::Other);
    assert!(
        error.message.contains("configuration not valid"),
        "{}",
        error.message
    );
    h.finish().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_failed_create_gives_other_and_retry_starts() {
    let h = Harness::new().await;
    h.factory.fail_creates.store(1, Ordering::SeqCst);
    let (_, ids) = h.room(&["a"]).await;
    let a = &ids["a"];
    h.wait_state(a, MemberState::Error).await;
    let error = h.status(a).await.error.unwrap();
    assert_eq!(error.kind, MemberErrorKind::Other);
    // The moderator has its driver (the fault spares it); `a` has none.
    assert!(!h.fake.members().contains(a), "no driver");
    // The token of the failed launch is revoked.
    h.eventually("the revoke", async || h.bus.revoked(a) == 1)
        .await;
    h.supervisor.retry(a.clone()).await.unwrap();
    h.wait_state(a, MemberState::Idle).await;
    h.finish().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_start_that_does_not_return_in_its_limit_is_dropped_and_gives_other() {
    let h = Harness::start(config_for(
        "a",
        FakeScript {
            starts: vec![FakeStart::Hang],
            ..FakeScript::default()
        },
    ))
    .await;
    let (_, ids) = h.room(&["a"]).await;
    let a = &ids["a"];
    h.wait_sleep(|left| left == Duration::from_secs(60)).await;
    h.eventually("the start call", async || h.calls(a) == [FakeCall::Start])
        .await;
    h.clock.advance(Duration::from_secs(59));
    h.hub_round_trip().await;
    assert_eq!(h.status(a).await.state, MemberState::Starting);
    h.clock.advance(Duration::from_secs(1));
    h.wait_state(a, MemberState::Error).await;
    let error = h.status(a).await.error.unwrap();
    assert_eq!(error.kind, MemberErrorKind::Other);
    assert!(
        error.message.contains("did not answer"),
        "{}",
        error.message
    );
    // After the dropped call, only `shutdown` (the fake checks it).
    h.eventually("the shutdown", async || h.calls(a).len() == 2)
        .await;
    assert_eq!(h.calls(a), [FakeCall::Start, FakeCall::Shutdown]);
    h.finish().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_prompt_that_does_not_return_in_its_limit_gives_other_and_counts_an_attempt() {
    let h = Harness::new().await;
    let (room, ids) = h.room(&["a"]).await;
    let a = &ids["a"];
    h.wait_state(a, MemberState::Idle).await;
    h.factory.knobs.hang_prompts.store(1, Ordering::SeqCst);
    let seq = h.post(&room.id, "a", "x").await;
    h.wait_state(a, MemberState::Running).await;
    h.wait_sleep(|left| left == Duration::from_secs(30)).await;
    h.clock.advance(Duration::from_secs(29));
    h.hub_round_trip().await;
    assert_eq!(h.status(a).await.state, MemberState::Running);
    h.clock.advance(Duration::from_secs(1));
    h.wait_state(a, MemberState::Error).await;
    let error = h.status(a).await.error.unwrap();
    assert_eq!(error.kind, MemberErrorKind::Other);
    assert!(
        error.message.contains("did not answer"),
        "{}",
        error.message
    );
    h.hub_round_trip().await;
    let delivery = h.delivery(&room.id, seq, a).await;
    assert_eq!(
        (delivery.state, delivery.attempts),
        (DeliveryState::Pending, 1)
    );
    h.eventually("the shutdown", async || {
        h.calls(a).last() == Some(&FakeCall::Shutdown)
    })
    .await;
    h.supervisor.retry(a.clone()).await.unwrap();
    h.wait_delivery(&room.id, seq, a, DeliveryState::Done).await;
    assert_eq!(h.delivery(&room.id, seq, a).await.attempts, 1);
    h.finish().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_prompt_error_gives_other_and_counts_an_attempt() {
    let h = Harness::start(config_for("a", script(vec![FakeTurn::rejected()]))).await;
    let (room, ids) = h.room(&["a"]).await;
    let a = &ids["a"];
    h.wait_state(a, MemberState::Idle).await;
    let seq = h.post(&room.id, "a", "x").await;
    h.wait_state(a, MemberState::Error).await;
    assert_eq!(
        h.status(a).await.error.unwrap().kind,
        MemberErrorKind::Other
    );
    h.hub_round_trip().await;
    let delivery = h.delivery(&room.id, seq, a).await;
    assert_eq!(
        (delivery.state, delivery.attempts),
        (DeliveryState::Pending, 1)
    );
    h.finish().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn resume_that_returns_unknown_session_ends_the_row_and_starts() {
    // Phase 1: the member gets a session.
    let h = Harness::new().await;
    let (room, ids) = h.room(&["a"]).await;
    let a = ids["a"].clone();
    h.wait_state(&a, MemberState::Idle).await;
    let old = h
        .store
        .supervisor()
        .open_session_of(&a)
        .await
        .unwrap()
        .unwrap();
    let dir = h.finish().await;
    // Phase 2: the core starts again, and the resume fails.
    let h = Harness::start(Config {
        dir: Some(dir),
        scripts: vec![(
            prompt_of("a"),
            FakeScript {
                resumes: vec![FakeResume::UnknownSession],
                ..FakeScript::default()
            },
        )],
        ..Config::default()
    })
    .await;
    h.wait_state(&a, MemberState::Idle).await;
    assert_eq!(
        h.calls(&a),
        [
            FakeCall::Resume(old.vendor.clone()),
            FakeCall::Shutdown,
            FakeCall::Start,
            FakeCall::Prompt(first_turn_text().to_owned())
        ]
    );
    let new = h
        .store
        .supervisor()
        .open_session_of(&a)
        .await
        .unwrap()
        .unwrap();
    assert_ne!(new.id, old.id);
    assert_ne!(new.vendor, old.vendor);
    let seq = h.post(&room.id, "a", "after").await;
    h.wait_delivery(&room.id, seq, &a, DeliveryState::Done)
        .await;
    h.finish().await;
}

/// Issue #471 (the case of the owner): at the start of the app, the
/// working directory of a member with a session is gone. The resume stops
/// with `WorkingDirectoryFailed` and a text that names the folder, before a
/// driver exists. The messages wait. After the folder is made again, Retry
/// resumes the same session.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_resume_at_the_start_in_a_missing_folder_gives_working_directory_failed() {
    let h = Harness::new().await;
    let (room, ids) = h.room(&["a"]).await;
    let a = ids["a"].clone();
    h.wait_state(&a, MemberState::Idle).await;
    let old = h
        .store
        .supervisor()
        .open_session_of(&a)
        .await
        .unwrap()
        .unwrap();
    let repo = h.repo.clone();
    let dir = h.finish().await;
    std::fs::remove_dir_all(&repo).unwrap();
    let h = Harness::start(Config {
        dir: Some(dir),
        no_repo: true,
        ..Config::default()
    })
    .await;
    h.wait_state(&a, MemberState::Error).await;
    let error = h.status(&a).await.error.unwrap();
    assert_eq!(error.kind, MemberErrorKind::WorkingDirectoryFailed);
    assert_eq!(
        error.message,
        format!(
            "process error: the working directory {} does not exist",
            ai_chatrooms::logging::shown_path(&repo)
        )
    );
    // The check comes before the driver: no call, and no automatic restart.
    assert!(h.calls(&a).is_empty(), "{:?}", h.calls(&a));
    let seq = h.post(&room.id, "a", "after").await;
    assert_eq!(h.status(&a).await.state, MemberState::Error);
    std::fs::create_dir_all(&repo).unwrap();
    h.supervisor.retry(a.clone()).await.unwrap();
    h.wait_delivery(&room.id, seq, &a, DeliveryState::Done)
        .await;
    assert_eq!(h.calls(&a)[0], FakeCall::Resume(old.vendor.clone()));
    h.finish().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_resume_that_fails_gives_other() {
    let h = Harness::new().await;
    let (_, ids) = h.room(&["a"]).await;
    let a = ids["a"].clone();
    h.wait_state(&a, MemberState::Idle).await;
    let dir = h.finish().await;
    let h = Harness::start(Config {
        dir: Some(dir),
        scripts: vec![(
            prompt_of("a"),
            FakeScript {
                resumes: vec![FakeResume::Fail],
                ..FakeScript::default()
            },
        )],
        ..Config::default()
    })
    .await;
    h.wait_state(&a, MemberState::Error).await;
    assert_eq!(
        h.status(&a).await.error.unwrap().kind,
        MemberErrorKind::Other
    );
    h.supervisor.retry(a.clone()).await.unwrap();
    h.wait_state(&a, MemberState::Idle).await;
    h.finish().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn the_manager_resumes_an_agent_with_a_session_and_starts_one_with_none() {
    // A room in the database, made with no supervisor.
    let h = Harness::start(Config {
        no_supervisor: true,
        ..Config::default()
    })
    .await;
    let (room, ids) = h.room(&["a", "b"]).await;
    let (a, b) = (ids["a"].clone(), ids["b"].clone());
    let vendor = SessionId::from("vendor-session-of-a");
    h.store
        .supervisor()
        .open_session(&a, &vendor, SessionOrigin::Started, Route::Subscription, 0)
        .await
        .unwrap();
    let seq = h.post(&room.id, "a", "for a").await;
    let dir = h.finish().await;
    let h = Harness::start(Config {
        dir: Some(dir),
        ..Config::default()
    })
    .await;
    h.wait_state(&a, MemberState::Idle).await;
    h.wait_state(&b, MemberState::Idle).await;
    assert_eq!(h.calls(&a)[0], FakeCall::Resume(vendor));
    assert_eq!(
        h.calls(&b)[..2],
        [
            FakeCall::Start,
            FakeCall::Prompt(first_turn_text().to_owned())
        ]
    );
    // The delivery that waited is taken with no wake.
    h.wait_delivery(&room.id, seq, &a, DeliveryState::Done)
        .await;
    h.finish().await;
}

// ---------------------------------------------------------------------------
// Shutdown
// ---------------------------------------------------------------------------

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn shutdown_in_a_turn_shuts_the_driver_down_and_returns_the_deliveries() {
    let mut h = Harness::start(config_for("a", script(vec![turn(vec![wait("never")])]))).await;
    let (room, ids) = h.room(&["a"]).await;
    let a = ids["a"].clone();
    h.wait_state(&a, MemberState::Idle).await;
    let seq = h.post(&room.id, "a", "long work").await;
    h.wait_turn_started(&a, 2).await;
    // The clock does not move: the shutdown ends in its limit.
    h.stop().await;
    assert_eq!(h.calls(&a).last(), Some(&FakeCall::Shutdown));
    let delivery = h.delivery(&room.id, seq, &a).await;
    assert_eq!(
        (delivery.state, delivery.attempts),
        (DeliveryState::Pending, 0)
    );
    let turns = h.store.supervisor().turns_of(&a).await.unwrap();
    assert_eq!(turns[1].state, TurnState::Interrupted);
    h.finish().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn shutdown_answers_in_each_state() {
    let h = Harness::start(Config {
        scripts: vec![
            (
                prompt_of("hang"),
                FakeScript {
                    starts: vec![FakeStart::Hang],
                    ..FakeScript::default()
                },
            ),
            (
                prompt_of("login"),
                FakeScript {
                    starts: vec![FakeStart::LoginNeeded],
                    ..FakeScript::default()
                },
            ),
            (prompt_of("busy"), script(vec![turn(vec![wait("never")])])),
        ],
        ..Config::default()
    })
    .await;
    let mut h = h;
    let (room, ids) = h.room(&["hang", "login", "idle", "busy"]).await;
    h.wait_state(&ids["login"], MemberState::Error).await;
    h.wait_state(&ids["idle"], MemberState::Idle).await;
    h.wait_state(&ids["busy"], MemberState::Idle).await;
    h.post(&room.id, "busy", "work").await;
    h.wait_turn_started(&ids["busy"], 2).await;
    h.eventually("the hanging start", async || {
        h.calls(&ids["hang"]) == [FakeCall::Start]
    })
    .await;
    h.stop().await;
    // A start that is pending is dropped, then the driver shuts down: the
    // fake checks that no other call follows a dropped call.
    assert_eq!(h.calls(&ids["hang"]), [FakeCall::Start, FakeCall::Shutdown]);
    assert_eq!(
        h.calls(&ids["login"]),
        [FakeCall::Start, FakeCall::Shutdown]
    );
    assert_eq!(h.calls(&ids["idle"]).last(), Some(&FakeCall::Shutdown));
    assert_eq!(h.calls(&ids["busy"]).last(), Some(&FakeCall::Shutdown));
    for name in ["hang", "login", "idle", "busy"] {
        assert!(
            h.bus.revoked(&ids[name]) >= 1,
            "{name}: the token is revoked"
        );
    }
    h.finish().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn shutdown_with_a_claim_open_waits_for_the_answer_and_returns_the_deliveries() {
    let mut h = Harness::start(config_for("a", script(vec![turn(vec![wait("never")])]))).await;
    let (room, ids) = h.room(&["a"]).await;
    let a = ids["a"].clone();
    h.wait_state(&a, MemberState::Idle).await;
    h.faults.hold_claim.store(true, Ordering::SeqCst);
    let seq = h.post(&room.id, "a", "claimed late").await;
    h.eventually("the held claim", async || {
        h.faults.held.lock().unwrap().is_some()
    })
    .await;
    // Shutdown while the claim waits for its answer. The actor never drops a
    // claim, so the shutdown waits for it.
    let supervisor = h.supervisor.clone();
    let shutdown = tokio::spawn(async move { supervisor.shutdown().await });
    let (member, input, reply) = h.faults.held.lock().unwrap().take().unwrap();
    let answer = h.hub.claim_deliveries(member, input).await;
    assert!(answer.as_ref().unwrap().is_batch());
    let _ = reply.send(answer);
    tokio::time::timeout(WAIT, shutdown).await.unwrap().unwrap();
    h.stop().await;
    let delivery = h.delivery(&room.id, seq, &a).await;
    assert_eq!(
        (delivery.state, delivery.attempts),
        (DeliveryState::Pending, 0)
    );
    h.finish().await;
}

// ---------------------------------------------------------------------------
// Claims (design 4.1, "Who returns a claimed input")
// ---------------------------------------------------------------------------

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_claim_that_the_hub_answers_late_still_runs_its_batch() {
    let h = Harness::new().await;
    let (room, ids) = h.room(&["a"]).await;
    let a = &ids["a"];
    h.wait_state(a, MemberState::Idle).await;
    let claims = h.faults.seen("claim");
    h.faults.hold_claim.store(true, Ordering::SeqCst);
    let first = h.post(&room.id, "a", "one").await;
    h.eventually("the held claim", async || {
        h.faults.held.lock().unwrap().is_some()
    })
    .await;
    // More wakes and a retry while the claim waits: no claim is dropped and
    // no second claim starts.
    let second = h.post(&room.id, "a", "two").await;
    h.supervisor.retry(a.clone()).await.unwrap();
    h.clock.advance(Duration::from_secs(600));
    h.hub_round_trip().await;
    assert_eq!(h.faults.seen("claim"), claims + 1);
    let (member, input, reply) = h.faults.held.lock().unwrap().take().unwrap();
    let _ = reply.send(h.hub.claim_deliveries(member, input).await);
    h.wait_delivery(&room.id, first, a, DeliveryState::Done)
        .await;
    h.wait_delivery(&room.id, second, a, DeliveryState::Done)
        .await;
    for seq in [first, second] {
        assert_eq!(h.delivery(&room.id, seq, a).await.attempts, 0);
    }
    h.finish().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_full_inbox_does_not_lose_a_wake() {
    let h = Harness::new().await;
    let (room, ids) = h.room(&["a"]).await;
    let a = &ids["a"];
    h.wait_state(a, MemberState::Idle).await;
    // The actor waits for a claim, so it reads no command.
    h.faults.hold_claim.store(true, Ordering::SeqCst);
    let first = h.post(&room.id, "a", "one").await;
    h.eventually("the held claim", async || {
        h.faults.held.lock().unwrap().is_some()
    })
    .await;
    // Fill the inbox with Retry commands (Retry is ignored in `idle`).
    for _ in 0..40 {
        h.supervisor.retry(a.clone()).await.unwrap();
    }
    // This wake finds the inbox full.
    let second = h.post(&room.id, "a", "two").await;
    h.hub_round_trip().await;
    // The held claim gets an empty answer, as if it came before the posts.
    let (_, _, reply) = h.faults.held.lock().unwrap().take().unwrap();
    let _ = reply.send(Ok(ai_chatrooms::hub::Claim::Nothing));
    // Only the wake flag can start the next claim.
    h.wait_delivery(&room.id, first, a, DeliveryState::Done)
        .await;
    h.wait_delivery(&room.id, second, a, DeliveryState::Done)
        .await;
    h.finish().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn the_claim_limit_spreads_large_messages_over_turns_with_no_wake() {
    let h = Harness::start(config_for("a", script(vec![turn(vec![wait("t1")])]))).await;
    let (room, ids) = h.room(&["a"]).await;
    let a = &ids["a"];
    h.wait_state(a, MemberState::Idle).await;
    h.post(&room.id, "a", "start").await;
    h.wait_turn_started(a, 2).await;
    let body = "x".repeat(30 * 1024);
    for _ in 0..3 {
        h.post(&room.id, "a", &body).await;
    }
    h.fake.release("t1");
    h.eventually("all done", async || h.all_settled(&room.id).await)
        .await;
    let prompts = h.prompts(a);
    assert_eq!(
        prompts.len(),
        4,
        "the first turn, #1, two large ones, one large one"
    );
    assert!(prompts[2].contains("2 new messages for you"));
    assert!(prompts[3].contains("1 new message for you"));
    h.finish().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn an_actor_that_panics_returns_its_inputs_with_an_attempt_and_retry_starts_it() {
    let h = Harness::new().await;
    let (room, ids) = h.room(&["a"]).await;
    let a = &ids["a"];
    h.wait_state(a, MemberState::Idle).await;
    h.factory.knobs.panic_prompts.store(3, Ordering::SeqCst);
    let seq = h.post(&room.id, "a", "panic").await;
    for attempt in 1..=3u32 {
        h.eventually("the cleanup", async || {
            let status = h.status(a).await;
            let delivery = h.delivery(&room.id, seq, a).await;
            status.state == MemberState::Error && delivery.attempts == attempt
        })
        .await;
        let error = h.status(a).await.error.unwrap();
        assert_eq!(error.kind, MemberErrorKind::Other);
        assert_eq!(error.message, ACTOR_FAILED_TEXT);
        // The cleanup keeps the stored route (issue #347).
        assert_eq!(h.status(a).await.route, Some(Route::Subscription));
        // The cleanup revoked the bus token of the stopped actor.
        let url = h.bus.issued(a).last().unwrap().clone();
        assert!(h.bus.resolve(&url).is_none(), "the old URL still works");
        let send = json!({"to": ["human"], "body": "as a stopped member"});
        assert!(h.bus.call(&url, "send", send).await.is_err());
        h.supervisor.retry(a.clone()).await.unwrap();
    }
    // The third panic made the delivery fail: no loop of panics.
    h.wait_delivery(&room.id, seq, a, DeliveryState::Failed)
        .await;
    h.wait_state(a, MemberState::Idle).await;
    let next = h.post(&room.id, "a", "after").await;
    h.wait_delivery(&room.id, next, a, DeliveryState::Done)
        .await;
    // Each new actor showed `starting` after the `error` of the panic.
    let states = h.sink.states(a);
    let restarts = states
        .windows(2)
        .filter(|pair| pair == &[MemberState::Error, MemberState::Starting])
        .count();
    assert_eq!(restarts, 3, "{states:?}");
    assert_eq!(
        h.supervisor.retry(MemberId::from("nobody")).await,
        Err(SupervisorError::UnknownMember(MemberId::from("nobody")))
    );
    h.finish().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn core_abort_waits_for_each_actor_and_the_next_startup_recovers() {
    let mut h = Harness::start(config_for("a", script(vec![turn(vec![wait("never")])]))).await;
    let (room, ids) = h.room(&["a"]).await;
    let a = ids["a"].clone();
    h.wait_state(&a, MemberState::Idle).await;
    let seq = h.post(&room.id, "a", "killed").await;
    h.wait_turn_started(&a, 2).await;
    tokio::time::timeout(WAIT, h.core.abort())
        .await
        .expect("Core::abort waits for each token");
    h.aborted = true;
    assert_eq!(h.fake.live_tasks(), 0);
    let dir = h.finish().await;
    let h = Harness::start(Config {
        dir: Some(dir),
        ..Config::default()
    })
    .await;
    h.wait_delivery(&room.id, seq, &a, DeliveryState::Done)
        .await;
    assert_eq!(h.delivery(&room.id, seq, &a).await.attempts, 1);
    h.finish().await;
}

// ---------------------------------------------------------------------------
// Failed effects (design 4.2, "Effect results")
// ---------------------------------------------------------------------------

fn secs(n: u64) -> Duration {
    Duration::from_secs(n)
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_failed_claim_is_tried_again_after_a_backoff_that_doubles() {
    let h = Harness::new().await;
    let (room, ids) = h.room(&["a"]).await;
    let a = &ids["a"];
    h.wait_state(a, MemberState::Idle).await;
    h.faults.fail("claim", 3);
    let seq = h.post(&room.id, "a", "x").await;
    for delay in [1, 2, 4] {
        h.wait_sleep(|left| left == secs(delay)).await;
        assert_eq!(
            h.delivery(&room.id, seq, a).await.state,
            DeliveryState::Pending
        );
        h.clock.advance(secs(delay));
    }
    h.wait_delivery(&room.id, seq, a, DeliveryState::Done).await;
    // A success resets the backoff.
    h.faults.fail("claim", 1);
    let seq = h.post(&room.id, "a", "y").await;
    h.wait_sleep(|left| left == secs(1)).await;
    h.clock.advance(secs(1));
    h.wait_delivery(&room.id, seq, a, DeliveryState::Done).await;
    h.finish().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_failed_finish_is_sent_again_and_the_member_keeps_working() {
    let h = Harness::new().await;
    let (room, ids) = h.room(&["a"]).await;
    let a = &ids["a"];
    h.wait_state(a, MemberState::Idle).await;
    h.faults.fail("finish", 1);
    let seq = h.post(&room.id, "a", "x").await;
    h.wait_sleep(|left| left == secs(1)).await;
    h.wait_state(a, MemberState::Idle).await;
    assert_eq!(
        h.delivery(&room.id, seq, a).await.state,
        DeliveryState::InTurn
    );
    // The member handles other inputs meanwhile.
    h.clock.advance(secs(1));
    h.wait_delivery(&room.id, seq, a, DeliveryState::Done).await;
    h.finish().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_failed_status_is_sent_again() {
    let h = Harness::new().await;
    h.faults.fail("status", 1);
    let (_, ids) = h.room(&["a"]).await;
    let a = &ids["a"];
    h.wait_sleep(|left| left == secs(1)).await;
    assert_eq!(h.status(a).await.state, MemberState::Starting);
    h.clock.advance(secs(1));
    h.wait_state(a, MemberState::Idle).await;
    h.finish().await;
}

/// A second connection to the database, to make writes fail with a trigger.
async fn second_connection(dir: &Path) -> sqlx::SqliteConnection {
    use sqlx::ConnectOptions;
    sqlx::sqlite::SqliteConnectOptions::new()
        .filename(dir.join(DATABASE_FILE))
        .connect()
        .await
        .unwrap()
}

async fn sql(conn: &mut sqlx::SqliteConnection, text: &str) {
    sqlx::query(sqlx::AssertSqlSafe(text.to_owned()))
        .execute(conn)
        .await
        .unwrap();
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_failed_open_session_is_sent_again() {
    let h = Harness::new().await;
    let mut conn = second_connection(h.dir.as_ref().unwrap().path()).await;
    sql(
        &mut conn,
        "CREATE TRIGGER test_fault BEFORE INSERT ON sessions BEGIN SELECT RAISE(ABORT, 'test fault'); END",
    )
    .await;
    let (room, ids) = h.room(&["a"]).await;
    let a = &ids["a"];
    h.wait_state(a, MemberState::Idle).await;
    h.wait_sleep(|left| left == secs(1)).await;
    assert_eq!(h.store.supervisor().open_session_of(a).await.unwrap(), None);
    sql(&mut conn, "DROP TRIGGER test_fault").await;
    h.clock.advance(secs(1));
    h.eventually("the session row", async || {
        h.store
            .supervisor()
            .open_session_of(a)
            .await
            .unwrap()
            .is_some()
    })
    .await;
    // The member works: the turn rows need the session row.
    let seq = h.post(&room.id, "a", "x").await;
    h.wait_delivery(&room.id, seq, a, DeliveryState::Done).await;
    assert_eq!(h.store.supervisor().turns_of(a).await.unwrap().len(), 1);
    h.finish().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_failed_end_session_is_sent_again_before_the_new_row_opens() {
    let h = Harness::new().await;
    let (_, ids) = h.room(&["a"]).await;
    let a = ids["a"].clone();
    h.wait_state(&a, MemberState::Idle).await;
    let old = h
        .store
        .supervisor()
        .open_session_of(&a)
        .await
        .unwrap()
        .unwrap();
    let dir = h.finish().await;
    let mut conn = second_connection(dir.path()).await;
    sql(
        &mut conn,
        "CREATE TRIGGER test_fault BEFORE UPDATE ON sessions BEGIN SELECT RAISE(ABORT, 'test fault'); END",
    )
    .await;
    let h = Harness::start(Config {
        dir: Some(dir),
        scripts: vec![(
            prompt_of("a"),
            FakeScript {
                resumes: vec![FakeResume::UnknownSession],
                ..FakeScript::default()
            },
        )],
        ..Config::default()
    })
    .await;
    h.wait_state(&a, MemberState::Idle).await;
    // The old row stays open, so the new one cannot open yet.
    h.wait_sleep(|left| left == secs(1)).await;
    assert_eq!(
        h.store
            .supervisor()
            .open_session_of(&a)
            .await
            .unwrap()
            .map(|row| row.id),
        Some(old.id.clone())
    );
    sql(&mut conn, "DROP TRIGGER test_fault").await;
    h.clock.advance(secs(1));
    h.eventually("the new row", async || {
        h.store
            .supervisor()
            .open_session_of(&a)
            .await
            .unwrap()
            .is_some_and(|row| row.id != old.id)
    })
    .await;
    // The first turn of the new session ran while only the old row was
    // open: its turn row is not written under the old row (P3-4).
    let turns = h.store.supervisor().turns_of(&a).await.unwrap();
    assert!(turns.iter().all(|turn| turn.session == old.id), "{turns:?}");
    assert_eq!(turns.len(), 1, "only the first turn of the old session");
    h.finish().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn failed_records_of_the_transcript_stop_nothing() {
    let h = Harness::start(config_for(
        "a",
        script(vec![turn(vec![
            FakeStep::Text("text".into()),
            FakeStep::Tool {
                tool: "members".into(),
                args: json!({}),
            },
        ])]),
    ))
    .await;
    let (room, ids) = h.room(&["a"]).await;
    let a = &ids["a"];
    h.wait_state(a, MemberState::Idle).await;
    let mut conn = second_connection(h.dir.as_ref().unwrap().path()).await;
    for table in ["turns", "turn_events"] {
        sql(
            &mut conn,
            &format!(
                "CREATE TRIGGER test_fault_{table} BEFORE INSERT ON {table} BEGIN SELECT RAISE(ABORT, 'test fault'); END"
            ),
        )
        .await;
    }
    let seq = h.post(&room.id, "a", "x").await;
    h.wait_delivery(&room.id, seq, a, DeliveryState::Done).await;
    h.wait_state(a, MemberState::Idle).await;
    assert_eq!(h.store.supervisor().turns_of(a).await.unwrap().len(), 1);
    // The machine only logs these failures: one delayed failure of each kind.
    h.clock.advance(secs(60));
    let next = h.post(&room.id, "a", "y").await;
    h.wait_delivery(&room.id, next, a, DeliveryState::Done)
        .await;
    h.finish().await;
}

// ---------------------------------------------------------------------------
// The transcript and the activity (design 4.3)
// ---------------------------------------------------------------------------

fn kinds(activity: &[ActivityEvent]) -> Vec<ActivityKind> {
    activity.iter().map(|activity| activity.kind).collect()
}

/// Issue #361 (PRD 12, F18 of the review): a member token in the text, a
/// tool input or a tool result of a turn reaches no `turn_events` row and
/// no activity event, also when the text deltas cut it in parts. The
/// supervisor redacts with `BusEndpoints::redact`: a token path in the
/// token format, and each live token of the bus also with no path. Normal
/// paths with `/mcp/` do not change. The agent view and the export read these
/// rows. Issue #425: the moderator of the room starts at the same time as
/// `a`, so the test bus can give either one its first token. The test thus
/// reads the token of `a` after the start, and only then gives `a` the
/// script that holds it.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn the_transcript_rows_and_the_activity_hold_no_member_token() {
    let token = "c0ffee00".repeat(8);
    let url = format!("http://127.0.0.1:4100/mcp/{token}");
    let (head, tail) = url.split_at(url.find("/mc").unwrap() + 3);
    let (middle, end) = tail.split_at(10);
    let normal = "read src/mcp/server.rs and https://example.com/mcp/docs";
    let h = Harness::start(Config::default()).await;
    let (room, ids) = h.room(&["a"]).await;
    let a = &ids["a"];
    h.wait_state(a, MemberState::Idle).await;
    let issued = h.bus.issued(a);
    assert_eq!(issued.len(), 1, "{issued:?}");
    let live = issued[0]
        .expose()
        .strip_prefix("http://127.0.0.1:1/mcp/")
        .unwrap()
        .to_owned();
    let (live_head, live_tail) = live.split_at(3);
    let think = |text: String| FakeStep::Thinking {
        text,
        new_part: false,
    };
    let steps = vec![
        // #490: the thinking summary, with the tokens cut in parts.
        think(format!("I see {head}")),
        think(middle.to_owned()),
        think(format!("{end}, live {live_head}")),
        think(live_tail.to_owned()),
        FakeStep::Text(format!("my url is {head}")),
        FakeStep::Text(middle.to_owned()),
        FakeStep::Text(format!("{end} ok, live {live_head}")),
        FakeStep::Text(format!("{live_tail}. {normal}")),
        FakeStep::Event(DriverEvent::ToolCall {
            id: "t1".into(),
            name: "Bash".into(),
            input: json!({"command": format!("curl {url}"), url.clone(): [url.clone()],
                "file_path": "site-packages/mcp/server/x.py"}),
        }),
        FakeStep::Event(DriverEvent::ToolResult {
            id: "t1".into(),
            ok: true,
            summary: format!("{{\"url\":\"{url}\"}} {live}"),
        }),
        FakeStep::End(StopReason::Completed),
    ];
    h.fake.script(a, script(vec![turn(steps)]));
    let seq = h.post(&room.id, "a", "x").await;
    h.wait_delivery(&room.id, seq, a, DeliveryState::Done).await;
    let turn_id = h.delivery(&room.id, seq, a).await.turn_id.unwrap();
    let rows = h.store.supervisor().turn_events(&turn_id).await.unwrap();
    assert_eq!(rows.len(), 4, "{rows:?}");
    let text: String = rows
        .iter()
        .map(|row| row.payload.to_string())
        .collect::<Vec<_>>()
        .join("\n");
    assert!(!text.contains(&token), "{text}");
    assert!(!text.contains(&live), "{text}");
    assert_eq!(
        rows[0].payload["text"],
        "I see http://127.0.0.1:4100/mcp/<token>, live <token>"
    );
    assert_eq!(
        rows[1].payload["text"],
        format!("my url is http://127.0.0.1:4100/mcp/<token> ok, live <token>. {normal}")
    );
    assert_eq!(text.matches("/mcp/<token>").count(), 6, "{text}");
    assert!(text.contains("site-packages/mcp/server/x.py"), "{text}");
    let activity: String = h
        .sink
        .activity(a)
        .iter()
        .filter_map(|activity| activity.text.clone())
        .collect::<Vec<_>>()
        .join("|");
    assert!(!activity.contains(&token), "{activity}");
    assert!(!activity.contains(&live), "{activity}");
    assert!(activity.contains(normal), "{activity}");
    h.finish().await;
}

/// Issue #361 (review of PR #362, P3-1): the activity of the join time
/// keeps back an end that can still become a token path, so that a token
/// that the deltas cut over two activities is redacted.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn the_activity_keeps_back_an_open_token_path_for_one_join_time() {
    let token = "c0ffee00".repeat(8);
    let steps = vec![
        FakeStep::Text("see http://127.0.0.1:1/mc".into()),
        wait("g1"),
        FakeStep::Text(format!("p/{token}")),
        FakeStep::Text(" ok".into()),
    ];
    let h = Harness::start(config_for("a", script(vec![turn(steps)]))).await;
    let (room, ids) = h.room(&["a"]).await;
    let a = &ids["a"];
    h.wait_state(a, MemberState::Idle).await;
    let texts = |h: &Harness| -> Vec<String> {
        h.sink
            .activity(a)
            .into_iter()
            .filter(|activity| activity.kind == ActivityKind::Text)
            .filter_map(|activity| activity.text)
            .collect()
    };
    let seq = h.post(&room.id, "a", "x").await;
    h.wait_sleep(|left| left == Duration::from_millis(50)).await;
    h.clock.advance(Duration::from_millis(50));
    h.eventually("the first text", async || texts(&h).len() == 1)
        .await;
    assert_eq!(texts(&h), ["see http://127.0.0.1:1"]);
    h.fake.release("g1");
    h.wait_delivery(&room.id, seq, a, DeliveryState::Done).await;
    assert_eq!(texts(&h), ["see http://127.0.0.1:1", "/mcp/<token> ok"]);
    h.finish().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn the_transcript_joins_text_and_keeps_the_order_and_the_usage() {
    let steps = vec![
        FakeStep::Text("Hel".into()),
        FakeStep::Text("lo".into()),
        FakeStep::Tool {
            tool: "members".into(),
            args: json!({"a": 1}),
        },
        FakeStep::Text(" done".into()),
        FakeStep::Usage {
            context_tokens: 10,
            context_window: Some(100),
            input: 3,
            output: 4,
        },
        FakeStep::End(StopReason::Completed),
    ];
    let h = Harness::start(config_for("a", script(vec![turn(steps)]))).await;
    let (room, ids) = h.room(&["a"]).await;
    let a = &ids["a"];
    h.wait_state(a, MemberState::Idle).await;
    let seq = h.post(&room.id, "a", "x").await;
    h.wait_delivery(&room.id, seq, a, DeliveryState::Done).await;
    let turn_id = h.delivery(&room.id, seq, a).await.turn_id.unwrap();
    let rows = h.store.supervisor().turn_events(&turn_id).await.unwrap();
    assert_eq!(
        rows.iter()
            .map(|row| (row.idx, row.kind))
            .collect::<Vec<_>>(),
        [
            (0, TurnEventKind::Text),
            (1, TurnEventKind::ToolCall),
            (2, TurnEventKind::ToolResult),
            (3, TurnEventKind::Text),
        ]
    );
    assert_eq!(rows[0].payload, json!({"text": "Hello"}));
    assert_eq!(rows[1].payload["name"], "mcp__room__members");
    assert_eq!(rows[1].payload["input"], json!({"a": 1}));
    assert_eq!(rows[2].payload["ok"], true);
    assert_eq!(rows[2].payload["id"], rows[1].payload["id"]);
    assert_eq!(rows[3].payload, json!({"text": " done"}));
    let turns = h.store.supervisor().turns_of(a).await.unwrap();
    let row = turns.iter().find(|row| row.id == turn_id).unwrap();
    assert_eq!(row.state, TurnState::Completed);
    let usage = row.usage.unwrap();
    assert_eq!(
        (
            usage.context_tokens,
            usage.context_window,
            usage.input_tokens,
            usage.output_tokens
        ),
        (10, Some(100), 3, 4)
    );
    // The activity of the turn, in order.
    let activity: Vec<ActivityEvent> = h
        .sink
        .activity(a)
        .into_iter()
        .filter(|activity| activity.turn_id.as_ref() == Some(&turn_id))
        .collect();
    assert_eq!(
        kinds(&activity),
        [
            ActivityKind::TurnStarted,
            ActivityKind::Text,
            ActivityKind::ToolCall,
            ActivityKind::ToolResult,
            ActivityKind::Text,
            ActivityKind::TurnCompleted,
        ]
    );
    assert_eq!(activity[1].text.as_deref(), Some("Hello"));
    assert_eq!(activity[2].tool.as_deref(), Some("mcp__room__members"));
    assert_eq!(activity[3].tool.as_deref(), Some("mcp__room__members"));
    assert_eq!(activity[3].ok, Some(true));
    assert_eq!(activity[5].stop, Some(StopReason::Completed));
    assert!(activity.iter().all(|event| event.room_id == room.id));
    h.finish().await;
}

/// #459, issue 5 (b) and (c) (`docs/design-agent-view.md`, section 12): the
/// text of a subagent is joined as the text of the agent, by its tool call,
/// into a `text` row with `parent`, and is never live activity. A plan is one
/// `plan` row. The order of the rows is the order of the events.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn the_transcript_writes_the_text_of_a_subagent_and_a_plan() {
    let sub = |parent: &str, text: &str| FakeStep::SubagentText {
        parent: parent.into(),
        text: text.into(),
    };
    let steps = vec![
        FakeStep::Text("A".into()),
        sub("toolu_task", "sub "),
        sub("toolu_task", "one"),
        sub("toolu_other", "two"),
        FakeStep::Text("B".into()),
        FakeStep::Plan {
            explanation: Some("why".into()),
            steps: vec![
                PlanStep {
                    step: "read".into(),
                    status: PlanStatus::Completed,
                },
                PlanStep {
                    step: "write".into(),
                    status: PlanStatus::InProgress,
                },
            ],
        },
        FakeStep::Text("C".into()),
        FakeStep::End(StopReason::Completed),
    ];
    let h = Harness::start(config_for("a", script(vec![turn(steps)]))).await;
    let (room, ids) = h.room(&["a"]).await;
    let a = &ids["a"];
    h.wait_state(a, MemberState::Idle).await;
    let seq = h.post(&room.id, "a", "x").await;
    h.wait_delivery(&room.id, seq, a, DeliveryState::Done).await;
    let turn_id = h.delivery(&room.id, seq, a).await.turn_id.unwrap();
    let rows = h.store.supervisor().turn_events(&turn_id).await.unwrap();
    assert_eq!(
        rows.iter()
            .map(|row| (row.kind, row.payload.clone()))
            .collect::<Vec<_>>(),
        // The text of a subagent keeps the text of the agent open ("A" and
        // "B" join): a `text` row of the agent comes only before a row with
        // an activity (the rule of the live tail, review of PR #475, P2-1).
        [
            (
                TurnEventKind::Text,
                json!({"text": "sub one", "parent": "toolu_task"})
            ),
            (
                TurnEventKind::Text,
                json!({"text": "two", "parent": "toolu_other"})
            ),
            (TurnEventKind::Text, json!({"text": "AB"})),
            (
                TurnEventKind::Plan,
                json!({"explanation": "why", "steps": [
                    {"step": "read", "status": "completed"},
                    {"step": "write", "status": "in_progress"}]})
            ),
            (TurnEventKind::Text, json!({"text": "C"})),
        ]
    );
    // The activity has the text of the agent only. The plan row has the
    // activity `Plan`, after the text before it: it seals the live tail.
    let activity: Vec<ActivityEvent> = h
        .sink
        .activity(a)
        .into_iter()
        .filter(|activity| activity.turn_id.as_ref() == Some(&turn_id))
        .collect();
    let text: String = activity
        .iter()
        .filter(|event| event.kind == ActivityKind::Text)
        .filter_map(|event| event.text.clone())
        .collect();
    assert_eq!(text, "ABC");
    let order: Vec<String> = activity
        .iter()
        .filter(|event| event.kind != ActivityKind::Text || event.text.is_some())
        .map(|event| match event.kind {
            ActivityKind::Text => event.text.clone().unwrap_or_default(),
            other => format!("{other:?}"),
        })
        .collect();
    let joined = order.join("|");
    let plan = joined.find("Plan").expect("a Plan activity");
    assert!(joined[..plan].contains('B'), "{joined}");
    assert!(joined[plan..].contains('C'), "{joined}");
    assert!(
        activity.iter().all(|event| matches!(
            event.kind,
            ActivityKind::TurnStarted
                | ActivityKind::Text
                | ActivityKind::Plan
                | ActivityKind::TurnCompleted
        )),
        "{:?}",
        kinds(&activity)
    );
    assert_eq!(
        activity
            .iter()
            .filter(|event| event.kind == ActivityKind::Plan)
            .count(),
        1
    );
    h.finish().await;
}

/// #490 (`docs/design-agent-view.md`, section 4.6): the thinking summary is
/// joined into a `thinking` row and the activity `Thinking`. The order of the
/// rows is the order of the stream, a blank line is between two parts, a
/// summary with no text gives no row, and the thinking at the end of the turn
/// is not lost.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn the_transcript_writes_the_thinking_summary_in_the_order_of_the_stream() {
    let think = |text: &str, new_part: bool| FakeStep::Thinking {
        text: text.into(),
        new_part,
    };
    let steps = vec![
        think("I ", true),
        think("read", false),
        think("**Next**", true),
        FakeStep::Text("Hel".into()),
        FakeStep::Text("lo".into()),
        // A part that ends with a blank line gets no second one.
        think("a\n\n", true),
        think("b", true),
        FakeStep::Tool {
            tool: "members".into(),
            args: json!({}),
        },
        // No visible text: no row.
        think(" \n", true),
        FakeStep::Text("done".into()),
        FakeStep::SubagentText {
            parent: "toolu_task".into(),
            text: "sub".into(),
        },
        think("last", true),
        FakeStep::End(StopReason::Completed),
    ];
    let h = Harness::start(config_for("a", script(vec![turn(steps)]))).await;
    let (room, ids) = h.room(&["a"]).await;
    let a = &ids["a"];
    h.wait_state(a, MemberState::Idle).await;
    let seq = h.post(&room.id, "a", "x").await;
    h.wait_delivery(&room.id, seq, a, DeliveryState::Done).await;
    let turn_id = h.delivery(&room.id, seq, a).await.turn_id.unwrap();
    let rows = h.store.supervisor().turn_events(&turn_id).await.unwrap();
    assert!(
        rows.iter()
            .enumerate()
            .all(|(index, row)| usize::try_from(row.idx).unwrap() == index)
    );
    let got: Vec<(&str, &str)> = rows
        .iter()
        .map(|row| {
            (
                row.kind.as_str(),
                row.payload["text"].as_str().unwrap_or_default(),
            )
        })
        .collect();
    assert_eq!(
        got,
        [
            ("thinking", "I read\n\n**Next**"),
            ("text", "Hello"),
            ("thinking", "a\n\nb"),
            ("tool_call", ""),
            ("tool_result", ""),
            ("text", "done"),
            ("text", "sub"),
            ("thinking", "last"),
        ]
    );
    assert_eq!(rows[0].payload, json!({"text": "I read\n\n**Next**"}));
    // The live text: each kind in its own activity, in the same order, with
    // the text of the rows.
    let mut live: Vec<(ActivityKind, String)> = Vec::new();
    for event in h.sink.activity(a) {
        if event.turn_id.as_ref() != Some(&turn_id) {
            continue;
        }
        let text = event.text.unwrap_or_default();
        match live.last_mut() {
            Some((kind, joined)) if *kind == event.kind => joined.push_str(&text),
            _ => live.push((event.kind, text)),
        }
    }
    let text = |kind: ActivityKind, text: &str| (kind, text.to_owned());
    assert_eq!(
        live,
        [
            text(ActivityKind::TurnStarted, ""),
            text(ActivityKind::Thinking, "I read\n\n**Next**"),
            text(ActivityKind::Text, "Hello"),
            text(ActivityKind::Thinking, "a\n\nb"),
            text(ActivityKind::ToolCall, ""),
            text(ActivityKind::ToolResult, ""),
            text(ActivityKind::Thinking, " \n"),
            text(ActivityKind::Text, "done"),
            text(ActivityKind::Thinking, "last"),
            text(ActivityKind::TurnCompleted, ""),
        ]
    );
    // The user only: no message of the room holds it.
    let log = h.store.messages(&room.id, None, 100, None).await.unwrap();
    assert!(
        log.iter().all(|message| !message.body.contains("I read")),
        "{log:?}"
    );
    h.finish().await;
}

/// #490: a turn that ends with a stop keeps the thinking before it. The test
/// `a_thinking_delta_with_no_turn_gives_no_effect` of the machine has the
/// thinking after the end.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn the_thinking_before_a_stop_is_stored() {
    let h = Harness::start(config_for(
        "a",
        script(vec![turn(vec![
            FakeStep::Thinking {
                text: "before".into(),
                new_part: true,
            },
            FakeStep::End(StopReason::Interrupted),
        ])]),
    ))
    .await;
    let (room, ids) = h.room(&["a"]).await;
    let a = &ids["a"];
    h.wait_state(a, MemberState::Idle).await;
    let seq = h.post(&room.id, "a", "x").await;
    h.wait_delivery(&room.id, seq, a, DeliveryState::Done).await;
    let turn_id = h.delivery(&room.id, seq, a).await.turn_id.unwrap();
    let rows = h.store.supervisor().turn_events(&turn_id).await.unwrap();
    assert_eq!(
        rows.iter()
            .map(|row| (row.kind, row.payload.clone()))
            .collect::<Vec<_>>(),
        [(TurnEventKind::Thinking, json!({"text": "before"}))]
    );
    h.finish().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_late_tool_result_goes_to_its_turn_and_a_late_usage_is_not_stored() {
    let call = DriverEvent::ToolCall {
        id: "late-1".into(),
        name: "mcp__room__slow".into(),
        input: json!({}),
    };
    let result = DriverEvent::ToolResult {
        id: "late-1".into(),
        ok: false,
        summary: "the command ended".into(),
    };
    let usage = DriverEvent::Usage {
        context_tokens: 1,
        context_window: None,
        input: 1,
        output: 1,
    };
    let steps = vec![
        FakeStep::Event(call),
        FakeStep::End(StopReason::Interrupted),
        FakeStep::Event(result),
        FakeStep::Event(usage),
    ];
    let h = Harness::start(config_for("a", script(vec![turn(steps)]))).await;
    let (room, ids) = h.room(&["a"]).await;
    let a = &ids["a"];
    h.wait_state(a, MemberState::Idle).await;
    let seq = h.post(&room.id, "a", "x").await;
    h.wait_delivery(&room.id, seq, a, DeliveryState::Done).await;
    let turn_id = h.delivery(&room.id, seq, a).await.turn_id.unwrap();
    // The actor writes the row, then emits its activity: wait for the
    // activity, not for the row.
    h.eventually("the late activity", async || {
        h.sink
            .activity(a)
            .last()
            .is_some_and(|activity| activity.kind == ActivityKind::ToolResult)
    })
    .await;
    let rows = h.store.supervisor().turn_events(&turn_id).await.unwrap();
    assert_eq!(rows[1].kind, TurnEventKind::ToolResult);
    assert_eq!(rows[1].idx, 1);
    let late = h.sink.activity(a).into_iter().last().unwrap();
    assert_eq!(late.kind, ActivityKind::ToolResult);
    assert_eq!(late.tool.as_deref(), Some("mcp__room__slow"));
    let turns = h.store.supervisor().turns_of(a).await.unwrap();
    let row = turns.iter().find(|row| row.id == turn_id).unwrap();
    assert_eq!(row.state, TurnState::Interrupted);
    assert_eq!(row.usage, None);
    h.finish().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn the_activity_joins_text_for_at_most_fifty_milliseconds() {
    let steps = vec![
        FakeStep::Text("a".into()),
        FakeStep::Text("b".into()),
        FakeStep::Tool {
            tool: "members".into(),
            args: json!({}),
        },
        wait("g1"),
        FakeStep::Text("c".into()),
        wait("g2"),
        FakeStep::Text("d".into()),
    ];
    let h = Harness::start(config_for("a", script(vec![turn(steps)]))).await;
    let (room, ids) = h.room(&["a"]).await;
    let a = &ids["a"];
    h.wait_state(a, MemberState::Idle).await;
    let texts = |h: &Harness| -> Vec<String> {
        h.sink
            .activity(a)
            .into_iter()
            .filter(|activity| activity.kind == ActivityKind::Text)
            .filter_map(|activity| activity.text)
            .collect()
    };
    let seq = h.post(&room.id, "a", "x").await;
    // Two deltas and then a tool call: the clock does not move, so the two
    // deltas are one activity, before the tool call.
    h.eventually("the tool result", async || {
        h.sink
            .activity(a)
            .iter()
            .any(|activity| activity.kind == ActivityKind::ToolResult)
    })
    .await;
    assert_eq!(texts(&h), ["ab"]);
    // One delta and no other event: it goes out after 50 ms, not before.
    h.fake.release("g1");
    h.wait_sleep(|left| left == Duration::from_millis(50)).await;
    h.clock.advance(Duration::from_millis(49));
    h.wait_sleep(|left| left == Duration::from_millis(1)).await;
    h.hub_round_trip().await;
    assert_eq!(texts(&h), ["ab"]);
    h.clock.advance(Duration::from_millis(1));
    h.eventually("the text after 50 ms", async || texts(&h).len() == 2)
        .await;
    assert_eq!(texts(&h), ["ab", "c"]);
    // The end of the turn emits the text that waits.
    h.fake.release("g2");
    h.wait_delivery(&room.id, seq, a, DeliveryState::Done).await;
    assert_eq!(texts(&h), ["ab", "c", "d"]);
    // The transcript joins until a different event or the end of the turn.
    let turn_id = h.delivery(&room.id, seq, a).await.turn_id.unwrap();
    let rows = h.store.supervisor().turn_events(&turn_id).await.unwrap();
    let payloads: Vec<_> = rows.iter().map(|row| row.payload.clone()).collect();
    assert_eq!(payloads.len(), 4);
    assert_eq!(payloads[0], json!({"text": "ab"}));
    assert_eq!(payloads[3], json!({"text": "cd"}));
    h.finish().await;
}

/// #493 (`docs/design-agent-view.md`, section 4.2): `send_open_part` gives the
/// open part from its start, up to the last activity before it. The text that
/// waits for its join time goes out later, one time. The rule is the same for
/// the text and for the thinking summary. With no open part, nothing comes.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn the_open_part_comes_whole_and_repeats_no_text_that_waits() {
    const JOIN: Duration = Duration::from_millis(50);
    let token = "c0ffee00".repeat(8);
    let steps = vec![
        FakeStep::Text(format!("ab /mcp/{token} ")),
        wait("g1"),
        FakeStep::Text("c".into()),
        wait("g2"),
        FakeStep::Thinking {
            text: "why".into(),
            new_part: true,
        },
        wait("g3"),
        FakeStep::Tool {
            tool: "members".into(),
            args: json!({}),
        },
        wait("g4"),
    ];
    let h = Harness::start(config_for("a", script(vec![turn(steps)]))).await;
    let (room, ids) = h.room(&["a"]).await;
    let a = &ids["a"];
    h.wait_state(a, MemberState::Idle).await;
    let parts = |h: &Harness| -> Vec<(ActivityKind, bool, String)> {
        h.sink
            .activity(a)
            .into_iter()
            .filter_map(|event| Some((event.kind, event.whole, event.text?)))
            .collect()
    };
    // No turn runs: no part is open.
    h.supervisor.send_open_part(a.clone()).await.unwrap();
    let seq = h.post(&room.id, "a", "x").await;
    // The first text waits for its join time: nothing of the part went out.
    h.wait_sleep(|left| left == JOIN).await;
    h.supervisor.send_open_part(a.clone()).await.unwrap();
    assert_eq!(parts(&h), []);
    h.clock.advance(JOIN);
    h.eventually("the first text", async || parts(&h).len() == 1)
        .await;
    h.supervisor.send_open_part(a.clone()).await.unwrap();
    // "c" waits: it is not in the whole part, and it goes out after it.
    h.fake.release("g1");
    h.wait_sleep(|left| left == JOIN).await;
    h.supervisor.send_open_part(a.clone()).await.unwrap();
    h.clock.advance(JOIN);
    h.eventually("the second text", async || parts(&h).len() == 4)
        .await;
    h.supervisor.send_open_part(a.clone()).await.unwrap();
    // The thinking writes the row of the text: only the thinking is open.
    h.fake.release("g2");
    h.wait_sleep(|left| left == JOIN).await;
    h.clock.advance(JOIN);
    h.eventually("the thinking", async || parts(&h).len() == 6)
        .await;
    h.supervisor.send_open_part(a.clone()).await.unwrap();
    // The tool call writes the row of the thinking: no part is open.
    h.fake.release("g3");
    h.eventually("the tool result", async || {
        h.sink
            .activity(a)
            .iter()
            .any(|event| event.kind == ActivityKind::ToolResult)
    })
    .await;
    h.supervisor.send_open_part(a.clone()).await.unwrap();
    let start = "ab /mcp/<token> ";
    let text = |whole: bool, text: &str| (ActivityKind::Text, whole, text.to_owned());
    let thinking = |whole: bool| (ActivityKind::Thinking, whole, "why".to_owned());
    assert_eq!(
        parts(&h),
        [
            text(false, start),
            text(true, start),
            text(true, start),
            text(false, "c"),
            text(true, &format!("{start}c")),
            thinking(false),
            thinking(true),
        ]
    );
    h.fake.release("g4");
    h.wait_delivery(&room.id, seq, a, DeliveryState::Done).await;
    // The rows are the same as with no call.
    let turn_id = h.delivery(&room.id, seq, a).await.turn_id.unwrap();
    let rows = h.store.supervisor().turn_events(&turn_id).await.unwrap();
    assert_eq!(rows.len(), 4);
    assert_eq!(rows[0].payload, json!({"text": format!("{start}c")}));
    assert_eq!(rows[1].payload, json!({"text": "why"}));
    h.finish().await;
}

/// #493 (review of PR #503, P2-1): a part over `OPEN_PART_MAX_BYTES` comes
/// with its last bytes only, cut at a character, and with the count of the
/// characters that are cut.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_long_open_part_comes_with_its_end_and_the_count_of_the_cut() {
    use ai_chatrooms::model::OPEN_PART_MAX_BYTES;
    const JOIN: Duration = Duration::from_millis(50);
    // 3 bytes for each character: the byte limit falls in a character.
    let long = "\u{20ac}".repeat(100_000);
    assert_ne!((long.len() - OPEN_PART_MAX_BYTES) % 3, 0);
    let steps = vec![FakeStep::Text(long.clone()), wait("g1")];
    let h = Harness::start(config_for("a", script(vec![turn(steps)]))).await;
    let (room, ids) = h.room(&["a"]).await;
    let a = &ids["a"];
    h.wait_state(a, MemberState::Idle).await;
    let seq = h.post(&room.id, "a", "x").await;
    h.wait_sleep(|left| left == JOIN).await;
    h.clock.advance(JOIN);
    // #623: wait for the text itself, not for any activity. The turn start
    // is an activity too, and a call before the text goes out finds all of
    // the part in the text that waits, so it gives no `whole` activity.
    h.eventually("the text", async || {
        h.sink
            .activity(a)
            .iter()
            .any(|event| event.kind == ActivityKind::Text)
    })
    .await;
    h.supervisor.send_open_part(a.clone()).await.unwrap();
    h.eventually("the whole part", async || {
        h.sink.activity(a).iter().any(|event| event.whole)
    })
    .await;
    let whole = h
        .sink
        .activity(a)
        .into_iter()
        .find(|event| event.whole)
        .unwrap();
    let text = whole.text.unwrap();
    assert!(text.len() <= OPEN_PART_MAX_BYTES, "{}", text.len());
    assert!(text.len() > OPEN_PART_MAX_BYTES - 3, "{}", text.len());
    assert!(long.ends_with(&text));
    let skipped = whole.skipped.unwrap() as usize;
    assert_eq!(skipped + text.chars().count(), 100_000);
    h.fake.release("g1");
    h.wait_delivery(&room.id, seq, a, DeliveryState::Done).await;
    h.finish().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_slow_store_loses_no_driver_event() {
    let mut steps = vec![wait("g")];
    steps.extend((0..300).map(|_| FakeStep::Text(".".into())));
    steps.push(FakeStep::Tool {
        tool: "members".into(),
        args: json!({}),
    });
    steps.extend((0..300).map(|_| FakeStep::Text(":".into())));
    let h = Harness::start(config_for("a", script(vec![turn(steps)]))).await;
    let (room, ids) = h.room(&["a"]).await;
    let a = &ids["a"];
    h.wait_state(a, MemberState::Idle).await;
    let seq = h.post(&room.id, "a", "x").await;
    h.wait_turn_started(a, 2).await;
    // Hold the write lock of the database: each write of the core waits.
    let mut conn = second_connection(h.dir.as_ref().unwrap().path()).await;
    sql(&mut conn, "BEGIN IMMEDIATE").await;
    h.fake.release("g");
    h.eventually("the tool call", async || {
        h.bus.members_calls.load(Ordering::SeqCst) == 1
    })
    .await;
    sql(&mut conn, "COMMIT").await;
    h.wait_delivery(&room.id, seq, a, DeliveryState::Done).await;
    let turn_id = h.delivery(&room.id, seq, a).await.turn_id.unwrap();
    let rows = h.store.supervisor().turn_events(&turn_id).await.unwrap();
    assert_eq!(rows.len(), 4);
    assert_eq!(rows[0].payload["text"], ".".repeat(300));
    assert_eq!(rows[3].payload["text"], ":".repeat(300));
    let activity: Vec<ActivityEvent> = h
        .sink
        .activity(a)
        .into_iter()
        .filter(|activity| activity.turn_id.as_ref() == Some(&turn_id))
        .collect();
    let text: String = activity
        .iter()
        .filter_map(|activity| activity.text.clone())
        .collect();
    assert_eq!(text, format!("{}{}", ".".repeat(300), ":".repeat(300)));
    assert_eq!(activity.first().unwrap().kind, ActivityKind::TurnStarted);
    assert_eq!(activity.last().unwrap().kind, ActivityKind::TurnCompleted);
    h.finish().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn the_actor_reads_events_while_a_start_is_pending() {
    // 300 events before `SessionReady` do not fit in the channel: a start
    // that waits for room needs an actor that reads while it is pending.
    let h = Harness::start(config_for(
        "a",
        FakeScript {
            errors_before_ready: 300,
            first_turn: FakeTurn {
                deltas_before_return: 300,
                ..FakeTurn::default()
            },
            ..FakeScript::default()
        },
    ))
    .await;
    let (_, ids) = h.room(&["a"]).await;
    h.wait_state(&ids["a"], MemberState::Idle).await;
    h.finish().await;
}

// ---------------------------------------------------------------------------
// Logs
// ---------------------------------------------------------------------------

/// Set in the child process of the log test.
const LOG_CHILD: &str = "AICHATROOMS_SUPERVISOR_LOG_CHILD";

/// The other tests of this binary run at the same time. With one scoped
/// subscriber, tracing-core 0.1 builds the interest of a callsite with the
/// subscriber of the thread that asks, so a callsite that another test hits
/// can stay disabled for the capture, and the test sees no line. Thus the
/// test runs again in a child process of this binary, alone, and the parent
/// checks its result.
#[test]
fn no_body_tool_input_text_marker_or_token_is_logged_above_debug() {
    if std::env::var_os(LOG_CHILD).is_some() {
        let runtime = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap();
        runtime.block_on(check_the_logs());
        return;
    }
    let mut child = std::process::Command::new(std::env::current_exe().unwrap())
        .args([
            "--exact",
            "no_body_tool_input_text_marker_or_token_is_logged_above_debug",
            "--test-threads=1",
            "--nocapture",
        ])
        .env(LOG_CHILD, "1")
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::piped())
        .spawn()
        .unwrap();
    // A limit for the child: a hang outside the limits of the harness must
    // not hang this test. The pipes are read on threads, so that a full pipe
    // does not stop the child.
    let mut stdout = child.stdout.take().unwrap();
    let mut stderr = child.stderr.take().unwrap();
    let out = std::thread::spawn(move || {
        let mut text = String::new();
        let _ = std::io::Read::read_to_string(&mut stdout, &mut text);
        text
    });
    let err = std::thread::spawn(move || {
        let mut text = String::new();
        let _ = std::io::Read::read_to_string(&mut stderr, &mut text);
        text
    });
    let deadline = std::time::Instant::now() + Duration::from_secs(120);
    let status = loop {
        if let Some(status) = child.try_wait().unwrap() {
            break status;
        }
        if std::time::Instant::now() > deadline {
            // Our own child, by its handle.
            let _ = child.kill();
            let _ = child.wait();
            panic!("the child of the log test did not end in 120 s");
        }
        std::thread::park_timeout(Duration::from_millis(20));
    };
    let text = out.join().unwrap();
    let errors = err.join().unwrap();
    assert!(status.success(), "{text}\n{errors}");
    assert!(text.contains("1 passed"), "{text}");
}

/// The body of the log test, on the current-thread runtime that the doc of
/// `logging::capture` asks for.
async fn check_the_logs() {
    let logs = ai_chatrooms::logging::capture(tracing::Level::DEBUG);
    let steps = vec![
        FakeStep::Text("AGENT-TEXT-4711".into()),
        FakeStep::Tool {
            tool: "members".into(),
            args: json!({"secret": "TOOL-INPUT-4711"}),
        },
        send("human", "REPLY-BODY-4711"),
    ];
    let h = Harness::start(config_for("a", script(vec![turn(steps)]))).await;
    let (room, ids) = h.room(&["a"]).await;
    let a = &ids["a"];
    h.wait_state(a, MemberState::Idle).await;
    let seq = h.post(&room.id, "a", "SECRET-BODY-4711").await;
    h.wait_delivery(&room.id, seq, a, DeliveryState::Done).await;
    let marker = marker_of(&h.prompts(a)[1]).as_str().to_owned();
    let url = h.bus.issued(a)[0].expose().to_owned();
    // The shutdown of the driver fails with a text that holds the bus URL:
    // the log names the variant only.
    h.factory
        .knobs
        .shutdown_error_with_url
        .store(true, Ordering::SeqCst);
    h.finish().await;
    let all = logs.text();
    assert!(all.contains("the shutdown of the driver failed"), "{all}");
    // No level holds the marker or the member token.
    for secret in [marker.as_str(), url.as_str()] {
        assert!(!all.contains(secret), "{secret} is in the log:\n{all}");
    }
    // The turn input goes to the debug log with its marker replaced.
    assert!(all.contains("[marker MARKER]"), "{all}");
    // Above debug: no body, no text of the agent, no tool input.
    // A record starts with its time stamp; a line break in a field (the turn
    // input) continues the record.
    let mut text = String::new();
    let mut above_debug = false;
    for line in all.lines() {
        if line.starts_with(|c: char| c.is_ascii_digit()) {
            above_debug = !line.contains(" DEBUG ") && !line.contains(" TRACE ");
        }
        if above_debug {
            text.push_str(line);
            text.push('\n');
        }
    }
    assert!(text.contains("the member actor starts"), "{text}");
    assert!(text.contains("the member status changes"), "{text}");
    for secret in [
        "SECRET-BODY-4711",
        "TOOL-INPUT-4711",
        "AGENT-TEXT-4711",
        "REPLY-BODY-4711",
    ] {
        assert!(!text.contains(secret), "{secret} is in the log:\n{text}");
    }
}

// ---------------------------------------------------------------------------
// Stress: random scripts, random exits and random hub activity
// ---------------------------------------------------------------------------

/// A small random source with a seed, so that a failure can be run again.
struct Rng(u64);

impl Rng {
    fn next(&mut self) -> u64 {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        self.0
    }

    fn below(&mut self, n: u64) -> u64 {
        self.next() % n
    }

    fn chance(&mut self, percent: u64) -> bool {
        self.below(100) < percent
    }
}

fn random_turn(rng: &mut Rng, names: &[&str], index: usize) -> FakeTurn {
    if rng.chance(5) {
        return FakeTurn::rejected();
    }
    let mut steps = Vec::new();
    for step in 0..rng.below(5) {
        let next = match rng.below(9) {
            0 | 1 => FakeStep::Text(format!("text {index}.{step}")),
            2 | 3 => {
                let to = names[rng.below(names.len() as u64) as usize];
                send(to, &format!("from a turn {index}.{step}"))
            }
            4 => FakeStep::Tool {
                tool: "members".into(),
                args: json!({}),
            },
            5 => FakeStep::Usage {
                context_tokens: 5,
                context_window: None,
                input: 1,
                output: 2,
            },
            6 => FakeStep::Error {
                message: "a recoverable error".into(),
                kind: ai_chatrooms::drivers::ErrorKind::Other,
                recoverable: true,
            },
            7 => FakeStep::Exit(Some(1)),
            _ => FakeStep::End(match rng.below(3) {
                0 => StopReason::Completed,
                1 => StopReason::Interrupted,
                _ => StopReason::Failed,
            }),
        };
        let ends = matches!(next, FakeStep::Exit(_) | FakeStep::End(_));
        steps.push(next);
        if ends {
            break;
        }
    }
    turn(steps)
}

fn random_script(rng: &mut Rng, names: &[&str]) -> FakeScript {
    let starts = (0..rng.below(2))
        .map(|_| match rng.below(3) {
            0 => FakeStart::LoginNeeded,
            1 => FakeStart::StartCheck(StartCheck::Route),
            _ => FakeStart::Ok {
                route: Route::Subscription,
            },
        })
        .collect();
    let resumes = (0..rng.below(3))
        .map(|_| match rng.below(4) {
            0 => FakeResume::UnknownSession,
            1 => FakeResume::Fail,
            2 => FakeResume::Exited(Some(3)),
            _ => FakeResume::Ok,
        })
        .collect();
    let first_turn = if rng.chance(10) {
        turn(vec![FakeStep::Exit(None)])
    } else {
        FakeTurn::default()
    };
    FakeScript {
        starts,
        resumes,
        first_turn,
        turns: (0..rng.below(6) as usize)
            .map(|index| random_turn(rng, names, index))
            .collect(),
        ..FakeScript::default()
    }
}

async fn stress_run(seed: u64) {
    if std::env::var_os("AICHATROOMS_STRESS_LOG").is_some() {
        // `RUST_LOG=ai_chatrooms=debug` shows the steps of a failing seed.
        ai_chatrooms::logging::init();
    }
    eprintln!("stress seed {seed}");
    let mut rng = Rng(seed.wrapping_mul(0x9E37_79B9_7F4A_7C15) | 1);
    let names: Vec<&str> = ["a", "b", "c"][..2 + rng.below(2) as usize].to_vec();
    let mut targets = names.clone();
    targets.push("human");
    let scripts = names
        .iter()
        .map(|name| (prompt_of(name), random_script(&mut rng, &targets)))
        .collect();
    let h = Harness::start(Config {
        scripts,
        ..Config::default()
    })
    .await;
    if rng.chance(30) {
        h.faults.fail("claim", 1 + rng.below(2) as u32);
    }
    if rng.chance(30) {
        h.faults.fail("finish", 1 + rng.below(2) as u32);
    }
    let (room, ids) = h.room(&names).await;
    let posts = 1 + rng.below(6);
    let mut exits = rng.below(4);
    for _ in 0..posts {
        let to = names[rng.below(names.len() as u64) as usize];
        h.post(&room.id, to, "a human message").await;
        for _ in 0..rng.below(50) {
            tokio::task::yield_now().await;
        }
        if exits > 0 && rng.chance(50) {
            exits -= 1;
            let member = &ids[names[rng.below(names.len() as u64) as usize]];
            h.fake.exit(member, Some(7));
        }
    }
    // Run until each delivery is `done` or `failed`. Retry each member in
    // `error`, and move the clock for the backoff when nothing happens.
    let deadline = tokio::time::Instant::now() + WAIT;
    loop {
        let mut progress = h.progress.0.subscribe();
        // A bus call that started before an exit can still post (PR #114):
        // wait until no turn task runs, then make the hub handle its queue,
        // then check again.
        if h.all_settled(&room.id).await && h.fake.live_tasks() == 0 {
            h.hub_round_trip().await;
            if h.all_settled(&room.id).await {
                break;
            }
        }
        for name in &names {
            if h.state_is(&ids[*name], MemberState::Error).await {
                let _ = h.supervisor.retry(ids[*name].clone()).await;
            }
        }
        assert!(
            tokio::time::Instant::now() < deadline,
            "seed {seed}: no quiescence: {:?}",
            h.deliveries(&room.id).await
        );
        if tokio::time::timeout(Duration::from_millis(100), progress.changed())
            .await
            .is_err()
        {
            h.clock.advance(secs(5));
        }
    }
    let mut h = h;
    h.stop().await;
    let deliveries = h.deliveries(&room.id).await;
    for delivery in &deliveries {
        assert!(
            matches!(delivery.state, DeliveryState::Done | DeliveryState::Failed),
            "seed {seed}: {delivery:?}"
        );
        if delivery.state == DeliveryState::Failed {
            assert_eq!(delivery.attempts, 3, "seed {seed}");
        }
    }
    let messages = h
        .store
        .messages(&room.id, Some(0), 10_000, None)
        .await
        .unwrap();
    let seqs: Vec<i64> = messages.iter().map(|message| message.seq).collect();
    let expected: Vec<i64> = (1..=messages.len() as i64).collect();
    assert_eq!(seqs, expected, "seed {seed}: seq has a gap");
    for name in &names {
        assert!(
            h.store
                .in_turn_deliveries(&ids[*name])
                .await
                .unwrap()
                .is_empty(),
            "seed {seed}"
        );
    }
    h.finish().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn stress_random_scripts_end_with_each_delivery_done_or_failed() {
    let first: u64 = std::env::var("AICHATROOMS_STRESS_SEED")
        .ok()
        .and_then(|seed| seed.parse().ok())
        .unwrap_or(1);
    let runs: u64 = std::env::var("AICHATROOMS_STRESS_RUNS")
        .ok()
        .and_then(|runs| runs.parse().ok())
        .unwrap_or(40);
    for seed in first..first + runs {
        stress_run(seed).await;
    }
}

// ---------------------------------------------------------------------------
// Review round 1 of PR #132
// ---------------------------------------------------------------------------

/// P1-1: a call that the actor dropped at its time limit poisons the driver.
/// The turn of the prompt ran and completed, but `prompt` never returned.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn after_a_dropped_prompt_only_shutdown_reaches_that_driver() {
    let h = Harness::new().await;
    let (room, ids) = h.room(&["a"]).await;
    let a = &ids["a"];
    h.wait_state(a, MemberState::Idle).await;
    h.factory.knobs.stall_prompts.store(1, Ordering::SeqCst);
    let first = h.post(&room.id, "a", "one").await;
    // The turn completes inside the stalled `prompt`.
    h.wait_delivery(&room.id, first, a, DeliveryState::Done)
        .await;
    h.wait_sleep(|left| left == secs(30)).await;
    h.clock.advance(secs(30));
    // The actor drops the call, and the machine drops the driver and resumes.
    h.eventually("the new driver", async || {
        h.calls(a)
            .iter()
            .filter(|call| matches!(call, FakeCall::Resume(_)))
            .count()
            == 1
    })
    .await;
    h.wait_state(a, MemberState::Idle).await;
    let second = h.post(&room.id, "a", "two").await;
    h.wait_delivery(&room.id, second, a, DeliveryState::Done)
        .await;
    let calls = h.calls(a);
    let resume = calls
        .iter()
        .position(|call| matches!(call, FakeCall::Resume(_)))
        .unwrap();
    assert_eq!(calls[resume - 1], FakeCall::Shutdown, "{calls:?}");
    assert_eq!(h.prompts(a).len(), 3);
    assert_eq!(h.factory.violations(), Vec::<String>::new());
    h.finish().await;
}

/// The limit of 60 s counts from the start of the launch: `create` and
/// `start` share it (issue #72, "Contract").
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn the_limit_of_a_launch_covers_create_and_start_together() {
    let h = Harness::start(config_for(
        "a",
        FakeScript {
            starts: vec![FakeStart::Hang],
            ..FakeScript::default()
        },
    ))
    .await;
    h.factory.hold_creates.send_replace(true);
    let (_, ids) = h.room(&["a"]).await;
    let a = &ids["a"];
    // The moderator starts at the same time as `a`, and its launch has a
    // limit of 60 s too. Wait until its launch ended, so that the sleep of
    // 60 s below is the limit of `a` (issue #456). Else the clock can move
    // before the launch of `a` began, and its limit then starts later.
    h.wait_state(&ids[MODERATOR], MemberState::Idle).await;
    h.wait_sleep(|left| left == secs(60)).await;
    // `create` takes 30 s of the limit.
    h.clock.advance(secs(30));
    h.factory.hold_creates.send_replace(false);
    h.eventually("the start call", async || h.calls(a) == [FakeCall::Start])
        .await;
    // `start` gets the rest of the same limit, not a new one.
    h.wait_sleep(|left| left == secs(30)).await;
    h.clock.advance(secs(30));
    h.wait_state(a, MemberState::Error).await;
    assert!(
        h.status(a)
            .await
            .error
            .unwrap()
            .message
            .contains("did not answer")
    );
    h.finish().await;
}

/// The driver sends more events than the channel holds while `shutdown`
/// runs. The clock does not move, so an actor that does not drain the
/// events during the shutdown waits for ever.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn the_actor_drains_the_events_while_a_driver_shuts_down() {
    let mut h = Harness::new().await;
    let (_, ids) = h.room(&["a"]).await;
    let a = ids["a"].clone();
    h.wait_state(&a, MemberState::Idle).await;
    h.factory
        .knobs
        .flush_on_shutdown
        .store(600, Ordering::SeqCst);
    h.stop().await;
    assert_eq!(h.calls(&a).last(), Some(&FakeCall::Shutdown));
    assert_eq!(h.factory.knobs.flush_on_shutdown.load(Ordering::SeqCst), 0);
    h.finish().await;
}

/// P3-1: a finish that waits for its backoff at `Shutdown` is sent once more.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_finish_that_waits_for_its_backoff_is_sent_at_shutdown() {
    let mut h = Harness::new().await;
    let (room, ids) = h.room(&["a"]).await;
    let a = ids["a"].clone();
    h.wait_state(&a, MemberState::Idle).await;
    h.faults.fail("finish", 1);
    let seq = h.post(&room.id, "a", "x").await;
    h.wait_sleep(|left| left == secs(1)).await;
    assert_eq!(
        h.delivery(&room.id, seq, &a).await.state,
        DeliveryState::InTurn
    );
    // The clock does not move: the shutdown sends the finish.
    h.stop().await;
    let delivery = h.delivery(&room.id, seq, &a).await;
    assert_eq!(
        (delivery.state, delivery.attempts),
        (DeliveryState::Done, 0)
    );
    h.finish().await;
}

// ---------------------------------------------------------------------------
// Review round 2 of PR #132
// ---------------------------------------------------------------------------

/// P2-1: the process exits while `prompt` does not return. At the limit the
/// machine restarts for the exit; the `Exited` of the poisoned driver must
/// not reach the next driver.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_stalled_prompt_and_an_exit_restart_once_and_the_member_works() {
    let h = Harness::new().await;
    let (room, ids) = h.room(&["a"]).await;
    let a = &ids["a"];
    h.wait_state(a, MemberState::Idle).await;
    h.factory.knobs.stall_prompts.store(1, Ordering::SeqCst);
    let first = h.post(&room.id, "a", "one").await;
    h.wait_delivery(&room.id, first, a, DeliveryState::Done)
        .await;
    h.wait_sleep(|left| left == secs(30)).await;
    // The process exits while `prompt` does not return.
    h.factory.knobs.exit_in_stall.store(true, Ordering::SeqCst);
    h.eventually("the actor took the exit", async || {
        h.factory.knobs.exit_taken.load(Ordering::SeqCst)
    })
    .await;
    h.clock.advance(secs(30));
    h.eventually("the resume", async || {
        h.calls(a)
            .iter()
            .any(|call| matches!(call, FakeCall::Resume(_)))
    })
    .await;
    h.wait_state(a, MemberState::Idle).await;
    let second = h.post(&room.id, "a", "two").await;
    h.wait_delivery(&room.id, second, a, DeliveryState::Done)
        .await;
    // The machine sends `FinishInputs`, then `SetStatus(idle)`.
    h.wait_state(a, MemberState::Idle).await;
    let calls = h.calls(a);
    let shutdowns = calls
        .iter()
        .filter(|call| **call == FakeCall::Shutdown)
        .count();
    assert_eq!(shutdowns, 1, "only the old driver is shut down: {calls:?}");
    h.finish().await;
}

/// P2-1: the same with a `start` that does not return after its process
/// exited.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_hung_start_and_an_exit_restart_once_and_the_member_works() {
    let h = Harness::new().await;
    h.factory.knobs.exit_in_start.store(1, Ordering::SeqCst);
    let (room, ids) = h.room(&["a"]).await;
    let a = &ids["a"];
    h.eventually("the actor took the exit", async || {
        h.factory.knobs.exit_taken.load(Ordering::SeqCst)
    })
    .await;
    h.wait_sleep(|left| left == secs(60)).await;
    h.clock.advance(secs(60));
    h.wait_state(a, MemberState::Idle).await;
    // The first driver made no call of the fake: it is shut down, and the
    // second driver starts once.
    assert_eq!(
        h.calls(a)[..3],
        [
            FakeCall::Shutdown,
            FakeCall::Start,
            FakeCall::Prompt(first_turn_text().to_owned())
        ]
    );
    let seq = h.post(&room.id, "a", "x").await;
    h.wait_delivery(&room.id, seq, a, DeliveryState::Done).await;
    // The machine sends `FinishInputs`, then `SetStatus(idle)`.
    h.wait_state(a, MemberState::Idle).await;
    h.finish().await;
}

/// P2-2: an `OpenSession` of the vendor session of the open row is a
/// success. A late `EndSession` makes the machine open the current session
/// again (the reopen rule of PR #130) while the `OpenSession` that failed
/// also comes again: one of them finds the row of the other.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn an_open_session_that_finds_its_own_row_succeeds_and_stops() {
    let h = Harness::new().await;
    let (_, ids) = h.room(&["a"]).await;
    let a = ids["a"].clone();
    h.wait_state(&a, MemberState::Idle).await;
    let old = h
        .store
        .supervisor()
        .open_session_of(&a)
        .await
        .unwrap()
        .unwrap();
    let dir = h.finish().await;
    let mut conn = second_connection(dir.path()).await;
    sql(
        &mut conn,
        "CREATE TRIGGER test_fault BEFORE UPDATE ON sessions BEGIN SELECT RAISE(ABORT, 'test fault'); END",
    )
    .await;
    sql(&mut conn, "CREATE TABLE test_inserts (n INTEGER)").await;
    sql(
        &mut conn,
        "CREATE TRIGGER test_count BEFORE INSERT ON sessions BEGIN INSERT INTO test_inserts VALUES (1); END",
    )
    .await;
    let h = Harness::start(Config {
        dir: Some(dir),
        scripts: vec![(
            prompt_of("a"),
            FakeScript {
                resumes: vec![FakeResume::UnknownSession],
                ..FakeScript::default()
            },
        )],
        ..Config::default()
    })
    .await;
    h.wait_state(&a, MemberState::Idle).await;
    // `EndSession` and `OpenSession` both wait for their backoff.
    h.wait_sleep(|left| left == secs(1)).await;
    sql(&mut conn, "DROP TRIGGER test_fault").await;
    h.clock.advance(secs(1));
    h.eventually("the new row", async || {
        h.store
            .supervisor()
            .open_session_of(&a)
            .await
            .unwrap()
            .is_some_and(|row| row.vendor != old.vendor)
    })
    .await;
    // The `OpenSession` that comes again finds the row and succeeds: no
    // backoff waits any more.
    h.eventually("no backoff", async || {
        !h.clock.sleeps().iter().any(|left| *left >= secs(1))
    })
    .await;
    let before = count_inserts(&mut conn).await;
    h.clock.advance(secs(60));
    h.hub_round_trip().await;
    assert_eq!(
        count_inserts(&mut conn).await,
        before,
        "OpenSession is sent again"
    );
    let row = h
        .store
        .supervisor()
        .open_session_of(&a)
        .await
        .unwrap()
        .unwrap();
    assert_ne!(row.vendor, old.vendor);
    h.finish().await;
}

async fn count_inserts(conn: &mut sqlx::SqliteConnection) -> i64 {
    sqlx::query_scalar("SELECT COUNT(*) FROM test_inserts")
        .fetch_one(conn)
        .await
        .unwrap()
}

/// PR #98: a bus URL that cannot be issued starts no driver and gives
/// `error`; Retry starts the member.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_bus_url_that_cannot_be_issued_gives_other_and_no_driver() {
    let h = Harness::new().await;
    h.bus.fail_issues.store(1, Ordering::SeqCst);
    let (_, ids) = h.room(&["a"]).await;
    let a = &ids["a"];
    h.wait_state(a, MemberState::Error).await;
    let error = h.status(a).await.error.unwrap();
    assert_eq!(error.kind, MemberErrorKind::Other);
    assert!(
        error.message.contains("cannot issue a bus URL"),
        "{}",
        error.message
    );
    // The moderator has its driver (the fault spares it); `a` has none.
    assert!(!h.fake.members().contains(a), "no driver is made");
    h.supervisor.retry(a.clone()).await.unwrap();
    h.wait_state(a, MemberState::Idle).await;
    h.finish().await;
}

// ---------------------------------------------------------------------------
// Review round 3 of PR #132
// ---------------------------------------------------------------------------

/// P2-1: a message that waits when a `prompt` hits its limit after its turn
/// ended. The poisoned driver goes first, so the batch of that message goes
/// back with no counted attempt, and the next driver runs it.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn the_batch_claimed_after_a_dropped_prompt_keeps_its_attempts() {
    let h = Harness::new().await;
    let (room, ids) = h.room(&["a"]).await;
    let a = &ids["a"];
    h.wait_state(a, MemberState::Idle).await;
    h.factory.knobs.stall_prompts.store(1, Ordering::SeqCst);
    let first = h.post(&room.id, "a", "one").await;
    h.wait_delivery(&room.id, first, a, DeliveryState::Done)
        .await;
    // The stalled call is pending: the second message waits.
    let second = h.post(&room.id, "a", "two").await;
    h.wait_sleep(|left| left == secs(30)).await;
    assert_eq!(
        h.delivery(&room.id, second, a).await.state,
        DeliveryState::Pending
    );
    h.clock.advance(secs(30));
    h.wait_delivery(&room.id, second, a, DeliveryState::Done)
        .await;
    assert_eq!(h.delivery(&room.id, second, a).await.attempts, 0);
    // The agent got the message one time, on the new driver.
    let prompts = h.prompts(a);
    assert_eq!(prompts.len(), 3, "{prompts:?}");
    assert!(prompts[2].contains(&format!("#{second} from")));
    let calls = h.calls(a);
    let resume = calls
        .iter()
        .position(|call| matches!(call, FakeCall::Resume(_)))
        .unwrap();
    assert_eq!(calls[resume - 1], FakeCall::Shutdown, "{calls:?}");
    assert_eq!(h.factory.violations(), Vec::<String>::new());
    h.finish().await;
}

/// P3-1: the finishes that the actor sends again at `Shutdown` have their own
/// limit: a hub that does not answer holds the shutdown for 0.5 s only.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn the_finishes_at_shutdown_stop_at_their_limit() {
    let mut h = Harness::new().await;
    let (room, ids) = h.room(&["a"]).await;
    let a = ids["a"].clone();
    h.wait_state(&a, MemberState::Idle).await;
    h.faults.fail("finish", 1);
    let seq = h.post(&room.id, "a", "x").await;
    h.wait_sleep(|left| left == secs(1)).await;
    h.faults.hold_finishes.store(true, Ordering::SeqCst);
    let supervisor = h.supervisor.clone();
    let shutdown = tokio::spawn(async move { supervisor.shutdown().await });
    h.wait_sleep(|left| left == Duration::from_millis(500))
        .await;
    assert!(!shutdown.is_finished());
    h.clock.advance(Duration::from_millis(500));
    tokio::time::timeout(WAIT, shutdown)
        .await
        .expect("the shutdown waits for the held finish")
        .unwrap();
    h.stop().await;
    assert_eq!(h.calls(&a).last(), Some(&FakeCall::Shutdown));
    // The finish did not reach the hub: the next startup recovers it.
    assert_eq!(
        h.delivery(&room.id, seq, &a).await.state,
        DeliveryState::InTurn
    );
    h.finish().await;
}

// ---------------------------------------------------------------------------
// Turns that the CLI starts by itself (issue #195; design 2.2, 4.2)
// ---------------------------------------------------------------------------

/// The activity kinds of one turn, in order.
fn activity_of_turn(h: &Harness, member: &MemberId, turn: &TurnId) -> Vec<ActivityKind> {
    h.sink
        .activity(member)
        .iter()
        .filter(|activity| activity.turn_id.as_ref() == Some(turn))
        .map(|activity| activity.kind)
        .collect()
}

/// A turn that the CLI starts while the member is idle: the member is
/// `running` until its end, its bus call posts as the member, its events reach
/// the store and the UI, and a delivery that arrives meanwhile waits for its
/// end (PRD 7.4). The turn finishes no delivery.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_turn_that_the_cli_starts_runs_alone_and_a_delivery_waits_for_it() {
    let h = Harness::new().await;
    let (room, ids) = h.room(&["a", "b"]).await;
    let a = &ids["a"];
    let b = &ids["b"];
    h.wait_state(a, MemberState::Idle).await;
    h.wait_state(b, MemberState::Idle).await;
    let steps = vec![
        FakeStep::Text("the task ended".to_owned()),
        send("b", "from a turn of the CLI"),
        wait("cli"),
    ];
    assert!(h.fake.cli_turn(a, turn(steps)).await);
    h.wait_state(a, MemberState::Running).await;
    // The bus call of the turn posts as the member `a`.
    h.eventually("the message of the CLI turn", async || {
        h.store
            .messages(&room.id, Some(0), 100, Some(a))
            .await
            .unwrap()
            .iter()
            .any(|message| message.body == "from a turn of the CLI")
    })
    .await;
    let sent = h
        .store
        .messages(&room.id, Some(0), 100, Some(a))
        .await
        .unwrap()
        .into_iter()
        .find(|message| message.body == "from a turn of the CLI")
        .unwrap();
    assert_eq!(sent.from, *a);
    assert_eq!(sent.to, std::slice::from_ref(b));
    // PRD 7.1: a turn with no input message gives depth 1.
    assert_eq!(sent.depth, 1);
    // A message for `a` waits: no prompt, the delivery stays pending.
    let seq = h.post(&room.id, "a", "while the CLI turn runs").await;
    h.hub_round_trip().await;
    assert_eq!(h.prompts(a).len(), 1, "only the first turn is prompted");
    assert_eq!(
        h.delivery(&room.id, seq, a).await.state,
        DeliveryState::Pending
    );
    h.fake.release("cli");
    h.wait_delivery(&room.id, seq, a, DeliveryState::Done).await;
    assert_eq!(h.delivery(&room.id, seq, a).await.attempts, 0);
    assert_eq!(h.prompts(a).len(), 2);
    // The `turns` row of the CLI turn: trigger `cli`, no input, completed.
    let turns = h.store.supervisor().turns_of(a).await.unwrap();
    let cli = turns
        .iter()
        .find(|row| row.trigger == TurnTrigger::Cli)
        .unwrap();
    assert_eq!(cli.state, TurnState::Completed);
    assert_eq!(cli.input, "");
    let rows = h.store.supervisor().turn_events(&cli.id).await.unwrap();
    assert_eq!(
        rows.iter().map(|row| row.kind).collect::<Vec<_>>(),
        [
            TurnEventKind::Text,
            TurnEventKind::ToolCall,
            TurnEventKind::ToolResult,
        ]
    );
    // The UI got the activity of the turn.
    let kinds = activity_of_turn(&h, a, &cli.id);
    assert_eq!(kinds.first(), Some(&ActivityKind::TurnStarted));
    assert_eq!(kinds.last(), Some(&ActivityKind::TurnCompleted));
    assert!(kinds.contains(&ActivityKind::ToolCall));
    // The machine finishes the inputs of a turn before it sets the status
    // `idle` (design 4.2), so the delivery can be `done` before the last
    // `MemberChanged`. Wait for that status (review of PR #338: a race of
    // this test, also on `develop`).
    h.wait_state(a, MemberState::Idle).await;
    let states = h.sink.states(a);
    assert!(
        states.ends_with(&[
            MemberState::Running,
            MemberState::Idle,
            MemberState::Running,
            MemberState::Idle
        ]),
        "{states:?}"
    );
    h.finish().await;
}

/// The process exits during a turn of the CLI: the turn ends `failed`, the
/// session resumes, and a delivery that waited runs with no attempt counted.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn an_exit_during_a_turn_of_the_cli_counts_no_attempt() {
    let h = Harness::new().await;
    let (room, ids) = h.room(&["a"]).await;
    let a = &ids["a"];
    h.wait_state(a, MemberState::Idle).await;
    assert!(h.fake.cli_turn(a, turn(vec![wait("never")])).await);
    h.wait_state(a, MemberState::Running).await;
    let seq = h.post(&room.id, "a", "while the CLI turn runs").await;
    h.hub_round_trip().await;
    assert!(h.fake.exit(a, Some(1)));
    h.wait_delivery(&room.id, seq, a, DeliveryState::Done).await;
    assert_eq!(h.delivery(&room.id, seq, a).await.attempts, 0);
    assert!(
        h.calls(a)
            .iter()
            .any(|call| matches!(call, FakeCall::Resume(_))),
        "the session resumes"
    );
    let turns = h.store.supervisor().turns_of(a).await.unwrap();
    let cli = turns
        .iter()
        .find(|row| row.trigger == TurnTrigger::Cli)
        .unwrap();
    assert_eq!(cli.state, TurnState::Failed);
    h.finish().await;
}

/// The race of issue #195: the CLI starts a turn while the supervisor
/// prompts. The driver refuses the input with `TurnRunning` after the
/// `TurnStarted` of the CLI turn, and the actor gives that event to the
/// machine first. The input returns with no attempt, the driver stays (no
/// restart), and the input runs after the end of the CLI turn.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_prompt_during_a_turn_of_the_cli_returns_its_input_with_no_restart() {
    let h = Harness::new().await;
    let (room, ids) = h.room(&["a"]).await;
    let a = &ids["a"];
    h.wait_state(a, MemberState::Idle).await;
    h.faults.hold_claim.store(true, Ordering::SeqCst);
    let seq = h.post(&room.id, "a", "claimed before the CLI turn").await;
    h.eventually("the held claim", async || {
        h.faults.held.lock().unwrap().is_some()
    })
    .await;
    // The actor waits for the claim: the `TurnStarted` of the CLI turn stays
    // in the channel, and the prompt comes first.
    assert!(h.fake.cli_turn(a, turn(vec![wait("cli")])).await);
    let (member, input, reply) = h.faults.held.lock().unwrap().take().unwrap();
    let answer = h.hub.claim_deliveries(member, input).await;
    assert!(answer.as_ref().unwrap().is_batch());
    let _ = reply.send(answer);
    h.wait_delivery(&room.id, seq, a, DeliveryState::Pending)
        .await;
    assert_eq!(
        h.prompts(a).len(),
        2,
        "the first turn and the refused input"
    );
    assert_eq!(h.status(a).await.state, MemberState::Running);
    h.fake.release("cli");
    h.wait_delivery(&room.id, seq, a, DeliveryState::Done).await;
    assert_eq!(h.delivery(&room.id, seq, a).await.attempts, 0);
    assert_eq!(h.prompts(a).len(), 3);
    assert!(
        !h.calls(a)
            .iter()
            .any(|call| matches!(call, FakeCall::Resume(_))),
        "no restart: {:?}",
        h.calls(a)
    );
    assert_eq!(h.factory.violations(), Vec::<String>::new());
    // Review round 1 of PR #199, P3-1: the row of the turn of the CLI has
    // the trigger `cli` and no prompt text, also though it began as the turn
    // of the refused prompt.
    let turns = h.store.supervisor().turns_of(a).await.unwrap();
    assert_eq!(
        turns
            .iter()
            .map(|row| (row.trigger, row.input.is_empty()))
            .collect::<Vec<_>>(),
        [
            (TurnTrigger::Start, false),
            (TurnTrigger::Cli, true),
            (TurnTrigger::Delivery, false),
        ]
    );
    h.finish().await;
}

/// The model list through the manager and the command (issue #223,
/// `docs/design-m2.md`, section 6.6). `supervisor/models.rs` has the tests of
/// the cache, of the shared task and of the limits.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn list_models_gives_the_models_of_the_provider_through_the_manager() {
    use ai_chatrooms::error::ErrorKind;
    use ai_chatrooms::supervisor::SupervisorError;
    let h = Harness::start(Config::default()).await;
    let options = ai_chatrooms::commands::list_models_with(&h.core, ProviderId::from(FAKE), false)
        .await
        .unwrap();
    // M4: the command gives `ModelOptions` (`docs/design-m4.md`, section 5.4).
    assert!(!options.from_fallback);
    let models = options.models;
    let ids: Vec<&str> = models.iter().map(|model| model.id.as_str()).collect();
    assert_eq!(ids, [ai_chatrooms::drivers::fake::FAKE_MODEL]);
    assert!(models[0].is_default);
    // A second call in 10 minutes starts no driver.
    let again = h
        .supervisor
        .list_models(ProviderId::from(FAKE), false)
        .await
        .unwrap();
    assert!(!again.from_fallback);
    let again = again.models;
    assert_eq!(again.len(), 1);
    assert_eq!(
        h.fake.calls(&MemberId::from("models:fake")),
        [FakeCall::ListModels, FakeCall::Shutdown]
    );
    // A failed provider gives its text, and the command gives `unavailable`.
    assert_eq!(
        h.supervisor
            .list_models(ProviderId::from("nobody"), false)
            .await,
        Err(SupervisorError::Provider(
            "unknown provider nobody".to_owned()
        ))
    );
    let error = ai_chatrooms::commands::list_models_with(&h.core, ProviderId::from("nobody"), true)
        .await
        .unwrap_err();
    assert_eq!(error.kind, ErrorKind::Unavailable, "{error:?}");
    assert_eq!(error.message, "unknown provider nobody");
    h.finish().await;
}

// ---------------------------------------------------------------------------
// M2: holds, rate limits, stop and reopen, the worktree step, the catch-up
// (issue #221; `docs/design-m2.md`, sections 6.1 to 6.5)
// ---------------------------------------------------------------------------

/// A worktree step that a test controls: `ensure` waits until the gate is
/// open. It counts the calls, the calls that run at the same time and the
/// calls that ended. A call whose future is dropped never ends.
struct FakeWorkspace {
    gate: watch::Sender<bool>,
    state: Mutex<WorkspaceState>,
}

#[derive(Default, Debug, Clone)]
struct WorkspaceState {
    /// `first_start` of each call.
    calls: Vec<bool>,
    running: u32,
    max_running: u32,
    completed: u32,
    /// The next calls that fail with `BranchExists`.
    fail_next: u32,
}

impl FakeWorkspace {
    fn new(open: bool) -> Arc<Self> {
        Arc::new(Self {
            gate: watch::Sender::new(open),
            state: Mutex::new(WorkspaceState::default()),
        })
    }

    fn state(&self) -> WorkspaceState {
        self.state.lock().unwrap().clone()
    }

    fn open(&self) {
        self.gate.send_replace(true);
    }
}

#[async_trait]
impl Workspace for FakeWorkspace {
    async fn ensure(
        &self,
        plan: &ai_chatrooms::worktree::WorktreePlan,
        first_start: bool,
    ) -> Result<(), ai_chatrooms::worktree::WorktreeError> {
        {
            let mut state = self.state.lock().unwrap();
            state.calls.push(first_start);
            state.running += 1;
            state.max_running = state.max_running.max(state.running);
        }
        let mut gate = self.gate.subscribe();
        let _ = gate.wait_for(|open| *open).await;
        let mut state = self.state.lock().unwrap();
        state.running -= 1;
        state.completed += 1;
        if state.fail_next > 0 {
            state.fail_next -= 1;
            return Err(ai_chatrooms::worktree::WorktreeError::BranchExists(
                plan.branch.clone(),
            ));
        }
        // #471: the launch checks that the working directory is a folder.
        std::fs::create_dir_all(&plan.path).unwrap();
        Ok(())
    }
}

fn rate_limit_step(resets_at: Option<i64>) -> FakeStep {
    FakeStep::Error {
        message: "You hit your usage limit.".to_owned(),
        kind: ai_chatrooms::drivers::ErrorKind::RateLimited { resets_at },
        recoverable: false,
    }
}

fn rate_limited_turn(resets_at: Option<i64>) -> FakeTurn {
    turn(vec![
        rate_limit_step(resets_at),
        FakeStep::End(StopReason::Failed),
    ])
}

impl Harness {
    /// The open session row of the member, as its vendor session.
    async fn open_session(&self, member: &MemberId) -> Option<SessionId> {
        self.store
            .supervisor()
            .open_session_of(member)
            .await
            .unwrap()
            .map(|row| row.vendor)
    }

    /// Waits until the actor of the member ended: a Retry then finds no
    /// actor.
    async fn wait_actor_ended(&self, member: &MemberId) {
        self.eventually("the actor ended", async || {
            matches!(
                self.supervisor.retry(member.clone()).await,
                Err(SupervisorError::UnknownMember(_))
            )
        })
        .await;
    }

    /// Waits until the store holds this state, and the last state of the
    /// member in the events is this state too.
    async fn wait_last_state(&self, member: &MemberId, state: MemberState) {
        self.eventually(
            &format!("the last state is {}", state.as_str()),
            async || {
                self.state_is(member, state).await
                    && self.sink.states(member).last() == Some(&state)
            },
        )
        .await;
    }

    fn calls_of(&self, member: &MemberId, call: &FakeCall) -> usize {
        self.calls(member).iter().filter(|c| *c == call).count()
    }
}

fn wall_now() -> Arc<WallManual> {
    Arc::new(WallManual::new(SystemClock.now()))
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_member_held_by_room_busy_claims_at_the_wake() {
    let h = Harness::start(config_for("a", script(vec![turn(vec![wait("a1")])]))).await;
    let (room, ids) = h
        .room_with_settings(
            &["a", "b"],
            |_| {},
            |settings| settings.concurrent_turns = Some(1),
        )
        .await;
    let (a, b) = (&ids["a"], &ids["b"]);
    h.wait_state(a, MemberState::Idle).await;
    h.wait_state(b, MemberState::Idle).await;
    h.post(&room.id, "a", "one").await;
    h.wait_turn_started(a, 2).await;
    // The only turn slot is taken: the claim of `b` is held.
    let seq = h.post(&room.id, "b", "two").await;
    h.wait_state(b, MemberState::Held).await;
    assert_eq!(
        h.status(b).await.hold,
        Some(Hold {
            reason: HoldReason::RoomBusy,
            until: None
        })
    );
    assert_eq!(
        h.delivery(&room.id, seq, b).await.state,
        DeliveryState::Pending
    );
    // The turn of `a` ends: the hub wakes `b`, and its claim runs.
    h.fake.release("a1");
    h.wait_delivery(&room.id, seq, b, DeliveryState::Done).await;
    let states = h.sink.states(b);
    let held = states.iter().position(|s| *s == MemberState::Held).unwrap();
    assert!(states[held..].contains(&MemberState::Running), "{states:?}");
    h.wait_state(b, MemberState::Idle).await;
    assert_eq!(h.status(b).await.hold, None);
    h.finish().await;
}

/// Review of PR #240: the hold stays in the status, so a second claim
/// during a turn-limit hold adds no second `TurnLimitHit`. The member claims
/// at the time of the hold (a manual clock).
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_turn_limit_hold_claims_at_its_time_and_adds_one_room_event() {
    let wall = wall_now();
    let h = Harness::start(Config {
        wall: Some(Arc::clone(&wall)),
        ..Config::default()
    })
    .await;
    let (room, ids) = h
        .room_with_settings(&["a"], |_| {}, |s| s.turns_per_agent_per_hour = Some(1))
        .await;
    let a = &ids["a"];
    // The first turn is the one turn of this hour.
    h.wait_state(a, MemberState::Idle).await;
    let first = h.post(&room.id, "a", "one").await;
    h.wait_state(a, MemberState::Held).await;
    let hold = h.status(a).await.hold.unwrap();
    assert_eq!(hold.reason, HoldReason::TurnLimit);
    let until = hold.until.unwrap();
    // A second message wakes the member: one more claim, the same hold.
    let claims = h.faults.seen("claim");
    let second = h.post(&room.id, "a", "two").await;
    h.eventually("the second claim", async || h.faults.seen("claim") > claims)
        .await;
    h.hub_round_trip().await;
    let limit_events = async || {
        h.store
            .room_events(&room.id, None, 100)
            .await
            .unwrap()
            .into_iter()
            .filter(|event| {
                matches!(
                    event.kind,
                    ai_chatrooms::model::RoomEventKind::TurnLimitHit { .. }
                )
            })
            .count()
    };
    assert_eq!(limit_events().await, 1);
    assert_eq!(h.status(a).await.hold, Some(hold));
    assert_eq!(h.prompts(a).len(), 1);
    // The time of the hold comes.
    h.wait_sleep(|left| left >= Duration::from_secs(3000)).await;
    wall.set(until + 1);
    h.clock.advance(Duration::from_secs(3601));
    h.wait_delivery(&room.id, first, a, DeliveryState::Done)
        .await;
    h.wait_delivery(&room.id, second, a, DeliveryState::Done)
        .await;
    assert_eq!(h.prompts(a).len(), 2, "both messages in one turn");
    h.finish().await;
}

/// `docs/design-m2.md`, sections 6.2 and 6.5: a rate-limited turn returns
/// its deliveries with no attempt, the member is `held` with the reset time,
/// and it claims at the reset.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_rate_limited_turn_returns_its_deliveries_and_claims_at_the_reset() {
    let wall = wall_now();
    let resets = wall.now() + 10 * 60 * 1000;
    let h = Harness::start(Config {
        wall: Some(Arc::clone(&wall)),
        ..config_for("a", script(vec![rate_limited_turn(Some(resets))]))
    })
    .await;
    let (room, ids) = h.room(&["a"]).await;
    let a = &ids["a"];
    h.wait_state(a, MemberState::Idle).await;
    let seq = h.post(&room.id, "a", "one").await;
    h.wait_state(a, MemberState::Held).await;
    assert_eq!(
        h.status(a).await.hold,
        Some(Hold {
            reason: HoldReason::RateLimited,
            until: Some(resets)
        })
    );
    let delivery = h.delivery(&room.id, seq, a).await;
    assert_eq!(
        (delivery.state, delivery.attempts),
        (DeliveryState::Pending, 0)
    );
    // A new message does not end the hold: no prompt before the reset.
    h.post(&room.id, "a", "two").await;
    h.hub_round_trip().await;
    assert_eq!(h.prompts(a).len(), 2);
    h.wait_sleep(|left| left >= Duration::from_secs(9 * 60))
        .await;
    wall.set(resets);
    h.clock.advance(Duration::from_secs(10 * 60));
    h.wait_delivery(&room.id, seq, a, DeliveryState::Done).await;
    assert_eq!(h.prompts(a).len(), 3);
    // The rate-limited turn counted no attempt.
    assert_eq!(h.delivery(&room.id, seq, a).await.attempts, 0);
    h.finish().await;
}

/// Issue #217 and `docs/design-m2.md`, section 6.2: a reset time in the
/// past waits for the backoff, and with no reset time the backoff doubles.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_past_reset_time_waits_for_the_backoff_and_the_backoff_doubles() {
    let wall = wall_now();
    let start = wall.now();
    let h = Harness::start(Config {
        wall: Some(Arc::clone(&wall)),
        ..config_for(
            "a",
            script(vec![
                rate_limited_turn(Some(start - 5_000)),
                rate_limited_turn(None),
            ]),
        )
    })
    .await;
    let (room, ids) = h.room(&["a"]).await;
    let a = &ids["a"];
    h.wait_state(a, MemberState::Idle).await;
    let seq = h.post(&room.id, "a", "one").await;
    h.wait_state(a, MemberState::Held).await;
    assert_eq!(
        h.status(a).await.hold.and_then(|hold| hold.until),
        Some(start + 60_000)
    );
    h.wait_sleep(|left| left == Duration::from_secs(60)).await;
    wall.set(start + 60_000);
    h.clock.advance(Duration::from_secs(60));
    // The second rate limit in a row waits two minutes.
    h.eventually("the second hold", async || {
        h.status(a).await.hold.and_then(|hold| hold.until) == Some(start + 180_000)
    })
    .await;
    assert_eq!(h.delivery(&room.id, seq, a).await.attempts, 0);
    h.wait_sleep(|left| left == Duration::from_secs(120)).await;
    wall.set(start + 180_000);
    h.clock.advance(Duration::from_secs(120));
    h.wait_delivery(&room.id, seq, a, DeliveryState::Done).await;
    h.finish().await;
}

/// `docs/design-m2.md`, section 6.3: Remove in a turn.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn remove_in_a_turn_returns_the_input_ends_the_session_and_ends_the_actor() {
    let h = Harness::start(config_for("a", script(vec![turn(vec![wait("g")])]))).await;
    let (room, ids) = h.room(&["a"]).await;
    let a = &ids["a"];
    h.wait_state(a, MemberState::Idle).await;
    let seq = h.post(&room.id, "a", "one").await;
    h.wait_turn_started(a, 2).await;
    assert!(h.open_session(a).await.is_some());
    let revoked = h.bus.revoked(a);
    h.hub.remove_member(a.clone()).await.unwrap();
    h.wait_actor_ended(a).await;
    // The open input returns with no attempt; the member is removed, so the
    // delivery fails (`docs/design-m2.md`, section 5.7).
    let delivery = h.delivery(&room.id, seq, a).await;
    assert_eq!(
        (delivery.state, delivery.attempts),
        (DeliveryState::Failed, 0)
    );
    assert_eq!(h.open_session(a).await, None);
    assert!(h.bus.revoked(a) > revoked);
    assert_eq!(h.calls(a).last(), Some(&FakeCall::Shutdown));
    assert_eq!(h.status(a).await.state, MemberState::Stopped);
    let turns = h.store.supervisor().turns_of(a).await.unwrap();
    assert_eq!(turns.last().unwrap().state, TurnState::Interrupted);
    h.finish().await;
}

/// `docs/design-m2.md`, section 6.3: Close keeps the session row, and
/// Reopen resumes the session.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn close_keeps_the_session_and_reopen_resumes_it() {
    let h = Harness::new().await;
    let (room, ids) = h.room(&["a"]).await;
    let a = &ids["a"];
    h.wait_state(a, MemberState::Idle).await;
    let session = h.open_session(a).await.unwrap();
    h.hub
        .set_room_state(room.id.clone(), RoomAction::Close)
        .await
        .unwrap();
    h.wait_actor_ended(a).await;
    assert_eq!(h.status(a).await.state, MemberState::Stopped);
    assert_eq!(h.open_session(a).await, Some(session.clone()));
    assert_eq!(h.calls(a).last(), Some(&FakeCall::Shutdown));
    h.hub
        .set_room_state(room.id.clone(), RoomAction::Reopen)
        .await
        .unwrap();
    h.wait_last_state(a, MemberState::Idle).await;
    assert_eq!(h.calls_of(a, &FakeCall::Resume(session)), 1);
    let seq = h.post(&room.id, "a", "after the reopen").await;
    h.wait_delivery(&room.id, seq, a, DeliveryState::Done).await;
    // Remove in the closed room ends the session row with no actor (review
    // of PR #239, P2).
    h.hub
        .set_room_state(room.id.clone(), RoomAction::Close)
        .await
        .unwrap();
    h.wait_actor_ended(a).await;
    assert!(h.open_session(a).await.is_some());
    h.hub.remove_member(a.clone()).await.unwrap();
    h.eventually("the session row ended", async || {
        h.open_session(a).await.is_none()
    })
    .await;
    h.finish().await;
}

/// Must fix of the owner (2026-12-09), review of PR #239: Close, then
/// Reopen before the stop ends. The new actor starts when the old one ended,
/// so the agent is not left `starting`.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_reopen_before_the_stop_ends_starts_the_agent_after_the_stop() {
    let h = Harness::start(config_for("a", script(vec![turn(vec![wait("g")])]))).await;
    let (room, ids) = h.room(&["a"]).await;
    let a = &ids["a"];
    h.wait_state(a, MemberState::Idle).await;
    let session = h.open_session(a).await.unwrap();
    let seq = h.post(&room.id, "a", "one").await;
    h.wait_turn_started(a, 2).await;
    // The finish of the stop does not end: the stop waits.
    h.faults.hold_finishes.store(true, Ordering::SeqCst);
    h.hub
        .set_room_state(room.id.clone(), RoomAction::Close)
        .await
        .unwrap();
    h.eventually("the finish of the stop waits", async || {
        !h.faults.held_finishes.lock().unwrap().is_empty()
    })
    .await;
    h.hub
        .set_room_state(room.id.clone(), RoomAction::Reopen)
        .await
        .unwrap();
    h.hub_round_trip().await;
    // The old actor still stops: no second driver yet.
    assert_eq!(h.calls_of(a, &FakeCall::Resume(session.clone())), 0);
    // The finish fails one time and goes again after its backoff.
    h.faults.hold_finishes.store(false, Ordering::SeqCst);
    for reply in h.faults.held_finishes.lock().unwrap().drain(..) {
        let _ = reply.send(Err(injected()));
    }
    h.wait_sleep(|left| left == Duration::from_secs(1)).await;
    h.clock.advance(Duration::from_secs(1));
    // The new actor resumes the session and runs the returned delivery.
    h.wait_delivery(&room.id, seq, a, DeliveryState::Done).await;
    h.wait_last_state(a, MemberState::Idle).await;
    assert_eq!(h.calls_of(a, &FakeCall::Resume(session.clone())), 1);
    // The stop returned the input with no attempt.
    assert_eq!(h.delivery(&room.id, seq, a).await.attempts, 0);

    // Close and Reopen with no wait between them.
    h.hub
        .set_room_state(room.id.clone(), RoomAction::Close)
        .await
        .unwrap();
    h.hub
        .set_room_state(room.id.clone(), RoomAction::Reopen)
        .await
        .unwrap();
    h.eventually("the second resume", async || {
        h.calls_of(a, &FakeCall::Resume(session.clone())) == 2
    })
    .await;
    h.wait_last_state(a, MemberState::Idle).await;
    h.finish().await;
}

/// Review round 2 of PR #233: one `ensure` at a time for each member (P2-A),
/// and a stop does not cancel the first `ensure` (P3-B). A Reopen during
/// that stop starts the agent after it.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn one_worktree_step_at_a_time_and_a_stop_lets_the_first_step_end() {
    let workspace = FakeWorkspace::new(false);
    let h = Harness::start(Config {
        workspace: Some(Arc::clone(&workspace) as Arc<dyn Workspace>),
        ..Config::default()
    })
    .await;
    let (room, ids) = h.room_with(&["a"], |agent| agent.worktree = true).await;
    let a = &ids["a"];
    h.eventually("the first worktree step runs", async || {
        workspace.state().calls.len() == 1
    })
    .await;
    h.hub
        .set_room_state(room.id.clone(), RoomAction::Close)
        .await
        .unwrap();
    h.hub
        .set_room_state(room.id.clone(), RoomAction::Reopen)
        .await
        .unwrap();
    h.hub_round_trip().await;
    // The stop waits for the step; the new actor waits for the stop.
    assert_eq!(workspace.state().calls, [true]);
    assert!(h.calls(a).is_empty());
    workspace.open();
    h.wait_last_state(a, MemberState::Idle).await;
    let state = workspace.state();
    assert_eq!(state.calls, [true, true], "{state:?}");
    assert_eq!(state.max_running, 1, "{state:?}");
    assert_eq!((state.completed, state.running), (2, 0), "{state:?}");
    // Only the new actor made a driver.
    assert_eq!(h.calls_of(a, &FakeCall::Start), 1);
    h.finish().await;
}

/// `docs/design-m2.md`, section 6.4: a failed worktree step gives `error`
/// (`WorktreeFailed`) with no driver, and Retry runs it again.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_failed_worktree_step_gives_worktree_failed_and_retry_runs_it_again() {
    let workspace = FakeWorkspace::new(true);
    workspace.state.lock().unwrap().fail_next = 1;
    let h = Harness::start(Config {
        workspace: Some(Arc::clone(&workspace) as Arc<dyn Workspace>),
        ..Config::default()
    })
    .await;
    let (_, ids) = h.room_with(&["a"], |agent| agent.worktree = true).await;
    let a = &ids["a"];
    h.wait_state(a, MemberState::Error).await;
    let error = h.status(a).await.error.unwrap();
    assert_eq!(error.kind, MemberErrorKind::WorktreeFailed);
    assert!(error.message.contains("exists"), "{}", error.message);
    assert!(h.calls(a).is_empty(), "no driver: {:?}", h.calls(a));
    h.supervisor.retry(a.clone()).await.unwrap();
    h.wait_state(a, MemberState::Idle).await;
    assert_eq!(workspace.state().calls, [true, true]);
    h.finish().await;
}

/// `docs/design-m2.md`, sections 6.4 and 7.4: the first turn of a late
/// joiner is the text of `render_first_turn` with the messages before its
/// join.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_late_joiner_gets_the_catch_up_as_its_first_turn() {
    let h = Harness::new().await;
    let (room, ids) = h.room(&["a"]).await;
    let a = &ids["a"];
    h.wait_state(a, MemberState::Idle).await;
    for body in ["one", "two", "three"] {
        let seq = h.post(&room.id, "a", body).await;
        h.wait_delivery(&room.id, seq, a, DeliveryState::Done).await;
    }
    let late = h
        .hub
        .add_member(
            room.id.clone(),
            ai_chatrooms::model::NewMember {
                agent: NewAgent {
                    about: String::new(),
                    name: "late".to_owned(),
                    role: "reviewer".to_owned(),
                    provider: ProviderId::from(FAKE),
                    model: None,
                    effort: None,
                    prompt: prompt_of("late"),
                    is_moderator: false,
                    worktree: false,
                    permission_preset: ai_chatrooms::model::PermissionPreset::FullAuto,
                    context_policy: None,
                    compact_threshold: None,
                },
                catch_up: CatchUp {
                    kind: CatchUpKind::LastMessages,
                    count: 2,
                },
                adopt: None,
            },
        )
        .await
        .unwrap()
        .id;
    h.wait_state(&late, MemberState::Idle).await;
    let prompts = h.prompts(&late);
    assert_eq!(prompts.len(), 1);
    let row = h.store.member(&late).await.unwrap().unwrap();
    let members = h.store.members(&room.id).await.unwrap();
    let messages = h
        .store
        .messages_before(&room.id, &late, row.joined_seq, 2)
        .await
        .unwrap();
    assert_eq!(
        messages.iter().map(|m| m.body.as_str()).collect::<Vec<_>>(),
        ["two", "three"]
    );
    let input = ai_chatrooms::supervisor::turn_input::CatchUpInput {
        room_name: room.name.clone(),
        recipient_name: "late".to_owned(),
        roster: members
            .iter()
            .filter(|m| m.removed_at.is_none())
            .map(|m| ai_chatrooms::hub::RosterEntry {
                about: None,
                name: m.name.clone(),
                role: m.role.clone(),
                kind: m.kind,
                is_moderator: m.is_moderator,
                prompt: None,
            })
            .collect(),
        items: messages
            .iter()
            .map(|message| {
                let mut item = human_item(message.seq, &message.body);
                item.kind = message.kind;
                item
            })
            .collect(),
        kind: CatchUpKind::LastMessages,
    };
    // The marker of the text, when it has one (#222 renders the catch-up).
    let marker = if prompts[0].starts_with("[marker ") {
        marker_of(&prompts[0])
    } else {
        TurnMarker::from_bytes([0; MARKER_BYTES])
    };
    assert_eq!(
        prompts[0],
        ai_chatrooms::supervisor::turn_input::render_first_turn_plain(&input, &marker)
    );
    let turns = h.store.supervisor().turns_of(&late).await.unwrap();
    assert_eq!(turns[0].trigger, TurnTrigger::Start);
    assert_eq!(
        turns[0].input,
        ai_chatrooms::supervisor::turn_input::redact_marker(&prompts[0])
    );
    h.finish().await;
}

/// `docs/design-m2.md`, section 6.1 and decision 10: at startup the agents
/// of a paused room start, and stay `idle` or `held`.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn the_agents_of_a_paused_room_start_at_startup_and_stay_idle_or_held() {
    let h = Harness::new().await;
    let (room, ids) = h.room(&["a", "b"]).await;
    let (a, b) = (ids["a"].clone(), ids["b"].clone());
    h.wait_state(&a, MemberState::Idle).await;
    h.wait_state(&b, MemberState::Idle).await;
    h.hub
        .set_room_state(room.id.clone(), RoomAction::Pause)
        .await
        .unwrap();
    let seq = h.post(&room.id, "a", "while paused").await;
    h.wait_state(&a, MemberState::Held).await;
    let dir = h.finish().await;

    let h = Harness::start(Config {
        dir: Some(dir),
        ..Config::default()
    })
    .await;
    h.eventually("both agents resumed", async || {
        h.calls(&a).iter().any(|c| matches!(c, FakeCall::Resume(_)))
            && h.calls(&b).iter().any(|c| matches!(c, FakeCall::Resume(_)))
    })
    .await;
    h.wait_last_state(&a, MemberState::Held).await;
    h.wait_last_state(&b, MemberState::Idle).await;
    assert_eq!(
        h.status(&a).await.hold,
        Some(Hold {
            reason: HoldReason::RoomPaused,
            until: None
        })
    );
    assert_eq!(
        h.delivery(&room.id, seq, &a).await.state,
        DeliveryState::Pending
    );
    assert!(h.prompts(&a).is_empty());
    // Resume: the hub wakes the agents, and the delivery runs.
    h.hub
        .set_room_state(room.id.clone(), RoomAction::Resume)
        .await
        .unwrap();
    h.wait_delivery(&room.id, seq, &a, DeliveryState::Done)
        .await;
    h.finish().await;
}

/// Review of PR #232: a `Stop` while the actor waits after a failed read of
/// the member is not dropped: the actor ends.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_stop_during_the_wait_after_a_failed_member_read_ends_the_actor() {
    let h = Harness::new().await;
    let (room, ids) = h.room(&["a"]).await;
    let a = &ids["a"];
    h.wait_state(a, MemberState::Idle).await;
    // The next read of the member fails: close the room, break the reads,
    // and reopen it.
    h.hub
        .set_room_state(room.id.clone(), RoomAction::Close)
        .await
        .unwrap();
    h.wait_actor_ended(a).await;
    // The actor reads the open session row: a missing table fails it.
    let mut conn = second_connection(h.dir.as_ref().unwrap().path()).await;
    sql(&mut conn, "ALTER TABLE sessions RENAME TO sessions_away").await;
    h.hub
        .set_room_state(room.id.clone(), RoomAction::Reopen)
        .await
        .unwrap();
    h.eventually("the read failed", async || {
        h.status(a)
            .await
            .error
            .is_some_and(|error| error.message.contains("database"))
    })
    .await;
    h.hub
        .set_room_state(room.id.clone(), RoomAction::Close)
        .await
        .unwrap();
    h.wait_actor_ended(a).await;
    assert_eq!(h.status(a).await.state, MemberState::Stopped);
    sql(&mut conn, "ALTER TABLE sessions_away RENAME TO sessions").await;
    h.finish().await;
}

/// Review of PR #247 (P1-1): a Close, then a Remove while the stop of the
/// Close still runs. The actor ends with the stop of the Close and does not
/// read the stop of the Remove. The manager still ends the session row.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_remove_during_the_stop_of_a_close_ends_the_session_row() {
    let h = Harness::start(config_for("a", script(vec![turn(vec![wait("g")])]))).await;
    let (room, ids) = h.room(&["a"]).await;
    let a = &ids["a"];
    h.wait_state(a, MemberState::Idle).await;
    assert!(h.open_session(a).await.is_some());
    h.post(&room.id, "a", "one").await;
    h.wait_turn_started(a, 2).await;
    // The finish of the Close waits: the actor is in its stop step.
    h.faults.hold_finishes.store(true, Ordering::SeqCst);
    h.hub
        .set_room_state(room.id.clone(), RoomAction::Close)
        .await
        .unwrap();
    h.eventually("the finish of the stop waits", async || {
        !h.faults.held_finishes.lock().unwrap().is_empty()
    })
    .await;
    h.hub.remove_member(a.clone()).await.unwrap();
    h.hub_round_trip().await;
    // One call to the manager after the stop of the Remove: the manager
    // handled that stop.
    let _ = h.supervisor.retry(a.clone()).await;
    // The finish succeeds: the stop of the Close is complete.
    h.faults.hold_finishes.store(false, Ordering::SeqCst);
    for reply in h.faults.held_finishes.lock().unwrap().drain(..) {
        let _ = reply.send(Ok(()));
    }
    h.wait_actor_ended(a).await;
    h.eventually("the session row ended", async || {
        h.open_session(a).await.is_none()
    })
    .await;
    h.finish().await;
}

/// Review of PR #247 (P3-4): a shutdown can stop the end of the session row
/// of a removed agent. The next startup ends that row and starts no actor.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn the_startup_ends_the_open_session_row_of_a_removed_agent() {
    let h = Harness::new().await;
    let (_, ids) = h.room(&["a"]).await;
    let a = ids["a"].clone();
    h.wait_state(&a, MemberState::Idle).await;
    assert!(h.open_session(&a).await.is_some());
    let dir = h.finish().await;
    // The Remove wrote `removed_at`, and the end of the row did not run.
    let mut conn = second_connection(dir.path()).await;
    sql(
        &mut conn,
        &format!(
            "UPDATE members SET removed_at = 1 WHERE id = '{}'",
            a.as_str()
        ),
    )
    .await;
    drop(conn);
    let h = Harness::start(Config {
        dir: Some(dir),
        ..Config::default()
    })
    .await;
    h.eventually("the session row ended", async || {
        h.open_session(&a).await.is_none()
    })
    .await;
    assert!(h.calls(&a).is_empty(), "{:?}", h.calls(&a));
    h.finish().await;
}

/// Review of PR #247 (P2-1): a rate-limit wait longer than the 1 h limit of
/// the timer does not claim at that limit. The actor reads the wall time and
/// sets the timer again until the reset time.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_rate_limit_wait_longer_than_an_hour_claims_only_at_the_reset() {
    const HOUR: Duration = Duration::from_secs(3600);
    const HOUR_MS: i64 = 3600 * 1000;
    let wall = wall_now();
    let start = wall.now();
    let resets = start + 3 * HOUR_MS;
    let h = Harness::start(Config {
        wall: Some(Arc::clone(&wall)),
        ..config_for("a", script(vec![rate_limited_turn(Some(resets))]))
    })
    .await;
    let (room, ids) = h.room(&["a"]).await;
    let a = &ids["a"];
    h.wait_state(a, MemberState::Idle).await;
    let seq = h.post(&room.id, "a", "one").await;
    h.wait_state(a, MemberState::Held).await;
    let prompts = h.prompts(a).len();
    for hour in 1..=2 {
        h.wait_sleep(|left| left == HOUR).await;
        wall.set(start + hour * HOUR_MS);
        h.clock.advance(HOUR);
    }
    // The timer is set again for the last hour, with no claim.
    h.wait_sleep(|left| left == HOUR).await;
    h.hub_round_trip().await;
    assert_eq!(h.prompts(a).len(), prompts);
    assert_eq!(h.status(a).await.state, MemberState::Held);
    assert_eq!(
        h.delivery(&room.id, seq, a).await.state,
        DeliveryState::Pending
    );
    wall.set(resets);
    h.clock.advance(HOUR);
    h.wait_delivery(&room.id, seq, a, DeliveryState::Done).await;
    assert_eq!(h.prompts(a).len(), prompts + 1);
    h.finish().await;
}

/// Issue #248 (review round 1 of PR #247, P3-2): each wake reads the wall
/// time, also a wait shorter than 1 h. Here the wall clock stays while the
/// clock of the supervisor moves on, as when the wall clock moves back
/// during the wait: the timer does not claim before the reset time.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_wall_clock_that_moved_back_does_not_claim_before_the_reset() {
    const WAIT: Duration = Duration::from_secs(10 * 60);
    let wall = wall_now();
    let resets = wall.now() + 10 * 60 * 1000;
    let h = Harness::start(Config {
        wall: Some(Arc::clone(&wall)),
        ..config_for("a", script(vec![rate_limited_turn(Some(resets))]))
    })
    .await;
    let (room, ids) = h.room(&["a"]).await;
    let a = &ids["a"];
    h.wait_state(a, MemberState::Idle).await;
    let seq = h.post(&room.id, "a", "one").await;
    h.wait_state(a, MemberState::Held).await;
    let prompts = h.prompts(a).len();
    h.wait_sleep(|left| left >= Duration::from_secs(9 * 60))
        .await;
    // The wait ends, but the wall time of the reset did not come.
    h.clock.advance(WAIT);
    h.wait_sleep(|left| left >= Duration::from_secs(9 * 60))
        .await;
    h.hub_round_trip().await;
    assert_eq!(h.prompts(a).len(), prompts);
    assert_eq!(h.status(a).await.state, MemberState::Held);
    wall.set(resets);
    h.clock.advance(WAIT);
    h.wait_delivery(&room.id, seq, a, DeliveryState::Done).await;
    assert_eq!(h.prompts(a).len(), prompts + 1);
    h.finish().await;
}

/// Review of PR #247 (P3-3): a Close and a Reopen while the cleanup of a
/// panic runs. The agent starts when the cleanup ended.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_reopen_during_the_cleanup_of_a_panic_starts_the_agent_after_it() {
    let h = Harness::new().await;
    let (room, ids) = h.room(&["a"]).await;
    let a = &ids["a"];
    h.wait_state(a, MemberState::Idle).await;
    let launches = h.calls(a).len();
    // The cleanup waits at its finish.
    h.faults.hold_finishes.store(true, Ordering::SeqCst);
    h.factory.knobs.panic_prompts.store(1, Ordering::SeqCst);
    h.post(&room.id, "a", "panic").await;
    h.eventually("the finish of the cleanup waits", async || {
        !h.faults.held_finishes.lock().unwrap().is_empty()
    })
    .await;
    for action in [RoomAction::Close, RoomAction::Reopen] {
        h.hub.set_room_state(room.id.clone(), action).await.unwrap();
    }
    h.hub_round_trip().await;
    // One call to the manager after the start of the Reopen.
    let _ = h.supervisor.retry(MemberId::from("nobody")).await;
    h.faults.hold_finishes.store(false, Ordering::SeqCst);
    for reply in h.faults.held_finishes.lock().unwrap().drain(..) {
        let _ = reply.send(Ok(()));
    }
    // A new actor starts: a new launch (the prompt that panicked is not a
    // call of the fake), and the member is `idle`.
    h.eventually("a new launch", async || h.calls(a).len() > launches)
        .await;
    h.wait_last_state(a, MemberState::Idle).await;
    h.finish().await;
}

/// The card marker of an instruction text (`docs/design-m5.md`, section
/// 11.1): the 32 hex characters after `where C is `. A card with no other
/// agent has no marker; any marker then gives the same text.
fn card_marker_of(instructions: &str) -> TurnMarker {
    let mut bytes = [0u8; MARKER_BYTES];
    if let Some((_, rest)) = instructions.split_once("where C is ") {
        for (index, byte) in bytes.iter_mut().enumerate() {
            *byte = u8::from_str_radix(&rest[2 * index..2 * index + 2], 16).unwrap();
        }
    }
    TurnMarker::from_bytes(bytes)
}
