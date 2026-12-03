//! The core and its startup.
//!
//! The core starts in a background task, so that the window opens at once. Tauri
//! commands wait for the startup through [`CoreState::ready`]. When the startup is
//! complete, the core sends the `core://ready` event.
//!
//! An event that the core sends before the UI listens is lost. Thus the UI first
//! listens to the events and then calls a command for the current state. Later
//! startup work, for example the reset of deliveries left `in_turn` (PRD 5), goes
//! into [`Core::start`].

use std::path::Path;
use std::sync::Arc;

use tauri::{AppHandle, Manager, Runtime};
use tokio::sync::watch;

use crate::commands::AppInfo;
use crate::error::{Error, Result};
use crate::events;
use crate::store::{DATABASE_FILE, Store};

/// The running core. It owns the store. The hub and the supervisor will join it.
#[derive(Debug)]
pub struct Core {
    name: String,
    version: String,
    store: Store,
}

impl Core {
    /// Opens the database in `data_dir` and runs the migrations.
    ///
    /// `name` and `version` are the product name and the version of the app.
    ///
    /// # Errors
    ///
    /// Returns an error when the store does not open.
    pub async fn start(name: String, version: String, data_dir: &Path) -> Result<Self> {
        let path = data_dir.join(DATABASE_FILE);
        tracing::info!(database = %path.display(), "opening the store");
        let store = Store::open(&path).await?;
        Ok(Self {
            name,
            version,
            store,
        })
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

    /// Waits until the startup is complete. Returns the core.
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

    fn set(&self, status: Status) {
        self.status.send_replace(status);
    }
}

/// Starts the core with its database in the app data directory.
///
/// Call it once, from a background task. The app must manage a [`CoreState`].
pub async fn start<R: Runtime>(app: &AppHandle<R>) {
    match app.path().app_data_dir() {
        Ok(data_dir) => start_in(app, &data_dir).await,
        Err(error) => fail(app, &Error::from(error)),
    }
}

/// Starts the core with its database in `data_dir`. Tests use a temporary
/// directory.
///
/// The function sets the status in [`CoreState`]. On success, it sends the
/// `core://ready` event.
pub async fn start_in<R: Runtime>(app: &AppHandle<R>, data_dir: &Path) {
    let package = app.package_info();
    let started = Core::start(package.name.clone(), package.version.to_string(), data_dir).await;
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
