//! The supervisor manager: one member actor for each agent member
//! (`docs/design.md`, section 4.2).
//!
//! The manager task owns a map from `MemberId` to the link of each member
//! actor, and a `JoinSet` with each actor task. An abort of the manager task
//! (`Core::abort`) thus also aborts each actor. Each actor holds a clone of
//! the `CoreToken` for its whole life, so that `Core::abort` returns only when
//! each actor has stopped.
//!
//! - At its start, the manager starts one actor for each active agent of each
//!   room in `running` or `paused` (`docs/design-m2.md`, section 6.1). A
//!   failed read is tried again after a backoff delay.
//! - `MemberAdded` starts an actor, when the member has none. When the actor
//!   of the member still stops (a quick Close, then Reopen), the manager
//!   keeps a pending start and starts the new actor when the old one ended
//!   (review of PR #239). A later `StopMember` drops the pending start.
//! - `StopMember` sends `Stop` to the actor (`docs/design-m2.md`, section
//!   6.3). The actor ends when its stop is complete. With no actor (a removed
//!   member of a closed room), a task of the manager ends the open session
//!   row of a removed member.
//! - `ListModels` goes to `models.rs` (`ModelLists`). A model task that it
//!   returns runs in the `JoinSet`, and its end goes back to `models.rs`.
//! - M3 (`docs/design-m3.md`, section 6.1): `Context`, `StopTurn`,
//!   `StartFresh`, `RulesChanged` and `MemberEdited` go to the inbox of the
//!   actor with `try_send`. A full inbox gives a task in the `JoinSet` that
//!   waits for room, so the manager never waits. With no actor, a command
//!   with a reply gets `UnknownMember`, but an answer to a request gets
//!   `NotAnswerable` (#593). `AnswerApproval` first reads the row in a
//!   task, to find the member. `ListSessions` and
//!   `DescribeSession` run a task of `sessions.rs`. At its start, before
//!   the first actor, the manager calls `actor::approval::close_stale`.
//! - `Wake` and `Retry` set the signal of the actor and put the command in its
//!   inbox with `try_send`: they never wait (`actor.rs`, "Signals").
//! - `Shutdown` sends `Shutdown` to each actor at the same time, waits for the
//!   answers with a limit, aborts the actors that did not end, waits until
//!   each task has ended, answers, and ends.
//!
//! **An actor task that ends with no `Shutdown`** (a panic) leaves no owner
//! for its claimed inputs (`docs/design.md`, section 4.1, "Who returns a
//! claimed input"). A cleanup task of the manager then revokes the bus token
//! of the member, reads the `in_turn`
//! deliveries of the member, sends `FinishInputs(Retry { count_attempt: true
//! })` for their inputs, and sets the member to `error` (`Other`). It tries
//! again after a backoff delay until both succeed. No new actor starts by
//! itself: the user starts the member again with Retry, after the cleanup.
//! The counted attempt makes a delivery `failed` at the third panic in a turn
//! of it.
//!
//! M4 (`docs/design-m4.md`, sections 6.3, 7.4 and 8.3):
//!
//! - `Urgent` goes to the inbox of the actor as `MemberCommand::Urgent`.
//! - `ForgetRoom` (Delete room, step 1) drops the pending starts and the
//!   early Retries of the members, clears `restart_requested` of their
//!   crashed entries, and sends `Shutdown` to each of their actors. The
//!   manager keeps one [`ForgetWaiter`] for the call and answers it from
//!   `on_task_end` when no task of these members is left (owner `Actor`,
//!   `Cleanup`, `EndSession` or `Forward`). While the waiter exists, the end
//!   of a task of these members starts no new task for them (no cleanup, no
//!   end of a session row, no pending start): their rows go. At
//!   `Limits::shutdown` after the call it aborts each task of these members
//!   that is left, and answers when the aborted tasks ended.
//! - `ReleaseKeyRoute` sends `MemberCommand::ReleaseKeyRoute` to each actor.
//!   One task of the `JoinSet` waits for the answers, with `Limits::start`.
//!   An actor that ends drops its inbox and so the reply of its command:
//!   that counts as an answer. At the limit the call gets
//!   `SupervisorError::Timeout` with the count of actors that did not
//!   answer, and the log names them.
//!
//! Neither call waits in the loop of the manager.

use std::collections::{HashMap, HashSet, VecDeque};
use std::sync::Arc;
use std::time::Duration;

use futures::StreamExt;
use futures::stream::FuturesUnordered;
use tokio::sync::{mpsc, oneshot};
use tokio::task::{AbortHandle, JoinError, JoinHandle, JoinSet};

use tokio::sync::mpsc::error::TrySendError;

use super::actor::{
    ActorContext, ActorExit, Clock, Limits, MemberLink, TokioClock, Workspace, WorkspaceLocks,
    backoff_delay, run_actor,
};
use super::models::{ModelLists, ModelsDone};
use super::sessions::{self, SessionTask};
use super::{
    MEMBER_INBOX_CAPACITY, MemberCommand, Reply, SupervisorCommand, SupervisorDeps, SupervisorError,
};
use crate::bus_mcp::BusEvent;
use crate::clock::{SystemClock, WallClock};
use crate::model::{
    ApprovalAnswer, ApprovalId, InputId, MemberError, MemberErrorKind, MemberId, MemberKind,
    MemberState, MemberStatus, ProviderId, RoomId, RoomState,
};
use crate::state::CoreToken;
use crate::store::{InputOutcome, StoreError};

/// #565: the log message of the supervisor for each `PeerRefused` event of
/// the bus. The live tests find each refusal by this text.
pub const PEER_REFUSED_LOG: &str =
    "supervisor: the bus refused a request of the member (peer check)";

/// Answers a command that reaches no actor. A command with no reply is
/// dropped.
///
/// #593: an answer to a request gets `NotAnswerable`, "this request ended
/// before the answer". With no actor, no machine holds the request open:
/// the stop of the actor (a Close of the room, a Remove) or the startup
/// closed it, and the agent gets no answer.
fn refuse(command: MemberCommand, error: SupervisorError) {
    match command {
        MemberCommand::Answer { reply, .. } => {
            let _ = reply.send(Err(SupervisorError::NotAnswerable));
        }
        MemberCommand::Context { reply, .. }
        | MemberCommand::StopTurn { reply, .. }
        | MemberCommand::StartFresh { reply }
        | MemberCommand::SendOpenPart { reply } => {
            let _ = reply.send(Err(error));
        }
        MemberCommand::Shutdown { reply } => {
            let _ = reply.send(());
        }
        // M4 (`docs/design-m4.md`, section 6.3): no actor, no key route.
        MemberCommand::ReleaseKeyRoute { reply, .. } => {
            let _ = reply.send(());
        }
        MemberCommand::Wake
        | MemberCommand::Retry
        | MemberCommand::Stop { .. }
        | MemberCommand::RulesChanged
        | MemberCommand::Edited
        | MemberCommand::Urgent
        | MemberCommand::PeerRefused(_) => {
            tracing::debug!("a command for a member with no actor is dropped");
        }
    }
}

/// The text of the member error after its actor stopped by a panic.
pub const ACTOR_FAILED_TEXT: &str =
    "the supervisor of this agent stopped by an internal error; click Retry to start it again";

/// The options of [`spawn_supervisor_with`]. The app uses the default.
#[derive(Clone)]
pub struct SupervisorOptions {
    /// The time source of each limit and delay.
    pub clock: Arc<dyn Clock>,
    pub limits: Limits,
    /// The wall clock of the wake timers of a hold (`docs/design-m2.md`,
    /// section 6.2). The default is the system time. A test gives the
    /// manual clock of the hub.
    pub wall: Arc<dyn WallClock>,
    /// The worktree step of the start. `None`: `SupervisorDeps::git`. A
    /// test can give a fake.
    pub workspace: Option<Arc<dyn Workspace>>,
}

impl Default for SupervisorOptions {
    fn default() -> Self {
        Self::new(Arc::new(TokioClock::new()), Limits::default())
    }
}

impl SupervisorOptions {
    /// Options with this clock and these limits, the system wall clock and
    /// the git runner of the deps.
    pub fn new(clock: Arc<dyn Clock>, limits: Limits) -> Self {
        Self {
            clock,
            limits,
            wall: Arc::new(SystemClock),
            workspace: None,
        }
    }

    /// The same options with this wall clock.
    #[must_use]
    pub fn with_wall_clock(mut self, wall: Arc<dyn WallClock>) -> Self {
        self.wall = wall;
        self
    }

    /// The same options with this worktree step.
    #[must_use]
    pub fn with_workspace(mut self, workspace: Arc<dyn Workspace>) -> Self {
        self.workspace = Some(workspace);
        self
    }
}

/// Starts the supervisor manager with the default options.
pub fn spawn_supervisor(
    rx: mpsc::UnboundedReceiver<SupervisorCommand>,
    deps: SupervisorDeps,
) -> JoinHandle<()> {
    spawn_supervisor_with(rx, deps, SupervisorOptions::default())
}

/// Starts the supervisor manager.
pub fn spawn_supervisor_with(
    rx: mpsc::UnboundedReceiver<SupervisorCommand>,
    deps: SupervisorDeps,
    options: SupervisorOptions,
) -> JoinHandle<()> {
    tokio::spawn(manager_with(deps, options).run(rx, None))
}

/// #431, issue #563: [`spawn_supervisor_with`], and the manager reads the
/// events of the bus (`BusServer::send_events_to`). It writes one log line
/// for each `BusEvent::PeerRefused` and changes no member state. Issue #566:
/// a refusal after the seal of the class `InTree` or `Unknown` also gives
/// one member warning for each bus token, through the actor of the member
/// (`docs/design-agent-identity.md`, section 7.5).
pub fn spawn_supervisor_with_bus_events(
    rx: mpsc::UnboundedReceiver<SupervisorCommand>,
    deps: SupervisorDeps,
    options: SupervisorOptions,
    bus_events: mpsc::Receiver<BusEvent>,
) -> JoinHandle<()> {
    tokio::spawn(manager_with(deps, options).run(rx, Some(bus_events)))
}

/// The manager of [`spawn_supervisor_with`], before its task starts. The
/// context that each actor gets holds the options.
fn manager_with(deps: SupervisorDeps, options: SupervisorOptions) -> Manager {
    let ctx = ActorContext {
        store: deps.store,
        hub: deps.hub,
        providers: deps.providers,
        bus: deps.bus,
        spawner: deps.spawner,
        events: deps.events,
        scratch_root: deps.scratch_root,
        clock: options.clock,
        limits: options.limits,
        wall: options.wall,
        workspace: options.workspace.unwrap_or(deps.git as Arc<dyn Workspace>),
        workspace_locks: WorkspaceLocks::default(),
    };
    Manager {
        ctx,
        token: deps.core_token,
        actors: HashMap::new(),
        tasks: JoinSet::new(),
        owners: HashMap::new(),
        crashed: HashMap::new(),
        stopping: HashMap::new(),
        pending_starts: HashSet::new(),
        early_retries: HashSet::new(),
        cleanups: Vec::new(),
        forwarding: HashMap::new(),
        scan_due: None,
        scan_failures: 0,
        models: ModelLists::default(),
        forgets: Vec::new(),
        member_tasks: HashMap::new(),
    }
}

/// What a scan of the rooms finds.
#[derive(Default)]
struct Scan {
    /// The active agents of each room in `running` or `paused`.
    agents: Vec<MemberId>,
    /// The removed agents that have an open session row.
    removed: Vec<MemberId>,
}

/// What a task of the manager returns.
enum TaskEnd {
    Actor(MemberId, ActorExit),
    Cleanup(MemberId),
    /// A model task of `models.rs` (`docs/design-m2.md`, section 6.6).
    Models(ModelsDone),
    /// The session row of a removed member with no actor ended.
    SessionEnded(MemberId),
    /// M3: a command waited for room in the inbox of an actor.
    Forwarded,
    /// M3: a task of `sessions.rs` sent its reply.
    Sessions,
    /// M3: the member of a request (`AnswerApproval`).
    ApprovalFound {
        member: MemberId,
        approval: ApprovalId,
        answer: ApprovalAnswer,
        reply: Reply<()>,
    },
    /// M4: the task of a `release_key_route` call answered its caller.
    Released,
}

/// The owner of a task of the `JoinSet`.
enum Owner {
    Actor(MemberId),
    Cleanup(MemberId),
    Models(ProviderId),
    EndSession(MemberId),
    /// M3: the tasks of section 6.1.
    Forward(MemberId),
    Sessions(ProviderId),
    Approval(ApprovalId),
    /// M4: the answers of a `release_key_route` call.
    Release(ProviderId),
}

impl Owner {
    /// The member of a task that `forget_room` waits for (`docs/design-m4.md`,
    /// section 8.3).
    fn member(&self) -> Option<&MemberId> {
        match self {
            Self::Actor(member)
            | Self::Cleanup(member)
            | Self::EndSession(member)
            | Self::Forward(member) => Some(member),
            Self::Models(_) | Self::Sessions(_) | Self::Approval(_) | Self::Release(_) => None,
        }
    }
}

/// A `forget_room` call that waits for the end of each task of its members
/// (`docs/design-m4.md`, section 8.3).
struct ForgetWaiter {
    room: RoomId,
    members: HashSet<MemberId>,
    reply: Reply<()>,
    /// `Limits::shutdown` after the call, on the clock of the supervisor.
    deadline: Duration,
    /// The tasks that were left at the deadline are aborted.
    aborted: bool,
}

/// A member whose actor stopped by a panic.
#[derive(Default)]
struct Crashed {
    cleanup_done: bool,
    restart_requested: bool,
}

struct Manager {
    ctx: ActorContext,
    token: CoreToken,
    actors: HashMap<MemberId, (MemberLink, tokio::task::Id)>,
    tasks: JoinSet<TaskEnd>,
    owners: HashMap<tokio::task::Id, Owner>,
    crashed: HashMap<MemberId, Crashed>,
    /// The members whose actor got `Stop`, with `end_session` (a stop that
    /// ends the session wins). The manager forgets a member at the end of
    /// its actor.
    stopping: HashMap<MemberId, bool>,
    /// A `MemberAdded` that came while the actor of the member still
    /// stopped: the new actor starts when the old one ended.
    pending_starts: HashSet<MemberId>,
    /// A Retry for a member whose actor task ended, before the manager saw
    /// the end. The end decides what it does.
    early_retries: HashSet<MemberId>,
    /// The tasks that the shutdown aborts and does not wait for: the
    /// cleanups of a panic, the ends of a session row, the model tasks.
    cleanups: Vec<AbortHandle>,
    /// The members with a forward task (their inbox was full), and the
    /// commands that came after it. They go to the actor in their order
    /// (review of PR #289, P3-4).
    forwarding: HashMap<MemberId, VecDeque<MemberCommand>>,
    /// The time of the next try of the startup scan.
    scan_due: Option<Duration>,
    scan_failures: u32,
    /// The model lists (`models.rs`, issue #223).
    models: ModelLists,
    /// M4: the `forget_room` calls that wait (`docs/design-m4.md`, section
    /// 8.3).
    forgets: Vec<ForgetWaiter>,
    /// M4: the abort handle of each task of a member (owner `Actor`,
    /// `Cleanup`, `EndSession` or `Forward`), for the abort of
    /// `forget_room`.
    member_tasks: HashMap<tokio::task::Id, AbortHandle>,
}

/// #431, issue #566: the classes of a refusal that give a member warning.
fn peer_warning_class(owner: crate::bus_mcp::RefusedOwner) -> bool {
    use crate::bus_mcp::RefusedOwner;
    match owner {
        RefusedOwner::InTree | RefusedOwner::Unknown => true,
        RefusedOwner::Other => false,
    }
}

/// The next event of the bus. With no receiver it never ends.
async fn next_bus_event(events: &mut Option<mpsc::Receiver<BusEvent>>) -> Option<BusEvent> {
    match events {
        Some(events) => events.recv().await,
        None => std::future::pending().await,
    }
}

/// #431, issue #563: one log line for each refusal of the peer check. It
/// names the member and the class, never a token or a process. It changes
/// no state of the member (issue #566 adds the warning).
fn on_bus_event(event: &BusEvent) {
    match event {
        BusEvent::PeerRefused {
            member,
            reason,
            owner,
            before_seal,
        } => tracing::info!(
            member = %member,
            reason = reason.as_str(),
            owner = owner.as_str(),
            before_seal,
            "{PEER_REFUSED_LOG}"
        ),
    }
}

impl Manager {
    async fn run(
        mut self,
        mut rx: mpsc::UnboundedReceiver<SupervisorCommand>,
        mut bus_events: Option<mpsc::Receiver<BusEvent>>,
    ) {
        tracing::info!("the supervisor starts");
        // `docs/design-m3.md`, section 7.3: no process of an earlier core
        // lives, so no request of it is open.
        super::actor::approval::close_stale(&self.ctx.store, &*self.ctx.events).await;
        self.scan().await;
        loop {
            let scan = match self.scan_due {
                Some(deadline) => self.ctx.clock.sleep_until(deadline),
                None => Box::pin(std::future::pending()),
            };
            let forget = match self.forget_deadline() {
                Some(deadline) => self.ctx.clock.sleep_until(deadline),
                None => Box::pin(std::future::pending()),
            };
            tokio::select! {
                command = rx.recv() => match command {
                    None => {
                        self.shutdown().await;
                        break;
                    }
                    Some(SupervisorCommand::MemberAdded(member)) => self.start_actor(member),
                    Some(SupervisorCommand::Wake(member)) => self.wake(&member),
                    Some(SupervisorCommand::Retry { member, reply }) => {
                        let _ = reply.send(self.retry(member));
                    }
                    Some(SupervisorCommand::Shutdown { reply }) => {
                        self.shutdown().await;
                        let _ = reply.send(());
                        break;
                    }
                    Some(SupervisorCommand::StopMember { member, end_session }) => {
                        self.stop_member(&member, end_session);
                    }
                    Some(SupervisorCommand::ListModels { provider, refresh, reply }) => {
                        self.list_models(provider, refresh, reply);
                    }
                    // M4 (`docs/design-m4.md`, sections 6.3, 7.4 and 8.3).
                    Some(SupervisorCommand::Urgent(member)) => {
                        self.send_to_actor(member, MemberCommand::Urgent);
                    }
                    Some(SupervisorCommand::ForgetRoom { room, members, reply }) => {
                        self.forget_room(room, members, reply);
                    }
                    Some(SupervisorCommand::ReleaseKeyRoute { provider, reply }) => {
                        self.release_key_route(provider, reply);
                    }
                    // M5 (`docs/design-m5.md`, section 10.2).
                    Some(SupervisorCommand::MemberReplaced(member)) => {
                        self.member_replaced(member);
                    }
                    Some(command) => self.on_m3_command(command),
                },
                Some(joined) = self.tasks.join_next_with_id(), if !self.tasks.is_empty() => {
                    self.on_task_end(joined);
                }
                () = scan => self.scan().await,
                () = forget => self.on_forget_deadline(),
                event = next_bus_event(&mut bus_events) => match event {
                    Some(event) => {
                        on_bus_event(&event);
                        self.warn_member(&event);
                    }
                    // The bus dropped its sender: no more events.
                    None => bus_events = None,
                },
            }
        }
        tracing::info!("the supervisor stopped");
    }

    /// #431, issue #566 (`docs/design-agent-identity.md`, section 7.5): a
    /// refusal after the seal with the class `InTree` or `Unknown` goes to
    /// the actor of the member, which shows one member warning for each bus
    /// token. A refusal before the seal gives none (the start check of the
    /// driver reports it), and the class `Other` gives only the log line
    /// (issue 8b). `send_to_actor` never waits: a full inbox goes to a
    /// forward task. A member with no actor gets nothing.
    fn warn_member(&mut self, event: &BusEvent) {
        let BusEvent::PeerRefused {
            member,
            owner,
            before_seal,
            ..
        } = event;
        if *before_seal || !peer_warning_class(*owner) {
            return;
        }
        self.send_to_actor(member.clone(), MemberCommand::PeerRefused(*owner));
    }

    /// Starts one actor for each active agent of each room in `running` or
    /// `paused` (`docs/design-m2.md`, section 6.1, decision 10). The agents
    /// of a paused room start and stay `idle` or `held`. It also ends the
    /// open session row of each removed agent: a shutdown can stop that end
    /// before it was written (review of PR #247).
    async fn scan(&mut self) {
        self.scan_due = None;
        match self.scan_rooms().await {
            Ok(Scan { agents, removed }) => {
                self.scan_failures = 0;
                for member in removed {
                    tracing::info!(member = %member, "a removed agent has an open session row; it ends");
                    self.start_end_session(member);
                }
                for member in agents {
                    self.start_actor(member);
                }
            }
            Err(error) => {
                self.scan_failures = self.scan_failures.saturating_add(1);
                let delay = backoff_delay(self.scan_failures);
                tracing::warn!(%error, "cannot read the rooms; the supervisor reads them again later");
                self.scan_due = Some(self.ctx.clock.now() + delay);
            }
        }
    }

    async fn scan_rooms(&self) -> Result<Scan, StoreError> {
        let mut scan = Scan::default();
        let sessions = self.ctx.store.supervisor();
        for room in self.ctx.store.rooms().await? {
            let open = matches!(room.state, RoomState::Running | RoomState::Paused);
            for member in self.ctx.store.members(&room.id).await? {
                if member.kind != MemberKind::Agent {
                    continue;
                }
                if member.removed_at.is_some() {
                    if sessions.open_session_of(&member.id).await?.is_some() {
                        scan.removed.push(member.id);
                    }
                } else if open {
                    scan.agents.push(member.id);
                }
            }
        }
        Ok(scan)
    }

    fn start_actor(&mut self, member: MemberId) {
        // M4 (`docs/design-m4.md`, section 8.3): no new actor on rows that
        // go.
        if self.forgetting(&member) {
            tracing::debug!(member = %member, "the room of the member goes; no actor starts");
            return;
        }
        if self.actors.contains_key(&member) {
            if self.stopping.contains_key(&member) {
                // Review of PR #239: a Reopen while the actor of the Close
                // still stops. Start the new actor when the old one ended.
                tracing::debug!(member = %member, "the actor still stops; the start waits for its end");
                self.pending_starts.insert(member);
            }
            return;
        }
        if let Some(crashed) = self.crashed.get_mut(&member) {
            // The cleanup must end first. The start runs after it (review
            // of PR #247: a Reopen during the cleanup of a panic).
            if !crashed.cleanup_done {
                crashed.restart_requested = true;
                return;
            }
            self.crashed.remove(&member);
        }
        let (link, inbox, signals) = MemberLink::new(MEMBER_INBOX_CAPACITY);
        let future = run_actor(
            member.clone(),
            self.ctx.clone(),
            inbox,
            signals,
            self.token.clone(),
        );
        let id_of_task = member.clone();
        let handle = self.tasks.spawn(async move {
            let exit = future.await;
            TaskEnd::Actor(id_of_task, exit)
        });
        let task = handle.id();
        self.owners.insert(task, Owner::Actor(member.clone()));
        self.member_tasks.insert(task, handle);
        self.actors.insert(member, (link, task));
    }

    fn wake(&mut self, member: &MemberId) {
        match self.actors.get(member) {
            Some((link, _)) => {
                if !link.wake() {
                    tracing::debug!(member = %member, "a wake for a stopped actor is dropped");
                }
            }
            None => {
                tracing::debug!(member = %member, "a wake for a member with no actor is dropped")
            }
        }
    }

    /// Sends `Stop` to the actor of the member (`docs/design-m2.md`, section
    /// 6.3). The actor ends when its stop is complete, and `on_task_end`
    /// forgets it. A pending start is dropped: the stop is the newer wish.
    /// With no actor, `end_session` still ends the open session row (a
    /// removed member of a closed room; review of PR #239, P2).
    fn stop_member(&mut self, member: &MemberId, end_session: bool) {
        self.pending_starts.remove(member);
        if let Some((link, _)) = self.actors.get(member) {
            let ends = self.stopping.entry(member.clone()).or_insert(false);
            *ends = *ends || end_session;
            if !link.stop(end_session) {
                // The task ended; `on_task_end` sees the stop.
                tracing::debug!(member = %member, "a stop for an actor that ended");
            }
            return;
        }
        if let Some(crashed) = self.crashed.get_mut(member) {
            // No new actor after the cleanup of a panic.
            crashed.restart_requested = false;
        }
        if end_session && !self.forgetting(member) {
            self.start_end_session(member.clone());
        } else {
            tracing::debug!(member = %member, "a stop for a member with no actor; nothing to do");
        }
    }

    /// M5 (`docs/design-m5.md`, section 10.2, step 3): a replace of the
    /// moderator, in this order, with no wait in the loop:
    ///
    /// 1. Revoke the bus token of the member. It is the only revoke of a
    ///    replace.
    /// 2. An actor of the member runs, or stops already: send it a stop with
    ///    `end_session: false` (when it does not stop already), and record
    ///    one pending start. No task ends a session row: `end_session_of`
    ///    would run at the same time as the new actor, and could revoke the
    ///    new token or end the new session row.
    /// 3. `on_task_end` runs the pending start one time, when the old actor
    ///    task ended. The new actor ends the old session row (the start fact
    ///    of `actor/`).
    /// 4. No actor of the member runs: start one at once.
    ///
    /// A second call while the old actor stops keeps the one pending start.
    /// A second call after the new actor started is a full replace of that
    /// actor. So the actor that starts after the last call reads the row of
    /// the last replace.
    fn member_replaced(&mut self, member: MemberId) {
        // M4 (section 8.3): no new actor on rows that go.
        if self.forgetting(&member) {
            tracing::debug!(member = %member, "the room of the member goes; no replace");
            return;
        }
        tracing::info!(member = %member, "the supervisor replaces the session of a member");
        self.ctx.bus.revoke(&member);
        if let Some((link, _)) = self.actors.get(&member) {
            if !self.stopping.contains_key(&member) {
                self.stopping.insert(member.clone(), false);
                if !link.stop(false) {
                    // The task ended; `on_task_end` runs the pending start.
                    tracing::debug!(member = %member, "a replace for an actor that ended");
                }
            }
            self.pending_starts.insert(member);
            return;
        }
        // A crashed actor: `start_actor` waits for its cleanup.
        self.start_actor(member);
    }

    /// Ends the open session row of a member with no actor, and revokes its
    /// bus token. Tries again after a backoff delay until it succeeds. The
    /// task runs in the `JoinSet` with a core token.
    fn start_end_session(&mut self, member: MemberId) {
        let ctx = self.ctx.clone();
        let token = self.token.clone();
        let id_of_task = member.clone();
        let handle = self.tasks.spawn(async move {
            let _token = token;
            end_session_of(&ctx, &id_of_task).await;
            TaskEnd::SessionEnded(id_of_task)
        });
        self.owners.insert(handle.id(), Owner::EndSession(member));
        self.member_tasks.insert(handle.id(), handle.clone());
        self.cleanups.retain(|cleanup| !cleanup.is_finished());
        self.cleanups.push(handle);
    }

    /// Gives a `ListModels` to `models.rs`, and runs the task that it
    /// returns in the `JoinSet`, with a core token.
    fn list_models(
        &mut self,
        provider: ProviderId,
        refresh: bool,
        reply: super::models::ModelsReply,
    ) {
        let Some(task) = self
            .models
            .request(&self.ctx, provider.clone(), refresh, reply)
        else {
            return;
        };
        let token = self.token.clone();
        let handle = self.tasks.spawn(async move {
            let _token = token;
            TaskEnd::Models(task.await)
        });
        self.owners.insert(handle.id(), Owner::Models(provider));
        // The shutdown aborts a running model task at once: the drop of its
        // driver stops the CLI process (review of PR #232, P3-3; PR #246).
        self.cleanups.retain(|cleanup| !cleanup.is_finished());
        self.cleanups.push(handle);
    }

    /// The M3 commands (`docs/design-m3.md`, section 6.1).
    fn on_m3_command(&mut self, command: SupervisorCommand) {
        match command {
            SupervisorCommand::AnswerApproval {
                approval,
                answer,
                reply,
            } => self.find_approval(approval, answer, reply),
            SupervisorCommand::RulesChanged(member) => {
                self.send_to_actor(member, MemberCommand::RulesChanged);
            }
            SupervisorCommand::MemberEdited(member) => {
                self.send_to_actor(member, MemberCommand::Edited);
            }
            SupervisorCommand::Context {
                member,
                request,
                trigger,
                reply,
            } => self.send_to_actor(
                member,
                MemberCommand::Context {
                    request,
                    trigger,
                    reply,
                },
            ),
            SupervisorCommand::StopTurn { member, by, reply } => {
                self.send_to_actor(member, MemberCommand::StopTurn { by, reply });
            }
            SupervisorCommand::StartFresh { member, reply } => {
                self.send_to_actor(member, MemberCommand::StartFresh { reply });
            }
            SupervisorCommand::SendOpenPart { member, reply } => {
                self.send_to_actor(member, MemberCommand::SendOpenPart { reply });
            }
            SupervisorCommand::ListSessions {
                provider,
                cwd,
                reply,
            } => {
                let task = sessions::list(&self.ctx, provider.clone(), cwd, reply);
                self.run_sessions_task(provider, task);
            }
            SupervisorCommand::DescribeSession {
                provider,
                id,
                reply,
            } => {
                let task = sessions::describe(&self.ctx, provider.clone(), id, reply);
                self.run_sessions_task(provider, task);
            }
            SupervisorCommand::MemberAdded(_)
            | SupervisorCommand::Wake(_)
            | SupervisorCommand::Retry { .. }
            | SupervisorCommand::Shutdown { .. }
            | SupervisorCommand::StopMember { .. }
            | SupervisorCommand::ListModels { .. }
            | SupervisorCommand::Urgent(_)
            | SupervisorCommand::ForgetRoom { .. }
            | SupervisorCommand::ReleaseKeyRoute { .. }
            | SupervisorCommand::MemberReplaced(_) => {
                tracing::error!("an M1, M2, M4 or M5 command in the M3 branch is ignored");
            }
        }
    }

    /// Puts an M3 command in the inbox of the actor of `member`. Never
    /// waits: a full inbox gives a task that waits for room. The commands
    /// to one member keep their order: while a forward task runs, a later
    /// command waits behind it. With no actor, a command with a reply gets
    /// `UnknownMember`, and an answer to a request gets `NotAnswerable`
    /// (`refuse`).
    fn send_to_actor(&mut self, member: MemberId, command: MemberCommand) {
        if let Some(queue) = self.forwarding.get_mut(&member) {
            queue.push_back(command);
            return;
        }
        let Some((link, _)) = self.actors.get(&member) else {
            refuse(command, SupervisorError::UnknownMember(member));
            return;
        };
        match link.try_send(command) {
            Ok(()) => {}
            Err(TrySendError::Closed(command)) => {
                refuse(command, SupervisorError::UnknownMember(member));
            }
            Err(TrySendError::Full(command)) => {
                self.forwarding.insert(member.clone(), VecDeque::new());
                self.spawn_forward(member, command);
            }
        }
    }

    /// A task that waits for room in the inbox of `member`. With no actor,
    /// the command and each command behind it get `UnknownMember`, and an
    /// answer to a request gets `NotAnswerable` (`refuse`).
    fn spawn_forward(&mut self, member: MemberId, command: MemberCommand) {
        let Some((link, _)) = self.actors.get(&member) else {
            refuse(command, SupervisorError::UnknownMember(member.clone()));
            for command in self.forwarding.remove(&member).unwrap_or_default() {
                refuse(command, SupervisorError::UnknownMember(member.clone()));
            }
            return;
        };
        let inbox = link.inbox();
        let token = self.token.clone();
        let handle = self.tasks.spawn(async move {
            let _token = token;
            // A closed inbox drops the command: its reply gives `Stopped`
            // to the caller. #593: an answer to a request gets
            // `NotAnswerable`, as in `refuse`.
            if let Err(mpsc::error::SendError(MemberCommand::Answer { reply, .. })) =
                inbox.send(command).await
            {
                let _ = reply.send(Err(SupervisorError::NotAnswerable));
            }
            TaskEnd::Forwarded
        });
        self.owners.insert(handle.id(), Owner::Forward(member));
        self.member_tasks.insert(handle.id(), handle.clone());
        self.cleanups.retain(|cleanup| !cleanup.is_finished());
        self.cleanups.push(handle);
    }

    /// The forward task of `member` ended: the next command that waits goes
    /// next, in its order.
    fn forward_next(&mut self, member: MemberId) {
        let next = match self.forwarding.get_mut(&member) {
            Some(queue) => queue.pop_front(),
            None => return,
        };
        match next {
            Some(command) => self.spawn_forward(member, command),
            None => {
                self.forwarding.remove(&member);
            }
        }
    }

    /// `AnswerApproval`: a task reads the row to find the member. Its end
    /// sends `Answer` to the actor.
    fn find_approval(&mut self, approval: ApprovalId, answer: ApprovalAnswer, reply: Reply<()>) {
        let store = self.ctx.store.clone();
        let token = self.token.clone();
        let id = approval.clone();
        let handle = self.tasks.spawn(async move {
            let _token = token;
            match store.approval(&id).await {
                Ok(Some(row)) => TaskEnd::ApprovalFound {
                    member: row.member_id,
                    approval: id,
                    answer,
                    reply,
                },
                Ok(None) | Err(StoreError::NotFound(_)) => {
                    let _ = reply.send(Err(SupervisorError::NotAnswerable));
                    TaskEnd::Forwarded
                }
                Err(error) => {
                    let error = match error {
                        StoreError::NotImplemented => SupervisorError::NotImplemented,
                        other => SupervisorError::Provider(other.to_string()),
                    };
                    let _ = reply.send(Err(error));
                    TaskEnd::Forwarded
                }
            }
        });
        self.owners.insert(handle.id(), Owner::Approval(approval));
        self.cleanups.retain(|cleanup| !cleanup.is_finished());
        self.cleanups.push(handle);
    }

    /// Runs a task of `sessions.rs` in the `JoinSet`, with a core token. The
    /// shutdown aborts it at once, as a model task.
    fn run_sessions_task(&mut self, provider: ProviderId, task: SessionTask) {
        let token = self.token.clone();
        let handle = self.tasks.spawn(async move {
            let _token = token;
            task.await;
            TaskEnd::Sessions
        });
        self.owners.insert(handle.id(), Owner::Sessions(provider));
        self.cleanups.retain(|cleanup| !cleanup.is_finished());
        self.cleanups.push(handle);
    }

    fn retry(&mut self, member: MemberId) -> Result<(), SupervisorError> {
        // M4 (section 8.3): the room of the member goes.
        if self.forgetting(&member) {
            return Err(SupervisorError::UnknownMember(member));
        }
        if let Some((link, _)) = self.actors.get(&member) {
            if !link.retry() {
                // The task ended, and its end is not handled yet. After a
                // panic the Retry starts a new actor after the cleanup.
                self.early_retries.insert(member);
            }
            return Ok(());
        }
        match self.crashed.get_mut(&member) {
            Some(crashed) if crashed.cleanup_done => {
                tracing::info!(member = %member, "Retry starts a new actor after a panic");
                self.start_actor(member);
                Ok(())
            }
            Some(crashed) => {
                crashed.restart_requested = true;
                Ok(())
            }
            None => Err(SupervisorError::UnknownMember(member)),
        }
    }

    fn on_task_end(&mut self, joined: Result<(tokio::task::Id, TaskEnd), JoinError>) {
        let (task, end) = match joined {
            Ok((task, end)) => (task, Ok(end)),
            Err(error) => (error.id(), Err(error)),
        };
        let owner = self.owners.remove(&task);
        self.member_tasks.remove(&task);
        self.on_owned_task_end(task, owner, end);
        // M4 (`docs/design-m4.md`, section 8.3).
        self.answer_forgets();
    }

    fn on_owned_task_end(
        &mut self,
        task: tokio::task::Id,
        owner: Option<Owner>,
        end: Result<TaskEnd, JoinError>,
    ) {
        match (owner, end) {
            (_, Ok(TaskEnd::Actor(member, exit))) if self.forgetting(&member) => {
                // M4 (section 8.3): the rows of the member go. No end of a
                // session row and no pending start.
                self.forget_actor(&member, task);
                self.early_retries.remove(&member);
                self.stopping.remove(&member);
                self.pending_starts.remove(&member);
                tracing::debug!(member = %member, ?exit, "an actor of a deleted room ended");
            }
            (_, Ok(TaskEnd::Actor(member, exit))) => {
                self.forget_actor(&member, task);
                self.early_retries.remove(&member);
                tracing::debug!(member = %member, ?exit, "an actor task ended");
                // A stop with `end_session` ends the session row here, also
                // when the actor ended it: the actor can end with the
                // `StopDone` of an earlier stop with no `end_session` and
                // not read the later one (review of PR #247: a Remove during
                // the stop of a Close). `end_session_of` is idempotent.
                if self.stopping.remove(&member) == Some(true) {
                    self.start_end_session(member.clone());
                }
                if self.pending_starts.remove(&member) {
                    tracing::info!(member = %member, "the old actor ended; the pending start runs");
                    self.start_actor(member);
                }
            }
            (_, Ok(TaskEnd::Cleanup(member))) => self.cleanup_ended(member),
            (_, Ok(TaskEnd::Models(done))) => self.models.on_task_end(done),
            (_, Ok(TaskEnd::SessionEnded(member))) => {
                tracing::debug!(member = %member, "the session row of a stopped member ended");
            }
            (Some(Owner::Forward(member)), Ok(TaskEnd::Forwarded)) => self.forward_next(member),
            (_, Ok(TaskEnd::Forwarded | TaskEnd::Sessions | TaskEnd::Released)) => {}
            (
                _,
                Ok(TaskEnd::ApprovalFound {
                    member,
                    approval,
                    answer,
                    reply,
                }),
            ) => self.send_to_actor(
                member,
                MemberCommand::Answer {
                    approval,
                    answer,
                    reply,
                },
            ),
            (Some(Owner::Forward(member)), Err(error)) => {
                tracing::warn!(member = %member, panic = error.is_panic(), "a command to an actor was dropped");
                self.forward_next(member);
            }
            (Some(Owner::Sessions(provider)), Err(error)) => {
                tracing::warn!(provider = %provider, panic = error.is_panic(), "a session task stopped with no result");
            }
            (Some(Owner::Approval(approval)), Err(error)) => {
                tracing::warn!(approval = %approval, panic = error.is_panic(), "the read of a request stopped");
            }
            (Some(Owner::Release(provider)), Err(error)) => {
                tracing::warn!(provider = %provider, panic = error.is_panic(), "the wait for the release of a key route stopped");
            }
            (Some(Owner::Actor(member)), Err(error)) if self.forgetting(&member) => {
                // M4 (section 8.3): an actor of a deleted room that was
                // aborted, or that stopped by a panic. Its rows go, so no
                // cleanup runs and no new actor starts.
                self.forget_actor(&member, task);
                // The unwind or the abort dropped the driver, but not the
                // bus token (issue #347).
                self.ctx.bus.revoke(&member);
                self.stopping.remove(&member);
                self.early_retries.remove(&member);
                self.pending_starts.remove(&member);
                tracing::info!(
                    member = %member,
                    panic = error.is_panic(),
                    "an actor of a deleted room ended with no Shutdown; its rows go"
                );
            }
            (Some(Owner::EndSession(member)), Err(error)) => {
                tracing::error!(
                    member = %member,
                    panic = error.is_panic(),
                    "the end of a session row stopped; the row stays open"
                );
            }
            (Some(Owner::Models(provider)), Err(error)) => {
                tracing::warn!(
                    provider = %provider,
                    panic = error.is_panic(),
                    "a model task stopped with no result"
                );
                self.models.on_task_failed(&provider);
            }
            (Some(Owner::Actor(member)), Err(error)) => {
                self.forget_actor(&member, task);
                tracing::error!(
                    member = %member,
                    panic = error.is_panic(),
                    "the actor of a member stopped with no Shutdown; its inputs go back"
                );
                if self.stopping.remove(&member) == Some(true) {
                    self.start_end_session(member.clone());
                }
                // A start that waited for the end of the stop runs after the
                // cleanup, as a Retry does.
                let restart_requested =
                    self.early_retries.remove(&member) | self.pending_starts.remove(&member);
                self.crashed.insert(
                    member.clone(),
                    Crashed {
                        cleanup_done: false,
                        restart_requested,
                    },
                );
                self.start_cleanup(member);
            }
            (Some(Owner::Cleanup(member)), Err(error)) => {
                // The inputs of the member can still be `in_turn`: no new
                // actor starts for it. The next startup recovers them.
                tracing::error!(
                    member = %member,
                    panic = error.is_panic(),
                    "a cleanup task stopped; the member stays stopped until the next startup"
                );
            }
            (None, Err(error)) => {
                tracing::error!(panic = error.is_panic(), "a task with no owner stopped");
            }
        }
    }

    fn forget_actor(&mut self, member: &MemberId, task: tokio::task::Id) {
        if self
            .actors
            .get(member)
            .is_some_and(|(_, current)| *current == task)
        {
            self.actors.remove(member);
        }
    }

    fn start_cleanup(&mut self, member: MemberId) {
        let ctx = self.ctx.clone();
        let token = self.token.clone();
        let id_of_task = member.clone();
        let handle = self.tasks.spawn(async move {
            let _token = token;
            cleanup(&ctx, &id_of_task).await;
            TaskEnd::Cleanup(id_of_task)
        });
        self.owners.insert(handle.id(), Owner::Cleanup(member));
        self.member_tasks.insert(handle.id(), handle.clone());
        self.cleanups.retain(|cleanup| !cleanup.is_finished());
        self.cleanups.push(handle);
    }

    fn cleanup_ended(&mut self, member: MemberId) {
        let restart = match self.crashed.get_mut(&member) {
            Some(crashed) => {
                crashed.cleanup_done = true;
                crashed.restart_requested
            }
            None => false,
        };
        if restart && !self.forgetting(&member) {
            self.start_actor(member);
        }
    }

    // ---- M4 (`docs/design-m4.md`, sections 6.3 and 8.3) ----

    /// `true` while a `forget_room` call waits for the tasks of `member`.
    fn forgetting(&self, member: &MemberId) -> bool {
        self.forgets
            .iter()
            .any(|waiter| waiter.members.contains(member))
    }

    /// Delete room, step 1 (section 8.3). It does not wait: the waiter is
    /// answered from `on_task_end`, or after the aborts of its deadline.
    fn forget_room(&mut self, room: RoomId, members: Vec<MemberId>, reply: Reply<()>) {
        let members: HashSet<MemberId> = members.into_iter().collect();
        tracing::info!(room = %room, members = members.len(), "the supervisor forgets the members of a room that goes");
        for member in &members {
            // No new actor on rows that go.
            self.pending_starts.remove(member);
            self.early_retries.remove(member);
            if let Some(crashed) = self.crashed.get_mut(member) {
                crashed.restart_requested = false;
            }
            // The commands that wait behind a forward task reach no actor.
            if let Some(queue) = self.forwarding.get_mut(member) {
                for command in queue.drain(..) {
                    refuse(command, SupervisorError::UnknownMember(member.clone()));
                }
            }
        }
        let deadline = self.ctx.clock.now() + self.ctx.limits.shutdown;
        self.forgets.push(ForgetWaiter {
            room,
            members: members.clone(),
            reply,
            deadline,
            aborted: false,
        });
        for member in members {
            if self.actors.contains_key(&member) {
                // The task end answers the waiter, not this reply.
                let (shutdown, _answer) = oneshot::channel();
                self.send_to_actor(member, MemberCommand::Shutdown { reply: shutdown });
            }
        }
        self.answer_forgets();
    }

    /// Answers each `forget_room` waiter whose members have no task left.
    fn answer_forgets(&mut self) {
        let mut index = 0;
        while index < self.forgets.len() {
            let members = &self.forgets[index].members;
            let busy = self
                .owners
                .values()
                .filter_map(Owner::member)
                .any(|member| members.contains(member));
            if busy {
                index += 1;
                continue;
            }
            let waiter = self.forgets.remove(index);
            for member in &waiter.members {
                self.crashed.remove(member);
                self.stopping.remove(member);
            }
            tracing::info!(room = %waiter.room, aborted = waiter.aborted, "no task of the room is left");
            let _ = waiter.reply.send(Ok(()));
        }
    }

    /// The earliest deadline of a `forget_room` waiter that did not abort.
    fn forget_deadline(&self) -> Option<Duration> {
        self.forgets
            .iter()
            .filter(|waiter| !waiter.aborted)
            .map(|waiter| waiter.deadline)
            .min()
    }

    /// At `Limits::shutdown` after a `forget_room` call: aborts each task of
    /// its members that is left. The drop of a driver stops its CLI process
    /// through `process/`. The waiter is answered when the aborted tasks
    /// ended (`on_task_end`).
    fn on_forget_deadline(&mut self) {
        let now = self.ctx.clock.now();
        for waiter in &mut self.forgets {
            if waiter.aborted || waiter.deadline > now {
                continue;
            }
            waiter.aborted = true;
            for (task, owner) in &self.owners {
                if let Some(member) = owner.member()
                    && waiter.members.contains(member)
                {
                    tracing::warn!(member = %member, "a task of a room that goes did not end in the limit; it is aborted");
                    if let Some(handle) = self.member_tasks.get(task) {
                        handle.abort();
                    }
                }
            }
        }
    }

    /// Section 6.3: sends `ReleaseKeyRoute` to each actor. One task of the
    /// `JoinSet` waits for the answers, so the loop never waits.
    fn release_key_route(&mut self, provider: ProviderId, reply: Reply<()>) {
        let members: Vec<MemberId> = self.actors.keys().cloned().collect();
        tracing::info!(provider = %provider, actors = members.len(), "the API-key route of a provider ends");
        let mut answers = Vec::with_capacity(members.len());
        for member in members {
            let (answer, receiver) = oneshot::channel();
            self.send_to_actor(
                member.clone(),
                MemberCommand::ReleaseKeyRoute {
                    provider: provider.clone(),
                    reply: answer,
                },
            );
            answers.push((member, receiver));
        }
        let limit = self
            .ctx
            .clock
            .sleep_until(self.ctx.clock.now() + self.ctx.limits.start);
        let token = self.token.clone();
        let handle = self.tasks.spawn(async move {
            let _token = token;
            let _ = reply.send(wait_for_answers(answers, limit).await);
            TaskEnd::Released
        });
        self.owners.insert(handle.id(), Owner::Release(provider));
        self.cleanups.retain(|cleanup| !cleanup.is_finished());
        self.cleanups.push(handle);
    }

    /// Stops each actor in parallel with a limit, then waits until each task
    /// of the `JoinSet` has ended.
    async fn shutdown(&mut self) {
        tracing::info!(
            actors = self.actors.len(),
            "the supervisor stops its actors"
        );
        for cleanup in self.cleanups.drain(..) {
            // The next startup recovers what a cleanup did not do: the hub
            // resets the deliveries, and `scan` ends the open session row
            // of each removed agent.
            cleanup.abort();
        }
        let deadline = self.ctx.clock.now() + self.ctx.limits.shutdown;
        let mut answers: FuturesUnordered<_> = self
            .actors
            .drain()
            .map(|(member, (link, _))| async move {
                let answer: oneshot::Receiver<()> = link.shutdown().await;
                if answer.await.is_err() {
                    tracing::debug!(member = %member, "the actor stopped before its answer");
                }
            })
            .collect();
        let all_answered = async { while answers.next().await.is_some() {} };
        let limit = self.ctx.clock.sleep_until(deadline);
        tokio::select! {
            () = all_answered => {}
            () = limit => {
                tracing::warn!("an actor did not answer Shutdown in the limit; it is aborted");
                self.tasks.abort_all();
            }
        }
        drop(answers);
        let all_ended = async {
            while let Some(joined) = self.tasks.join_next().await {
                if let Err(error) = joined
                    && error.is_panic()
                {
                    tracing::error!("an actor stopped with a panic during the shutdown");
                }
            }
        };
        let limit = self.ctx.clock.sleep_until(deadline);
        tokio::select! {
            () = all_ended => {}
            () = limit => {
                tracing::warn!("an actor did not end in the limit; it is aborted");
                self.tasks.abort_all();
                while self.tasks.join_next().await.is_some() {}
            }
        }
        self.owners.clear();
    }
}

/// The answers of the actors to `ReleaseKeyRoute` (`docs/design-m4.md`,
/// section 6.3). A dropped reply is an answer: the actor ended, or the
/// command reached no actor. At `limit`: `Timeout` with the count of actors
/// that did not answer, and one log line for each of them.
async fn wait_for_answers(
    answers: Vec<(MemberId, oneshot::Receiver<()>)>,
    mut limit: super::actor::Sleep,
) -> Result<(), SupervisorError> {
    let mut left: HashSet<MemberId> = answers.iter().map(|(member, _)| member.clone()).collect();
    let mut pending: FuturesUnordered<_> = answers
        .into_iter()
        .map(|(member, answer)| async move {
            let _ = answer.await;
            member
        })
        .collect();
    loop {
        tokio::select! {
            next = pending.next() => match next {
                Some(member) => {
                    left.remove(&member);
                }
                None => return Ok(()),
            },
            () = limit.as_mut() => {
                for member in &left {
                    tracing::warn!(member = %member, "an agent did not confirm the release of the key route in time");
                }
                return Err(SupervisorError::Timeout(left.len()));
            }
        }
    }
}

/// Returns the `in_turn` inputs of a member whose actor stopped with no
/// `Shutdown`, with a counted attempt, and sets the member to `error`. Tries
/// again after a backoff delay until both succeed.
async fn cleanup(ctx: &ActorContext, member: &MemberId) {
    // The bus token of the stopped actor must not work (issue #72, notes of
    // PR #98). The unwind dropped the driver, but not the token.
    ctx.bus.revoke(member);
    let mut failures = 0u32;
    loop {
        match cleanup_once(ctx, member).await {
            Ok(()) => {
                tracing::info!(member = %member, "the inputs of a stopped actor went back");
                return;
            }
            Err(error) => {
                failures = failures.saturating_add(1);
                tracing::warn!(member = %member, %error, "the cleanup of a stopped actor failed");
                let delay = backoff_delay(failures);
                ctx.clock.sleep_until(ctx.clock.now() + delay).await;
            }
        }
    }
}

/// Ends the open session row of a removed member that has no actor
/// (`docs/design-m2.md`, section 6.3), and revokes its bus token. Tries
/// again after a backoff delay until it succeeds.
async fn end_session_of(ctx: &ActorContext, member: &MemberId) {
    ctx.bus.revoke(member);
    let store = ctx.store.supervisor();
    let mut failures = 0u32;
    loop {
        let result = match store.open_session_of(member).await {
            Ok(Some(row)) => match store.end_session(&row.id).await {
                // A row that is gone has no end to write.
                Ok(()) | Err(StoreError::NotFound(_)) => Ok(()),
                Err(error) => Err(error),
            },
            Ok(None) => Ok(()),
            Err(error) => Err(error),
        };
        match result {
            Ok(()) => {
                tracing::info!(member = %member, "the session row of a removed member ended");
                return;
            }
            Err(error) => {
                failures = failures.saturating_add(1);
                tracing::warn!(member = %member, %error, "cannot end the session row; the supervisor tries again");
                let delay = backoff_delay(failures);
                ctx.clock.sleep_until(ctx.clock.now() + delay).await;
            }
        }
    }
}

async fn cleanup_once(ctx: &ActorContext, member: &MemberId) -> Result<(), String> {
    let open = ctx
        .store
        .in_turn_deliveries(member)
        .await
        .map_err(|error| error.to_string())?;
    let mut seen = HashSet::new();
    let inputs: Vec<InputId> = open
        .into_iter()
        .filter_map(|(delivery, _)| delivery.input_id)
        .filter(|input| seen.insert(input.clone()))
        .collect();
    if !inputs.is_empty() {
        ctx.hub
            .finish_inputs(
                member.clone(),
                inputs,
                None,
                InputOutcome::Retry {
                    count_attempt: true,
                },
            )
            .await
            .map_err(|error| error.to_string())?;
    }
    // The status keeps the stored route, so that the next actor gives no
    // second `RouteChanged` (issue #347).
    let route = ctx
        .store
        .member(member)
        .await
        .map_err(|error| error.to_string())?
        .and_then(|row| row.status.route);
    let status = MemberStatus {
        state: MemberState::Error,
        error: Some(MemberError {
            kind: MemberErrorKind::Other,
            message: ACTOR_FAILED_TEXT.to_owned(),
        }),
        route,
        ..MemberStatus::new(MemberState::Error)
    };
    ctx.hub
        .set_member_status(member.clone(), status)
        .await
        .map_err(|error| error.to_string())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::supervisor::actor::ManualClock;
    use crate::supervisor::actor::tests::test_context;

    fn name(command: &MemberCommand) -> &'static str {
        match command {
            MemberCommand::Edited => "Edited",
            MemberCommand::RulesChanged => "RulesChanged",
            MemberCommand::StopTurn { .. } => "StopTurn",
            MemberCommand::StartFresh { .. } => "StartFresh",
            _ => "other",
        }
    }

    /// Review of PR #289, round 2, P3-C: when the inbox of an actor is full,
    /// the commands to that member reach it in their order.
    #[tokio::test]
    async fn the_commands_to_one_member_keep_their_order_when_the_inbox_is_full() {
        let dir = tempfile::tempdir().unwrap();
        let (ctx, _hub_rx, _provider, _fake) = test_context(&dir).await;
        let mut manager = Manager {
            ctx,
            token: CoreToken::detached(),
            actors: HashMap::new(),
            tasks: JoinSet::new(),
            owners: HashMap::new(),
            crashed: HashMap::new(),
            stopping: HashMap::new(),
            pending_starts: HashSet::new(),
            early_retries: HashSet::new(),
            cleanups: Vec::new(),
            forwarding: HashMap::new(),
            scan_due: None,
            scan_failures: 0,
            models: ModelLists::default(),
            forgets: Vec::new(),
            member_tasks: HashMap::new(),
        };
        let member = MemberId::from("member");
        // An actor that does not read: an inbox of capacity 1 and no task.
        let (link, mut inbox, _signals) = MemberLink::new(1);
        let actor = tokio::spawn(std::future::pending::<()>());
        manager.actors.insert(member.clone(), (link, actor.id()));
        let (stop_reply, _stop) = oneshot::channel();
        let (fresh_reply, _fresh) = oneshot::channel();
        manager.send_to_actor(member.clone(), MemberCommand::Edited);
        manager.send_to_actor(member.clone(), MemberCommand::RulesChanged);
        manager.send_to_actor(
            member.clone(),
            MemberCommand::StopTurn {
                by: crate::model::StopBy::Human,
                reply: stop_reply,
            },
        );
        manager.send_to_actor(
            member.clone(),
            MemberCommand::StartFresh { reply: fresh_reply },
        );
        // The inbox holds the first; a forward task holds the second; the
        // last two wait in their order.
        assert_eq!(manager.forwarding[&member].len(), 2);

        let mut got = Vec::new();
        for _ in 0..4 {
            got.push(name(&inbox.recv().await.unwrap()));
            if let Some(joined) = manager.tasks.join_next_with_id().await {
                manager.on_task_end(joined);
            }
        }
        assert_eq!(got, ["Edited", "RulesChanged", "StopTurn", "StartFresh"]);
        assert!(manager.forwarding.is_empty());
        assert!(manager.tasks.is_empty());
        actor.abort();
    }

    /// #593 (review of PR #602, P3-2): an answer in a forward task whose
    /// actor ends (its inbox closes) gets `NotAnswerable`, not the
    /// `Stopped` of a dropped reply.
    #[tokio::test]
    async fn an_answer_that_waits_for_a_full_inbox_of_an_actor_that_ends_is_not_answerable() {
        let dir = tempfile::tempdir().unwrap();
        let (ctx, _hub_rx, _provider, _fake) = test_context(&dir).await;
        let mut manager = Manager {
            ctx,
            token: CoreToken::detached(),
            actors: HashMap::new(),
            tasks: JoinSet::new(),
            owners: HashMap::new(),
            crashed: HashMap::new(),
            stopping: HashMap::new(),
            pending_starts: HashSet::new(),
            early_retries: HashSet::new(),
            cleanups: Vec::new(),
            forwarding: HashMap::new(),
            scan_due: None,
            scan_failures: 0,
            models: ModelLists::default(),
            forgets: Vec::new(),
            member_tasks: HashMap::new(),
        };
        let member = MemberId::from("member");
        let (link, inbox, _signals) = MemberLink::new(1);
        let actor = tokio::spawn(std::future::pending::<()>());
        manager.actors.insert(member.clone(), (link, actor.id()));
        manager.send_to_actor(member.clone(), MemberCommand::Edited);
        let (reply, answer) = oneshot::channel();
        manager.send_to_actor(
            member.clone(),
            MemberCommand::Answer {
                approval: ApprovalId::from("a1"),
                answer: ApprovalAnswer::AllowOnce,
                reply,
            },
        );
        // The inbox is full: a forward task holds the answer.
        assert!(manager.forwarding.contains_key(&member));
        // The actor ends: its inbox closes with the first command in it.
        drop(inbox);
        assert_eq!(answer.await.unwrap(), Err(SupervisorError::NotAnswerable));
        if let Some(joined) = manager.tasks.join_next_with_id().await {
            manager.on_task_end(joined);
        }
        actor.abort();
    }
    // ---- M4 (`docs/design-m4.md`, sections 6.3 and 8.3) ----

    /// What a fake actor does with a command.
    #[derive(Clone, Copy)]
    enum Fake {
        /// It answers `Shutdown` and `ReleaseKeyRoute`.
        Answers,
        /// It keeps the reply of `ReleaseKeyRoute` and answers `Shutdown`.
        HoldsRelease,
        /// It ends at `ReleaseKeyRoute` with no answer.
        EndsAtRelease,
        /// It answers nothing and never ends.
        Stuck,
    }

    async fn m4_manager(dir: &tempfile::TempDir) -> (Manager, ManualClock) {
        let (mut ctx, _hub_rx, _provider, _fake) = test_context(dir).await;
        let clock = ManualClock::new();
        ctx.clock = Arc::new(clock.clone());
        let manager = Manager {
            ctx,
            token: CoreToken::detached(),
            actors: HashMap::new(),
            tasks: JoinSet::new(),
            owners: HashMap::new(),
            crashed: HashMap::new(),
            stopping: HashMap::new(),
            pending_starts: HashSet::new(),
            early_retries: HashSet::new(),
            cleanups: Vec::new(),
            forwarding: HashMap::new(),
            scan_due: None,
            scan_failures: 0,
            models: ModelLists::default(),
            forgets: Vec::new(),
            member_tasks: HashMap::new(),
        };
        (manager, clock)
    }

    /// An actor task of the `JoinSet` with the behaviour `fake`, as
    /// `start_actor` keeps it.
    fn fake_actor(manager: &mut Manager, member: &str, fake: Fake) -> MemberId {
        let member = MemberId::from(member);
        let (link, mut inbox, _signals) = MemberLink::new(8);
        let id = member.clone();
        let handle = manager.tasks.spawn(async move {
            let mut held = Vec::new();
            let mut kept = Vec::new();
            while let Some(command) = inbox.recv().await {
                match (fake, command) {
                    // It keeps each command, so no reply drops.
                    (Fake::Stuck, command) => kept.push(command),
                    (_, MemberCommand::Shutdown { reply }) => {
                        let _ = reply.send(());
                        break;
                    }
                    (Fake::Answers, MemberCommand::ReleaseKeyRoute { reply, .. }) => {
                        let _ = reply.send(());
                    }
                    (Fake::HoldsRelease, MemberCommand::ReleaseKeyRoute { reply, .. }) => {
                        held.push(reply);
                    }
                    (Fake::EndsAtRelease, MemberCommand::ReleaseKeyRoute { .. }) => break,
                    _ => {}
                }
            }
            if matches!(fake, Fake::Stuck) {
                std::future::pending::<()>().await;
            }
            TaskEnd::Actor(id, ActorExit::Stopped)
        });
        let task = handle.id();
        manager.owners.insert(task, Owner::Actor(member.clone()));
        manager.member_tasks.insert(task, handle);
        manager.actors.insert(member.clone(), (link, task));
        member
    }

    /// Runs the ends of the tasks until `reply` has its answer.
    async fn until_answer<T>(
        manager: &mut Manager,
        mut reply: oneshot::Receiver<Result<T, SupervisorError>>,
    ) -> Result<T, SupervisorError> {
        loop {
            tokio::select! {
                answer = &mut reply => return answer.unwrap(),
                Some(joined) = manager.tasks.join_next_with_id(), if !manager.tasks.is_empty() => {
                    manager.on_task_end(joined);
                }
            }
        }
    }

    /// Section 8.3: `forget_room` returns after each task of its members
    /// ended. A pending start, an early Retry and a requested restart of a
    /// member start no new actor. The actor of another room still runs.
    #[tokio::test]
    async fn forget_room_answers_when_each_task_of_its_members_ended() {
        let dir = tempfile::tempdir().unwrap();
        let (mut manager, _clock) = m4_manager(&dir).await;
        let a = fake_actor(&mut manager, "a", Fake::Answers);
        let b = fake_actor(&mut manager, "b", Fake::Answers);
        let other = fake_actor(&mut manager, "other", Fake::Answers);
        let gone = MemberId::from("gone");
        manager.pending_starts.insert(a.clone());
        manager.early_retries.insert(b.clone());
        manager.crashed.insert(
            gone.clone(),
            Crashed {
                cleanup_done: false,
                restart_requested: true,
            },
        );

        let (reply, answer) = oneshot::channel();
        manager.forget_room(
            RoomId::from("room"),
            vec![a.clone(), b.clone(), gone.clone()],
            reply,
        );
        assert!(manager.pending_starts.is_empty());
        assert!(manager.early_retries.is_empty());
        assert!(!manager.crashed[&gone].restart_requested);

        until_answer(&mut manager, answer).await.unwrap();
        assert!(!manager.actors.contains_key(&a));
        assert!(!manager.actors.contains_key(&b));
        assert!(
            manager.actors.contains_key(&other),
            "the other room keeps its actor"
        );
        assert!(manager.crashed.is_empty());
        assert!(manager.forgets.is_empty());
        assert!(
            manager
                .owners
                .values()
                .all(|owner| owner.member() == Some(&other)),
            "no new task for a member of the room"
        );
    }

    /// Section 8.3: with no task of its members, `forget_room` answers at
    /// once.
    #[tokio::test]
    async fn forget_room_with_no_task_answers_at_once() {
        let dir = tempfile::tempdir().unwrap();
        let (mut manager, _clock) = m4_manager(&dir).await;
        let (reply, mut answer) = oneshot::channel();
        manager.forget_room(RoomId::from("room"), vec![MemberId::from("a")], reply);
        assert!(answer.try_recv().unwrap().is_ok());
    }

    /// Section 8.3: a task that does not end in `Limits::shutdown` is
    /// aborted, then the call answers. The deadline does not come early.
    #[tokio::test]
    async fn forget_room_aborts_the_tasks_left_at_the_limit() {
        let dir = tempfile::tempdir().unwrap();
        let (mut manager, clock) = m4_manager(&dir).await;
        let stuck = fake_actor(&mut manager, "stuck", Fake::Stuck);
        let (reply, mut answer) = oneshot::channel();
        manager.forget_room(RoomId::from("room"), vec![stuck.clone()], reply);
        tokio::task::yield_now().await;
        assert_eq!(
            manager.forget_deadline(),
            Some(manager.ctx.clock.now() + manager.ctx.limits.shutdown)
        );

        clock.advance(manager.ctx.limits.shutdown - Duration::from_millis(1));
        manager.on_forget_deadline();
        assert!(answer.try_recv().is_err(), "no answer before the limit");
        assert!(!manager.forgets[0].aborted);

        clock.advance(Duration::from_millis(1));
        manager.on_forget_deadline();
        assert_eq!(manager.forget_deadline(), None);
        until_answer(&mut manager, answer).await.unwrap();
        assert!(!manager.actors.contains_key(&stuck));
        assert!(
            manager.crashed.is_empty(),
            "an aborted actor of the room gets no cleanup"
        );
        assert!(manager.tasks.is_empty());
    }

    /// A bus with a real token table and no server.
    struct TableBus(crate::bus_mcp::tokens::TokenTable);

    impl crate::bus_mcp::BusEndpoints for TableBus {
        fn issue(
            &self,
            member: &crate::bus_mcp::MemberRef,
        ) -> Result<crate::drivers::BusUrl, crate::bus_mcp::BusError> {
            Ok(self.0.issue(member).unwrap())
        }
        fn revoke(&self, member: &MemberId) {
            self.0.revoke(member);
        }
    }

    /// Issue #347: an actor of a room that goes, aborted at the limit, has
    /// no bus token after `forget_room` returned. The unwind does not
    /// revoke it. The token of another member still works.
    #[tokio::test]
    async fn forget_room_revokes_the_bus_token_of_an_aborted_actor() {
        let dir = tempfile::tempdir().unwrap();
        let (mut manager, clock) = m4_manager(&dir).await;
        let bus = Arc::new(TableBus(crate::bus_mcp::tokens::TokenTable::new(
            ([127, 0, 0, 1], 1).into(),
        )));
        manager.ctx.bus = bus.clone();
        let stuck = fake_actor(&mut manager, "stuck", Fake::Stuck);
        let other = fake_actor(&mut manager, "other", Fake::Answers);
        let url_of = |member: &MemberId| {
            use crate::bus_mcp::BusEndpoints;
            bus.issue(&crate::bus_mcp::MemberRef {
                member: member.clone(),
                room: RoomId::from("room"),
            })
            .unwrap()
        };
        let (url, other_url) = (url_of(&stuck), url_of(&other));

        let (reply, answer) = oneshot::channel();
        manager.forget_room(RoomId::from("room"), vec![stuck.clone()], reply);
        tokio::task::yield_now().await;
        clock.advance(manager.ctx.limits.shutdown);
        manager.on_forget_deadline();
        until_answer(&mut manager, answer).await.unwrap();

        assert!(bus.0.resolve_url(&url).is_none(), "the token works");
        assert!(bus.0.resolve_url(&other_url).is_some());
    }

    /// A task of the member with this owner that ends when `done` gets a
    /// value, as `start_cleanup` and `start_end_session` keep it.
    fn fake_member_task(
        manager: &mut Manager,
        member: &MemberId,
        owner: Owner,
    ) -> oneshot::Sender<()> {
        let (done, wait) = oneshot::channel::<()>();
        let id = member.clone();
        let cleanup = matches!(owner, Owner::Cleanup(_));
        let handle = manager.tasks.spawn(async move {
            let _ = wait.await;
            if cleanup {
                TaskEnd::Cleanup(id)
            } else {
                TaskEnd::SessionEnded(id)
            }
        });
        manager.owners.insert(handle.id(), owner);
        manager.member_tasks.insert(handle.id(), handle.clone());
        manager.cleanups.push(handle);
        done
    }

    /// Ends one task of the `JoinSet` and handles its end.
    async fn end_one(manager: &mut Manager) {
        let joined = manager.tasks.join_next_with_id().await.unwrap();
        manager.on_task_end(joined);
    }

    /// Section 8.3: the waiter counts the cleanup and the end of a session
    /// row of a member, not only its actor. While it waits, no Retry, no
    /// `MemberAdded`, no stop and no end of a cleanup starts a new task of
    /// the member.
    #[tokio::test]
    async fn forget_room_waits_for_each_kind_of_task_and_starts_none() {
        let dir = tempfile::tempdir().unwrap();
        let (mut manager, _clock) = m4_manager(&dir).await;
        let member = MemberId::from("m");
        manager.crashed.insert(
            member.clone(),
            Crashed {
                cleanup_done: false,
                restart_requested: false,
            },
        );
        let cleanup = fake_member_task(&mut manager, &member, Owner::Cleanup(member.clone()));
        let end = fake_member_task(&mut manager, &member, Owner::EndSession(member.clone()));
        let (reply, mut answer) = oneshot::channel();
        manager.forget_room(RoomId::from("room"), vec![member.clone()], reply);
        assert!(answer.try_recv().is_err());
        assert!(!manager.crashed[&member].restart_requested);

        // No new task while the waiter is open.
        assert!(matches!(
            manager.retry(member.clone()),
            Err(SupervisorError::UnknownMember(_))
        ));
        manager.start_actor(member.clone());
        manager.stop_member(&member, true);
        assert_eq!(manager.owners.len(), 2, "no new task");
        // The guard of `cleanup_ended`: a requested restart does not start
        // an actor while the waiter is open.
        manager.crashed.get_mut(&member).unwrap().restart_requested = true;
        assert!(!manager.actors.contains_key(&member));

        cleanup.send(()).unwrap();
        end_one(&mut manager).await;
        assert!(
            answer.try_recv().is_err(),
            "the end of a session row still runs"
        );
        assert_eq!(
            manager.owners.len(),
            1,
            "the end of the cleanup started nothing"
        );
        end.send(()).unwrap();
        end_one(&mut manager).await;
        assert!(answer.try_recv().unwrap().is_ok());
        assert!(manager.crashed.is_empty());
        assert!(manager.tasks.is_empty());
    }

    /// Section 8.3: the waiter counts each task kind of a member, and no
    /// other task.
    #[test]
    fn the_waiter_counts_the_four_task_kinds_of_a_member() {
        let member = MemberId::from("m");
        for owner in [
            Owner::Actor(member.clone()),
            Owner::Cleanup(member.clone()),
            Owner::EndSession(member.clone()),
            Owner::Forward(member.clone()),
        ] {
            assert_eq!(owner.member(), Some(&member));
        }
        for owner in [
            Owner::Sessions(ProviderId::from("p")),
            Owner::Release(ProviderId::from("p")),
            Owner::Approval(ApprovalId::from("a")),
        ] {
            assert_eq!(owner.member(), None);
        }
    }

    /// Section 7.4: the manager sends `Urgent` of the hub link to the
    /// inbox of the actor.
    #[tokio::test]
    async fn the_manager_gives_urgent_to_the_actor() {
        let dir = tempfile::tempdir().unwrap();
        let (mut manager, _clock) = m4_manager(&dir).await;
        let member = MemberId::from("m");
        let (link, mut inbox, _signals) = MemberLink::new(4);
        let actor = tokio::spawn(std::future::pending::<()>());
        manager.actors.insert(member.clone(), (link, actor.id()));
        let (handle, rx) = super::super::supervisor_channel();
        let run = tokio::spawn(manager.run(rx, None));
        crate::hub::SupervisorLink::urgent(&handle, member);
        let command = tokio::time::timeout(Duration::from_secs(10), inbox.recv())
            .await
            .unwrap();
        assert!(matches!(command, Some(MemberCommand::Urgent)));
        run.abort();
        actor.abort();
    }

    /// #431, issue #563: a `PeerRefused` of the bus for the moderator and
    /// for an agent changes no member state. The manager writes a log line
    /// and sends no command to either actor; it stops and restarts nothing.
    /// A closed event channel does not stop the loop.
    #[tokio::test]
    async fn a_peer_refusal_changes_no_member_state() {
        use crate::bus_mcp::{PeerRefusal, RefusedOwner};
        let dir = tempfile::tempdir().unwrap();
        let (mut manager, _clock) = m4_manager(&dir).await;
        let moderator = MemberId::from("moderator");
        let agent = MemberId::from("agent");
        let mut inboxes = Vec::new();
        let mut actors = Vec::new();
        for member in [&moderator, &agent] {
            let (link, inbox, _signals) = MemberLink::new(4);
            let actor = tokio::spawn(std::future::pending::<()>());
            manager.actors.insert(member.clone(), (link, actor.id()));
            inboxes.push(inbox);
            actors.push(actor);
        }
        let (handle, rx) = super::super::supervisor_channel();
        let (events, events_rx) = mpsc::channel(4);
        let run = tokio::spawn(manager.run(rx, Some(events_rx)));
        for (member, reason, owner) in [
            (&moderator, PeerRefusal::NotBound, RefusedOwner::Unknown),
            (&agent, PeerRefusal::OtherProcess, RefusedOwner::InTree),
            (&agent, PeerRefusal::Gone, RefusedOwner::Other),
        ] {
            events
                .send(BusEvent::PeerRefused {
                    member: member.clone(),
                    reason,
                    owner,
                    before_seal: true,
                })
                .await
                .unwrap();
        }
        drop(events);
        // The loop still runs after the events and the close of the
        // channel: the next command of each actor is this `Urgent`.
        for (member, inbox) in [&moderator, &agent].into_iter().zip(&mut inboxes) {
            crate::hub::SupervisorLink::urgent(&handle, member.clone());
            let command = tokio::time::timeout(Duration::from_secs(10), inbox.recv())
                .await
                .unwrap();
            assert!(matches!(command, Some(MemberCommand::Urgent)), "{member}");
            assert!(inbox.try_recv().is_err(), "{member}");
        }
        assert!(actors.iter().all(|actor| !actor.is_finished()));
        assert!(!run.is_finished());
        run.abort();
        for actor in actors {
            actor.abort();
        }
    }

    /// #431, issue #566: the manager sends `PeerRefused` to the actor of the
    /// member only for a refusal after the seal with the class `InTree` or
    /// `Unknown` (the actor keeps "one warning for each token"). A refusal
    /// before the seal, and the class `Other`, give no command. A full inbox
    /// does not block the manager, and a member with no actor gets nothing.
    #[tokio::test]
    async fn a_peer_refusal_after_the_seal_goes_to_the_actor() {
        use crate::bus_mcp::{PeerRefusal, RefusedOwner};
        let dir = tempfile::tempdir().unwrap();
        let (mut manager, _clock) = m4_manager(&dir).await;
        let agent = MemberId::from("agent");
        let (link, mut inbox, _signals) = MemberLink::new(1);
        let actor = tokio::spawn(std::future::pending::<()>());
        manager.actors.insert(agent.clone(), (link, actor.id()));
        let (handle, rx) = super::super::supervisor_channel();
        let (events, events_rx) = mpsc::channel(8);
        let run = tokio::spawn(manager.run(rx, Some(events_rx)));
        let refusal = |member: &MemberId, owner, before_seal| BusEvent::PeerRefused {
            member: member.clone(),
            reason: PeerRefusal::OtherProcess,
            owner,
            before_seal,
        };
        for event in [
            refusal(&agent, RefusedOwner::InTree, true),
            refusal(&agent, RefusedOwner::Unknown, true),
            refusal(&agent, RefusedOwner::Other, false),
            refusal(&MemberId::from("nobody"), RefusedOwner::InTree, false),
            refusal(&agent, RefusedOwner::Other, false),
            refusal(&agent, RefusedOwner::InTree, false),
            // The inbox (room for 1) is full now: this one waits in a
            // forward task, and the manager goes on.
            refusal(&agent, RefusedOwner::Unknown, false),
        ] {
            events.send(event).await.unwrap();
        }
        // The events come in order: the first command of the actor is the
        // first event that gives one, so the events before it gave none.
        let mut commands = Vec::new();
        for _ in 0..2 {
            let command = tokio::time::timeout(Duration::from_secs(10), inbox.recv())
                .await
                .unwrap()
                .unwrap();
            commands.push(command);
        }
        assert!(
            matches!(
                commands.as_slice(),
                [
                    MemberCommand::PeerRefused(RefusedOwner::InTree),
                    MemberCommand::PeerRefused(RefusedOwner::Unknown),
                ]
            ),
            "{commands:?}"
        );
        // The loop still runs.
        crate::hub::SupervisorLink::urgent(&handle, agent.clone());
        let command = tokio::time::timeout(Duration::from_secs(10), inbox.recv())
            .await
            .unwrap();
        assert!(
            matches!(command, Some(MemberCommand::Urgent)),
            "{command:?}"
        );
        assert!(inbox.try_recv().is_err());
        assert!(!run.is_finished());
        run.abort();
        actor.abort();
    }

    /// Section 8.3: an actor that ends after its `Shutdown` with a pending
    /// start of the member gives no new actor and no end of a session row.
    #[tokio::test]
    async fn the_end_of_a_forgotten_actor_starts_nothing() {
        let dir = tempfile::tempdir().unwrap();
        let (mut manager, _clock) = m4_manager(&dir).await;
        let member = fake_actor(&mut manager, "m", Fake::Answers);
        manager.stopping.insert(member.clone(), true);
        let (reply, answer) = oneshot::channel();
        manager.forget_room(RoomId::from("room"), vec![member.clone()], reply);
        // A start that came during the stop of the actor.
        manager.pending_starts.insert(member.clone());
        until_answer(&mut manager, answer).await.unwrap();
        assert!(
            manager.owners.is_empty(),
            "no end of a session row, no actor"
        );
        assert!(manager.pending_starts.is_empty());
        assert!(manager.stopping.is_empty());
    }

    /// Section 8.3, through the loop of the manager: a second command gets
    /// its answer while a `forget_room` waits, and the abort at
    /// `Limits::shutdown` comes from the loop.
    #[tokio::test]
    async fn forget_room_through_the_handle_does_not_block_the_loop() {
        let dir = tempfile::tempdir().unwrap();
        let (mut manager, clock) = m4_manager(&dir).await;
        let limit = manager.ctx.limits.shutdown;
        let stuck = fake_actor(&mut manager, "stuck", Fake::Stuck);
        let (handle, rx) = super::super::supervisor_channel();
        let run = tokio::spawn(manager.run(rx, None));

        let forget = {
            let handle = handle.clone();
            tokio::spawn(async move { handle.forget_room(RoomId::from("room"), vec![stuck]).await })
        };
        // The second call: a room with no member answers at once.
        handle
            .forget_room(RoomId::from("other"), Vec::new())
            .await
            .unwrap();
        assert!(!forget.is_finished());

        clock.wait_for_sleep(|left| left == limit).await;
        clock.advance(limit);
        tokio::time::timeout(Duration::from_secs(10), forget)
            .await
            .unwrap()
            .unwrap()
            .unwrap();
        drop(handle);
        let _ = tokio::time::timeout(Duration::from_secs(10), run).await;
    }

    /// A bus that logs each revoke, with the log of the steps.
    struct LogBus(
        Arc<std::sync::Mutex<Vec<String>>>,
        /// The inbox of an actor that the test watches. A revoke while a
        /// command waits in it (a `Stop` that the manager sent before the
        /// revoke) logs "after a stop". The record is on the side of the
        /// sender, so the order of the manager shows, not the order in which
        /// the actor task reads its inbox.
        std::sync::Mutex<Option<mpsc::Sender<MemberCommand>>>,
    );

    impl LogBus {
        fn new(log: &Arc<std::sync::Mutex<Vec<String>>>) -> Arc<Self> {
            Arc::new(Self(Arc::clone(log), std::sync::Mutex::new(None)))
        }

        fn watch(&self, inbox: mpsc::Sender<MemberCommand>) {
            *self.1.lock().unwrap() = Some(inbox);
        }
    }

    impl crate::bus_mcp::BusEndpoints for LogBus {
        fn issue(
            &self,
            _member: &crate::bus_mcp::MemberRef,
        ) -> Result<crate::drivers::BusUrl, crate::bus_mcp::BusError> {
            Err(crate::bus_mcp::BusError::Serve(
                "no bus in this test".to_owned(),
            ))
        }
        fn revoke(&self, member: &MemberId) {
            let waiting = self
                .1
                .lock()
                .unwrap()
                .as_ref()
                .is_some_and(|inbox| inbox.capacity() < inbox.max_capacity());
            let line = if waiting {
                format!("revoke {member} after a stop")
            } else {
                format!("revoke {member}")
            };
            self.0.lock().unwrap().push(line);
        }
    }

    /// An actor task that logs each stop and ends when `release` gets a
    /// value after its first stop.
    fn logging_actor(
        manager: &mut Manager,
        member: &str,
        log: &Arc<std::sync::Mutex<Vec<String>>>,
    ) -> (MemberId, oneshot::Sender<()>, tokio::task::Id) {
        let member = MemberId::from(member);
        let (link, mut inbox, _signals) = MemberLink::new(8);
        let (release, released) = oneshot::channel::<()>();
        let id = member.clone();
        let log = Arc::clone(log);
        let handle = manager.tasks.spawn(async move {
            while let Some(command) = inbox.recv().await {
                if let MemberCommand::Stop { end_session } = command {
                    log.lock()
                        .unwrap()
                        .push(format!("stop {id} end_session={end_session}"));
                    break;
                }
            }
            let _ = released.await;
            TaskEnd::Actor(id, ActorExit::Stopped)
        });
        let task = handle.id();
        manager.owners.insert(task, Owner::Actor(member.clone()));
        manager.member_tasks.insert(task, handle);
        manager.actors.insert(member.clone(), (link, task));
        (member, release, task)
    }

    /// Waits until the log has `count` lines.
    async fn log_lines(log: &Arc<std::sync::Mutex<Vec<String>>>, count: usize) -> Vec<String> {
        for _ in 0..1000 {
            let lines = log.lock().unwrap().clone();
            if lines.len() >= count {
                return lines;
            }
            tokio::task::yield_now().await;
        }
        log.lock().unwrap().clone()
    }

    /// M5 (`docs/design-m5.md`, section 10.2, step 3): the manager revokes
    /// the token before it sends the stop, stops with `end_session: false`,
    /// starts no task that ends a session row, and starts the new actor
    /// only after the old task ended. A second call while the old actor
    /// stops keeps the one pending start. The actor of another member still
    /// runs.
    #[tokio::test]
    async fn member_replaced_revokes_then_stops_and_starts_after_the_old_task_ended() {
        let dir = tempfile::tempdir().unwrap();
        let (mut manager, _clock) = m4_manager(&dir).await;
        let log = Arc::new(std::sync::Mutex::new(Vec::new()));
        let bus = LogBus::new(&log);
        manager.ctx.bus = Arc::clone(&bus) as Arc<dyn crate::bus_mcp::BusEndpoints>;
        let (member, release, old_task) = logging_actor(&mut manager, "m", &log);
        bus.watch(manager.actors[&member].0.inbox());
        let other = fake_actor(&mut manager, "other", Fake::Answers);
        let other_task = manager.actors[&other].1;

        manager.member_replaced(member.clone());
        assert_eq!(
            log_lines(&log, 2).await,
            ["revoke m", "stop m end_session=false"],
            "the revoke comes before the stop"
        );
        assert!(manager.pending_starts.contains(&member));
        assert_eq!(manager.stopping.get(&member), Some(&false));

        // The second call while the old actor stops: one more revoke, no
        // second stop, still one pending start and one actor.
        manager.member_replaced(member.clone());
        assert_eq!(
            log_lines(&log, 3).await,
            ["revoke m", "stop m end_session=false", "revoke m"]
        );
        assert_eq!(manager.actors[&member].1, old_task, "no second actor");
        assert!(
            !manager
                .owners
                .values()
                .any(|owner| matches!(owner, Owner::EndSession(_))),
            "no task ends a session row"
        );

        // The old task ends: the pending start runs one time.
        release.send(()).unwrap();
        end_one(&mut manager).await;
        assert!(manager.pending_starts.is_empty());
        assert!(manager.stopping.is_empty());
        let (_, new_task) = manager.actors[&member];
        assert_ne!(new_task, old_task, "a new actor started");
        assert_eq!(manager.actors[&other].1, other_task, "the other actor runs");
        assert_eq!(
            manager
                .owners
                .values()
                .filter(|owner| matches!(owner, Owner::Actor(id) if *id == member))
                .count(),
            1,
            "the member is not started two times"
        );
        assert!(
            !manager
                .owners
                .values()
                .any(|owner| matches!(owner, Owner::EndSession(_))),
            "no task ends a session row"
        );
    }

    /// M5 (section 10.2, step 3): with no actor of the member, the manager
    /// revokes the token and starts an actor at once.
    #[tokio::test]
    async fn member_replaced_with_no_actor_starts_one_at_once() {
        let dir = tempfile::tempdir().unwrap();
        let (mut manager, _clock) = m4_manager(&dir).await;
        let log = Arc::new(std::sync::Mutex::new(Vec::new()));
        manager.ctx.bus = LogBus::new(&log);
        let member = MemberId::from("m");
        manager.member_replaced(member.clone());
        assert_eq!(log.lock().unwrap().clone(), ["revoke m"]);
        assert!(manager.actors.contains_key(&member));
        assert!(manager.pending_starts.is_empty());
    }

    /// M5 (section 10.2) and M4 (section 8.3): no replace for a member of a
    /// room that goes.
    #[tokio::test]
    async fn member_replaced_starts_nothing_for_a_room_that_goes() {
        let dir = tempfile::tempdir().unwrap();
        let (mut manager, _clock) = m4_manager(&dir).await;
        let log = Arc::new(std::sync::Mutex::new(Vec::new()));
        manager.ctx.bus = LogBus::new(&log);
        let (member, release, _) = logging_actor(&mut manager, "m", &log);
        let (reply, _answer) = oneshot::channel();
        manager.forget_room(RoomId::from("room"), vec![member.clone()], reply);
        manager.member_replaced(member.clone());
        assert!(manager.pending_starts.is_empty());
        assert!(
            !log.lock()
                .unwrap()
                .iter()
                .any(|line| line.starts_with("revoke"))
        );
        drop(release);
    }

    /// Section 6.3: `release_key_route` returns after each actor answered.
    /// An actor that ends counts as an answer. The manager does not wait.
    #[tokio::test]
    async fn release_key_route_answers_after_each_actor() {
        let dir = tempfile::tempdir().unwrap();
        let (mut manager, _clock) = m4_manager(&dir).await;
        fake_actor(&mut manager, "a", Fake::Answers);
        fake_actor(&mut manager, "b", Fake::Answers);
        fake_actor(&mut manager, "c", Fake::EndsAtRelease);
        let (reply, answer) = oneshot::channel();
        manager.release_key_route(ProviderId::from("fake"), reply);
        until_answer(&mut manager, answer).await.unwrap();
    }

    /// Section 6.3: with no actor, the call answers with no wait.
    #[tokio::test]
    async fn release_key_route_with_no_actor_answers_ok() {
        let dir = tempfile::tempdir().unwrap();
        let (mut manager, _clock) = m4_manager(&dir).await;
        let (reply, answer) = oneshot::channel();
        manager.release_key_route(ProviderId::from("fake"), reply);
        until_answer(&mut manager, answer).await.unwrap();
    }

    /// Section 6.3: an actor that does not answer in `Limits::start` gives
    /// `Timeout` with the count of such actors.
    #[tokio::test]
    async fn release_key_route_gives_timeout_with_the_count_at_the_limit() {
        let dir = tempfile::tempdir().unwrap();
        let (mut manager, clock) = m4_manager(&dir).await;
        fake_actor(&mut manager, "a", Fake::Answers);
        fake_actor(&mut manager, "b", Fake::HoldsRelease);
        fake_actor(&mut manager, "c", Fake::Stuck);
        let (reply, mut answer) = oneshot::channel();
        manager.release_key_route(ProviderId::from("fake"), reply);
        let start = manager.ctx.limits.start;
        clock.wait_for_sleep(|deadline| deadline == start).await;
        for _ in 0..8 {
            tokio::task::yield_now().await;
        }
        assert!(answer.try_recv().is_err(), "no answer before the limit");
        clock.advance(start);
        let result = until_answer(&mut manager, answer).await;
        assert!(
            matches!(result, Err(SupervisorError::Timeout(2))),
            "{result:?}"
        );
    }
}
