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
use std::sync::{Arc, Mutex, PoisonError};

use tauri::{AppHandle, Manager, Runtime};
use tokio::sync::watch;
use tokio::task::JoinHandle;

use crate::bus_mcp::BusServer;
use crate::cli_env::ProviderService;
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
    tasks: Mutex<Vec<JoinHandle<()>>>,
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
        Self {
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
    /// # Errors
    ///
    /// Returns an error when the store does not open.
    pub async fn start(
        name: String,
        version: String,
        data_dir: &Path,
        events: Arc<dyn EventSink>,
    ) -> Result<Self> {
        let path = data_dir.join(DATABASE_FILE);
        tracing::info!(database = %path.display(), "opening the store");
        let store = Store::open(&path).await?;
        let providers =
            ProviderService::start(Vec::new(), store.clone(), Arc::clone(&events)).await;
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
            tasks: Mutex::new(parts.tasks),
        }
    }

    /// Stops the core with no shutdown step: the test equivalent of a kill
    /// (issue #75). The store stays as the last commit left it.
    ///
    /// It aborts each task of [`CoreParts::tasks`] and returns when each one
    /// has stopped. The tasks that they keep in a `JoinSet` (the member
    /// actors of the manager) get the abort at the same time. Then it stops
    /// the bus server, so that no URL of this core gets an answer. It does
    /// not stop child processes: after a real kill the watchdog and the
    /// startup sweep do that (`docs/design.md`, section 4.5). It is safe to
    /// call two times.
    pub async fn abort(&self) {
        let tasks: Vec<JoinHandle<()>> = self
            .tasks
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .drain(..)
            .collect();
        for task in &tasks {
            task.abort();
        }
        for task in tasks {
            // An aborted task gives a cancel error. A task that ended first
            // gives its own result. Both mean that it has stopped.
            let _ = task.await;
        }
        // Let the tasks that the aborted tasks kept in a `JoinSet` run their
        // cancellation.
        tokio::task::yield_now().await;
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
pub async fn start<R: Runtime>(app: &AppHandle<R>) {
    // Read the variable here, once. Never log the environment.
    let override_value = std::env::var_os(data_dir::DATA_DIR_VAR);
    let resolved = data_dir::resolve(override_value, Build::CURRENT, || {
        Ok(app.path().app_data_dir()?)
    });
    match resolved {
        Ok((dir, source)) => {
            tracing::info!(data_dir = %dir.display(), ?source, "data directory");
            start_in(app, &dir).await;
        }
        Err(error) => fail(app, &error),
    }
}

/// Starts the core with its database in `data_dir`. Tests use a temporary
/// directory.
///
/// The function sets the status in [`CoreState`]. On success, it sends the
/// `core://ready` event.
pub async fn start_in<R: Runtime>(app: &AppHandle<R>, data_dir: &Path) {
    let package = app.package_info();
    let sink: Arc<dyn EventSink> = Arc::new(TauriSink::new(app.clone()));
    let started = Core::start(
        package.name.clone(),
        package.version.to_string(),
        data_dir,
        sink,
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
        let store = Store::open(&dir.join(DATABASE_FILE)).await.unwrap();
        let events: Arc<dyn EventSink> = Arc::new(RecordingSink::new());
        let providers = ProviderService::start_with(
            Vec::new(),
            store.clone(),
            Arc::clone(&events),
            crate::cli_env::ProviderOptions::for_fake_providers(Default::default(), &[]),
        )
        .await;
        let (hub, _rx) = HubHandle::channel(1);
        let (supervisors, _rx) = supervisor_channel();
        let parts =
            CoreParts::new("n", "v", store, hub, supervisors, providers, events).with_task(task);
        Arc::new(Core::from_parts(parts))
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

    /// A task that stays alive until it is aborted. Its receiver closes when
    /// the task has stopped.
    fn watched_task() -> (JoinHandle<()>, tokio::sync::oneshot::Receiver<()>) {
        let (alive, stopped) = tokio::sync::oneshot::channel::<()>();
        let task = tokio::spawn(async move {
            let _alive = alive;
            std::future::pending::<()>().await;
        });
        (task, stopped)
    }

    /// Tells if the task of `stopped` has stopped, with a short deadline.
    async fn has_stopped(stopped: &mut tokio::sync::oneshot::Receiver<()>) -> bool {
        tokio::time::timeout(std::time::Duration::from_secs(5), stopped)
            .await
            .is_ok_and(|result| result.is_err())
    }

    #[tokio::test]
    async fn after_abort_no_task_of_the_core_is_alive() {
        let dir = tempfile::tempdir().unwrap();
        // A task of `with_task`, as the hub task.
        let (hub_task, mut hub_stopped) = watched_task();
        // A task that keeps its own tasks in a `JoinSet`, as the supervisor
        // manager keeps the member actors.
        let (child_alive, child_stopped): (Vec<_>, Vec<_>) = (0..3)
            .map(|_| tokio::sync::oneshot::channel::<()>())
            .unzip();
        let manager = tokio::spawn(async move {
            let mut actors = tokio::task::JoinSet::new();
            for alive in child_alive {
                actors.spawn(async move {
                    let _alive = alive;
                    std::future::pending::<()>().await;
                });
            }
            std::future::pending::<()>().await;
            drop(actors);
        });
        let core = core(dir.path(), hub_task).await;
        core.tasks.lock().unwrap().push(manager);

        core.abort().await;

        // The direct tasks stopped before `abort` returned.
        assert!(matches!(
            hub_stopped.try_recv(),
            Err(tokio::sync::oneshot::error::TryRecvError::Closed)
        ));
        for mut stopped in child_stopped {
            assert!(
                has_stopped(&mut stopped).await,
                "a member actor stays alive"
            );
        }
        assert!(core.tasks.lock().unwrap().is_empty());
        // A second call is safe.
        core.abort().await;
    }
}
