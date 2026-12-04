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
use tokio::sync::watch;

use crate::cli_env::ProviderService;
use crate::commands::AppInfo;
use crate::data_dir::{self, Build};
use crate::error::{Error, Result};
use crate::events::{self, EventSink, TauriSink};
use crate::hub::HubHandle;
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
}

/// The parts of a [`Core`]. Tests of the commands build a core from handles
/// with [`Core::from_parts`].
pub struct CoreParts {
    pub name: String,
    pub version: String,
    pub store: Store,
    pub hub: HubHandle,
    pub supervisors: SupervisorHandle,
    pub providers: Arc<ProviderService>,
    pub events: Arc<dyn EventSink>,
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
        Ok(Self::from_parts(CoreParts {
            name,
            version,
            store,
            hub,
            supervisors,
            providers,
            events,
        }))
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
    state.set(Status::Ready(core));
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
