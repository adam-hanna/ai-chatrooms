//! The core and its startup.
//!
//! The core starts in a background task, so that the window opens at once. Tauri
//! commands wait for the startup through [`CoreState::ready`]. When the startup is
//! complete, the core sends the `core://ready` event.
//!
//! An event that the core sends before the UI listens is lost. Thus the UI first
//! listens to the events and then calls a command for the current state.
//!
//! Later startup work, for example the reset of deliveries left `in_turn`
//! (PRD 5), goes into [`Core::start`]. Each step that waits for something outside
//! the core, such as a child process, must have its own time limit. Commands wait
//! until the startup ends, so a step that never ends blocks the UI. A panic in the
//! startup task is reported as a startup failure (see [`run_guarded`]).

use std::fmt;
use std::future::Future;
use std::path::Path;
use std::sync::Arc;

use tauri::{AppHandle, Manager, Runtime};
use tokio::sync::{mpsc, watch};
use tokio::task::JoinHandle;

use crate::bus_mcp::BusServer;
use crate::cli_env::{ProviderOptions, ProviderService};
use crate::commands::AppInfo;
use crate::data_dir::{self, Build};
use crate::error::{Error, Result};
use crate::events::{self, EventSink, TauriSink};
use crate::hub::HubHandle;
use crate::process::ProcessManager;
use crate::store::{DATABASE_FILE, Store};
use crate::supervisor::{SupervisorHandle, supervisor_channel};

/// The running core: the composition root (`docs/design.md`, section 4.4).
/// Commands reach each part through its accessor.
pub struct Core {
    name: String,
    version: String,
    store: Store,
    hub: HubHandle,
    supervisors: SupervisorHandle,
    providers: Arc<ProviderService>,
    events: Arc<dyn EventSink>,
    bus: Option<Arc<BusServer>>,
    processes: Option<Arc<ProcessManager>>,
    /// What [`Core::abort`] stops. One lock for the whole call, so that two
    /// calls do not share the work, and the state stays in the core until the
    /// work is done, so that a cancelled call loses nothing.
    stop: tokio::sync::Mutex<StopState>,
    /// Gives a token while the core runs.
    weak: WeakCoreToken,
}

/// The work that `Core::abort` has not done yet.
struct StopState {
    /// The tasks that did not stop yet.
    tasks: Vec<JoinHandle<()>>,
    /// The token of the core itself, so that `Core::token` works while the
    /// core runs. `abort` drops it.
    own: Option<CoreToken>,
    /// Closes when the last [`CoreToken`] is dropped. `None` when that was
    /// seen.
    liveness: Option<mpsc::Receiver<()>>,
}

/// A liveness token of one core. Each task of the core that is not in
/// [`CoreParts::tasks`] holds a clone: each member actor, and each task of a
/// driver or of the bus. [`Core::abort`] returns only when each clone is
/// dropped, that is, when each such task has stopped. A clone sends nothing:
/// only its drop counts.
#[derive(Debug, Clone)]
pub struct CoreToken {
    alive: mpsc::Sender<()>,
}

impl CoreToken {
    /// A weak form that does not keep the core alive. Code that starts tasks
    /// later (for example a driver factory of a test) keeps the weak form and
    /// gives each new task an upgraded token.
    pub fn downgrade(&self) -> WeakCoreToken {
        WeakCoreToken {
            alive: self.alive.downgrade(),
        }
    }
}

/// A [`CoreToken`] that does not keep the core alive.
#[derive(Debug, Clone)]
pub struct WeakCoreToken {
    alive: mpsc::WeakSender<()>,
}

impl WeakCoreToken {
    /// A token, while a task of the core still holds one. `None` when the core
    /// is stopped or each of its tasks is gone.
    pub fn upgrade(&self) -> Option<CoreToken> {
        self.alive.upgrade().map(|alive| CoreToken { alive })
    }
}

/// The parts of a [`Core`]. Tests of the commands build a core from handles
/// with [`CoreParts::new`] and [`Core::from_parts`].
///
/// The struct is `non_exhaustive`: code outside the crate (the integration
/// tests) must use [`CoreParts::new`] and the `with_*` methods, so that a later
/// part with a default breaks no test.
#[non_exhaustive]
pub struct CoreParts {
    pub name: String,
    pub version: String,
    pub store: Store,
    pub hub: HubHandle,
    pub supervisors: SupervisorHandle,
    pub providers: Arc<ProviderService>,
    pub events: Arc<dyn EventSink>,
    /// The bus MCP server. `None` in tests of the commands.
    pub bus: Option<Arc<BusServer>>,
    /// The process manager. `None` in tests of the commands.
    pub processes: Option<Arc<ProcessManager>>,
    /// The tasks of the core: the hub task, the supervisor manager task, and
    /// each other task that the core starts. `Core::abort` aborts them. A task
    /// that starts tasks of its own keeps them in a `JoinSet` (the manager
    /// keeps the member actors so), so that its abort also aborts them
    /// (`docs/design.md`, section 4.4).
    pub tasks: Vec<JoinHandle<()>>,
    /// The first token. `Core::from_parts` drops it.
    token: CoreToken,
    liveness: mpsc::Receiver<()>,
}

impl CoreParts {
    /// The parts that each core has. The other parts are empty.
    pub fn new(
        name: impl Into<String>,
        version: impl Into<String>,
        store: Store,
        hub: HubHandle,
        supervisors: SupervisorHandle,
        providers: Arc<ProviderService>,
        events: Arc<dyn EventSink>,
    ) -> Self {
        let (alive, liveness) = mpsc::channel(1);
        Self {
            token: CoreToken { alive },
            liveness,
            name: name.into(),
            version: version.into(),
            store,
            hub,
            supervisors,
            providers,
            events,
            bus: None,
            processes: None,
            tasks: Vec::new(),
        }
    }

    /// Adds the bus server.
    #[must_use]
    pub fn with_bus(mut self, bus: Arc<BusServer>) -> Self {
        self.bus = Some(bus);
        self
    }

    /// Adds the process manager.
    #[must_use]
    pub fn with_processes(mut self, processes: Arc<ProcessManager>) -> Self {
        self.processes = Some(processes);
        self
    }

    /// Adds the task of an actor.
    #[must_use]
    pub fn with_task(mut self, task: JoinHandle<()>) -> Self {
        self.tasks.push(task);
        self
    }

    /// A new liveness token of this core. Give one to each task of the core
    /// that is not in `tasks`, before the core is built.
    pub fn token(&self) -> CoreToken {
        self.token.clone()
    }
}

impl fmt::Debug for Core {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Core")
            .field("name", &self.name)
            .field("version", &self.version)
            .field("store", &self.store)
            .finish_non_exhaustive()
    }
}

impl Core {
    /// Opens the database in `data_dir` and runs the migrations.
    ///
    /// `name` and `version` are the product name and the version of the app.
    ///
    /// Wave 0 (#56): the core has the store and the provider service with no
    /// factory. The hub and the supervisor handles are not connected, so each
    /// call to them returns "stopped". Issue #74 writes the ten startup steps
    /// of `docs/design.md`, section 4.4, and `Core::start_with`.
    ///
    /// `providers` says where the environment of the agents comes from: the
    /// entry point of the app (`setup` in `lib.rs`) gives the login shell, a
    /// test gives a probe result.
    ///
    /// # Errors
    ///
    /// Returns an error when the store does not open.
    pub async fn start(
        name: String,
        version: String,
        data_dir: &Path,
        events: Arc<dyn EventSink>,
        providers: ProviderOptions,
    ) -> Result<Self> {
        let path = data_dir.join(DATABASE_FILE);
        tracing::info!(database = %path.display(), "opening the store");
        let store = Store::open(&path).await?;
        let providers =
            ProviderService::start_with(Vec::new(), store.clone(), Arc::clone(&events), providers)
                .await;
        // Handles with no task behind them: each call returns "stopped".
        let (hub, _) = HubHandle::channel(1);
        let (supervisors, _) = supervisor_channel();
        Ok(Self::from_parts(CoreParts::new(
            name,
            version,
            store,
            hub,
            supervisors,
            providers,
            events,
        )))
    }

    /// Builds a core from its parts. Tests of the commands use it.
    pub fn from_parts(parts: CoreParts) -> Self {
        Self {
            name: parts.name,
            version: parts.version,
            store: parts.store,
            hub: parts.hub,
            supervisors: parts.supervisors,
            providers: parts.providers,
            events: parts.events,
            bus: parts.bus,
            processes: parts.processes,
            weak: parts.token.downgrade(),
            stop: tokio::sync::Mutex::new(StopState {
                tasks: parts.tasks,
                own: Some(parts.token),
                liveness: Some(parts.liveness),
            }),
        }
    }

    /// A liveness token of this core. A test gives it, or
    /// [`Core::weak_token`], to code that starts tasks of the core, for example
    /// `FakeControl::hold_core_token`. This works also for a core from
    /// `Core::start_with`, which shows no `CoreParts`.
    ///
    /// It gives `Some` while the core runs, and also while an `abort` waits or
    /// after a cancelled `abort`, as long as a task still holds a token. It
    /// gives `None` when a completed `abort` returned. A drop of a `Core` is
    /// not an `abort`: the tasks of a core dropped with no `abort` stay alive,
    /// and its weak token still gives a token while one of them holds one.
    pub fn token(&self) -> Option<CoreToken> {
        self.weak.upgrade()
    }

    /// The weak form of the token of this core. It does not keep the core
    /// alive.
    pub fn weak_token(&self) -> WeakCoreToken {
        self.weak.clone()
    }

    /// Stops the core with no shutdown step: the test equivalent of a kill
    /// (issue #75).
    ///
    /// It aborts each task of [`CoreParts::tasks`], waits until each one has
    /// stopped, drops the token of the core itself, and then waits until each
    /// other [`CoreToken`] of the core is dropped. The tasks that the aborted
    /// tasks own (the member actors in the `JoinSet` of the manager, and
    /// through them their drivers) stop with them and drop their tokens. Thus,
    /// when `abort` returns, no task of the core that holds a token runs. Then
    /// it stops the bus server, so that no URL of this core gets an answer.
    ///
    /// Each call returns only when that is true, also two calls at the same
    /// time (the second one waits for the first one). A call that is
    /// cancelled (a time limit) loses nothing: the next call continues the
    /// work. A call after the work is done returns at once.
    ///
    /// What `abort` does not stop:
    ///
    /// - Child processes. After a real kill the watchdog and the startup sweep
    ///   stop them (`docs/design.md`, section 4.5).
    /// - Blocking work that a task started (`spawn_blocking`), and a database
    ///   statement that sqlx already gave to its SQLite thread: they continue
    ///   to their end. A commit can thus land after `abort` returned. Move a
    ///   `CoreToken` into a `spawn_blocking` closure that `abort` must wait
    ///   for.
    ///
    /// A task that holds a token and is not owned by an aborted task makes
    /// `abort` wait without end: that is a leak of the core, and a test with a
    /// time limit shows it. Do not call `abort` from a task of the core: the
    /// call aborts its own task and does not complete.
    pub async fn abort(&self) {
        let mut stop = self.stop.lock().await;
        for task in &stop.tasks {
            task.abort();
        }
        while let Some(task) = stop.tasks.last_mut() {
            // An aborted task gives a cancel error. A task that ended first
            // gives its own result. Both mean that it has stopped. The handle
            // leaves the list only after that, in the same poll.
            let _ = task.await;
            stop.tasks.pop();
        }
        stop.own = None;
        if let Some(liveness) = stop.liveness.as_mut() {
            // No token sends. `recv` returns `None` when the last one is gone.
            // It is safe to cancel: the receiver stays for the next call.
            while liveness.recv().await.is_some() {}
            stop.liveness = None;
        }
        if let Some(bus) = &self.bus {
            bus.stop().await;
        }
    }

    /// Returns the facts about the app that the UI shows.
    ///
    /// # Errors
    ///
    /// Returns an error when the schema version cannot be read.
    pub async fn app_info(&self) -> Result<AppInfo> {
        Ok(AppInfo {
            name: self.name.clone(),
            version: self.version.clone(),
            schema_version: self.store.schema_version().await?,
        })
    }

    /// Returns the store.
    pub fn store(&self) -> &Store {
        &self.store
    }

    /// Returns the handle of the hub.
    pub fn hub(&self) -> &HubHandle {
        &self.hub
    }

    /// Returns the handle of the supervisor manager.
    pub fn supervisors(&self) -> &SupervisorHandle {
        &self.supervisors
    }

    /// Returns the provider service.
    pub fn providers(&self) -> &Arc<ProviderService> {
        &self.providers
    }

    /// Returns the event sink.
    pub fn events(&self) -> &Arc<dyn EventSink> {
        &self.events
    }

    /// Returns the bus server, when the core has one.
    pub fn bus(&self) -> Option<&Arc<BusServer>> {
        self.bus.as_ref()
    }

    /// Returns the process manager, when the core has one.
    pub fn processes(&self) -> Option<&Arc<ProcessManager>> {
        self.processes.as_ref()
    }
}

/// The startup status of the core.
#[derive(Debug, Clone)]
enum Status {
    Starting,
    Ready(Arc<Core>),
    Failed(String),
}

/// The Tauri state that gives commands access to the core.
#[derive(Debug)]
pub struct CoreState {
    status: watch::Sender<Status>,
}

impl Default for CoreState {
    fn default() -> Self {
        Self::new()
    }
}

impl CoreState {
    /// Creates the state of a core that is starting.
    pub fn new() -> Self {
        Self {
            status: watch::Sender::new(Status::Starting),
        }
    }

    /// Waits until the startup ends. Returns the core.
    ///
    /// # Errors
    ///
    /// Returns [`Error::Startup`] when the startup failed.
    pub async fn ready(&self) -> Result<Arc<Core>> {
        let mut status = self.status.subscribe();
        let status = status
            .wait_for(|status| !matches!(status, Status::Starting))
            .await
            .map_err(|_| Error::Startup("the startup task stopped".to_owned()))?;
        match &*status {
            Status::Ready(core) => Ok(Arc::clone(core)),
            Status::Failed(reason) => Err(Error::Startup(reason.clone())),
            Status::Starting => Err(Error::Startup("the core is still starting".to_owned())),
        }
    }

    /// Sets the core as ready. [`start_in`] calls it after a startup. Tests
    /// of the commands call it with a core from [`Core::from_parts`]. On a
    /// state that is already ready it replaces the core and stops nothing:
    /// stop the earlier core first.
    pub fn set_ready(&self, core: Arc<Core>) {
        self.set(Status::Ready(core));
    }

    /// Sets the startup as failed with this reason. Tests use it.
    pub fn set_failed(&self, reason: impl Into<String>) {
        self.set(Status::Failed(reason.into()));
    }

    /// Returns the core if the startup is complete. It does not wait.
    pub fn current(&self) -> Option<Arc<Core>> {
        match &*self.status.borrow() {
            Status::Ready(core) => Some(Arc::clone(core)),
            Status::Starting | Status::Failed(_) => None,
        }
    }

    fn set(&self, status: Status) {
        self.status.send_replace(status);
    }

    /// Sets the status to failed, but only while the core is still starting.
    fn fail_if_starting(&self, reason: String) {
        self.status.send_if_modified(|status| {
            if matches!(status, Status::Starting) {
                *status = Status::Failed(reason);
                true
            } else {
                false
            }
        });
    }
}

/// Runs `startup` in its own task. If the task panics before it sets the
/// status, the status becomes failed, so that commands do not wait forever.
pub async fn run_guarded<R, F>(app: AppHandle<R>, startup: F)
where
    R: Runtime,
    F: Future<Output = ()> + Send + 'static,
{
    let task = tauri::async_runtime::spawn(startup);
    if let Err(error) = task.await {
        tracing::error!(%error, "the startup task stopped");
        match app.try_state::<CoreState>() {
            Some(state) => state.fail_if_starting(format!("the startup task stopped: {error}")),
            None => tracing::error!("the app does not manage a CoreState"),
        }
    }
}

/// Starts the core in the data directory of `crate::data_dir`.
///
/// Call it once, from a background task (see [`run_guarded`]). The app must
/// manage a [`CoreState`].
pub async fn start<R: Runtime>(app: &AppHandle<R>, providers: ProviderOptions) {
    // Read the variable here, once. Never log the environment.
    let override_value = std::env::var_os(data_dir::DATA_DIR_VAR);
    let resolved = data_dir::resolve(override_value, Build::CURRENT, || {
        Ok(app.path().app_data_dir()?)
    });
    match resolved {
        Ok((dir, source)) => {
            tracing::info!(data_dir = %dir.display(), ?source, "data directory");
            start_in(app, &dir, providers).await;
        }
        Err(error) => fail(app, &error),
    }
}

/// Starts the core with its database in `data_dir`. Tests use a temporary
/// directory.
///
/// The function sets the status in [`CoreState`]. On success, it sends the
/// `core://ready` event.
pub async fn start_in<R: Runtime>(app: &AppHandle<R>, data_dir: &Path, providers: ProviderOptions) {
    let package = app.package_info();
    let sink: Arc<dyn EventSink> = Arc::new(TauriSink::new(app.clone()));
    let started = Core::start(
        package.name.clone(),
        package.version.to_string(),
        data_dir,
        sink,
        providers,
    )
    .await;
    let core = match started {
        Ok(core) => Arc::new(core),
        Err(error) => return fail(app, &error),
    };

    let info = match core.app_info().await {
        Ok(info) => info,
        Err(error) => return fail(app, &error),
    };

    let Some(state) = app.try_state::<CoreState>() else {
        tracing::error!("the app does not manage a CoreState");
        return;
    };
    state.set_ready(core);
    tracing::info!(schema_version = info.schema_version, "the core is ready");

    if let Err(error) = events::emit_core_ready(app, &info) {
        tracing::error!(%error, "cannot send the core ready event");
    }
}

fn fail<R: Runtime>(app: &AppHandle<R>, error: &Error) {
    tracing::error!(%error, "the core did not start");
    match app.try_state::<CoreState>() {
        Some(state) => state.set(Status::Failed(error.to_string())),
        None => tracing::error!("the app does not manage a CoreState"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::events::RecordingSink;
    use crate::supervisor::supervisor_channel;

    async fn core(dir: &Path, task: JoinHandle<()>) -> Arc<Core> {
        let base = base(dir).await;
        Arc::new(Core::from_parts(parts(&base).with_task(task)))
    }

    fn idle_task() -> JoinHandle<()> {
        tokio::spawn(std::future::pending::<()>())
    }

    #[tokio::test]
    async fn set_ready_gives_the_core_to_each_waiting_command() {
        let dir = tempfile::tempdir().unwrap();
        let state = Arc::new(CoreState::new());
        let waiter = {
            let state = Arc::clone(&state);
            tokio::spawn(async move { state.ready().await.map(|core| core.name.clone()) })
        };
        state.set_ready(core(dir.path(), idle_task()).await);
        assert_eq!(waiter.await.unwrap().unwrap(), "n");
        assert!(state.current().is_some());
        assert!(state.current().unwrap().bus().is_none());
    }

    #[tokio::test]
    async fn set_failed_gives_a_startup_error() {
        let state = CoreState::new();
        state.set_failed("no disk");
        let error = state.ready().await.unwrap_err();
        assert!(error.to_string().contains("no disk"), "{error}");
    }

    /// Counts the busy tasks that run now.
    #[derive(Clone, Default)]
    struct Running(Arc<std::sync::atomic::AtomicUsize>);

    struct RunningGuard(Arc<std::sync::atomic::AtomicUsize>);

    impl Drop for RunningGuard {
        fn drop(&mut self) {
            self.0.fetch_sub(1, std::sync::atomic::Ordering::SeqCst);
        }
    }

    impl Running {
        fn count(&self) -> usize {
            self.0.load(std::sync::atomic::Ordering::SeqCst)
        }

        /// A task that is never idle: it yields in a loop, so that on a
        /// multi-thread runtime it is often in a poll when the abort comes.
        /// It counts from its creation to its drop.
        fn busy(&self) -> impl std::future::Future<Output = ()> + Send + 'static {
            self.0.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
            let guard = RunningGuard(Arc::clone(&self.0));
            async move {
                let _guard = guard;
                loop {
                    tokio::task::yield_now().await;
                }
            }
        }
    }

    async fn abort_in_time(core: &Core) {
        tokio::time::timeout(std::time::Duration::from_secs(10), core.abort())
            .await
            .expect("abort returns");
    }

    async fn base(dir: &Path) -> (Store, Arc<ProviderService>, Arc<dyn EventSink>) {
        let store = Store::open(&dir.join(DATABASE_FILE)).await.unwrap();
        let events: Arc<dyn EventSink> = Arc::new(RecordingSink::new());
        let providers = ProviderService::start_with(
            Vec::new(),
            store.clone(),
            Arc::clone(&events),
            crate::cli_env::ProviderOptions::for_fake_providers(Default::default(), &[]),
        )
        .await;
        (store, providers, events)
    }

    fn parts(base: &(Store, Arc<ProviderService>, Arc<dyn EventSink>)) -> CoreParts {
        let (hub, _rx) = HubHandle::channel(1);
        let (supervisors, _rx) = supervisor_channel();
        CoreParts::new(
            "n",
            "v",
            base.0.clone(),
            hub,
            supervisors,
            Arc::clone(&base.1),
            Arc::clone(&base.2),
        )
    }

    /// Round 1 review of PR #83, P2-2: `abort` returns only when each task of
    /// `CoreParts::tasks` has stopped. With no wait for the handles, a busy
    /// task on another worker is still alive in some rounds.
    #[tokio::test(flavor = "multi_thread", worker_threads = 4)]
    async fn abort_returns_when_each_task_of_the_core_has_stopped() {
        let dir = tempfile::tempdir().unwrap();
        let base = base(dir.path()).await;
        for round in 0..200 {
            let running = Running::default();
            let mut parts = parts(&base);
            for _ in 0..4 {
                parts = parts.with_task(tokio::spawn(running.busy()));
            }
            let core = Core::from_parts(parts);
            tokio::task::yield_now().await;
            abort_in_time(&core).await;
            assert_eq!(running.count(), 0, "round {round}: a task runs after abort");
        }
    }

    /// Round 1 review of PR #83, P2-2: the member actors that the manager
    /// keeps in a `JoinSet` hold a token, and `abort` waits for each token.
    /// With no wait for the tokens, an actor is still alive in some rounds.
    #[tokio::test(flavor = "multi_thread", worker_threads = 4)]
    async fn abort_returns_when_each_task_with_a_token_has_stopped() {
        let dir = tempfile::tempdir().unwrap();
        let base = base(dir.path()).await;
        const ACTORS: usize = 50;
        for round in 0..200 {
            let running = Running::default();
            let started = Arc::new(std::sync::atomic::AtomicUsize::new(0));
            let parts = parts(&base);
            let actors: Vec<_> = (0..ACTORS)
                .map(|_| (parts.token(), running.busy(), Arc::clone(&started)))
                .collect();
            let manager = tokio::spawn(async move {
                let mut set = tokio::task::JoinSet::new();
                for (token, actor, started) in actors {
                    set.spawn(async move {
                        let _token = token;
                        started.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
                        actor.await;
                    });
                }
                std::future::pending::<()>().await;
                drop(set);
            });
            let core = Core::from_parts(parts.with_task(manager));
            // Abort only when each actor runs.
            while started.load(std::sync::atomic::Ordering::SeqCst) < ACTORS {
                tokio::task::yield_now().await;
            }
            abort_in_time(&core).await;
            assert_eq!(
                running.count(),
                0,
                "round {round}: an actor runs after abort"
            );
        }
    }

    #[tokio::test]
    async fn abort_is_safe_two_times_and_with_no_task() {
        let dir = tempfile::tempdir().unwrap();
        let base = base(dir.path()).await;
        let core = Core::from_parts(parts(&base));
        abort_in_time(&core).await;
        abort_in_time(&core).await;
    }

    #[tokio::test]
    async fn the_core_gives_a_token_while_it_runs_and_none_after_abort() {
        let dir = tempfile::tempdir().unwrap();
        let base = base(dir.path()).await;
        let parts = parts(&base);
        let weak = parts.token().downgrade();
        let core = Core::from_parts(parts);
        // A core from `Core::start_with` shows no `CoreParts`: it gives the
        // token itself.
        let token = core.token().expect("the core runs");
        drop(token);
        assert!(weak.upgrade().is_some());
        assert!(core.weak_token().upgrade().is_some());
        abort_in_time(&core).await;
        // The weak token does not keep the core: after `abort` it is gone.
        assert!(weak.upgrade().is_none());
        assert!(core.token().is_none());
    }

    /// Review of PR #96, P2-2: a cancelled call loses nothing. The next call
    /// waits for the same token. With the old body (the receiver taken out at
    /// the start of the call) the next call returns at once.
    #[tokio::test]
    async fn a_cancelled_abort_loses_nothing() {
        let dir = tempfile::tempdir().unwrap();
        let base = base(dir.path()).await;
        let parts = parts(&base);
        let token = parts.token();
        let core = Arc::new(Core::from_parts(parts));
        // A token with an owner that does not stop: `abort` waits.
        assert!(
            tokio::time::timeout(std::time::Duration::from_millis(50), core.abort())
                .await
                .is_err()
        );
        let again = tokio::spawn({
            let core = Arc::clone(&core);
            async move { core.abort().await }
        });
        tokio::time::sleep(std::time::Duration::from_millis(50)).await;
        assert!(
            !again.is_finished(),
            "a second call waits for the same token"
        );
        drop(token);
        tokio::time::timeout(std::time::Duration::from_secs(10), again)
            .await
            .expect("abort returns after the token is gone")
            .unwrap();
    }

    /// Review of PR #96, P2-1: two calls at the same time each return only
    /// when no task of the core runs.
    #[tokio::test(flavor = "multi_thread", worker_threads = 4)]
    async fn two_aborts_at_the_same_time_each_wait_for_each_task() {
        let dir = tempfile::tempdir().unwrap();
        let base = base(dir.path()).await;
        const ACTORS: usize = 50;
        for round in 0..200 {
            let running = Running::default();
            let started = Arc::new(std::sync::atomic::AtomicUsize::new(0));
            let parts = parts(&base);
            let actors: Vec<_> = (0..ACTORS)
                .map(|_| (parts.token(), running.busy(), Arc::clone(&started)))
                .collect();
            let manager = tokio::spawn(async move {
                let mut set = tokio::task::JoinSet::new();
                for (token, actor, started) in actors {
                    set.spawn(async move {
                        let _token = token;
                        started.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
                        actor.await;
                    });
                }
                std::future::pending::<()>().await;
                drop(set);
            });
            let core = Core::from_parts(parts.with_task(manager));
            while started.load(std::sync::atomic::Ordering::SeqCst) < ACTORS {
                tokio::task::yield_now().await;
            }
            let first = async {
                abort_in_time(&core).await;
                running.count()
            };
            let second = async {
                abort_in_time(&core).await;
                running.count()
            };
            let (first, second) = tokio::join!(first, second);
            assert_eq!(
                (first, second),
                (0, 0),
                "round {round}: a caller returned early"
            );
        }
    }
}
