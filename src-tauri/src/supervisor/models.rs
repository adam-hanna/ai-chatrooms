//! The model list of a provider for the agent form (PRD 6.3, 11.6;
//! `docs/design-m2.md`, section 6.6).
//!
//! Only the supervisor calls a driver (AGENTS.md), so `list_models` is a
//! supervisor command. For a `ListModels`, the manager runs one task (in its
//! `JoinSet`, with a core token) that calls `providers.ready(provider)`,
//! makes a driver with the member ID `models:<provider id>` and its own
//! scratch directory, calls `list_models`, then `shutdown`, all in
//! `Limits::start`. Two requests for one provider share one task.
//!
//! The manager owns a [`ModelLists`] and calls its three methods: `request`
//! for each `ListModels`, `on_task_end` and `on_task_failed` when a model
//! task of its `JoinSet` ends. All other code of the model list is in this
//! file.
//!
//! - **The cache.** A list that a task read stays for [`MODEL_LIST_TTL`] on
//!   the clock of the supervisor. A request in that time gets it with no
//!   task. `refresh: true` starts a task. A failed task removes the list of
//!   its provider, so that the next request reads again.
//! - **One task for each provider.** A request while the task of its provider
//!   runs waits for that task, also with `refresh: true`: the task started
//!   after the request of the user, so its list is new.
//! - **The stop of a task.** A task that ends with no result (a panic, or an
//!   abort of the manager at its shutdown limit) drops its future. The drop
//!   drops the driver, and the drop of a driver stops its CLI process
//!   (`docs/design.md`, section 2.2; `process/`). The events of the driver
//!   are read and discarded while the task runs, so that a driver never
//!   waits for room in its event channel.
//! - **M4** (`docs/design-m4.md`, section 5.4): the cache, the task result
//!   and the reply carry a [`ModelList`] with its mark `from_fallback`. The
//!   driver gets the environment and the route of `ReadyProvider` (section
//!   6.3).

use std::collections::HashMap;
use std::future::Future;
use std::pin::Pin;
use std::sync::Arc;
use std::time::Duration;

use tokio::sync::{mpsc, oneshot};

use super::SupervisorError;
use super::actor::ActorContext;
use crate::drivers::{AgentDriver, DriverContext, DriverEvent, EVENT_CHANNEL_CAPACITY, ModelList};
use crate::model::{MemberId, ProviderId};

/// How long the manager keeps the model list of a provider. `refresh: true`
/// reads it again before this time.
pub const MODEL_LIST_TTL: Duration = Duration::from_secs(10 * 60);

/// The text of a model task that stopped with no result.
pub const MODEL_TASK_FAILED_TEXT: &str =
    "the model list stopped by an internal error; try one more time";

/// The reply of one `ListModels`.
pub(crate) type ModelsReply = oneshot::Sender<Result<ModelList, SupervisorError>>;

/// The future of one model task. The manager runs it in its `JoinSet`, with
/// a core token, and gives its result to [`ModelLists::on_task_end`].
pub(crate) type ModelTask = Pin<Box<dyn Future<Output = ModelsDone> + Send>>;

/// The result of one model task.
#[derive(Debug)]
pub(crate) struct ModelsDone {
    pub(crate) provider: ProviderId,
    pub(crate) result: Result<ModelList, SupervisorError>,
    /// The time of the supervisor clock when the task ended.
    pub(crate) read_at: Duration,
}

/// One list in the cache.
#[derive(Debug)]
struct Cached {
    read_at: Duration,
    models: ModelList,
}

/// The model lists of the manager: the cache, the replies that wait for a
/// task, and the task of each provider. The manager calls only the three
/// methods below (`docs/design-m2.md`, section 6.6).
#[derive(Debug, Default)]
pub(crate) struct ModelLists {
    cache: HashMap<ProviderId, Cached>,
    /// The replies that wait for the task of each provider. A key is present
    /// exactly while a task of that provider runs.
    waiting: HashMap<ProviderId, Vec<ModelsReply>>,
}

impl ModelLists {
    /// A `ListModels`. Answers from the cache, or keeps the reply until the
    /// task of the provider ends. Returns a task for the manager to run when
    /// no task of that provider runs yet.
    pub(crate) fn request(
        &mut self,
        ctx: &ActorContext,
        provider: ProviderId,
        refresh: bool,
        reply: ModelsReply,
    ) -> Option<ModelTask> {
        if let Some(replies) = self.waiting.get_mut(&provider) {
            replies.push(reply);
            return None;
        }
        let now = ctx.clock.now();
        if !refresh
            && let Some(cached) = self.cache.get(&provider)
            && now.saturating_sub(cached.read_at) < MODEL_LIST_TTL
        {
            let _ = reply.send(Ok(cached.models.clone()));
            return None;
        }
        tracing::debug!(provider = %provider, refresh, "a model task starts");
        self.waiting.insert(provider.clone(), vec![reply]);
        Some(Box::pin(model_task(ctx.clone(), provider)))
    }

    /// A model task ended: keep its list and answer each reply that waits.
    pub(crate) fn on_task_end(&mut self, done: ModelsDone) {
        let replies = self.waiting.remove(&done.provider).unwrap_or_default();
        match &done.result {
            Ok(models) => {
                self.cache.insert(
                    done.provider.clone(),
                    Cached {
                        read_at: done.read_at,
                        models: models.clone(),
                    },
                );
            }
            Err(error) => {
                // The texts of the provider and driver errors are fixed
                // texts and shape errors, not CLI output. The command logs
                // the same text (`commands/support.rs`).
                tracing::warn!(provider = %done.provider, %error, "the model list failed");
                self.cache.remove(&done.provider);
            }
        }
        for reply in replies {
            let _ = reply.send(done.result.clone());
        }
    }

    /// The model task of `provider` stopped with no result (a panic or an
    /// abort): answer each reply that waits with an error.
    pub(crate) fn on_task_failed(&mut self, provider: &ProviderId) {
        self.cache.remove(provider);
        for reply in self.waiting.remove(provider).unwrap_or_default() {
            let _ = reply.send(Err(SupervisorError::Provider(
                MODEL_TASK_FAILED_TEXT.to_owned(),
            )));
        }
    }
}

/// The member ID of the driver of a model task. It is not the ID of a member
/// row: those are UUIDs.
fn models_member(provider: &ProviderId) -> MemberId {
    MemberId::from(format!("models:{provider}"))
}

/// One model task: the list of the provider, in `Limits::start`.
async fn model_task(ctx: ActorContext, provider: ProviderId) -> ModelsDone {
    let deadline = ctx.clock.now() + ctx.limits.start;
    let result = read_models(&ctx, &provider, deadline).await;
    ModelsDone {
        provider,
        result,
        read_at: ctx.clock.now(),
    }
}

/// The readiness check, `create`, `list_models` and `shutdown`, each step in
/// the time that is left before `deadline`. A `shutdown` that does not end
/// in time does not discard the list: the drop of the driver then stops its
/// process.
async fn read_models(
    ctx: &ActorContext,
    provider: &ProviderId,
    deadline: Duration,
) -> Result<ModelList, SupervisorError> {
    let timeout = || {
        SupervisorError::Provider(format!(
            "the CLI of {provider} did not give its models in {} s",
            ctx.limits.start.as_secs()
        ))
    };
    let (sender, mut events) = mpsc::channel(EVENT_CHANNEL_CAPACITY);
    let prepare = async {
        let ready = ctx
            .providers
            .ready(provider)
            .await
            .map_err(|error| SupervisorError::Provider(error.to_string()))?;
        // Its own scratch directory, in the scratch root of the core (mode
        // 0700). The name has no colon, so that it is a valid name on each
        // system.
        let scratch_dir = ctx.scratch_root.join(format!("models-{provider}"));
        tokio::fs::create_dir_all(&scratch_dir)
            .await
            .map_err(|error| {
                SupervisorError::Provider(format!(
                    "cannot make the scratch directory of the model list: {error}"
                ))
            })?;
        let context = DriverContext {
            member: models_member(provider),
            executable: ready.executable,
            // M4: the environment and the route of `ReadyProvider`
            // (`docs/design-m4.md`, section 6.3).
            env: ready.env,
            spawner: Arc::clone(&ctx.spawner),
            scratch_dir,
            events: sender,
            route: ready.route,
        };
        ready
            .factory
            .create(context)
            .await
            .map_err(|error| SupervisorError::Provider(error.to_string()))
    };
    let mut driver: Box<dyn AgentDriver> =
        within(ctx, deadline, prepare).await.ok_or_else(timeout)??;
    let listed = within(
        ctx,
        deadline,
        drain_while(&mut events, driver.list_models()),
    )
    .await;
    let result = match listed {
        Some(result) => result.map_err(|error| SupervisorError::Provider(error.to_string())),
        None => Err(timeout()),
    };
    if within(ctx, deadline, drain_while(&mut events, driver.shutdown()))
        .await
        .is_none()
    {
        tracing::warn!(provider = %provider, "the shutdown of a model driver did not end in its limit");
    }
    drop(driver);
    result
}

/// `future` until `deadline` of the supervisor clock. `None` at the
/// deadline.
async fn within<T>(
    ctx: &ActorContext,
    deadline: Duration,
    future: impl Future<Output = T>,
) -> Option<T> {
    tokio::select! {
        value = future => Some(value),
        () = ctx.clock.sleep_until(deadline) => None,
    }
}

/// Runs `future` and discards the events of the driver meanwhile: the model
/// task shows no event.
async fn drain_while<T>(
    events: &mut mpsc::Receiver<DriverEvent>,
    future: impl Future<Output = T>,
) -> T {
    tokio::pin!(future);
    let mut open = true;
    loop {
        tokio::select! {
            value = &mut future => return value,
            event = events.recv(), if open => {
                if event.is_none() {
                    open = false;
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use std::path::Path;

    use async_trait::async_trait;
    use tokio::task::JoinSet;

    use super::*;
    use crate::cli_env::{AgentEnv, ProviderOptions, ProviderService};
    use crate::drivers::fake::{FAKE_MODEL, FakeCall, FakeControl, FakeProvider};
    use crate::drivers::{
        Capabilities, CredentialState, Decision, DriverError, DriverFactory, DriverResult,
        LaunchConfig, ProviderDescriptor, SessionSummary, TurnInput,
    };
    use crate::events::{EventSink, RecordingSink};
    use crate::hub::HubHandle;
    use crate::model::{Effort, PermissionId, PermissionPreset, SessionId, TurnId};
    use crate::process::platform;
    use crate::process::{ChildSpec, GracefulSignal, ManagedChild, ProcessManager, ProcessSpawner};
    use crate::store::Store;
    use crate::supervisor::actor::{Limits, ManualClock};

    const FAKE: &str = "fake";
    const STAND_IN: &str = "stand-in";

    /// The context of a model task, with the fake provider `fake` and the
    /// provider `stand-in`, whose driver starts a real child that waits.
    /// Keep the directory and the hub receiver alive.
    struct Setup {
        _dir: tempfile::TempDir,
        _hub_rx: mpsc::Receiver<crate::hub::HubCommand>,
        ctx: ActorContext,
        clock: ManualClock,
        fake: FakeControl,
        spawner: Arc<ProcessManager>,
        stand_in: Arc<StandInFactory>,
    }

    async fn setup() -> Setup {
        let dir = tempfile::tempdir().unwrap();
        let store = Store::open(&dir.path().join("db")).await.unwrap();
        let (hub, hub_rx) = HubHandle::channel(8);
        let (provider, fake) = FakeProvider::new(FAKE);
        let stand_in = Arc::new(StandInFactory {
            descriptor: ProviderDescriptor {
                id: ProviderId::from(STAND_IN),
                ..provider.descriptor().clone()
            },
            fail: std::sync::atomic::AtomicBool::new(false),
            shutdown_called: Arc::new(tokio::sync::Notify::new()),
        });
        let events: Arc<dyn EventSink> = Arc::new(RecordingSink::new());
        let providers = ProviderService::start_with(
            vec![
                provider as Arc<dyn DriverFactory>,
                Arc::clone(&stand_in) as Arc<dyn DriverFactory>,
            ],
            store.clone(),
            Arc::clone(&events),
            ProcessManager::without_watchdog(store.process_log()),
            ProviderOptions::for_fake_providers(
                std::collections::BTreeMap::new(),
                &[ProviderId::from(FAKE), ProviderId::from(STAND_IN)],
            ),
        )
        .await;
        let spawner = ProcessManager::without_watchdog(store.process_log());
        let clock = ManualClock::new();
        let ctx = ActorContext {
            store,
            hub,
            providers: Arc::clone(&providers),
            bus: Arc::new(NoBus),
            spawner: Arc::clone(&spawner) as Arc<dyn ProcessSpawner>,
            events,
            scratch_root: dir.path().join("scratch"),
            clock: Arc::new(clock.clone()),
            limits: Limits::default(),
            wall: Arc::new(crate::clock::ManualClock::new(1_000_000)),
            workspace: Arc::new(crate::worktree::Git::new(
                providers.env(),
                Arc::clone(&spawner) as Arc<dyn ProcessSpawner>,
            )),
            workspace_locks: crate::supervisor::actor::WorkspaceLocks::default(),
        };
        Setup {
            _dir: dir,
            _hub_rx: hub_rx,
            ctx,
            clock,
            fake,
            spawner,
            stand_in,
        }
    }

    struct NoBus;

    impl crate::bus_mcp::BusEndpoints for NoBus {
        fn issue(
            &self,
            _member: &crate::bus_mcp::MemberRef,
        ) -> Result<crate::drivers::BusUrl, crate::bus_mcp::BusError> {
            Err(crate::bus_mcp::BusError::NoRandom(
                "a model task issues no URL".into(),
            ))
        }
        fn revoke(&self, _member: &MemberId) {}
    }

    /// A provider whose driver starts a real child that waits (a stand-in
    /// for a CLI, never the real CLI). `list_models` never returns, or fails
    /// when `fail` is set.
    struct StandInFactory {
        descriptor: ProviderDescriptor,
        fail: std::sync::atomic::AtomicBool,
        /// Gets a permit when a driver of the factory starts its `shutdown`.
        /// The task then has the result of `list_models`.
        shutdown_called: Arc<tokio::sync::Notify>,
    }

    #[async_trait]
    impl DriverFactory for StandInFactory {
        fn descriptor(&self) -> &ProviderDescriptor {
            &self.descriptor
        }

        async fn credential_state(
            &self,
            _executable: &Path,
            _env: &AgentEnv,
            _spawner: &dyn ProcessSpawner,
        ) -> CredentialState {
            CredentialState::Subscription
        }

        async fn create(&self, ctx: DriverContext) -> DriverResult<Box<dyn AgentDriver>> {
            // A system with no `/bin/sleep` (Windows) runs the `sleep` of
            // its POSIX shell.
            let (program, args) = if platform::UNIX_PATHS {
                ("/bin/sleep".into(), vec!["600".into()])
            } else {
                (
                    platform::posix_shell().expect("a POSIX shell"),
                    vec!["-c".into(), "/bin/sleep 600".into()],
                )
            };
            let child = ctx
                .spawner
                .spawn(ChildSpec {
                    owner: ctx.member.to_string(),
                    program,
                    args,
                    env: ctx.env,
                    extra_env: Vec::new(),
                    cwd: ctx.scratch_dir,
                    graceful: GracefulSignal::Term,
                })
                .await?;
            Ok(Box::new(StandInDriver {
                _child: child,
                fail: self.fail.load(std::sync::atomic::Ordering::SeqCst),
                shutdown_called: Arc::clone(&self.shutdown_called),
            }))
        }

        fn capabilities(&self) -> crate::drivers::Capabilities {
            crate::drivers::Capabilities::default()
        }
    }

    struct StandInDriver {
        /// The drop of the driver drops it, and that stops the child.
        _child: ManagedChild,
        fail: bool,
        shutdown_called: Arc<tokio::sync::Notify>,
    }

    fn not_used() -> DriverError {
        DriverError::Unsupported("a model task calls only list_models and shutdown")
    }

    #[async_trait]
    impl AgentDriver for StandInDriver {
        fn capabilities(&self) -> Capabilities {
            Capabilities::default()
        }
        async fn list_models(&mut self) -> DriverResult<ModelList> {
            if self.fail {
                return Err(DriverError::Protocol("model/list failed: no models".into()));
            }
            std::future::pending().await
        }
        async fn start(&mut self, _cfg: &LaunchConfig) -> DriverResult<SessionId> {
            Err(not_used())
        }
        async fn resume(&mut self, _cfg: &LaunchConfig, _id: &SessionId) -> DriverResult<()> {
            Err(not_used())
        }
        async fn list_sessions(&mut self, _cwd: &Path) -> DriverResult<Vec<SessionSummary>> {
            Err(not_used())
        }
        async fn prompt(&mut self, _input: TurnInput) -> DriverResult<TurnId> {
            Err(not_used())
        }
        async fn steer(&mut self, _input: TurnInput) -> DriverResult<()> {
            Err(not_used())
        }
        async fn interrupt(&mut self) -> DriverResult<()> {
            Err(not_used())
        }
        async fn compact(&mut self, _keep: Option<String>) -> DriverResult<()> {
            Err(not_used())
        }
        async fn answer_permission(&mut self, _id: PermissionId, _d: Decision) -> DriverResult<()> {
            Err(not_used())
        }
        async fn set_model(
            &mut self,
            _model: Option<&str>,
            _effort: Option<Effort>,
        ) -> DriverResult<()> {
            Err(not_used())
        }
        async fn set_permission_preset(&mut self, _preset: PermissionPreset) -> DriverResult<()> {
            Err(not_used())
        }
        /// Never returns: only the drop stops the child.
        async fn shutdown(&mut self) -> DriverResult<()> {
            self.shutdown_called.notify_one();
            std::future::pending().await
        }

        async fn describe_session(
            &mut self,
            _id: &crate::model::SessionId,
        ) -> crate::drivers::DriverResult<crate::drivers::SessionSummary> {
            Err(crate::drivers::DriverError::Unsupported("describe_session"))
        }
    }

    type Answer = oneshot::Receiver<Result<ModelList, SupervisorError>>;

    fn request(
        lists: &mut ModelLists,
        setup: &Setup,
        provider: &str,
        refresh: bool,
    ) -> (Option<ModelTask>, Answer) {
        let (reply, answer) = oneshot::channel();
        let task = lists.request(&setup.ctx, ProviderId::from(provider), refresh, reply);
        (task, answer)
    }

    fn model_ids(answer: Result<ModelList, SupervisorError>) -> Vec<String> {
        answer
            .unwrap()
            .models
            .into_iter()
            .map(|model| model.id)
            .collect()
    }

    /// The count of drivers that the model tasks of `fake` made.
    fn fake_drivers(setup: &Setup) -> usize {
        setup
            .fake
            .calls(&models_member(&ProviderId::from(FAKE)))
            .iter()
            .filter(|call| **call == FakeCall::ListModels)
            .count()
    }

    #[tokio::test]
    async fn a_list_comes_from_one_driver_and_stays_for_ten_minutes() {
        let setup = setup().await;
        let mut lists = ModelLists::default();
        let (task, answer) = request(&mut lists, &setup, FAKE, false);
        let done = task.expect("the first request starts a task").await;
        lists.on_task_end(done);
        assert_eq!(model_ids(answer.await.unwrap()), [FAKE_MODEL]);
        // The driver of the task listed the models, then shut down.
        assert_eq!(
            setup.fake.calls(&models_member(&ProviderId::from(FAKE))),
            [FakeCall::ListModels, FakeCall::Shutdown]
        );
        assert_eq!(setup.fake.members(), [MemberId::from("models:fake")]);
        assert!(setup.ctx.scratch_root.join("models-fake").is_dir());

        // A second call in 10 minutes starts no driver.
        setup.clock.advance(MODEL_LIST_TTL - Duration::from_secs(1));
        let (task, answer) = request(&mut lists, &setup, FAKE, false);
        assert!(task.is_none());
        assert_eq!(model_ids(answer.await.unwrap()), [FAKE_MODEL]);
        assert_eq!(fake_drivers(&setup), 1);

        // `refresh: true` starts one.
        let (task, answer) = request(&mut lists, &setup, FAKE, true);
        lists.on_task_end(task.expect("a refresh starts a task").await);
        assert_eq!(model_ids(answer.await.unwrap()), [FAKE_MODEL]);
        assert_eq!(fake_drivers(&setup), 2);

        // After 10 minutes the list is read again.
        setup.clock.advance(MODEL_LIST_TTL);
        let (task, answer) = request(&mut lists, &setup, FAKE, false);
        lists.on_task_end(task.expect("an old list starts a task").await);
        assert_eq!(model_ids(answer.await.unwrap()), [FAKE_MODEL]);
        assert_eq!(fake_drivers(&setup), 3);
        assert!(
            setup.fake.violations().is_empty(),
            "{:?}",
            setup.fake.violations()
        );
        assert_eq!(setup.fake.live_tasks(), 0);
    }

    #[tokio::test]
    async fn two_requests_at_the_same_time_share_one_task() {
        let setup = setup().await;
        let mut lists = ModelLists::default();
        let (task, first) = request(&mut lists, &setup, FAKE, false);
        let task = task.unwrap();
        // Also a refresh waits for the task that runs.
        let (none, second) = request(&mut lists, &setup, FAKE, false);
        assert!(none.is_none());
        let (none, third) = request(&mut lists, &setup, FAKE, true);
        assert!(none.is_none());
        lists.on_task_end(task.await);
        for answer in [first, second, third] {
            assert_eq!(model_ids(answer.await.unwrap()), [FAKE_MODEL]);
        }
        assert_eq!(fake_drivers(&setup), 1);
        // Another provider has its own task.
        let (task, _answer) = request(&mut lists, &setup, STAND_IN, false);
        assert!(task.is_some());
    }

    #[tokio::test]
    async fn a_failed_provider_gives_its_text_and_keeps_no_list() {
        let setup = setup().await;
        let mut lists = ModelLists::default();
        // The readiness check fails: the text of the provider error.
        setup
            .fake
            .set_credential_state(CredentialState::LoginNeeded);
        let expected = setup
            .ctx
            .providers
            .ready(&ProviderId::from(FAKE))
            .await
            .unwrap_err()
            .to_string();
        let (task, answer) = request(&mut lists, &setup, FAKE, false);
        lists.on_task_end(task.unwrap().await);
        assert_eq!(
            answer.await.unwrap(),
            Err(SupervisorError::Provider(expected))
        );
        assert_eq!(fake_drivers(&setup), 0);

        // An unknown provider.
        let (task, answer) = request(&mut lists, &setup, "nobody", false);
        lists.on_task_end(task.unwrap().await);
        assert_eq!(
            answer.await.unwrap(),
            Err(SupervisorError::Provider(
                "unknown provider nobody".to_owned()
            ))
        );

        // The driver fails: the text of the driver error.
        setup
            .stand_in
            .fail
            .store(true, std::sync::atomic::Ordering::SeqCst);
        let (task, answer) = request(&mut lists, &setup, STAND_IN, false);
        let done = task.unwrap();
        // Its `shutdown` never returns: the limit ends it, and the drop of
        // the driver stops the child. Move the clock only when `shutdown`
        // started (issue #249). Before that, the limit and the error of
        // `list_models` can be ready at the same poll, and `select!` then
        // picks one of them at random: the answer is the timeout text.
        let run = tokio::spawn(done);
        wait_for_children(&setup, 1).await;
        tokio::time::timeout(
            Duration::from_secs(10),
            setup.stand_in.shutdown_called.notified(),
        )
        .await
        .expect("the task calls shutdown after the failed list");
        setup.clock.advance(setup.ctx.limits.start);
        lists.on_task_end(run.await.unwrap());
        assert_eq!(
            answer.await.unwrap(),
            Err(SupervisorError::Provider(
                "protocol error: model/list failed: no models".to_owned()
            ))
        );
        wait_for_children(&setup, 0).await;

        // A failure removes an old list, so the next request reads again.
        setup
            .fake
            .set_credential_state(CredentialState::Subscription);
        let (task, answer) = request(&mut lists, &setup, FAKE, false);
        lists.on_task_end(task.unwrap().await);
        assert!(answer.await.unwrap().is_ok());
        setup
            .fake
            .set_credential_state(CredentialState::LoginNeeded);
        let (task, _answer) = request(&mut lists, &setup, FAKE, true);
        lists.on_task_end(task.unwrap().await);
        setup
            .fake
            .set_credential_state(CredentialState::Subscription);
        let (task, _answer) = request(&mut lists, &setup, FAKE, false);
        assert!(task.is_some(), "a failed refresh keeps no list");
    }

    #[tokio::test]
    async fn a_task_over_the_start_limit_gives_an_error_and_stops_its_child() {
        let setup = setup().await;
        let mut lists = ModelLists::default();
        let (task, answer) = request(&mut lists, &setup, STAND_IN, false);
        let run = tokio::spawn(task.unwrap());
        wait_for_children(&setup, 1).await;
        let owner = setup.spawner.live_children()[0].owner.clone();
        assert_eq!(owner, "models:stand-in");
        setup.clock.wait_for_sleep(|_| true).await;
        setup.clock.advance(setup.ctx.limits.start);
        lists.on_task_end(run.await.unwrap());
        assert_eq!(
            answer.await.unwrap(),
            Err(SupervisorError::Provider(format!(
                "the CLI of stand-in did not give its models in {} s",
                setup.ctx.limits.start.as_secs()
            )))
        );
        wait_for_children(&setup, 0).await;
    }

    /// The manager aborts a model task at its shutdown limit (review of PR
    /// #232, P3-3). The drop of the task drops the driver, and that stops
    /// the CLI process.
    #[tokio::test]
    async fn an_aborted_task_stops_the_process_of_its_driver() {
        let setup = setup().await;
        let mut lists = ModelLists::default();
        let (task, answer) = request(&mut lists, &setup, STAND_IN, false);
        let mut tasks = JoinSet::new();
        let handle = tasks.spawn(task.unwrap());
        wait_for_children(&setup, 1).await;
        let pid = setup.spawner.live_children()[0].leader.pid;
        assert!(process_runs(pid), "the child {pid} runs");
        handle.abort();
        let joined = tasks.join_next().await.unwrap();
        assert!(joined.unwrap_err().is_cancelled());
        lists.on_task_failed(&ProviderId::from(STAND_IN));
        assert_eq!(
            answer.await.unwrap(),
            Err(SupervisorError::Provider(MODEL_TASK_FAILED_TEXT.to_owned()))
        );
        wait_for_children(&setup, 0).await;
        assert!(
            eventually(|| !process_runs(pid)).await,
            "the child {pid} still runs"
        );
        // The next request starts a new task.
        let (task, _answer) = request(&mut lists, &setup, STAND_IN, false);
        assert!(task.is_some());
    }

    #[test]
    fn a_failed_task_answers_each_reply_that_waits() {
        let mut lists = ModelLists::default();
        let provider = ProviderId::from(FAKE);
        let (first, mut first_answer) = oneshot::channel();
        let (second, mut second_answer) = oneshot::channel();
        lists.waiting.insert(provider.clone(), vec![first, second]);
        lists.on_task_failed(&provider);
        for answer in [first_answer.try_recv(), second_answer.try_recv()] {
            assert_eq!(
                answer.unwrap(),
                Err(SupervisorError::Provider(MODEL_TASK_FAILED_TEXT.to_owned()))
            );
        }
        assert!(lists.waiting.is_empty());
        // A task end with no reply that waits changes nothing but the cache.
        lists.on_task_end(ModelsDone {
            provider: provider.clone(),
            result: Ok(ModelList {
                models: Vec::new(),
                from_fallback: false,
            }),
            read_at: Duration::ZERO,
        });
        assert!(lists.cache.contains_key(&provider));
    }

    async fn eventually(mut check: impl FnMut() -> bool) -> bool {
        let deadline = tokio::time::Instant::now() + Duration::from_secs(10);
        while tokio::time::Instant::now() < deadline {
            if check() {
                return true;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        check()
    }

    async fn wait_for_children(setup: &Setup, count: usize) {
        assert!(
            eventually(|| setup.spawner.live_children().len() == count).await,
            "live children: {:?}",
            setup.spawner.live_children()
        );
    }

    /// `true` when the process runs. `ps` reads it, so that the test needs
    /// no `unsafe`.
    fn process_runs(pid: u32) -> bool {
        if !platform::UNIX_PROCESSES {
            // Windows has no `ps`. A process that exited has no facts.
            return platform::facts(pid).is_some();
        }
        let output = std::process::Command::new("ps")
            .args(["-o", "stat=", "-p", &pid.to_string()])
            .output()
            .unwrap();
        let stat = String::from_utf8_lossy(&output.stdout);
        // A zombie does not run.
        output.status.success() && !stat.trim().is_empty() && !stat.trim().starts_with('Z')
    }

    /// M4: an environment that differs from `ProviderService::env()`, for the
    /// tests of `docs/design-m4.md`, section 6.3 ("The supervisor builds
    /// each `DriverContext` from `ReadyProvider`").
    fn marked_env() -> Arc<crate::cli_env::AgentEnv> {
        let mut vars = std::collections::BTreeMap::new();
        vars.insert("AICHATROOMS_TEST_MARK".into(), "ready".into());
        Arc::new(crate::cli_env::AgentEnv::from_vars(vars))
    }

    /// M4 (`docs/design-m4.md`, section 6.3): the driver of a model task gets
    /// the environment and the route of `ReadyProvider`, not
    /// `ProviderService::env()`.
    #[tokio::test]
    async fn a_model_task_gives_the_driver_the_environment_and_route_of_ready_provider() {
        let dir = tempfile::tempdir().unwrap();
        let (ctx, _hub, _provider, fake) =
            crate::supervisor::actor::tests::test_context(&dir).await;
        let marked = marked_env();
        ctx.providers
            .override_ready_env(Arc::clone(&marked), crate::model::Route::ApiKey);
        let done = model_task(ctx.clone(), ProviderId::from("fake")).await;
        assert!(done.result.is_ok(), "{:?}", done.result);
        let creates = fake.creates(&models_member(&ProviderId::from("fake")));
        assert_eq!(creates.len(), 1);
        assert!(Arc::ptr_eq(&creates[0].env, &marked));
        assert!(!Arc::ptr_eq(&creates[0].env, &ctx.providers.env()));
        assert_eq!(creates[0].route, crate::model::Route::ApiKey);
    }

    /// M4 (`docs/design-m4.md`, section 5.4): the cache and the reply carry
    /// the mark `from_fallback` of the driver.
    #[tokio::test]
    async fn the_cache_keeps_the_mark_of_the_fallback_list() {
        let setup = setup().await;
        let mut lists = ModelLists::default();
        let provider = ProviderId::from(FAKE);
        let list = ModelList {
            models: Vec::new(),
            from_fallback: true,
        };
        lists.on_task_end(ModelsDone {
            provider: provider.clone(),
            result: Ok(list.clone()),
            read_at: setup.ctx.clock.now(),
        });
        let (task, mut answer) = request(&mut lists, &setup, FAKE, false);
        assert!(task.is_none(), "the list comes from the cache");
        assert_eq!(answer.try_recv().unwrap(), Ok(list));
    }
}
