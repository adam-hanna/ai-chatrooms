//! The supervisor manager: one member actor for each agent member
//! (`docs/design.md`, section 4.2).
//!
//! The manager task owns a map from `MemberId` to the link of each member
//! actor, and a `JoinSet` with each actor task. An abort of the manager task
//! (`Core::abort`) thus also aborts each actor. Each actor holds a clone of
//! the `CoreToken` for its whole life, so that `Core::abort` returns only when
//! each actor has stopped.
//!
//! - At its start, the manager starts one actor for each agent member of each
//!   room in `running`. A failed read is tried again after a backoff delay.
//! - `MemberAdded` starts an actor, when the member has none.
//! - `ListModels` goes to `models.rs` (`ModelLists`). A model task that it
//!   returns runs in the `JoinSet`, and its end goes back to `models.rs`.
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

use std::collections::{HashMap, HashSet};
use std::sync::Arc;
use std::time::Duration;

use futures::StreamExt;
use futures::stream::FuturesUnordered;
use tokio::sync::{mpsc, oneshot};
use tokio::task::{AbortHandle, JoinError, JoinHandle, JoinSet};

use super::actor::{
    ActorContext, ActorExit, Clock, Limits, MemberLink, TokioClock, backoff_delay, run_actor,
};
use super::models::{ModelLists, ModelsDone};
use super::{MEMBER_INBOX_CAPACITY, SupervisorCommand, SupervisorDeps, SupervisorError};
use crate::model::{
    InputId, MemberError, MemberErrorKind, MemberId, MemberKind, MemberState, MemberStatus,
    ProviderId, RoomState,
};
use crate::state::CoreToken;
use crate::store::InputOutcome;

/// The text of the member error after its actor stopped by a panic.
pub const ACTOR_FAILED_TEXT: &str =
    "the supervisor of this agent stopped by an internal error; click Retry to start it again";

/// The options of [`spawn_supervisor_with`]. The app uses the default.
#[derive(Clone)]
pub struct SupervisorOptions {
    /// The time source of each limit and delay.
    pub clock: Arc<dyn Clock>,
    pub limits: Limits,
}

impl Default for SupervisorOptions {
    fn default() -> Self {
        Self::new(Arc::new(TokioClock::new()), Limits::default())
    }
}

impl SupervisorOptions {
    /// Options with this clock and these limits.
    pub fn new(clock: Arc<dyn Clock>, limits: Limits) -> Self {
        Self { clock, limits }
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
        git: deps.git,
    };
    let manager = Manager {
        ctx,
        token: deps.core_token,
        actors: HashMap::new(),
        tasks: JoinSet::new(),
        owners: HashMap::new(),
        crashed: HashMap::new(),
        early_retries: HashSet::new(),
        cleanups: Vec::new(),
        scan_due: None,
        scan_failures: 0,
        models: ModelLists::default(),
    };
    tokio::spawn(manager.run(rx))
}

/// What a task of the manager returns.
enum TaskEnd {
    Actor(MemberId, ActorExit),
    Cleanup(MemberId),
    /// A model task of `models.rs` (`docs/design-m2.md`, section 6.6).
    Models(ModelsDone),
}

/// The owner of a task of the `JoinSet`.
enum Owner {
    Actor(MemberId),
    Cleanup(MemberId),
    Models(ProviderId),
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
    /// A Retry for a member whose actor task ended, before the manager saw
    /// the end. The end decides what it does.
    early_retries: HashSet<MemberId>,
    cleanups: Vec<AbortHandle>,
    /// The time of the next try of the startup scan.
    scan_due: Option<Duration>,
    scan_failures: u32,
    /// The model lists (`models.rs`, issue #223).
    models: ModelLists,
}

impl Manager {
    async fn run(mut self, mut rx: mpsc::UnboundedReceiver<SupervisorCommand>) {
        tracing::info!("the supervisor starts");
        self.scan().await;
        loop {
            let scan = match self.scan_due {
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
                },
                Some(joined) = self.tasks.join_next_with_id(), if !self.tasks.is_empty() => {
                    self.on_task_end(joined);
                }
                () = scan => self.scan().await,
            }
        }
        tracing::info!("the supervisor stopped");
    }

    /// Starts one actor for each agent member of each room in `running`.
    async fn scan(&mut self) {
        self.scan_due = None;
        match self.agents_of_running_rooms().await {
            Ok(members) => {
                self.scan_failures = 0;
                for member in members {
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

    async fn agents_of_running_rooms(&self) -> Result<Vec<MemberId>, crate::store::StoreError> {
        let mut agents = Vec::new();
        for room in self.ctx.store.rooms().await? {
            if room.state != RoomState::Running {
                continue;
            }
            for member in self.ctx.store.members(&room.id).await? {
                if member.kind == MemberKind::Agent && member.removed_at.is_none() {
                    agents.push(member.id);
                }
            }
        }
        Ok(agents)
    }

    fn start_actor(&mut self, member: MemberId) {
        if self.actors.contains_key(&member) {
            return;
        }
        if let Some(crashed) = self.crashed.get_mut(&member) {
            // The cleanup must end first. Retry starts it after that.
            if !crashed.cleanup_done {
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
    /// forgets it.
    fn stop_member(&mut self, member: &MemberId, end_session: bool) {
        match self.actors.get(member) {
            Some((link, _)) => {
                if !link.stop(end_session) {
                    tracing::debug!(member = %member, "a stop for a stopped actor is dropped");
                }
            }
            None => {
                tracing::debug!(member = %member, "a stop for a member with no actor is dropped")
            }
        }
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
    }

    fn retry(&mut self, member: MemberId) -> Result<(), SupervisorError> {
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
        match (owner, end) {
            (_, Ok(TaskEnd::Actor(member, exit))) => {
                self.forget_actor(&member, task);
                self.early_retries.remove(&member);
                tracing::debug!(member = %member, ?exit, "an actor task ended");
            }
            (_, Ok(TaskEnd::Cleanup(member))) => self.cleanup_ended(member),
            (_, Ok(TaskEnd::Models(done))) => self.models.on_task_end(done),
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
                let restart_requested = self.early_retries.remove(&member);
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
        if restart {
            self.start_actor(member);
        }
    }

    /// Stops each actor in parallel with a limit, then waits until each task
    /// of the `JoinSet` has ended.
    async fn shutdown(&mut self) {
        tracing::info!(
            actors = self.actors.len(),
            "the supervisor stops its actors"
        );
        for cleanup in self.cleanups.drain(..) {
            // The next startup recovers what a cleanup did not do.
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
    let status = MemberStatus {
        state: MemberState::Error,
        error: Some(MemberError {
            kind: MemberErrorKind::Other,
            message: ACTOR_FAILED_TEXT.to_owned(),
        }),
        route: None,
        hold: None,
    };
    ctx.hub
        .set_member_status(member.clone(), status)
        .await
        .map_err(|error| error.to_string())
}
