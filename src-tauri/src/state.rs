//! The core and its startup.
//!
//! The core starts in a background task, so that the window opens at once. Tauri
//! commands wait for the startup through [`CoreState::ready`]. When the startup is
//! complete, the core sends the `core://ready` event.
//!
//! An event that the core sends before the UI listens is lost. Thus the UI first
//! listens to the events and then calls a command for the current state.
//!
//! [`Core::start_with`] does the startup and the recovery of
//! `docs/design.md`, section 4.4, and [`Core::shutdown`] stops the agents and
//! the actors. Each step that waits for something outside the core, such as a
//! child process, has its own time limit. Commands wait until the startup
//! ends, so a step that never ends blocks the UI. A panic in the startup task
//! is reported as a startup failure (see [`run_guarded`]).
//!
//! This file is the only place outside `drivers/` that names the factories
//! of the two providers ([`start`]).

use std::fmt;
use std::future::Future;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

use tauri::{AppHandle, Manager, Runtime};
use tokio::sync::{mpsc, watch};
use tokio::task::JoinHandle;
use tokio::time::Instant;

use crate::bus_mcp::{BUS_EVENT_CAPACITY, BusServer};
use crate::catalog::{self, Catalog, CatalogError, ProviderEntry};
use crate::cli_env::{ProviderOptions, ProviderService};
use crate::commands::AppInfo;
use crate::data_dir::{self, Build};
use crate::drivers::DriverFactory;
use crate::error::{Error, Result};
use crate::events::{self, DataChanged, DataPart, EventSink, FanoutSink, TauriSink, UiEvent};
use crate::hub::{HubError, HubHandle, HubOptions, HubStart, SupervisorLink, spawn_hub_with_start};
use crate::instance::{
    self, Claim, FOCUS_FILE, FocusServer, InstanceError, InstanceLock, LOCK_FILE,
};
use crate::logging::shown_path;
use crate::model::{InstallResult, MemberId, ProviderId, UpdateSettings, WorkingMember};
use crate::notify::{
    Desktop, NoNotices, NoticeKind, Notices, Notifier, NotifierOptions, PhoneNotice, PhoneNotices,
    StartState, TauriDesktop,
};
use crate::process::{ProcessManager, ProcessSpawner, QUIT_GRACE, platform};
use crate::remote::{self, RemoteAccess, RemoteService, RemoteSettings};
use crate::store::copy::Removed;
use crate::store::{DATABASE_FILE, Store};
use crate::supervisor::manager::{SupervisorOptions, spawn_supervisor_with_bus_events};
use crate::supervisor::{SupervisorDeps, SupervisorError, SupervisorHandle, supervisor_channel};
use crate::update::place::PackageType;
use crate::update::{
    self, AppLife, HoldError, REMOTE_STOP_LIMIT, StopError, UpdateCore, UpdateService,
    WATCHDOG_END_LIMIT, record,
};
use crate::worktree::Git;

/// The limit of [`Core::shutdown`] (`docs/design.md`, section 4.4).
pub const CORE_SHUTDOWN_LIMIT: Duration = Duration::from_secs(5);

/// The time of the shutdown that the steps after the supervisor keep: the
/// stop of the bus, of the hub and of the store.
pub const SHUTDOWN_RESERVE: Duration = Duration::from_millis(500);

/// The time of the shutdown that the close of the store keeps: the wait for
/// the tasks of the core ends this early.
pub const STORE_RESERVE: Duration = Duration::from_millis(200);

/// What [`Core::shutdown`] did. The app ignores it; a test reads it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ShutdownReport {
    /// Each step ended in its time.
    pub in_time: bool,
    /// The time to the limit of the shutdown when the close of the store
    /// started: at least about [`STORE_RESERVE`] (issue #488).
    pub store_time_left: Duration,
}

/// The limit of the wait for the startup scan of the supervisor manager.
const SUPERVISOR_SCAN_LIMIT: Duration = Duration::from_secs(10);

/// The name of the scratch root in the data directory. Each member gets one
/// directory in it (`DriverContext.scratch_dir`).
pub const SCRATCH_DIR: &str = "scratch";

/// The file that marks a scratch root that the app made. The startup empties
/// a scratch root only when it holds this file: the data directory can be
/// any folder (`AICHATROOMS_DATA_DIR`), and the app never deletes a folder
/// that it did not make.
pub const SCRATCH_MARKER: &str = ".aichatrooms-scratch";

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
    git: Option<Arc<Git>>,
    /// What [`Core::abort`] stops. One lock for the whole call, so that two
    /// calls do not share the work, and the state stays in the core until the
    /// work is done, so that a cancelled call loses nothing.
    stop: tokio::sync::Mutex<StopState>,
    /// Gives a token while the core runs.
    weak: WeakCoreToken,
    /// `true` when [`Core::shutdown`] is done. The lock makes a second call
    /// wait for the first one.
    shut_down: tokio::sync::Mutex<Option<ShutdownReport>>,
    /// The single-instance lock of the data directory (`instance.rs`).
    /// `abort` releases it, as the end of the process does. `shutdown`
    /// releases it only when each step ended in time.
    instance: std::sync::Mutex<Option<InstanceLock>>,
    /// The focus server of the app (`instance::serve_focus`). `shutdown`
    /// closes it first, and `abort` stops its listener.
    focus: std::sync::Mutex<Option<FocusServer>>,
    /// M4 (`docs/design-m4.md`, section 9): the data directory. `None` in
    /// tests of the commands that do not give one.
    data_dir: Option<PathBuf>,
    /// M4 (section 10): the notices that a command sends itself. Issue 4.2
    /// gives the real ones in `start`.
    notices: Arc<dyn Notices>,
    /// Phone issue 0.2 (`docs/design-phone.md`, section 6.2): the fan-out
    /// point of the events, behind the notifier. `None` in tests of the
    /// commands that do not give one.
    fanout: Option<Arc<FanoutSink>>,
    /// Phone issue 0.2: the handle of remote access (a clone of the Tauri
    /// state). `shutdown` and `abort` stop it first
    /// (`docs/design-phone.md`, section 13.1). `None`: no remote access.
    remote: Option<RemoteAccess>,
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
    /// A token of no core, for the unit tests of code that holds one.
    #[cfg(test)]
    pub(crate) fn detached() -> Self {
        let (alive, _liveness) = mpsc::channel(1);
        Self { alive }
    }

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
    /// The git runner of the worktrees (`docs/design-m2.md`, section 9).
    /// `None` in tests of the commands that do not give one.
    pub git: Option<Arc<Git>>,
    /// M4 (`docs/design-m4.md`, section 9): the data directory. `None` in
    /// tests of the commands that do not give one.
    pub data_dir: Option<PathBuf>,
    /// M4 (section 10): [`NoNotices`] until issue 4.2 gives the notifier.
    pub notices: Arc<dyn Notices>,
    /// Phone issue 0.2: the fan-out point of the events (`docs/design-phone.md`,
    /// section 6.2). `Core::start_with` gives it. `None` in tests of the
    /// commands.
    pub fanout: Option<Arc<FanoutSink>>,
    /// Phone issue 0.2: the handle of remote access. `None`: no remote
    /// access.
    pub remote: Option<RemoteAccess>,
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
            git: None,
            data_dir: None,
            notices: Arc::new(NoNotices),
            fanout: None,
            remote: None,
            tasks: Vec::new(),
        }
    }

    /// Phone issue 0.2: adds the fan-out point of the events
    /// (`docs/design-phone.md`, section 6.2). It must be the sink of
    /// `events`, or the sink that `events` wraps.
    #[must_use]
    pub fn with_fanout(mut self, fanout: Arc<FanoutSink>) -> Self {
        self.fanout = Some(fanout);
        self
    }

    /// Phone issue 0.2: the handle of remote access, which `shutdown` and
    /// `abort` stop first.
    #[must_use]
    pub fn with_remote_access(mut self, remote: RemoteAccess) -> Self {
        self.remote = Some(remote);
        self
    }

    /// M4: adds the data directory (`docs/design-m4.md`, section 9).
    #[must_use]
    pub fn with_data_dir(mut self, data_dir: impl Into<PathBuf>) -> Self {
        self.data_dir = Some(data_dir.into());
        self
    }

    /// M4: adds the notices (`docs/design-m4.md`, section 10). Issue 4.2
    /// calls it in `start`.
    #[must_use]
    pub fn with_notices(mut self, notices: Arc<dyn Notices>) -> Self {
        self.notices = notices;
        self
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

    /// Adds the git runner.
    #[must_use]
    pub fn with_git(mut self, git: Arc<Git>) -> Self {
        self.git = Some(git);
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

/// How the core starts and records its child processes.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ProcessMode {
    /// The app: a watchdog process (this binary with `--watchdog`) and the
    /// exit hooks (`docs/design.md`, section 4.5).
    Watchdog { app_executable: PathBuf },
    /// Tests: no watchdog and no exit hooks. A test binary cannot run as the
    /// watchdog, and the hooks are global to the process.
    NoWatchdog,
}

/// What [`Core::start_with`] needs. The app uses [`start`]; a test gives
/// fake providers.
#[non_exhaustive]
pub struct CoreConfig {
    /// The product name and the version of the app.
    pub name: String,
    pub version: String,
    /// The data directory: an absolute path. It holds the database and the
    /// scratch root.
    pub data_dir: PathBuf,
    /// The driver factories, one for each provider.
    pub factories: Vec<Arc<dyn DriverFactory>>,
    /// Make one sink for each core (a `TauriSink` starts one thread).
    pub events: Arc<dyn EventSink>,
    /// The source of the agent environment (`docs/design.md`, section 6).
    pub providers: ProviderOptions,
    pub processes: ProcessMode,
    pub supervisor: SupervisorOptions,
    /// The single-instance lock that the caller already holds. `None`:
    /// `start_with` takes it.
    pub instance_lock: Option<InstanceLock>,
    /// The focus server that the caller started with the lock. The core
    /// keeps it and closes it at the start of the shutdown.
    pub focus_server: Option<FocusServer>,
    /// M4 (`docs/design-m4.md`, section 10): the desktop of the notices.
    /// `Some`: the core wraps `events` in a `notify::Notifier`. `None` (the
    /// tests): no notice, and `Core::notices` is `NoNotices`.
    pub desktop: Option<Arc<dyn Desktop>>,
    /// The limits of the notifier. The default: the limits of section 10.
    pub notifier_options: NotifierOptions,
    /// The updater (`docs/design-updater.md`, section 7.5): the facts of the
    /// start of the hub. `after_update` is `true` only at the first start
    /// after an install.
    pub hub_start: HubStart,
    /// Phone issue 0.2: the handle of remote access (`docs/design-phone.md`,
    /// section 5.4). `None`: no remote access (the tests).
    pub remote: Option<RemoteAccess>,
    /// #431, issue #563 (tests only): the bus runs the peer check with this
    /// lookup on each system (`BusServer::start_with_lookup`). `None`: the
    /// bus of the product (`BusServer::start`).
    #[cfg(any(test, feature = "test-support"))]
    pub bus_peer_lookup: Option<Arc<dyn crate::bus_mcp::PeerLookup>>,
}

impl fmt::Debug for CoreConfig {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("CoreConfig")
            .field("name", &self.name)
            .field("version", &self.version)
            .field("data_dir", &self.data_dir)
            .field("factories", &self.factories.len())
            .field("processes", &self.processes)
            .field("notices", &self.desktop.is_some())
            .field("remote", &self.remote.is_some())
            .finish_non_exhaustive()
    }
}

impl CoreConfig {
    /// A configuration with no watchdog and the default supervisor options.
    pub fn new(
        name: impl Into<String>,
        version: impl Into<String>,
        data_dir: impl Into<PathBuf>,
        factories: Vec<Arc<dyn DriverFactory>>,
        events: Arc<dyn EventSink>,
        providers: ProviderOptions,
    ) -> Self {
        Self {
            name: name.into(),
            version: version.into(),
            data_dir: data_dir.into(),
            factories,
            events,
            providers,
            processes: ProcessMode::NoWatchdog,
            supervisor: SupervisorOptions::default(),
            instance_lock: None,
            focus_server: None,
            desktop: None,
            notifier_options: NotifierOptions::default(),
            hub_start: HubStart::default(),
            remote: None,
            #[cfg(any(test, feature = "test-support"))]
            bus_peer_lookup: None,
        }
    }

    /// #431, issue #563 (tests only): the bus runs the peer check with
    /// `lookup`, also where the product runs no check.
    #[cfg(any(test, feature = "test-support"))]
    #[must_use]
    pub fn with_bus_peer_lookup(mut self, lookup: Arc<dyn crate::bus_mcp::PeerLookup>) -> Self {
        self.bus_peer_lookup = Some(lookup);
        self
    }

    /// The updater (section 7.5): the facts of the start of the hub, from
    /// `update.json`.
    #[must_use]
    pub fn with_hub_start(mut self, start: HubStart) -> Self {
        self.hub_start = start;
        self
    }

    /// Phone issue 0.2: the handle of remote access. The core stops it
    /// first in `shutdown` and `abort`.
    #[must_use]
    pub fn with_remote_access(mut self, remote: RemoteAccess) -> Self {
        self.remote = Some(remote);
        self
    }

    /// M4: the notices of section 10 on `desktop`.
    #[must_use]
    pub fn with_notifier(mut self, desktop: Arc<dyn Desktop>) -> Self {
        self.desktop = Some(desktop);
        self
    }

    /// M4: the notices of section 10 on `desktop`, with other limits (a
    /// test makes the merge window short).
    #[must_use]
    pub fn with_notifier_options(
        mut self,
        desktop: Arc<dyn Desktop>,
        options: NotifierOptions,
    ) -> Self {
        self.desktop = Some(desktop);
        self.notifier_options = options;
        self
    }

    /// The single-instance lock of the data directory, taken by the caller
    /// (the app takes it first, to answer a second start). `start_with`
    /// fails when it is the lock of another directory.
    #[must_use]
    pub fn with_instance_lock(mut self, lock: InstanceLock) -> Self {
        self.instance_lock = Some(lock);
        self
    }

    /// The focus server that the caller started together with the lock
    /// (`instance::claim`). `start_with` fails when it serves another
    /// directory.
    #[must_use]
    pub fn with_focus_server(mut self, server: FocusServer) -> Self {
        self.focus_server = Some(server);
        self
    }

    /// Starts the watchdog and installs the exit hooks.
    #[must_use]
    pub fn with_watchdog(mut self, app_executable: PathBuf) -> Self {
        self.processes = ProcessMode::Watchdog { app_executable };
        self
    }

    /// The clock and the limits of the supervisor. Its wall clock
    /// (`SupervisorOptions::wall`) is also the clock of the hub and of the
    /// store.
    #[must_use]
    pub fn with_supervisor(mut self, options: SupervisorOptions) -> Self {
        self.supervisor = options;
        self
    }
}

impl Core {
    /// Starts the core: the steps 1 to 9 of `docs/design.md`, section 4.4.
    /// The caller sends `core://ready` (step 10) when this returns.
    ///
    /// 0. Take the single-instance lock of the data directory, or fail: one
    ///    copy of the app for each data directory (`instance.rs`).
    /// 1. Open the store and run the migrations.
    /// 2. `ProcessManager::start` (or a manager with no watchdog), `sweep`,
    ///    then `install_exit_hooks`: the children of an earlier core die
    ///    before any agent starts.
    /// 3. `HubWriter::recover` and `SupervisorStore::close_open_turns`. Then
    ///    the scratch root is made again, empty, with mode 0700.
    /// 4. and 5. `ProviderService::start_with`: the agent environment and the
    ///    status of each provider. A provider that is not usable only sets its
    ///    status.
    /// 6. `supervisor_channel`, then `spawn_hub_with` with the link. M5: wait
    ///    for the first answer of the hub (`HubHandle::ready`).
    /// 7. `BusServer::start`, then the supervisor manager.
    /// 8. and 9. The manager starts one actor for each agent of each running
    ///    room. This function returns after the startup scan of the manager.
    ///
    /// A step that fails stops the startup. The steps before it are undone
    /// as far as they started something: the hub stops and the store closes.
    ///
    /// # Errors
    ///
    /// Returns an error when a step fails.
    pub async fn start_with(config: CoreConfig) -> Result<Self> {
        let CoreConfig {
            name,
            version,
            data_dir,
            factories,
            events,
            providers,
            processes,
            supervisor,
            instance_lock,
            focus_server,
            desktop,
            notifier_options,
            hub_start,
            remote,
            #[cfg(any(test, feature = "test-support"))]
            bus_peer_lookup,
        } = config;
        #[cfg(not(any(test, feature = "test-support")))]
        let bus_peer_lookup = None;
        // An app that Finder starts runs in `/`: each path is absolute.
        if !data_dir.is_absolute() {
            if let Some(focus) = &focus_server {
                focus.stop();
            }
            return Err(Error::Startup(format!(
                "the data directory {} is not an absolute path",
                data_dir.display()
            )));
        }
        // A lock or a focus server of another directory is an error of the
        // caller: it would leave this directory with no guard.
        let foreign_lock = instance_lock
            .as_ref()
            .is_some_and(|lock| lock.path() != data_dir.join(LOCK_FILE));
        let foreign_focus = focus_server
            .as_ref()
            .is_some_and(|focus| focus.file() != data_dir.join(FOCUS_FILE));
        if foreign_lock || foreign_focus {
            if let Some(focus) = &focus_server {
                focus.stop();
            }
            return Err(Error::Startup(format!(
                "the single-instance lock is not for the data directory {}",
                shown_path(&data_dir)
            )));
        }

        // 0. One copy of the app for each data directory, before the store
        // opens and before the sweep (issue #78).
        let lock = match instance_lock {
            Some(lock) => lock,
            None => match InstanceLock::acquire(&data_dir) {
                Ok(lock) => lock,
                Err(error) => {
                    // As on the other early errors: the listener stops. The
                    // focus file can belong to the copy that holds the lock.
                    if let Some(focus) = &focus_server {
                        focus.stop();
                    }
                    return Err(instance_error(&data_dir, &error));
                }
            },
        };

        let started = async {
            // 1. The store.
            let path = data_dir.join(DATABASE_FILE);
            tracing::info!(database = %path.display(), "opening the store");
            // The store stamps its time columns (`created_at` of a message,
            // `started_at` of a turn) with the wall clock that the hub reads
            // (`docs/design-m2.md`, section 5.2; issue #262). The app gives
            // the system clock.
            let store = Store::open_with_clock(&path, Arc::clone(&supervisor.wall)).await?;
            match Self::start_parts(
                name,
                version,
                &data_dir,
                store.clone(),
                factories,
                events,
                providers,
                processes,
                supervisor,
                desktop.map(|desktop| (desktop, notifier_options)),
                hub_start,
                bus_peer_lookup,
            )
            .await
            {
                Ok(core) => Ok(core),
                Err(error) => {
                    store.close().await;
                    Err(error)
                }
            }
        }
        .await;
        match started {
            Ok(mut core) => {
                core.remote = remote;
                *core
                    .instance
                    .lock()
                    .unwrap_or_else(std::sync::PoisonError::into_inner) = Some(lock);
                *core
                    .focus
                    .lock()
                    .unwrap_or_else(std::sync::PoisonError::into_inner) = focus_server;
                Ok(core)
            }
            Err(error) => {
                // The focus file goes before the lock: after the release it
                // can belong to the next copy.
                if let Some(focus) = focus_server {
                    focus.close();
                }
                drop(lock);
                Err(error)
            }
        }
    }

    /// The steps 2 to 9 of [`Core::start_with`].
    #[allow(clippy::too_many_arguments)]
    async fn start_parts(
        name: String,
        version: String,
        data_dir: &Path,
        store: Store,
        factories: Vec<Arc<dyn DriverFactory>>,
        events: Arc<dyn EventSink>,
        providers: ProviderOptions,
        processes: ProcessMode,
        supervisor: SupervisorOptions,
        notifier: Option<(Arc<dyn Desktop>, NotifierOptions)>,
        hub_start: HubStart,
        bus_peer_lookup: Option<Arc<dyn crate::bus_mcp::PeerLookup>>,
    ) -> Result<Self> {
        // 2. The process manager and the sweep, before any agent starts.
        let manager = match &processes {
            ProcessMode::Watchdog { app_executable } => {
                match ProcessManager::start(store.process_log(), app_executable).await {
                    Ok(manager) => manager,
                    Err(error) => {
                        // The error holds the path of the app, which can name
                        // the account: the UI gets a fixed text.
                        tracing::error!(%error, "the watchdog did not start");
                        return Err(Error::Startup(
                            "the watchdog process did not start; the log has the reason".to_owned(),
                        ));
                    }
                }
            }
            ProcessMode::NoWatchdog => ProcessManager::without_watchdog(store.process_log()),
        };
        let report = manager.sweep().await;
        tracing::info!(?report, "the startup sweep is done");
        if matches!(processes, ProcessMode::Watchdog { .. }) {
            // After any other code that sets a panic hook (Tauri sets none).
            manager.install_exit_hooks();
        }

        // M4 (`docs/design-m4.md`, section 10): the notifier reads the
        // state of the last run before the recovery sets each agent to
        // `starting`.
        let notifier = match notifier {
            Some((desktop, options)) => {
                let start = StartState::read(&store, options.seed_limit).await;
                Some((desktop, options, start))
            }
            None => None,
        };

        // 3. Recovery. No actor runs at this time.
        let mut writer = store.take_hub_writer()?;
        let recovery = writer.recover().await?;
        let interrupted = store.supervisor().close_open_turns().await?;
        tracing::info!(
            reset_to_pending = recovery.reset_to_pending,
            failed = recovery.failed,
            interrupted_turns = interrupted,
            "recovery is done"
        );
        let scratch_root = data_dir.join(SCRATCH_DIR);
        prepare_scratch_root(&scratch_root).await?;

        // Phone issue 0.2 (`docs/design-phone.md`, section 6.2): the sink of
        // the window goes behind the fan-out point. Its only target is the
        // window until remote access adds the lanes of a phone.
        let fanout = Arc::new(FanoutSink::new(events));
        let events: Arc<dyn EventSink> = Arc::clone(&fanout) as Arc<dyn EventSink>;

        // M4 (`docs/design-m4.md`, section 10): the notifier wraps the sink
        // of the core, after the recovery and before the first event, so
        // that it reads the state of the last run before any change.
        let (events, notices, notifier_task) = match notifier {
            Some((desktop, options, start)) => {
                let (notifier, task) =
                    Notifier::start(events, store.clone(), desktop, start, options).await;
                let notices: Arc<dyn Notices> = Arc::clone(&notifier) as Arc<dyn Notices>;
                (notifier as Arc<dyn EventSink>, notices, Some(task))
            }
            None => (events, Arc::new(NoNotices) as Arc<dyn Notices>, None),
        };

        // 4. and 5. The agent environment and the provider statuses.
        // Each CLI run of a refresh is a recorded child of the manager (#141).
        let providers = ProviderService::start_with(
            factories,
            store.clone(),
            Arc::clone(&events),
            Arc::clone(&manager) as Arc<dyn ProcessSpawner>,
            providers,
        )
        .await;

        // The git runner of the worktrees. Each git run is a recorded child
        // of the manager, with the agent environment (issue #216).
        // Issue #451: the hooks folders of the git runs are in a private
        // folder of the data directory. The folders that a crash left go
        // before the first git run.
        let git = Git::new(
            providers.env(),
            Arc::clone(&manager) as Arc<dyn ProcessSpawner>,
        )
        .with_hooks_dirs(data_dir.join(crate::process::platform::HOOKS_DIRS));
        {
            let git = git.clone();
            let _ = tokio::task::spawn_blocking(move || git.sweep_hooks_dirs()).await;
        }
        let git = Arc::new(git);

        // 6. The channel of the supervisor first, so that the hub gets its
        // link before the manager runs.
        let (supervisors, supervisor_rx) = supervisor_channel();
        let link: Arc<dyn SupervisorLink> = Arc::new(supervisors.clone());
        // The hub and the supervisor read one wall clock: the hub writes the
        // `until` of a hold, and the supervisor sets its wake timer from it.
        // The app gives the system clock to both. A test that gives a manual
        // wall clock thus moves the time limit of the gate (PRD 7.3) and the
        // windows of PRD 7.5 (issue 5.1 of M5, `tests/m5_scenario.rs`).
        // The updater (`docs/design-updater.md`, section 7.5): `hub_start`
        // tells the hub if this is the first start after an install.
        let (hub, hub_task) = spawn_hub_with_start(
            writer,
            store.clone(),
            link,
            Arc::clone(&events),
            HubOptions {
                clock: Arc::clone(&supervisor.wall),
            },
            hub_start,
        );
        // M5 (`docs/design-m5.md`, section 13.6, "When"): the hub upgrades
        // each room before it answers its first command. The manager starts
        // after that answer, so its startup scan reads the rows after the
        // upgrade. One round trip inside the core.
        if let Err(error) = hub.ready().await {
            let _ = hub_task.await;
            return Err(Error::Startup(format!("the hub did not start: {error}")));
        }

        // 7. The bus, then the supervisor manager with the bus.
        #[cfg(any(test, feature = "test-support"))]
        let started = match bus_peer_lookup {
            Some(lookup) => BusServer::start_with_lookup(hub.clone(), store.clone(), lookup).await,
            None => BusServer::start(hub.clone(), store.clone()).await,
        };
        #[cfg(not(any(test, feature = "test-support")))]
        let started = {
            // Only a test gives a lookup.
            let _: Option<Arc<dyn crate::bus_mcp::PeerLookup>> = bus_peer_lookup;
            BusServer::start(hub.clone(), store.clone()).await
        };
        let bus = match started {
            Ok(bus) => bus,
            Err(error) => {
                hub.shutdown().await;
                let _ = hub_task.await;
                return Err(error.into());
            }
        };
        tracing::info!(port = bus.port(), "the bus listens on loopback");
        // #431, issue #563: the bus sends each refusal of its peer check to
        // the supervisor manager, with `try_send` only.
        let (bus_events, bus_events_rx) = tokio::sync::mpsc::channel(BUS_EVENT_CAPACITY);
        bus.send_events_to(bus_events);
        let parts = CoreParts::new(
            name,
            version,
            store.clone(),
            hub.clone(),
            supervisors.clone(),
            Arc::clone(&providers),
            Arc::clone(&events),
        )
        .with_bus(Arc::clone(&bus))
        .with_processes(Arc::clone(&manager))
        .with_git(Arc::clone(&git))
        .with_data_dir(data_dir)
        .with_notices(notices)
        .with_fanout(fanout)
        .with_task(hub_task);
        let parts = match notifier_task {
            Some(task) => parts.with_task(task),
            None => parts,
        };
        let deps = SupervisorDeps {
            store,
            hub,
            providers,
            bus,
            spawner: Arc::clone(&manager) as Arc<dyn ProcessSpawner>,
            events,
            scratch_root,
            core_token: parts.token(),
            git,
        };
        let manager_task =
            spawn_supervisor_with_bus_events(supervisor_rx, deps, supervisor, bus_events_rx);
        let core = Self::from_parts(parts.with_task(manager_task));

        // 8. and 9. The manager reads the rooms and starts the actors before
        // it handles its first command. The answer to one command thus means
        // that each actor runs (`core://ready` after the actors, step 10).
        if let Err(error) = wait_for_scan(&core.supervisors).await {
            core.shutdown().await;
            return Err(error);
        }
        Ok(core)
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
            git: parts.git,
            weak: parts.token.downgrade(),
            stop: tokio::sync::Mutex::new(StopState {
                tasks: parts.tasks,
                own: Some(parts.token),
                liveness: Some(parts.liveness),
            }),
            shut_down: tokio::sync::Mutex::new(None),
            instance: std::sync::Mutex::new(None),
            focus: std::sync::Mutex::new(None),
            data_dir: parts.data_dir,
            notices: parts.notices,
            fanout: parts.fanout,
            remote: parts.remote,
        }
    }

    /// Stops the core on a normal quit (`docs/design.md`, section 4.4), in
    /// at most [`CORE_SHUTDOWN_LIMIT`] in total. It does not wait for a turn.
    ///
    /// 1. The supervisor: each actor returns its `in_turn` deliveries to
    ///    `pending` with no attempt counted, shuts its driver down, and ends
    ///    (at most `Limits::shutdown`, 4.5 s).
    /// 2. `ProcessManager::stop_all` for each child that is still alive.
    /// 3. The bus stops, the hub handles its queue and stops, and the store
    ///    closes (SQLite merges the WAL file).
    ///
    /// A step that does not end in the time that is left is given up, and the
    /// next step runs. A close of the store that was given up goes on until the
    /// process ends (issue #488). It is safe to call two times: the second call returns
    /// when the first one is done, with the same report.
    ///
    /// Phone issue 0.2 (`docs/design-phone.md`, section 13.1): before each
    /// other step, remote access stops, in at most [`remote::STOP_LIMIT`].
    ///
    /// Before step 1, the focus server stops and its file goes: a second
    /// start of the app now gets no answer and shows a status. After step 3,
    /// the single-instance lock is released only when each step ended in
    /// time. After a step that was given up, a child, a task or the store
    /// can still use the data directory, so the lock stays until `abort`, a
    /// drop of the core or the end of the process. The app exits directly after the shutdown,
    /// so this costs nothing (issue #167).
    pub async fn shutdown(&self) -> ShutdownReport {
        let mut done = self.shut_down.lock().await;
        if let Some(report) = *done {
            return report;
        }
        let deadline = Instant::now() + CORE_SHUTDOWN_LIMIT;
        let reserve = deadline.checked_sub(SHUTDOWN_RESERVE).unwrap_or(deadline);
        tracing::info!("the core stops");
        let mut in_time = true;
        // Phone issue 0.2 (`docs/design-phone.md`, section 13.1): remote
        // access stops first, so that no phone calls a command while the
        // core stops.
        if let Some(remote) = &self.remote
            && !remote.stop().await
        {
            in_time = false;
        }
        self.close_focus();
        // M4 (`docs/design-m4.md`, section 10): the notifier stops first.
        // Its task ends now, so that step 3 does not wait for it, and the
        // stops of the agents give no notice.
        self.notices.close();

        // 1. The supervisor and its actors.
        if tokio::time::timeout_at(reserve, self.supervisors.shutdown())
            .await
            .is_err()
        {
            tracing::warn!("the supervisor did not stop in time");
            in_time = false;
        }

        // 2. Each child that is still alive.
        if let Some(processes) = &self.processes {
            let left = reserve.saturating_duration_since(Instant::now());
            let grace = QUIT_GRACE.min(left);
            if tokio::time::timeout_at(reserve, processes.stop_all(grace))
                .await
                .is_err()
            {
                tracing::warn!("the child processes did not stop in time");
                in_time = false;
            }
        }

        // 3. The bus, the hub and the store.
        let tasks_end = deadline.checked_sub(STORE_RESERVE).unwrap_or(deadline);
        if let Some(bus) = &self.bus
            && tokio::time::timeout_at(tasks_end, bus.stop())
                .await
                .is_err()
        {
            tracing::warn!("the bus server did not stop in time");
            in_time = false;
        }
        if tokio::time::timeout_at(tasks_end, self.hub.shutdown())
            .await
            .is_err()
        {
            tracing::warn!("the hub did not stop in time");
            in_time = false;
        }
        {
            // The hub task and the manager task end now. A task that ended
            // leaves the list, so that `abort` does not wait for it again.
            // The wait ends before the deadline: the store keeps its time.
            let mut stop = self.stop.lock().await;
            let mut index = 0;
            while index < stop.tasks.len() {
                if tokio::time::timeout_at(tasks_end, &mut stop.tasks[index])
                    .await
                    .is_ok()
                {
                    drop(stop.tasks.remove(index));
                } else {
                    tracing::warn!("a task of the core did not end in time; it is aborted");
                    stop.tasks[index].abort();
                    in_time = false;
                    index += 1;
                }
            }
        }
        // A task of its own, so that a close that is given up goes on: the
        // last merge of the WAL file can take longer than the time that is
        // left on a slow disk (issue #488). No data depends on it. When the
        // process ends first, the next start reads the WAL file.
        let store = self.store.clone();
        let begin = Instant::now();
        let store_time_left = deadline.saturating_duration_since(begin);
        let closing = tokio::spawn(async move {
            store.close().await;
            if Instant::now() > deadline {
                // The shutdown gave up the wait: this line tells if the close
                // ended before the process.
                tracing::info!(
                    took_ms = begin.elapsed().as_millis(),
                    "the store is closed, after the limit of the shutdown"
                );
            }
        });
        match tokio::time::timeout_at(deadline, closing).await {
            Ok(Ok(())) => tracing::info!("the store is closed"),
            Ok(Err(error)) => {
                tracing::warn!(%error, "the close of the store failed");
                in_time = false;
            }
            Err(_) => {
                tracing::warn!(
                    left_ms = store_time_left.as_millis(),
                    "the store did not close in time; the close goes on"
                );
                in_time = false;
            }
        }
        if in_time {
            self.release_instance();
        } else {
            tracing::warn!(
                "a shutdown step did not end in time: the data directory stays locked until the core is dropped or the process ends"
            );
        }
        let report = ShutdownReport {
            in_time,
            store_time_left,
        };
        *done = Some(report);
        report
    }

    /// Phone issue 0.2: the handle of remote access, when the core has
    /// one.
    pub fn remote_access(&self) -> Option<&RemoteAccess> {
        self.remote.as_ref()
    }

    /// Stops the focus server and removes its file (`instance.rs`). The lock
    /// is still held at this time.
    fn close_focus(&self) {
        let focus = self
            .focus
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .take();
        if let Some(focus) = focus {
            focus.close();
        }
    }

    /// Releases the single-instance lock: a new core can start on the data
    /// directory.
    fn release_instance(&self) {
        let lock = self
            .instance
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .take();
        if let Some(lock) = lock {
            tracing::info!(lock = %shown_path(lock.path()), "the data directory is free");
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
    /// Phone issue 0.2: before each other step, remote access stops, as it
    /// ends with the process at a real kill (`docs/design-phone.md`,
    /// section 13.1).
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
        // Phone issue 0.2: as after a real kill, no phone connection stays.
        if let Some(remote) = &self.remote {
            remote.stop().await;
        }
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
        // As after a real kill: the focus listener and the lock end with the
        // process. The focus file stays, as after a kill.
        let focus = self
            .focus
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .take();
        if let Some(focus) = focus {
            focus.stop();
        }
        self.release_instance();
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

    /// Returns the git runner of the worktrees, when the core has one.
    pub fn git(&self) -> Option<&Arc<Git>> {
        self.git.as_ref()
    }

    /// M4: the data directory (`docs/design-m4.md`, section 9). `None` in
    /// tests of the commands that do not give one.
    pub fn data_dir(&self) -> Option<&Path> {
        self.data_dir.as_deref()
    }

    /// M4: the notices that a command sends itself (`docs/design-m4.md`,
    /// section 10).
    pub fn notices(&self) -> &Arc<dyn Notices> {
        &self.notices
    }

    /// Phone issue 0.2: the fan-out point of the events
    /// (`docs/design-phone.md`, section 6.2). Remote access adds the lanes
    /// of each phone to it. `None` in tests of the commands that do not
    /// give one.
    pub fn fanout(&self) -> Option<&Arc<FanoutSink>> {
        self.fanout.as_ref()
    }

    /// Phone issue 0.2 (`docs/design-phone.md`, section 11.1): sends
    /// `data://changed` for `part`. A command calls it after its write
    /// succeeded, never after a write that failed.
    pub fn data_changed(&self, part: DataPart) {
        self.events.emit(UiEvent::DataChanged(DataChanged { part }));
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

/// The hold on new work of the updater (`docs/design-updater.md`, section
/// 7.1): one value, in memory only. A restart clears it.
///
/// The app keeps one as Tauri state (`lib.rs`), next to [`CoreState`]: it
/// lives longer than the core, and the update service sets it. The service
/// sets it before it sends `HubCommand::SetUpdateHold { on: true }`, and
/// clears it after `SetUpdateHold { on: false }`. The commands that start
/// work with no claim read it (`State<'_, UpdateHold>`) and refuse while it
/// is on. The moderator tools `compact` and `restart` reach the hub
/// (`HubCommand::ModeratorControl`), which refuses them by its own flag.
#[derive(Debug, Clone, Default)]
pub struct UpdateHold(Arc<std::sync::atomic::AtomicBool>);

impl UpdateHold {
    /// `true` while the hold is on.
    pub fn is_on(&self) -> bool {
        self.0.load(std::sync::atomic::Ordering::SeqCst)
    }

    /// Turns the hold on or off. Each clone sees the change.
    pub fn set(&self, on: bool) {
        self.0.store(on, std::sync::atomic::Ordering::SeqCst);
    }
}

/// The parts of the core that the update service uses
/// (`docs/design-updater.md`, section 4): the switch in the store, the hold
/// of the hub, and the data directory for `update.json`.
#[async_trait::async_trait]
impl UpdateCore for Core {
    async fn update_settings(&self) -> std::result::Result<UpdateSettings, String> {
        self.store
            .update_settings()
            .await
            .map_err(|error| error.to_string())
    }

    async fn save_update_settings(
        &self,
        settings: &UpdateSettings,
    ) -> std::result::Result<(), String> {
        self.store
            .set_update_settings(settings)
            .await
            .map_err(|error| error.to_string())
    }

    async fn set_update_hold(
        &self,
        on: bool,
    ) -> std::result::Result<Vec<WorkingMember>, HoldError> {
        self.hub
            .set_update_hold(on)
            .await
            .map_err(|error| match error {
                HubError::Stopped => HoldError::Stopped,
                other => HoldError::Failed(other.to_string()),
            })
    }

    fn data_dir(&self) -> Option<PathBuf> {
        self.data_dir.clone()
    }
}

/// The limits of [`stop_core_for_update`] (`docs/design-updater.md`,
/// section 7.2, steps 3 and 4).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct StopLimits {
    /// The stop of remote access: 500 ms.
    pub remote: Duration,
    /// `Core::shutdown`: it keeps its own limit of 5 s; this outer limit
    /// adds 1 s for the close of the store.
    pub shutdown: Duration,
    /// The end of the watchdog: 3 s.
    pub watchdog: Duration,
}

impl Default for StopLimits {
    fn default() -> Self {
        Self {
            remote: REMOTE_STOP_LIMIT,
            shutdown: CORE_SHUTDOWN_LIMIT + Duration::from_secs(1),
            watchdog: WATCHDOG_END_LIMIT,
        }
    }
}

/// The updater (`docs/design-updater.md`, section 7.2, steps 3 and 4): stops
/// remote access with the reason "update", runs [`Core::shutdown`], ends the
/// watchdog, and reads the process list. After `Ok` no recorded child lives,
/// and the install can replace the program files.
///
/// A late stop of remote access and a late step inside the shutdown are a
/// warning only: the check of the children decides.
///
/// # Errors
///
/// [`StopError::ShutdownLate`] when the shutdown did not return in time,
/// [`StopError::WatchdogLate`] when the watchdog did not end in time, and
/// [`StopError::ChildrenAlive`] when a recorded child still lives.
pub async fn stop_core_for_update(
    core: &Core,
    remote: &dyn update::RemoteAccess,
    limits: StopLimits,
) -> std::result::Result<(), StopError> {
    if tokio::time::timeout(limits.remote, remote.stop_for_update())
        .await
        .is_err()
    {
        tracing::warn!("remote access did not stop in time; the core stops");
    }
    let report = tokio::time::timeout(limits.shutdown, core.shutdown())
        .await
        .map_err(|_| StopError::ShutdownLate)?;
    if !report.in_time {
        tracing::warn!("a step of the shutdown was late; the app checks the child processes");
    }
    let Some(processes) = core.processes() else {
        return Ok(());
    };
    if let Err(error) = processes.end_watchdog(limits.watchdog).await {
        tracing::error!(%error, "the watchdog did not end");
        return Err(StopError::WatchdogLate);
    }
    let processes = Arc::clone(processes);
    let alive = tokio::task::spawn_blocking(move || processes.recorded_alive())
        .await
        .map_err(|error| StopError::Other(error.to_string()))?;
    if alive > 0 {
        return Err(StopError::ChildrenAlive { count: alive });
    }
    Ok(())
}

/// The path of an AppImage that the app starts at `RunEvent::Exit`
/// (`docs/design-updater.md`, section 6.3). Tauri state of the app.
#[derive(Debug, Default)]
pub struct RestartAtExit(std::sync::Mutex<Option<PathBuf>>);

impl RestartAtExit {
    /// Keeps `path` for the end of the app.
    pub fn set(&self, path: PathBuf) {
        *self
            .0
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner) = Some(path);
    }

    /// The kept path, one time.
    pub fn take(&self) -> Option<PathBuf> {
        self.0
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .take()
    }
}

/// The real [`AppLife`] of the app (`docs/design-updater.md`, sections 6.4
/// and 7.3).
pub struct TauriLife<R: Runtime> {
    app: AppHandle<R>,
    remote: Arc<dyn update::RemoteAccess>,
    package: PackageType,
    /// The AppImage that the restart starts: `executable_path` of the
    /// source settings, the path that the install wrote.
    app_image: Option<PathBuf>,
    limits: StopLimits,
}

impl<R: Runtime> TauriLife<R> {
    /// The life of this app. `executable` is `SourceSettings::executable_path`.
    pub fn new(
        app: AppHandle<R>,
        remote: Arc<dyn update::RemoteAccess>,
        package: PackageType,
        executable: Option<PathBuf>,
    ) -> Self {
        let app_image = if package == PackageType::AppImage {
            executable
        } else {
            None
        };
        Self {
            app,
            remote,
            package,
            app_image,
            limits: StopLimits::default(),
        }
    }
}

#[async_trait::async_trait]
impl<R: Runtime> AppLife for TauriLife<R> {
    async fn stop_core(&self) -> std::result::Result<(), StopError> {
        let core = self
            .app
            .try_state::<CoreState>()
            .and_then(|state| state.current())
            .ok_or_else(|| StopError::Other("the core is not running".to_owned()))?;
        stop_core_for_update(&core, self.remote.as_ref(), self.limits).await
    }

    /// macOS, and Windows after a failed install: `request_restart` (Tauri
    /// starts the app at its exit). AppImage: the app starts the file itself
    /// at `RunEvent::Exit` (`lib.rs`), with `platform::start_app_image`.
    fn restart(&self) {
        if self.package != PackageType::AppImage {
            tracing::info!("the app starts again");
            self.app.request_restart();
            return;
        }
        match (&self.app_image, self.app.try_state::<RestartAtExit>()) {
            (Some(path), Some(slot)) => {
                tracing::info!("the app starts the AppImage again at its exit");
                slot.set(path.clone());
            }
            _ => tracing::error!("no AppImage to start again; the app only exits"),
        }
        self.app.exit(0);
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

/// Starts the core of the app in the data directory of `crate::data_dir`,
/// with the factories of the two providers and the watchdog.
///
/// Call it once, from a background task (see [`run_guarded`]). The app must
/// manage a [`CoreState`]. `providers` comes from the entry point of the app
/// (`setup` in `lib.rs`): the login shell of the user.
///
/// M4 (`docs/design-m4.md`, section 5.4): when the data directory is known,
/// it loads the provider catalog, gives each factory its entry and gives
/// the catalog to `ProviderService`. A catalog that is not valid fails the
/// start with the text of `Error::Catalog`.
pub async fn start<R: Runtime>(app: &AppHandle<R>, providers: ProviderOptions) {
    // The soft limit of open files is 256 for an app that Finder starts
    // (issue #167). Each agent holds pipes and bus connections.
    match platform::raise_open_file_limit() {
        Ok(Some((old, new))) => tracing::info!(old, new, "the open file limit is raised"),
        Ok(None) => {}
        Err(error) => tracing::warn!(%error, "cannot raise the open file limit"),
    }
    // Read the variable here, once. Never log the environment.
    let override_value = std::env::var_os(data_dir::DATA_DIR_VAR);
    let resolved = data_dir::resolve(override_value, Build::CURRENT, || {
        Ok(app.path().app_data_dir()?)
    });
    let dir = match resolved {
        Ok((dir, source)) => {
            tracing::info!(data_dir = %dir.display(), ?source, "data directory");
            dir
        }
        Err(error) => return fail(app, &error),
    };
    // One copy of the app for each data directory: a second start brings the
    // window of the first copy to the front and exits (issue #78). When the
    // first copy does not answer (it stops, or it is busy), this copy shows a
    // status and opens nothing (issue #167).
    // The updater (`docs/design-updater.md`, section 7.4): read
    // `update.json` before the lock and before the database. After an
    // install the old copy can still end: wait for its lock.
    let version = app.package_info().version.to_string();
    let lock_wait = {
        let (dir, version) = (dir.clone(), version.clone());
        tokio::task::spawn_blocking(move || UpdateAtStart::lock_wait(&dir, &version))
            .await
            .unwrap_or_default()
    };
    let window_app = app.clone();
    let claimed =
        instance::claim_with_wait(&dir, move || focus_main_window(&window_app), lock_wait).await;
    let (lock, focus) = match claimed {
        Ok(Claim::First { lock, focus }) => (lock, focus),
        Ok(Claim::Second { focused: true }) => {
            app.exit(0);
            return;
        }
        Ok(Claim::Second { focused: false }) => {
            return fail(app, &second_copy_error(&dir));
        }
        Err(error) => return fail(app, &instance_error(&dir, &error)),
    };
    // The log file of this copy, in `<data dir>/logs/` (`docs/design-m4.md`,
    // section 12). Only the first copy gets here: a second copy never writes
    // to the file of the first copy.
    crate::logging::attach_file(&dir);
    // `update.json` under the lock (section 7.4).
    let update_start = {
        let (dir, version) = (dir.clone(), version.clone());
        tokio::task::spawn_blocking(move || UpdateAtStart::under_lock(&dir, &version))
            .await
            .unwrap_or_default()
    };
    if let Some(result) = update_start.result() {
        // The text of a failure can hold a path: debug level only.
        tracing::info!("the last start installed an update");
        tracing::debug!(?result, "the last update");
    }
    if let Some(service) = app.try_state::<UpdateService>() {
        service.set_last_install(update_start.result());
    }
    // The watchdog is this binary with `--watchdog` (`main.rs`).
    let executable = match std::env::current_exe() {
        Ok(executable) => executable,
        Err(error) => return fail(app, &Error::Io(error)),
    };
    let catalog = match catalog::load(&dir) {
        Ok(catalog) => catalog,
        Err(error) => return fail(app, &Error::Catalog(error)),
    };
    // Phone issue 0.2 (`docs/design-phone.md`, section 9.1): the settings of
    // remote access come from `remote.json`, before the core is known.
    let remote_settings = read_remote_settings(&dir).await;
    let factories = match app_factories(&catalog) {
        Ok(factories) => factories,
        Err(error) => return fail(app, &Error::Catalog(error)),
    };
    let package = app.package_info();
    let config = CoreConfig::new(
        package.name.clone(),
        package.version.to_string(),
        dir,
        factories,
        Arc::new(TauriSink::new(app.clone())),
        providers.with_catalog(catalog),
    )
    .with_watchdog(executable)
    .with_instance_lock(lock)
    .with_notifier(Arc::new(TauriDesktop::new(app.clone())))
    .with_hub_start(update_start.hub_start());
    let config = match focus {
        Some(focus) => config.with_focus_server(focus),
        None => config,
    };
    // The handle of remote access is Tauri state of `lib.rs`. With no
    // handle (an app that does not manage it), no remote access starts.
    let remote = app
        .try_state::<RemoteAccess>()
        .map(|access| (access.inner().clone(), remote_settings));
    let config = match &remote {
        Some((access, _)) => config.with_remote_access(access.clone()),
        None => config,
    };
    let record_dir = config.data_dir.clone();
    launch_with_remote(app, config, remote).await;
    let ready = app
        .try_state::<CoreState>()
        .and_then(|state| state.current())
        .is_some();
    if ready {
        let focus = update_start.focus_window();
        let _ = tokio::task::spawn_blocking(move || {
            update_start.after_complete_start(&record_dir);
        })
        .await;
        if focus {
            // macOS opens the window of the new version behind the other
            // windows (section 7.3).
            focus_main_window(app);
        }
    }
}

/// The steps of `update.json` at a start (`docs/design-updater.md`, section
/// 7.4). `state::start` and the tests run the same code (review of PR #579).
#[derive(Debug, Clone, Default)]
pub struct UpdateAtStart {
    record: Option<record::InstallRecord>,
    facts: record::StartFacts,
}

impl UpdateAtStart {
    /// Before the lock of the data directory: the wait for the lock
    /// (section 7.3). It reads the file and changes nothing, because a
    /// second copy of the app never changes the files of the first copy.
    pub fn lock_wait(data_dir: &Path, version: &str) -> Duration {
        let record = record::read(data_dir);
        if record::start_facts(record.as_ref(), version).wait_for_lock {
            record::LOCK_WAIT_AFTER_UPDATE
        } else {
            Duration::ZERO
        }
    }

    /// Under the lock of the data directory: reads the record again (the
    /// old process can have written it since the first read), deletes a
    /// damaged file, and marks the record of the first start after an
    /// install as seen, so that a second start (after a crash of this one)
    /// is a normal start (section 7.1).
    pub fn under_lock(data_dir: &Path, version: &str) -> Self {
        let record = record::read_and_clean(data_dir);
        let facts = record::start_facts(record.as_ref(), version);
        if let Some(seen) = record.as_ref().filter(|_| facts.after_update) {
            record::mark_seen(data_dir, seen);
        }
        Self { record, facts }
    }

    /// The start of the hub: `after_update` only at the first start after
    /// an install of this app.
    pub fn hub_start(&self) -> HubStart {
        HubStart {
            after_update: self.facts.after_update,
        }
    }

    /// The result of the last install for the UI.
    pub fn result(&self) -> Option<InstallResult> {
        self.facts.result.clone()
    }

    /// The window comes to the front at the first start after an install
    /// (section 7.3).
    pub fn focus_window(&self) -> bool {
        self.facts.after_update && self.facts.result.is_some()
    }

    /// After a complete start: deletes the record. The result stays in the
    /// memory of the update service until the user closes it.
    pub fn after_complete_start(&self, data_dir: &Path) {
        if self.record.is_some() {
            record::delete(data_dir);
        }
    }
}

/// Reads the settings of remote access ([`remote::settings`]) in at most
/// [`remote::SETTINGS_LIMIT`]. A read that does not end in time means
/// "off": a failure of remote access never stops the start of the core
/// (`docs/design-phone.md`, section 4.2).
async fn read_remote_settings(data_dir: &Path) -> RemoteSettings {
    match tokio::time::timeout(remote::SETTINGS_LIMIT, remote::settings(data_dir)).await {
        Ok(settings) => settings,
        Err(_) => {
            tracing::warn!(
                "the settings of remote access were not read in time; remote access stays off"
            );
            RemoteSettings::OFF
        }
    }
}

/// The factory of each provider of the build, each with its catalog entry
/// (`docs/design-m4.md`, section 5.4). `tests/catalog_builtin.rs` checks
/// that the catalog has an entry for each factory, and a factory for each
/// entry.
///
/// # Errors
///
/// Returns [`CatalogError::Invalid`] when the catalog has no entry for a
/// factory.
pub fn app_factories(catalog: &Catalog) -> Result<Vec<Arc<dyn DriverFactory>>, CatalogError> {
    let entry = |id: &str| -> Result<ProviderEntry, CatalogError> {
        catalog
            .entry(&ProviderId::from(id))
            .cloned()
            .ok_or_else(|| CatalogError::Invalid(format!("no entry for the provider {id}")))
    };
    Ok(vec![
        crate::drivers::claude::factory::new_factory(entry(
            crate::drivers::claude::factory::PROVIDER_ID,
        )?),
        crate::drivers::codex::factory::new_factory(entry(
            crate::drivers::codex::factory::PROVIDER_ID,
        )?),
    ])
}

/// The status of a second start that the first copy did not answer.
fn second_copy_error(data_dir: &Path) -> Error {
    Error::Startup(format!(
        "another copy of the app uses the data directory {} and did not answer. \
         Wait until it stops, or quit it, then start the app again",
        shown_path(data_dir)
    ))
}

/// Brings the main window to the front: a second start of the app asked
/// for it.
fn focus_main_window<R: Runtime>(app: &AppHandle<R>) {
    let Some(window) = app.get_webview_window(crate::MAIN_WINDOW) else {
        return;
    };
    for result in [window.unminimize(), window.show(), window.set_focus()] {
        if let Err(error) = result {
            tracing::warn!(%error, "cannot bring the window to the front");
        }
    }
}

/// The error of a lock that was not taken. The path shows the home
/// directory as `~`.
fn instance_error(data_dir: &Path, error: &InstanceError) -> Error {
    match error {
        InstanceError::AlreadyRunning => Error::Startup(format!(
            "another copy of the app uses the data directory {}",
            shown_path(data_dir)
        )),
        InstanceError::Io(io) => Error::Startup(format!(
            "cannot lock the data directory {}: {io}",
            shown_path(data_dir)
        )),
    }
}

/// Starts a core with its database in `data_dir`, with no provider and no
/// watchdog. The IPC tests use it with a temporary directory and the
/// options of the fake providers.
pub async fn start_in<R: Runtime>(app: &AppHandle<R>, data_dir: &Path, providers: ProviderOptions) {
    let package = app.package_info();
    let config = CoreConfig::new(
        package.name.clone(),
        package.version.to_string(),
        data_dir,
        Vec::new(),
        Arc::new(TauriSink::new(app.clone())),
        providers,
    );
    launch(app, config).await;
}

/// Starts the core of `config`, sets the status in [`CoreState`], and on
/// success sends `core://ready` (step 10 of `docs/design.md`, section 4.4).
/// A failed step sets the failed status with its reason. It starts no
/// remote access: only [`start`] does that.
pub async fn launch<R: Runtime>(app: &AppHandle<R>, config: CoreConfig) {
    launch_with_remote(app, config, None).await;
}

/// [`launch`], then, with `remote`, the start of remote access after the
/// core is ready (`docs/design-phone.md`, section 4.2). A failure of remote
/// access never fails the start of the core.
async fn launch_with_remote<R: Runtime>(
    app: &AppHandle<R>,
    config: CoreConfig,
    remote: Option<(RemoteAccess, RemoteSettings)>,
) {
    let core = match Core::start_with(config).await {
        Ok(core) => Arc::new(core),
        Err(error) => return fail(app, &error),
    };

    let info = match core.app_info().await {
        Ok(info) => info,
        Err(error) => {
            core.shutdown().await;
            return fail(app, &error);
        }
    };

    let Some(state) = app.try_state::<CoreState>() else {
        tracing::error!("the app does not manage a CoreState");
        core.shutdown().await;
        return;
    };
    // The updater (`docs/design-updater.md`, sections 8.1 and 8.3): the
    // start is complete. The key `app.lastStartedVersion`, then the removal
    // of the older database copies. A failure is only logged.
    match core.store().complete_start().await {
        Ok(removed) if removed != Removed::default() => {
            tracing::info!(?removed, "older database copies are removed");
        }
        Ok(_) => {}
        Err(error) => {
            tracing::warn!(%error, "the end of the start could not clean the database copies")
        }
    }
    state.set_ready(Arc::clone(&core));
    // The smoke test of the release reads the pid from this line
    // (`docs/design-m4.md`, section 11.3).
    tracing::info!(
        schema_version = info.schema_version,
        pid = std::process::id(),
        "the core is ready"
    );

    if let Err(error) = events::emit_core_ready(app, &info) {
        tracing::error!(%error, "cannot send the core ready event");
    }
    // Phone issue 0.2: remote access starts after the core is ready.
    if let Some((access, settings)) = remote {
        // Issue 2.1: the bridge reads the update hold of the app before the
        // commands that start new work (`docs/design-updater.md`, 7.1).
        let hold = app
            .try_state::<UpdateHold>()
            .map(|hold| hold.inner().clone())
            .unwrap_or_default();
        start_remote(&core, &access, settings, hold).await;
    }
    // The updater starts after `core://ready` (`docs/design-updater.md`,
    // section 4). It does not start when the start of the core failed.
    if let Some(service) = app.try_state::<UpdateService>() {
        service.start(core as Arc<dyn UpdateCore>).await;
    }
}

/// Starts remote access in its place `access`, and gives the notifier its
/// hook for the phones. `false` when the core stops already: then remote
/// access stops at once and the notifier gets no hook.
async fn start_remote(
    core: &Arc<Core>,
    access: &RemoteAccess,
    settings: RemoteSettings,
    hold: UpdateHold,
) -> bool {
    // Issue #598: the warning of section 19.3 names the CLIs by the texts
    // `remoteNote` of the catalog; `src/remote/` never reads the catalog.
    let notes = core.providers().catalog().remote_notes();
    let service = RemoteService::start(core, settings, hold, notes);
    let hook = Arc::new(PhoneNoticeHook(Arc::downgrade(&service)));
    match access.attach(service) {
        Err(service) => {
            remote::stop_service(&service).await;
            false
        }
        Ok(()) => {
            // Issue 2.1 (`docs/design-phone.md`, section 17, the first way):
            // `state.rs` sets the hook of the notifier; `src/remote/` never
            // gets the `Notices` object.
            core.notices().set_phone_notices(Some(hook));
            true
        }
    }
}

/// Phone issue 2.1 (`docs/design-phone.md`, section 17): the hook of the
/// notifier for the phones. The notifier applies each rule of the desktop
/// (also the switches and "quiet") before it calls the hook, so a phone
/// never gets a kind that the computer turned off. It holds the service
/// only weakly and never waits.
struct PhoneNoticeHook(std::sync::Weak<RemoteService>);

impl PhoneNotices for PhoneNoticeHook {
    fn notice(&self, notice: &PhoneNotice) {
        if let Some(service) = self.0.upgrade() {
            service.phone_notice(
                notice_kind_text(notice.kind),
                notice.room.as_str(),
                &notice.room_name,
                notice.member_name.as_deref(),
                notice.count,
            );
        }
    }
}

/// The text of a notice kind in the frame `Notice` (`kind`, section 7.2).
fn notice_kind_text(kind: NoticeKind) -> &'static str {
    match kind {
        NoticeKind::Approval => "approval",
        NoticeKind::AgentError => "agent_error",
        NoticeKind::Guardrail => "guardrail",
        NoticeKind::Quiet => "quiet",
        NoticeKind::ApiKeyRoute => "api_key_route",
    }
}

/// Makes the scratch root again: empty, with mode 0700, with the marker
/// file. Each member gets a directory in it. After a crash of an earlier core
/// it can hold the launch directories of its agents (an instruction text, a
/// dead member token): the sweep stopped their processes, so nothing uses
/// them now.
///
/// It deletes an old root only when the root holds [`SCRATCH_MARKER`]; a
/// folder with the same name that the app did not make stops the startup,
/// and the error names it. When a marked root cannot be deleted, it is moved
/// aside (`scratch.old-<id>`), and the startup continues. A later start
/// deletes each marked folder that an earlier start moved aside, best
/// effort.
async fn prepare_scratch_root(root: &Path) -> Result<()> {
    let shown = shown_path(root);
    remove_moved_aside(root).await;
    // M5 (`docs/design-m5.md`, section 10.1): the moderator folders of this
    // data directory in the temporary folder of the OS go too.
    let temp = root.to_path_buf();
    if let Err(error) = tokio::task::spawn_blocking(move || {
        crate::supervisor::actor::remove_moderator_temp_root(&temp);
    })
    .await
    {
        tracing::warn!(%error, "the sweep of the moderator folders stopped");
    }
    match tokio::fs::symlink_metadata(root).await {
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
        // `symlink_metadata`: a link is not a directory, so it is never
        // followed.
        Ok(meta) if meta.is_dir() && root.join(SCRATCH_MARKER).is_file() => {
            if let Err(error) = tokio::fs::remove_dir_all(root).await {
                let aside =
                    root.with_file_name(format!("{SCRATCH_DIR}.old-{}", MemberId::new_v7()));
                tracing::warn!(
                    %error,
                    root = %shown,
                    aside = %shown_path(&aside),
                    "cannot empty the scratch root; it is moved aside"
                );
                tokio::fs::rename(root, &aside).await.map_err(|error| {
                    Error::Startup(format!(
                        "cannot empty the scratch root {shown}: {error}. Delete it, then start again"
                    ))
                })?;
                // The failed delete can have removed the marker before it
                // stopped: mark the folder again, so that a later start
                // deletes it. `write_private_file` does not follow a link,
                // and a marker that is still there is kept.
                let marker = aside.join(SCRATCH_MARKER);
                let marked = tokio::task::spawn_blocking(move || {
                    platform::write_private_file(&marker, b"made by AI Chatrooms\n")
                })
                .await;
                match marked {
                    Ok(Ok(())) => {}
                    Ok(Err(error)) if error.kind() == std::io::ErrorKind::AlreadyExists => {}
                    Ok(Err(error)) => {
                        tracing::warn!(%error, "cannot mark the moved-aside scratch root");
                    }
                    Err(error) => {
                        tracing::warn!(%error, "cannot mark the moved-aside scratch root");
                    }
                }
            }
        }
        Ok(_) => {
            return Err(Error::Startup(format!(
                "{shown} exists, and the app did not make it (it has no file {SCRATCH_MARKER}). \
                 Move it or delete it, then start again"
            )));
        }
        Err(error) => {
            return Err(Error::Startup(format!(
                "cannot read the scratch root {shown}: {error}"
            )));
        }
    }
    let root = root.to_path_buf();
    tokio::task::spawn_blocking(move || {
        platform::create_private_dir(&root)?;
        platform::write_private_file(&root.join(SCRATCH_MARKER), b"made by AI Chatrooms\n")
    })
    .await
    .map_err(|error| Error::Startup(format!("cannot make the scratch root {shown}: {error}")))?
    .map_err(|error| Error::Startup(format!("cannot make the scratch root {shown}: {error}")))?;
    Ok(())
}

/// Deletes each folder `scratch.old-*` next to `root` that holds
/// [`SCRATCH_MARKER`]: a scratch root that an earlier start moved aside. It
/// holds the launch folders of old agents (instruction texts, dead member
/// tokens). A folder that cannot be deleted stays, with a log line.
async fn remove_moved_aside(root: &Path) {
    let Some(parent) = root.parent() else {
        return;
    };
    let prefix = format!("{SCRATCH_DIR}.old-");
    let Ok(mut entries) = tokio::fs::read_dir(parent).await else {
        return;
    };
    while let Ok(Some(entry)) = entries.next_entry().await {
        let path = entry.path();
        let marked = entry.file_name().to_string_lossy().starts_with(&prefix)
            && tokio::fs::symlink_metadata(&path)
                .await
                .is_ok_and(|meta| meta.is_dir())
            && path.join(SCRATCH_MARKER).is_file();
        if !marked {
            continue;
        }
        match tokio::fs::remove_dir_all(&path).await {
            Ok(()) => tracing::info!(folder = %shown_path(&path), "an old scratch root is deleted"),
            Err(error) => {
                tracing::warn!(%error, folder = %shown_path(&path), "cannot delete an old scratch root");
            }
        }
    }
}

/// Waits until the supervisor manager has read the rooms and started the
/// actors: the manager does this before it handles its first command, so the
/// answer to one command (a `Retry` of no member) means that each actor runs
/// (step 8 of `docs/design.md`, section 4.4).
///
/// # Errors
///
/// [`Error::Startup`] when the manager stopped (its task ended in the scan):
/// no member could start. A manager that does not answer in
/// [`SUPERVISOR_SCAN_LIMIT`] gives only a log line.
async fn wait_for_scan(supervisors: &SupervisorHandle) -> Result<()> {
    let scan = supervisors.retry(MemberId::from(""));
    match tokio::time::timeout(SUPERVISOR_SCAN_LIMIT, scan).await {
        Err(_) => {
            tracing::warn!("the supervisor did not answer in time; the startup continues");
            Ok(())
        }
        Ok(Err(SupervisorError::Stopped)) => Err(Error::Startup(
            "the supervisor stopped during the startup".to_owned(),
        )),
        Ok(_) => Ok(()),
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

    /// Review round 2 of PR #149, P3: a manager that stopped (its task ended
    /// in its scan) fails the start; an answer means that the actors run.
    #[tokio::test]
    async fn a_stopped_supervisor_at_the_scan_fails_the_start() {
        let (supervisors, rx) = supervisor_channel();
        drop(rx);
        let error = wait_for_scan(&supervisors).await.unwrap_err();
        assert!(error.to_string().contains("supervisor stopped"), "{error}");

        let (supervisors, mut rx) = supervisor_channel();
        let manager = tokio::spawn(async move {
            if let Some(crate::supervisor::SupervisorCommand::Retry { member, reply }) =
                rx.recv().await
            {
                let _ = reply.send(Err(SupervisorError::UnknownMember(member)));
            }
        });
        wait_for_scan(&supervisors).await.unwrap();
        manager.await.unwrap();
    }

    /// Review round 1 of PR #165, P3-4 (issue #169): `start_with` gives the
    /// process manager of the core to `ProviderService::start_with`. Each CLI
    /// run of the first refresh is thus a recorded child: it has a row with
    /// the owner of its provider, and the row ended. A spawner that records
    /// nothing (for example the launcher) leaves no row.
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn the_cli_runs_of_the_startup_are_recorded_children_of_the_core() {
        use std::collections::BTreeMap;
        use std::ffi::OsString;

        use tracing::instrument::WithSubscriber;

        use crate::cli_env::{Probe, ProviderOptions};
        use crate::drivers::ProviderDescriptor;
        use crate::drivers::fake::FakeProvider;
        use crate::model::ProviderId;

        let dir = tempfile::tempdir().unwrap();
        let bin = dir.path().join("bin");
        std::fs::create_dir_all(&bin).unwrap();
        let cli = bin.join("aichatrooms-fake-cli-core");
        std::fs::write(
            &cli,
            "#!/bin/sh\ncase \"$1\" in\n--version) echo 'fake-cli 1.0' ;;\n--help) echo 'Usage: fake' ;;\n*) exit 2 ;;\nesac\n",
        )
        .unwrap();
        platform::set_mode(&cli, 0o755).unwrap();
        let (provider, _control) = FakeProvider::with_descriptor(ProviderDescriptor {
            id: ProviderId::from("p"),
            version_args: &["--version"],
            help_args: &["--help"],
            required_flags: &[],
            undeclared_flags: &[],
            route_variables: &[],
            key_variables: &[],
            project_files: &[],
        });
        let entry = crate::catalog::ProviderEntry {
            executable_name: "aichatrooms-fake-cli-core".to_owned(),
            ..FakeProvider::entry()
        };
        let env = BTreeMap::from([
            (OsString::from("PATH"), bin.into_os_string()),
            (
                OsString::from("HOME"),
                dir.path().join("home").into_os_string(),
            ),
        ]);
        let config = CoreConfig::new(
            "n",
            "v",
            dir.path().join("data"),
            vec![provider as Arc<dyn DriverFactory>],
            Arc::new(RecordingSink::new()) as Arc<dyn EventSink>,
            ProviderOptions {
                probe: Probe::Given(env),
                cli_paths: BTreeMap::new(),
                check_cli: true,
                catalog: crate::catalog::Catalog::default()
                    .with_entry(ProviderId::from("p"), entry),
            },
        );
        // The log has the exit code of a CLI run that failed (issue #480).
        let logs = crate::logging::capture(tracing::Level::WARN);
        let core = Core::start_with(config)
            .with_subscriber(logs.dispatch())
            .await
            .unwrap();
        let install = core.providers().statuses()[0].install.clone();
        assert!(
            matches!(&install, crate::model::ProviderInstall::Installed { version, .. } if version == "fake-cli 1.0"),
            "{install:?}; the log: {}",
            logs.text()
        );
        // The manager writes the end of a row best effort, after the run
        // returned: poll until each row ended, as `assert_no_open_child` does.
        let deadline = std::time::Instant::now() + Duration::from_secs(3);
        let rows = loop {
            let rows = core.store().process_log().all_children().await.unwrap();
            if !rows.is_empty() && rows.iter().all(|row| row.ended_at.is_some()) {
                break rows;
            }
            assert!(
                std::time::Instant::now() < deadline,
                "the CLI runs are not ended recorded children: {rows:?}"
            );
            tokio::time::sleep(Duration::from_millis(20)).await;
        };
        for row in &rows {
            assert_eq!(row.owner, "provider:p", "{row:?}");
            assert!(row.pid.is_some(), "{row:?}");
            assert!(row.ended_at.is_some(), "{row:?}");
        }
        tokio::time::timeout(CORE_SHUTDOWN_LIMIT * 2, core.shutdown())
            .await
            .unwrap();
        abort_in_time(&core).await;
    }

    /// Issue #167: a shutdown with a step that did not end in time keeps the
    /// single-instance lock until `abort` (the end of the process); the
    /// focus server stops and its file goes at the start of the shutdown.
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn a_shutdown_with_a_late_step_keeps_the_lock_and_closes_the_focus() {
        let dir = tempfile::tempdir().unwrap();
        let lock = InstanceLock::acquire(dir.path()).unwrap();
        let focus = instance::serve_focus(dir.path(), || {}).await.unwrap();
        // The idle task never ends: the shutdown gives it up.
        let core = core(dir.path(), idle_task()).await;
        *core.instance.lock().unwrap() = Some(lock);
        *core.focus.lock().unwrap() = Some(focus);
        assert!(dir.path().join(FOCUS_FILE).is_file());
        tokio::time::timeout(CORE_SHUTDOWN_LIMIT * 2, core.shutdown())
            .await
            .unwrap();
        assert!(!dir.path().join(FOCUS_FILE).exists());
        assert!(!instance::ask_focus(dir.path()).await);
        assert!(matches!(
            InstanceLock::acquire(dir.path()),
            Err(InstanceError::AlreadyRunning)
        ));
        abort_in_time(&core).await;
        let _again = InstanceLock::acquire(dir.path()).unwrap();
    }

    /// Issue #167: a lock or a focus server of another directory stops the
    /// startup before the store opens.
    #[tokio::test]
    async fn a_lock_of_another_directory_fails_the_start() {
        let dir = tempfile::tempdir().unwrap();
        let other = tempfile::tempdir().unwrap();
        let config = |lock: Option<InstanceLock>, focus: Option<FocusServer>| {
            let mut config = CoreConfig::new(
                "n",
                "v",
                dir.path(),
                Vec::new(),
                Arc::new(RecordingSink::new()) as Arc<dyn EventSink>,
                crate::cli_env::ProviderOptions::for_fake_providers(Default::default(), &[]),
            );
            config.instance_lock = lock;
            config.focus_server = focus;
            config
        };
        let lock = InstanceLock::acquire(other.path()).unwrap();
        let error = Core::start_with(config(Some(lock), None))
            .await
            .err()
            .unwrap()
            .to_string();
        assert!(error.contains("not for the data directory"), "{error}");
        let focus = instance::serve_focus(other.path(), || {}).await.unwrap();
        let error = Core::start_with(config(None, Some(focus)))
            .await
            .err()
            .unwrap()
            .to_string();
        assert!(error.contains("not for the data directory"), "{error}");
        assert!(!dir.path().join(DATABASE_FILE).exists());
        // The focus server of the other directory stopped; its file stays.
        assert!(other.path().join(FOCUS_FILE).is_file());
        assert!(!instance::ask_focus(other.path()).await);
    }

    /// Issue #179: a focus server with no lock, and a lock that another copy
    /// holds. The start fails, and the focus listener stops. The focus file
    /// stays: it can belong to the copy that holds the lock.
    #[tokio::test]
    async fn a_failed_lock_stops_the_focus_server_of_the_caller() {
        let dir = tempfile::tempdir().unwrap();
        let _held = InstanceLock::acquire(dir.path()).unwrap();
        let focus = instance::serve_focus(dir.path(), || {}).await.unwrap();
        let mut config = CoreConfig::new(
            "n",
            "v",
            dir.path(),
            Vec::new(),
            Arc::new(RecordingSink::new()) as Arc<dyn EventSink>,
            crate::cli_env::ProviderOptions::for_fake_providers(Default::default(), &[]),
        );
        config.focus_server = Some(focus);
        assert!(Core::start_with(config).await.is_err());
        assert!(!dir.path().join(DATABASE_FILE).exists());
        assert!(dir.path().join(FOCUS_FILE).is_file());
        assert!(!instance::ask_focus(dir.path()).await);
    }

    /// Issue #179: `abort` stops the focus listener and releases the lock,
    /// as the end of the process does. The focus file stays, as after a kill.
    #[tokio::test]
    async fn abort_stops_the_focus_listener_and_releases_the_lock() {
        let dir = tempfile::tempdir().unwrap();
        let lock = InstanceLock::acquire(dir.path()).unwrap();
        let focus = instance::serve_focus(dir.path(), || {}).await.unwrap();
        let core = core(dir.path(), idle_task()).await;
        *core.instance.lock().unwrap() = Some(lock);
        *core.focus.lock().unwrap() = Some(focus);
        assert!(instance::ask_focus(dir.path()).await);
        abort_in_time(&core).await;
        assert!(dir.path().join(FOCUS_FILE).is_file());
        assert!(!instance::ask_focus(dir.path()).await);
        let _again = InstanceLock::acquire(dir.path()).unwrap();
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
            ProcessManager::without_watchdog(store.process_log()),
            crate::cli_env::ProviderOptions::for_fake_providers(Default::default(), &[]),
        )
        .await;
        (store, providers, events)
    }

    /// Phone issue 0.2 (`docs/design-phone.md`, section 13.1): `shutdown`
    /// takes remote access from its handle and closes the place, so that a
    /// service that comes later is given back. A stub cannot show "first";
    /// issue 1.1 tests the order with a real service.
    #[tokio::test]
    async fn the_shutdown_stops_remote_access_and_closes_its_place() {
        let dir = tempfile::tempdir().unwrap();
        let base = base(dir.path()).await;
        let access = RemoteAccess::default();
        let core = Arc::new(Core::from_parts(
            parts(&base).with_remote_access(access.clone()),
        ));
        assert!(core.remote_access().is_some());
        access
            .attach(RemoteService::start(
                &core,
                RemoteSettings::OFF,
                UpdateHold::default(),
                Vec::new(),
            ))
            .unwrap();
        assert!(access.service().is_some());
        core.shutdown().await;
        assert!(access.service().is_none());
        assert!(
            access
                .attach(RemoteService::start(
                    &core,
                    RemoteSettings::OFF,
                    UpdateHold::default(),
                    Vec::new()
                ))
                .is_err()
        );
    }

    /// Round 1 review of PR #600 (mutation R19): the start of remote access
    /// gives the notifier its hook for the phones, and a core that stops
    /// already gives none.
    #[tokio::test]
    async fn the_start_of_remote_access_gives_the_notifier_its_phone_hook() {
        #[derive(Default)]
        struct Recording(std::sync::Mutex<Vec<bool>>);
        #[async_trait::async_trait]
        impl Notices for Recording {
            async fn send_test(&self) -> std::result::Result<(), crate::notify::NotifyError> {
                Ok(())
            }
            fn set_phone_notices(&self, phones: Option<Arc<dyn PhoneNotices>>) {
                self.0.lock().unwrap().push(phones.is_some());
            }
        }
        let dir = tempfile::tempdir().unwrap();
        let base = base(dir.path()).await;
        let recording = Arc::new(Recording::default());
        let access = RemoteAccess::default();
        let core = Arc::new(Core::from_parts(
            parts(&base)
                .with_remote_access(access.clone())
                .with_notices(Arc::clone(&recording) as Arc<dyn Notices>),
        ));
        assert!(start_remote(&core, &access, RemoteSettings::OFF, UpdateHold::default()).await);
        assert_eq!(*recording.0.lock().unwrap(), vec![true]);
        core.shutdown().await;
        // After the shutdown the place is closed: no hook.
        assert!(!start_remote(&core, &access, RemoteSettings::OFF, UpdateHold::default()).await);
        assert_eq!(
            recording
                .0
                .lock()
                .unwrap()
                .iter()
                .filter(|set| **set)
                .count(),
            1
        );
    }

    /// Phone issue 0.2: `abort`, the test form of a kill, also stops remote
    /// access, as a kill ends it with the process.
    #[tokio::test]
    async fn abort_stops_remote_access_and_closes_its_place() {
        let dir = tempfile::tempdir().unwrap();
        let base = base(dir.path()).await;
        let access = RemoteAccess::default();
        let core = Arc::new(Core::from_parts(
            parts(&base).with_remote_access(access.clone()),
        ));
        access
            .attach(RemoteService::start(
                &core,
                RemoteSettings::OFF,
                UpdateHold::default(),
                Vec::new(),
            ))
            .unwrap();
        core.abort().await;
        assert!(access.service().is_none());
        assert!(
            access
                .attach(RemoteService::start(
                    &core,
                    RemoteSettings::OFF,
                    UpdateHold::default(),
                    Vec::new()
                ))
                .is_err()
        );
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

#[cfg(test)]
mod update_hold_tests {
    use super::UpdateHold;

    /// `docs/design-updater.md`, section 7.1: off at the start, and each
    /// clone sees a change.
    #[test]
    fn the_hold_is_off_at_the_start_and_shared_by_its_clones() {
        let hold = UpdateHold::default();
        let clone = hold.clone();
        assert!(!hold.is_on());
        hold.set(true);
        assert!(clone.is_on());
        clone.set(false);
        assert!(!hold.is_on());
    }
}
