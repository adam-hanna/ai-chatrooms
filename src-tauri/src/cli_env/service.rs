//! `ProviderService`: the environment of agent processes and the status of
//! each provider (`docs/design.md`, section 6).
//!
//! `start_with` runs the probe one time, builds the one environment of all agent
//! processes, and does the first `refresh`. `refresh` finds each CLI, runs it
//! with `version_args` and `help_args`, checks the flags, asks the factory for
//! the credential state, stores the statuses and sends
//! `UiEvent::ProvidersChanged`. `ready` gives the supervisor a provider that
//! can start an agent now.
//!
//! The service knows no provider. Each flag and route variable comes from a
//! `ProviderDescriptor`. M4: each name and login command comes from the
//! catalog entry of the provider (`docs/design-m4.md`, section 5.4). A
//! provider with no entry is not found. The service never logs a value of
//! the environment.
//!
//! Each CLI run is a recorded child of the [`ProcessSpawner`] of the core
//! (issue #141): it has a `child_processes` row, the watchdog and the startup
//! sweep know it, and its end stops its group and its recorded descendants
//! (I1). The login-shell probe is not a recorded child (owner decision,
//! #141): it starts through the watched launcher of `process/`.

use std::collections::BTreeMap;
use std::ffi::OsString;
use std::fmt;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::Duration;

use tokio::io::AsyncReadExt;
use tokio::time::Instant;

use super::discover::override_variable;
use super::{
    AgentEnv, DiscoverError, Discovered, FoundBy, Probe, ProbeOptions, ProviderError,
    ProviderOptions, ReadyProvider, build_agent_env, discover, missing_flags,
    probe_login_shell_with,
};
use crate::catalog::{Catalog, ProviderEntry};
use crate::drivers::{Capabilities, DriverFactory, ProviderDescriptor};
use crate::events::{EventSink, UiEvent};
use crate::model::{
    CliSource, CredentialState, ProjectFile, ProviderId, ProviderInstall, ProviderStatus, Route,
};
use crate::process::launcher::PIPE_GRACE;
use crate::process::{
    ChildControl, ChildSpec, ExitInfo, GracefulSignal, ManagedChild, ProcessSpawner, platform,
};
use crate::store::Store;

/// The time limit of each run of a CLI (`--version`, `--help`) and of each
/// credential check.
const CHECK_LIMIT: Duration = Duration::from_secs(10);

/// The most bytes of stdout, and of stderr, that a CLI run keeps.
const MAX_CLI_OUTPUT: usize = 1024 * 1024;

/// The most characters of a version text that the status keeps.
const MAX_VERSION_CHARS: usize = 200;

/// The prefix of the setting that holds the path of a CLI.
const SETTING_PREFIX: &str = "cli.path.";

/// Why `set_cli_path` refused a path (`docs/design-m4.md`, section 6.2).
#[derive(Debug, thiserror::Error)]
pub enum CliPathError {
    #[error("unknown provider {0}")]
    UnknownProvider(ProviderId),
    /// Not an absolute path to an executable regular file.
    #[error("{} is not an executable file", .0.display())]
    NotExecutable(PathBuf),
    /// The setting is text: a path that is not valid UTF-8 cannot go in it.
    #[error("the path of the file is not valid text")]
    NotText,
    #[error(transparent)]
    Store(#[from] crate::store::StoreError),
}

/// The factories, the agent environment and the provider statuses.
pub struct ProviderService {
    factories: Vec<Arc<dyn DriverFactory>>,
    env: Arc<AgentEnv>,
    /// M4: the keyed environment of each provider whose `key_variables`
    /// has a variable in the probe result: the stripped environment plus
    /// those variables (`docs/design-m4.md`, section 6.3, step 5). Only the
    /// drivers of that provider get it, and only on the API-key route. It
    /// is never logged.
    keyed: BTreeMap<ProviderId, Arc<AgentEnv>>,
    /// One refresh at a time. A "Check again" while a refresh runs joins it
    /// (`docs/design-m4.md`, section 6.2).
    refresh_lock: tokio::sync::Mutex<()>,
    /// The count of refreshes that ended.
    refreshes: AtomicU64,
    /// Held while the file panel of "Choose CLI…" is open: one panel at a
    /// time (the review of PR #349, P3-4).
    panel: tokio::sync::Mutex<()>,
    /// Held by each write of the provider settings (issue #357): one
    /// command that changes them at a time, from its read to its refresh.
    /// `ready` and the supervisor never take it (see [`Self::lock_settings`]).
    settings_lock: tokio::sync::Mutex<()>,
    store: Store,
    events: Arc<dyn EventSink>,
    /// The spawner of the core: each CLI run is a recorded child.
    spawner: Arc<dyn ProcessSpawner>,
    cli_paths: BTreeMap<ProviderId, PathBuf>,
    check_cli: bool,
    probe_failed: bool,
    /// M4: the provider catalog (`docs/design-m4.md`, section 5.4).
    catalog: Catalog,
    /// Unit tests only: the environment and the route that `ready` gives,
    /// so that a test can tell them from [`Self::env`] (`docs/design-m4.md`,
    /// section 6.3).
    #[cfg(test)]
    ready_override: Mutex<Option<(Arc<AgentEnv>, Route)>>,
    /// The result of the last refresh, in the order of `factories`.
    checks: Mutex<Vec<Check>>,
}

/// The right to read and write the provider settings, from
/// [`ProviderService::lock_settings`]. The provider settings commands write
/// only through it.
pub struct SettingsLock<'a> {
    _guard: tokio::sync::MutexGuard<'a, ()>,
    store: &'a Store,
}

impl SettingsLock<'_> {
    /// The stored provider settings.
    ///
    /// # Errors
    ///
    /// Returns a [`crate::store::StoreError`] when the read fails. Unlike
    /// `ready`, a writer does not read an error as "each opt-in off": a
    /// write built on a failed read could lose a value.
    pub async fn read(&self) -> crate::store::StoreResult<crate::model::ProviderSettings> {
        self.store.provider_settings().await
    }

    /// Writes the provider settings.
    ///
    /// # Errors
    ///
    /// Returns a [`crate::store::StoreError`].
    pub async fn write(
        &self,
        settings: &crate::model::ProviderSettings,
    ) -> crate::store::StoreResult<()> {
        self.store.set_provider_settings(settings).await
    }
}

/// Where the last refresh found the CLI of one provider.
#[derive(Debug, Clone)]
enum Location {
    Found(PathBuf),
    NotFound,
    ConfiguredPathMissing(PathBuf),
}

/// The result of the checks of one provider.
#[derive(Debug, Clone)]
struct Check {
    location: Location,
    status: ProviderStatus,
}

impl fmt::Debug for ProviderService {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let ids: Vec<&ProviderId> = self
            .factories
            .iter()
            .map(|factory| &factory.descriptor().id)
            .collect();
        f.debug_struct("ProviderService")
            .field("providers", &ids)
            .field("env", &self.env)
            .field("probe_failed", &self.probe_failed)
            .finish_non_exhaustive()
    }
}

impl ProviderService {
    /// Runs the probe of `options`, builds the environment, and does the
    /// first `refresh`. The options are required: the app gives
    /// [`ProviderOptions::login_shell`], a test gives a probe result and the
    /// paths of fake CLIs (`docs/design.md`, section 6).
    ///
    /// When the probe fails, the agents get the environment of the app, and
    /// each status has `probe_failed: true`.
    ///
    /// Each CLI run (`version_args`, `help_args`) starts through `spawner`,
    /// the spawner of the core. The probe does not use it.
    pub async fn start_with(
        factories: Vec<Arc<dyn DriverFactory>>,
        store: Store,
        events: Arc<dyn EventSink>,
        spawner: Arc<dyn ProcessSpawner>,
        options: ProviderOptions,
    ) -> Arc<Self> {
        let (base, shell, probe_failed) = base_environment(options.probe).await;
        let route_variables: Vec<&str> = factories
            .iter()
            .flat_map(|factory| factory.descriptor().route_variables.iter().copied())
            .collect();
        // The key variables of each provider, from the probe result, before
        // the build removes them (`docs/design-m4.md`, section 6.3, step 5).
        let keys: Vec<(ProviderId, Vec<(OsString, OsString)>)> = factories
            .iter()
            .map(|factory| {
                let descriptor = factory.descriptor();
                (descriptor.id.clone(), key_values(&base, descriptor))
            })
            .filter(|(_, values)| !values.is_empty())
            .collect();
        let env = Arc::new(build_agent_env(base, &route_variables, shell.as_deref()));
        let keyed: BTreeMap<ProviderId, Arc<AgentEnv>> = keys
            .into_iter()
            .map(|(id, values)| (id, Arc::new(keyed_env(&env, values))))
            .collect();
        tracing::info!(
            variables = env.len(),
            route_variables = route_variables.len(),
            providers_with_a_key = keyed.len(),
            probe_failed,
            "the agent environment is ready"
        );
        let service = Arc::new(Self {
            factories,
            env,
            keyed,
            refresh_lock: tokio::sync::Mutex::new(()),
            refreshes: AtomicU64::new(0),
            panel: tokio::sync::Mutex::new(()),
            settings_lock: tokio::sync::Mutex::new(()),
            store,
            events,
            spawner,
            cli_paths: options.cli_paths,
            check_cli: options.check_cli,
            probe_failed,
            catalog: options.catalog,
            #[cfg(test)]
            ready_override: Mutex::new(None),
            checks: Mutex::new(Vec::new()),
        });
        service.refresh().await;
        service
    }

    /// Finds each CLI again, checks it, and stores and returns the statuses.
    /// It sends `UiEvent::ProvidersChanged` with the statuses.
    ///
    /// M4 ("Check again", `docs/design-m4.md`, section 6.2): a call while a
    /// refresh runs joins that refresh: it waits for its end and returns its
    /// statuses, with no second run. Each run is bounded by the limits of
    /// the probe and of each CLI check.
    pub async fn refresh(&self) -> Vec<ProviderStatus> {
        self.refresh_with(true).await
    }

    /// A refresh that reads the settings after this call: it never joins a
    /// run that started before it. The commands that change a setting use
    /// it, so that the statuses that they return show the new value.
    pub async fn refresh_now(&self) -> Vec<ProviderStatus> {
        self.refresh_with(false).await
    }

    async fn refresh_with(&self, join: bool) -> Vec<ProviderStatus> {
        let seen = self.refreshes.load(Ordering::SeqCst);
        let _one = self.refresh_lock.lock().await;
        if join && self.refreshes.load(Ordering::SeqCst) != seen {
            // A refresh ended while this call waited. It started before
            // this call (`docs/design-m4.md`, section 6.2): a click directly
            // after a new login can thus get the result of the old login.
            return self.statuses();
        }
        let statuses = self.run_refresh().await;
        self.refreshes.fetch_add(1, Ordering::SeqCst);
        statuses
    }

    /// The right to open the file panel of "Choose CLI…". `None` while a
    /// panel is open: a second click opens no second panel.
    pub fn panel(&self) -> Option<tokio::sync::MutexGuard<'_, ()>> {
        self.panel.try_lock().ok()
    }

    /// The lock of the provider settings (decision 1; `docs/design-m4.md`,
    /// section 6.3, "One change at a time"). Each command that writes the
    /// settings holds it from its read of the stored value to the end of
    /// its refresh, so that two writes never mix and the answer of each
    /// command shows its own change. A second command waits for the first:
    /// at most the time limit of the releases (`Limits::start`) plus one
    /// refresh. The supervisor never waits for this lock: `ready` reads the
    /// settings from the store with no lock, so a launch during a long
    /// release is never blocked, and a release can never wait for a command.
    pub async fn lock_settings(&self) -> SettingsLock<'_> {
        SettingsLock {
            _guard: self.settings_lock.lock().await,
            store: &self.store,
        }
    }

    /// The test hook of the join: the count of refreshes that ended.
    #[cfg(test)]
    fn refresh_count(&self) -> u64 {
        self.refreshes.load(Ordering::SeqCst)
    }

    async fn run_refresh(&self) -> Vec<ProviderStatus> {
        let settings = self.provider_settings().await;
        let checks = futures::future::join_all(self.factories.iter().map(|factory| {
            let opt_in = settings
                .api_key_fallback
                .get(&factory.descriptor().id)
                .copied()
                .unwrap_or(false);
            self.check(factory, opt_in)
        }))
        .await;
        let statuses: Vec<ProviderStatus> =
            checks.iter().map(|check| check.status.clone()).collect();
        *self.lock() = checks;
        tracing::info!(
            providers = statuses.len(),
            usable = statuses.iter().filter(|status| status.usable).count(),
            probe_failed = self.probe_failed,
            "the provider statuses are refreshed"
        );
        self.events
            .emit(UiEvent::ProvidersChanged(statuses.clone()));
        statuses
    }

    /// The statuses of the last refresh.
    pub fn statuses(&self) -> Vec<ProviderStatus> {
        self.lock()
            .iter()
            .map(|check| check.status.clone())
            .collect()
    }

    /// The shared environment of agent processes, with no route variable.
    /// M4: a driver gets its environment from [`ReadyProvider::env`]. This
    /// one is for the calls that are not a driver: git, the credential check
    /// and the probe (`docs/design-m4.md`, section 6.3).
    pub fn env(&self) -> Arc<AgentEnv> {
        Arc::clone(&self.env)
    }

    /// The provider catalog (`docs/design-m4.md`, section 5.4).
    pub fn catalog(&self) -> &Catalog {
        &self.catalog
    }

    /// Issue #370: for each provider, its display name (from the catalog)
    /// and the files in the root of a repository that its CLI loads only
    /// when the repository is trusted (`ProviderDescriptor::project_files`).
    pub fn project_files(&self) -> Vec<(String, &'static [ProjectFile])> {
        self.factories
            .iter()
            .map(|factory| {
                let descriptor = factory.descriptor();
                let name = self.catalog.entry(&descriptor.id).map_or_else(
                    || descriptor.id.to_string(),
                    |entry| entry.display_name.clone(),
                );
                (name, descriptor.project_files)
            })
            .collect()
    }

    /// The capabilities of the drivers of a provider, with no process
    /// (`docs/design-m3.md`, section 5.1). `None` for an unknown provider.
    pub fn capabilities(&self, provider: &ProviderId) -> Option<Capabilities> {
        self.factories
            .iter()
            .find(|factory| &factory.descriptor().id == provider)
            .map(|factory| factory.capabilities())
    }

    /// Fails unless the provider is installed, has each flag, and the route
    /// procedure of `docs/design-m4.md`, section 6.3, gives a route: the
    /// subscription, or the API key when the user turned on "Use my API key"
    /// for the provider and the provider has no subscription login. It runs
    /// the credential check of the factory again at each call, so that a
    /// Retry after a login works with no refresh. It reads the setting
    /// `api_key_fallback` at each call (the review notes of PR #341): a
    /// launch after the setting went off never gets the key. When the
    /// credential state or the route changed, it updates the status and
    /// sends `UiEvent::ProvidersChanged`.
    ///
    /// # Errors
    ///
    /// Returns a [`ProviderError`]. [`ProviderError::member_error_kind`]
    /// gives the kind of the member error.
    pub async fn ready(&self, provider: &ProviderId) -> Result<ReadyProvider, ProviderError> {
        let Some(factory) = self
            .factories
            .iter()
            .find(|factory| &factory.descriptor().id == provider)
        else {
            return Err(ProviderError::UnknownProvider(provider.clone()));
        };
        let check = self
            .lock()
            .iter()
            .find(|check| &check.status.id == provider)
            .cloned();
        let not_found = || ProviderError::NotFound {
            provider: provider.clone(),
        };
        let check = check.ok_or_else(not_found)?;
        let executable = match check.location {
            Location::Found(path) => path,
            Location::NotFound => return Err(not_found()),
            Location::ConfiguredPathMissing(path) => {
                return Err(ProviderError::ConfiguredPathMissing {
                    provider: provider.clone(),
                    path,
                });
            }
        };
        if !check.status.missing_flags.is_empty() {
            return Err(ProviderError::MissingFlags {
                provider: provider.clone(),
                flags: check.status.missing_flags,
            });
        }
        // The setting first: the opt-in at the time of this call decides.
        let mut opt_in = self.api_key_fallback(provider).await;
        let credential = self.credential_state(factory.as_ref(), &executable).await;
        let mut chosen = self
            .choose_route(factory, &executable, credential, opt_in)
            .await;
        // The checks can take seconds. When the user turned the opt-in off
        // in that time, the key route is refused: the command wrote the
        // setting before its release, so this read sees it.
        if matches!(chosen, Ok((_, Route::ApiKey))) && !self.api_key_fallback(provider).await {
            opt_in = false;
            chosen = self
                .choose_route(factory, &executable, credential, false)
                .await;
        }
        let route = chosen.as_ref().ok().map(|(_, route)| *route);
        self.update_status(provider, credential, route, opt_in);
        let (env, route) = self.ready_env(chosen?);
        Ok(ReadyProvider {
            factory: Arc::clone(factory),
            executable,
            env,
            route,
        })
    }

    /// The route procedure of `docs/design-m4.md`, section 6.3, after the
    /// check with the stripped environment (step 1) gave `stripped`. Returns
    /// the environment and the route of the drivers. Step 5 runs the
    /// credential check again with the keyed environment of the provider.
    async fn choose_route(
        &self,
        factory: &Arc<dyn DriverFactory>,
        executable: &Path,
        stripped: CredentialState,
        opt_in: bool,
    ) -> Result<(Arc<AgentEnv>, Route), ProviderError> {
        let descriptor = factory.descriptor();
        let id = &descriptor.id;
        match stripped {
            // Step 1.
            CredentialState::Subscription => {
                return Ok((Arc::clone(&self.env), Route::Subscription));
            }
            // Step 2: also with the opt-in on.
            CredentialState::Unknown | CredentialState::OtherCredential => {
                return Err(self.no_subscription(id, stripped));
            }
            // Step 3. With no key variable in the environment, the key of a
            // provider with `key_variables` comes from a settings file of
            // the CLI. The app does not use it, also with the opt-in on.
            CredentialState::ApiKey if !descriptor.key_variables.is_empty() => {
                return Err(self.no_subscription(id, CredentialState::OtherCredential));
            }
            // Step 3: a stored key of a provider with no `key_variables`.
            CredentialState::ApiKey => {
                return if opt_in {
                    Ok((Arc::clone(&self.env), Route::ApiKey))
                } else {
                    Err(self.no_subscription(id, CredentialState::ApiKey))
                };
            }
            CredentialState::LoginNeeded | CredentialState::NoCredential => {}
        }
        // Step 4.
        if !opt_in {
            return Err(self.login_needed(id));
        }
        // Step 5: only with a key variable in the probe result.
        let Some(keyed) = self.keyed.get(id) else {
            return Err(self.no_subscription(id, CredentialState::NoCredential));
        };
        match self
            .credential_state_with(factory.as_ref(), executable, keyed)
            .await
        {
            CredentialState::ApiKey => Ok((Arc::clone(keyed), Route::ApiKey)),
            CredentialState::OtherCredential => {
                Err(self.no_subscription(id, CredentialState::OtherCredential))
            }
            CredentialState::LoginNeeded | CredentialState::NoCredential => {
                Err(self.no_subscription(id, CredentialState::NoCredential))
            }
            // A subscription that only the keyed check sees cannot be
            // proven by the drivers: refuse it as an unknown state.
            CredentialState::Subscription | CredentialState::Unknown => {
                Err(self.no_subscription(id, CredentialState::Unknown))
            }
        }
    }

    /// The setting "Use my API key" of a provider, read now. A store error
    /// reads as off: the app never uses a key that it cannot prove the user
    /// allowed.
    async fn api_key_fallback(&self, provider: &ProviderId) -> bool {
        self.provider_settings()
            .await
            .api_key_fallback
            .get(provider)
            .copied()
            .unwrap_or(false)
    }

    /// The provider settings (decision 1), or the default (each opt-in off)
    /// when the store cannot read them.
    async fn provider_settings(&self) -> crate::model::ProviderSettings {
        match self.store.provider_settings().await {
            Ok(settings) => settings,
            Err(error) => {
                tracing::warn!(
                    %error,
                    "cannot read the provider settings; each API-key opt-in counts as off"
                );
                crate::model::ProviderSettings::default()
            }
        }
    }

    /// [`ProviderError::LoginNeeded`] with the name and the login command of
    /// the catalog.
    fn login_needed(&self, provider: &ProviderId) -> ProviderError {
        let (name, login_command) = self.names(provider);
        ProviderError::LoginNeeded {
            provider: provider.clone(),
            name,
            login_command,
        }
    }

    /// [`ProviderError::NoSubscription`] with the name and the login command
    /// of the catalog.
    fn no_subscription(&self, provider: &ProviderId, credential: CredentialState) -> ProviderError {
        let (name, login_command) = self.names(provider);
        ProviderError::NoSubscription {
            provider: provider.clone(),
            name,
            login_command,
            credential,
        }
    }

    /// The display name and the login command of a provider, from the
    /// catalog. A provider with no entry is not found before a route check,
    /// so the fallback (the ID, no command) is only a guard.
    fn names(&self, provider: &ProviderId) -> (String, String) {
        self.entry(provider).map_or_else(
            || (provider.to_string(), String::new()),
            |entry| (entry.display_name.clone(), entry.login_command.clone()),
        )
    }

    /// The environment and the route of a ready provider.
    #[cfg(not(test))]
    #[allow(clippy::unused_self, reason = "the test form reads the service")]
    fn ready_env(&self, chosen: (Arc<AgentEnv>, Route)) -> (Arc<AgentEnv>, Route) {
        chosen
    }

    /// The test form of [`Self::ready_env`]: the value of
    /// [`Self::override_ready_env`], else the chosen value.
    #[cfg(test)]
    fn ready_env(&self, chosen: (Arc<AgentEnv>, Route)) -> (Arc<AgentEnv>, Route) {
        self.ready_override
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .clone()
            .unwrap_or(chosen)
    }

    /// Unit tests only: `ready` gives this environment and this route from
    /// now on.
    #[cfg(test)]
    pub(crate) fn override_ready_env(&self, env: Arc<AgentEnv>, route: Route) {
        *self
            .ready_override
            .lock()
            .unwrap_or_else(PoisonError::into_inner) = Some((env, route));
    }

    /// The catalog entry of a provider.
    fn entry(&self, provider: &ProviderId) -> Option<&ProviderEntry> {
        self.catalog.entry(provider)
    }

    fn lock(&self) -> MutexGuard<'_, Vec<Check>> {
        self.checks.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// Stores a new credential state, route and opt-in of a provider. Sends
    /// `UiEvent::ProvidersChanged` when one of them changed.
    fn update_status(
        &self,
        provider: &ProviderId,
        credential: CredentialState,
        route: Option<Route>,
        opt_in: bool,
    ) {
        let statuses = {
            let mut checks = self.lock();
            let Some(check) = checks.iter_mut().find(|check| &check.status.id == provider) else {
                return;
            };
            if check.status.credential == credential
                && check.status.route == route
                && check.status.api_key_fallback == opt_in
            {
                return;
            }
            check.status.credential = credential;
            check.status.route = route;
            check.status.api_key_fallback = opt_in;
            check.status.usable = is_usable(&check.location, &check.status);
            checks
                .iter()
                .map(|check| check.status.clone())
                .collect::<Vec<_>>()
        };
        tracing::info!(
            provider = %provider,
            credential = %credential,
            route = route.as_ref().map_or("none", Route::as_str),
            api_key_fallback = opt_in,
            "the credential state of a provider changed"
        );
        self.events.emit(UiEvent::ProvidersChanged(statuses));
    }

    /// The configured CLI path of a provider is now `path`: the core checks
    /// that it is an executable file, writes the setting `cli.path.<id>`,
    /// and refreshes (`docs/design-m4.md`, section 6.2). The override
    /// variable still wins over the setting. Returns the path as text.
    ///
    /// # Errors
    ///
    /// Returns a [`CliPathError`].
    pub async fn set_cli_path(
        &self,
        provider: &ProviderId,
        path: &Path,
    ) -> Result<String, CliPathError> {
        self.known(provider)?;
        if !path.is_absolute() || !platform::is_executable_file(path) {
            return Err(CliPathError::NotExecutable(path.to_path_buf()));
        }
        let text = path.to_str().ok_or(CliPathError::NotText)?.to_owned();
        self.store
            .set_setting_text(&format!("{SETTING_PREFIX}{provider}"), &text)
            .await?;
        tracing::info!(provider = %provider, "the CLI path setting of a provider is set");
        self.refresh_now().await;
        Ok(text)
    }

    /// Removes the setting `cli.path.<id>` of a provider and refreshes.
    ///
    /// # Errors
    ///
    /// Returns a [`CliPathError`].
    pub async fn clear_cli_path(&self, provider: &ProviderId) -> Result<(), CliPathError> {
        self.known(provider)?;
        self.store
            .remove_setting(&format!("{SETTING_PREFIX}{provider}"))
            .await?;
        tracing::info!(provider = %provider, "the CLI path setting of a provider is removed");
        self.refresh_now().await;
        Ok(())
    }

    /// Fails for a provider that has no factory.
    fn known(&self, provider: &ProviderId) -> Result<(), CliPathError> {
        if self
            .factories
            .iter()
            .any(|factory| &factory.descriptor().id == provider)
        {
            Ok(())
        } else {
            Err(CliPathError::UnknownProvider(provider.clone()))
        }
    }

    /// Finds, runs and checks the CLI of one provider. `opt_in` is the
    /// setting "Use my API key" of the provider.
    async fn check(&self, factory: &Arc<dyn DriverFactory>, opt_in: bool) -> Check {
        let descriptor = factory.descriptor();
        let entry = self.entry(&descriptor.id);
        let mut status = ProviderStatus {
            id: descriptor.id.clone(),
            display_name: entry.map_or_else(
                || descriptor.id.to_string(),
                |entry| entry.display_name.clone(),
            ),
            install: ProviderInstall::NotFound,
            missing_flags: Vec::new(),
            credential: CredentialState::Unknown,
            login_command: entry
                .map(|entry| entry.login_command.clone())
                .unwrap_or_default(),
            probe_failed: self.probe_failed,
            usable: false,
            // `docs/design-m3.md`, section 3.5: the UI hides each control
            // that the driver does not support.
            capabilities: factory.capabilities().view(),
            // M4 (`docs/design-m4.md`, section 6): `source` and `route` come
            // below; `fill_from_catalog` fills the fields of the catalog.
            source: None,
            version_tested: None,
            route: None,
            api_key_fallback: opt_in,
            texts: Default::default(),
            catalog_note: None,
            moderator_default: None,
        };
        let Some(entry) = entry else {
            // Each factory of the build has an entry (`tests/catalog_builtin.rs`).
            tracing::warn!(
                provider = %descriptor.id,
                "the catalog has no entry for a provider; it is not found"
            );
            fill_from_catalog(&mut status, None, &self.catalog);
            return Check {
                location: Location::NotFound,
                status,
            };
        };
        let (located, run_cli, configured) =
            self.locate(&descriptor.id, &entry.executable_name).await;
        let location = match located {
            Err(DiscoverError::NotFound) => Location::NotFound,
            Err(DiscoverError::ConfiguredPathMissing(path)) => {
                status.install = ProviderInstall::ConfiguredPathMissing {
                    path: path.display().to_string(),
                };
                // The UI tells the user which one named the missing file:
                // the override variable or the setting (the review of
                // PR #354).
                status.source = configured.map(cli_source);
                Location::ConfiguredPathMissing(path)
            }
            Ok(Discovered { path, found_by }) => {
                let version = if run_cli {
                    // The two runs are independent: run them at the same
                    // time, so that the startup waits at most one limit.
                    let (version, missing) = tokio::join!(
                        self.version(&descriptor.id, &path, descriptor.version_args),
                        self.missing_flags(
                            &descriptor.id,
                            &path,
                            descriptor.help_args,
                            descriptor.required_flags,
                            descriptor.undeclared_flags,
                        )
                    );
                    status.missing_flags = missing;
                    version
                } else {
                    String::new()
                };
                status.credential = self.credential_state(factory.as_ref(), &path).await;
                status.source = Some(cli_source(found_by));
                // The route that `ready` would choose now (design-m4 6.2):
                // only for a CLI that has each flag.
                if status.missing_flags.is_empty() {
                    status.route = self
                        .choose_route(factory, &path, status.credential, opt_in)
                        .await
                        .ok()
                        .map(|(_, route)| route);
                }
                tracing::debug!(
                    provider = %descriptor.id,
                    path = %path.display(),
                    ?found_by,
                    %version,
                    "the CLI of a provider is found"
                );
                status.install = ProviderInstall::Installed {
                    path: path.display().to_string(),
                    version,
                };
                Location::Found(path)
            }
        };
        fill_from_catalog(&mut status, Some(entry), &self.catalog);
        status.usable = is_usable(&location, &status);
        // The source of the path, never the path (the path is in the debug
        // line above): F1 and L3 read this line (note of PR #345).
        tracing::info!(
            provider = %descriptor.id,
            install = install_kind(&location),
            source = status.source.map_or("none", source_name),
            missing_flags = status.missing_flags.len(),
            credential = %status.credential,
            route = status.route.as_ref().map_or("none", Route::as_str),
            api_key_fallback = opt_in,
            usable = status.usable,
            "a provider is checked"
        );
        Check { location, status }
    }

    /// Finds the CLI of a provider. The second value tells if the CLI must be
    /// run: it is `false` for a path of `cli_paths` when `check_cli` is
    /// `false`.
    /// The third value is the source of a configured path (the override or
    /// the setting), also when that path is missing; `None` with no
    /// configured path.
    async fn locate(
        &self,
        provider: &ProviderId,
        executable_name: &str,
    ) -> (Result<Discovered, DiscoverError>, bool, Option<FoundBy>) {
        let path_var = self.env.get("PATH");
        let home = self.env.home().map(PathBuf::from).unwrap_or_default();
        if let Some(path) = self.cli_paths.get(provider) {
            if !self.check_cli {
                let found = Discovered {
                    path: path.clone(),
                    found_by: FoundBy::Override,
                };
                return (Ok(found), false, Some(FoundBy::Override));
            }
            let found = discover(executable_name, Some(path), None, path_var, &home);
            return (found, true, Some(FoundBy::Override));
        }
        let variable = self
            .env
            .get(&override_variable(executable_name))
            .filter(|value| !value.is_empty())
            .map(PathBuf::from);
        // The override wins, so the setting is read only with no override.
        let setting = match variable {
            Some(_) => None,
            None => self.setting(provider).await,
        };
        let configured = if variable.is_some() {
            Some(FoundBy::Override)
        } else if setting.is_some() {
            Some(FoundBy::Setting)
        } else {
            None
        };
        let found = discover(
            executable_name,
            variable.as_deref(),
            setting.as_deref(),
            path_var,
            &home,
        );
        (found, true, configured)
    }

    /// The setting `cli.path.<provider id>`. A store error is logged and
    /// counts as no setting.
    async fn setting(&self, provider: &ProviderId) -> Option<PathBuf> {
        let key = format!("{SETTING_PREFIX}{provider}");
        match self.store.setting(&key).await {
            Ok(value) => value.filter(|path| !path.is_empty()).map(PathBuf::from),
            Err(error) => {
                tracing::warn!(
                    provider = %provider,
                    %error,
                    "cannot read the CLI path setting; the discovery continues without it"
                );
                None
            }
        }
    }

    /// The first line of the output of the CLI with `version_args`. Empty
    /// when the descriptor has no `version_args` or the run fails.
    async fn version(&self, provider: &ProviderId, path: &Path, args: &[&str]) -> String {
        if args.is_empty() {
            return String::new();
        }
        match self.run_cli(provider, path, args).await {
            Ok(output) if output.exit.code == Some(0) => {
                let version = first_line(&output);
                if version.is_empty() {
                    tracing::warn!(provider = %provider, "the version check of a CLI gave no text");
                }
                version
            }
            Ok(output) => {
                tracing::warn!(
                    provider = %provider,
                    code = ?output.exit.code,
                    signal = ?output.exit.signal,
                    "the version check of a CLI failed"
                );
                String::new()
            }
            Err(error) => {
                tracing::warn!(provider = %provider, %error, "the version check of a CLI failed");
                String::new()
            }
        }
    }

    /// The flags that the help text of the CLI does not declare. When the
    /// help text is not available, each flag to check is missing: the check
    /// fails closed.
    async fn missing_flags(
        &self,
        provider: &ProviderId,
        path: &Path,
        help_args: &[&str],
        required: &[&str],
        undeclared: &[&str],
    ) -> Vec<String> {
        let all_missing = missing_flags("", required, undeclared);
        if all_missing.is_empty() {
            return all_missing;
        }
        if help_args.is_empty() {
            tracing::warn!(
                provider = %provider,
                "the descriptor has flags to check and no help arguments"
            );
            return all_missing;
        }
        match self.run_cli(provider, path, help_args).await {
            Ok(output) => {
                let mut text = String::from_utf8_lossy(&output.stdout).into_owned();
                text.push('\n');
                text.push_str(&String::from_utf8_lossy(&output.stderr));
                let missing = missing_flags(&text, required, undeclared);
                if !missing.is_empty() {
                    tracing::warn!(
                        provider = %provider,
                        flags = %missing.join(" "),
                        "the help text of a CLI does not declare each flag that its driver passes"
                    );
                }
                missing
            }
            Err(error) => {
                tracing::warn!(provider = %provider, %error, "the flag check of a CLI failed");
                all_missing
            }
        }
    }

    /// The credential state from the factory, with the agent environment.
    /// [`CredentialState::Unknown`] after [`CHECK_LIMIT`].
    ///
    /// M4 (`docs/design-m4.md`, section 6.3, step 3): for a provider with
    /// `key_variables`, a key in the stripped environment comes from a
    /// settings file of the CLI, not from the environment. The app does not
    /// use it, so the state is `OtherCredential`.
    async fn credential_state(&self, factory: &dyn DriverFactory, path: &Path) -> CredentialState {
        match self.credential_state_with(factory, path, &self.env).await {
            CredentialState::ApiKey if !factory.descriptor().key_variables.is_empty() => {
                CredentialState::OtherCredential
            }
            state => state,
        }
    }

    /// The credential state from the factory with `env`: the stripped
    /// environment (step 1 of `docs/design-m4.md`, section 6.3) or the keyed
    /// environment of the provider (step 5).
    async fn credential_state_with(
        &self,
        factory: &dyn DriverFactory,
        path: &Path,
        env: &AgentEnv,
    ) -> CredentialState {
        // Each check starts through `process/` (#362): the spawner of the
        // core records it, and the stop procedure ends it at the limit.
        let check = factory.credential_state(path, env, self.spawner.as_ref());
        match tokio::time::timeout(CHECK_LIMIT, check).await {
            Ok(state) => state,
            Err(_) => {
                tracing::warn!(
                    provider = %factory.descriptor().id,
                    limit_s = CHECK_LIMIT.as_secs(),
                    "the credential check did not answer in time"
                );
                CredentialState::Unknown
            }
        }
    }

    /// Runs the CLI of `provider` with the agent environment and
    /// [`CHECK_LIMIT`], as a recorded child.
    async fn run_cli(
        &self,
        provider: &ProviderId,
        path: &Path,
        args: &[&str],
    ) -> Result<CliOutput, String> {
        let spec = cli_spec(provider, path, args, &self.env);
        run_cli(self.spawner.as_ref(), spec, CHECK_LIMIT).await
    }
}

/// The end and the output of a CLI run.
#[derive(Debug)]
pub struct CliOutput {
    pub exit: ExitInfo,
    pub stdout: Vec<u8>,
    pub stderr: Vec<u8>,
}

/// Issue #361 (F12 of the review): runs the credential check of a factory
/// (`args`) as a recorded child of `spawner`, like each other CLI run: the
/// CLI of `provider` at `path` with exactly `env`, in `/`, in a new process
/// group, with a `child_processes` row that the watchdog and the startup
/// sweep know. After `limit`, the stop procedure of `process/` stops the
/// CLI and each process that it started. The output keeps at most 1 MiB of
/// each pipe; more is an error.
///
/// # Errors
///
/// A text when the CLI does not start, prints too much, or does not exit
/// in time. The text holds no output of the CLI.
pub async fn run_check(
    spawner: &dyn ProcessSpawner,
    provider: &ProviderId,
    path: &Path,
    args: &[&str],
    env: &AgentEnv,
    limit: Duration,
) -> Result<CliOutput, String> {
    let spec = cli_spec(provider, path, args, &Arc::new(env.clone()));
    run_cli(spawner, spec, limit).await
}

/// The child of a CLI run: the CLI of `provider` with `args` and exactly the
/// agent environment, in `/`. The owner of its row is
/// `provider:<provider id>`.
fn cli_spec(provider: &ProviderId, path: &Path, args: &[&str], env: &Arc<AgentEnv>) -> ChildSpec {
    ChildSpec {
        owner: format!("provider:{provider}"),
        program: path.to_path_buf(),
        args: args.iter().map(OsString::from).collect(),
        env: Arc::clone(env),
        extra_env: Vec::new(),
        cwd: PathBuf::from("/"),
        graceful: GracefulSignal::Term,
    }
}

/// Runs a CLI as a recorded child of `spawner` (in a new process group,
/// stdin closed at once). It keeps at most [`MAX_CLI_OUTPUT`] bytes of
/// stdout and of stderr. When the CLI exits, `ChildControl::wait` stops its
/// group and its recorded descendants before the reap (I1), so a helper in
/// its group does not keep the output open. When the CLI prints more, does
/// not exit before `limit`, or exits while a process outside its group keeps
/// its output open, the run is an error, and the stop procedure of
/// `process/` stops the CLI.
async fn run_cli(
    spawner: &dyn ProcessSpawner,
    spec: ChildSpec,
    limit: Duration,
) -> Result<CliOutput, String> {
    let deadline = Instant::now() + limit;
    let program = spec.program.display().to_string();
    let ManagedChild {
        stdin,
        stdout,
        stderr,
        mut control,
    } = spawner
        .spawn(spec)
        .await
        .map_err(|error| format!("cannot start {program}: {error}"))?;
    // A CLI that reads stdin gets end of file.
    drop(stdin);
    // The first error (too much output) ends the reads at once.
    let reads = async { tokio::try_join!(read_limited(stdout), read_limited(stderr)) };
    let outcome = match tokio::time::timeout_at(deadline, collect(reads, &mut control)).await {
        Ok(outcome) => outcome,
        Err(_) => Err(format!(
            "{program} did not exit in {} ms",
            limit.as_millis()
        )),
    };
    match outcome {
        Ok((exit, (stdout, stderr))) => Ok(CliOutput {
            exit,
            stdout,
            stderr,
        }),
        Err(error) => {
            let exit = control.stop(Duration::ZERO).await;
            tracing::debug!(
                path = %program,
                code = ?exit.code,
                signal = ?exit.signal,
                "a CLI run is stopped"
            );
            Err(error)
        }
    }
}

/// What ends first in [`collect`].
enum First {
    Output(Result<(Vec<u8>, Vec<u8>), String>),
    Exit(ExitInfo),
}

/// Waits for the output and the end of the CLI. When the CLI ends first,
/// `wait` already stopped its group and its recorded descendants (I1). When
/// the output stays open [`PIPE_GRACE`] after that, a process outside the
/// group keeps it open, and it is an error.
async fn collect<F>(
    reads: F,
    control: &mut ChildControl,
) -> Result<(ExitInfo, (Vec<u8>, Vec<u8>)), String>
where
    F: std::future::Future<Output = Result<(Vec<u8>, Vec<u8>), String>>,
{
    tokio::pin!(reads);
    let first = tokio::select! {
        output = &mut reads => First::Output(output),
        exit = control.wait() => First::Exit(exit),
    };
    match first {
        First::Output(output) => {
            let output = output?;
            Ok((control.wait().await, output))
        }
        First::Exit(exit) => match tokio::time::timeout(PIPE_GRACE, reads).await {
            Ok(output) => Ok((exit, output?)),
            Err(_) => Err(
                "the CLI exited, and a process that it started keeps its output open".to_owned(),
            ),
        },
    }
}

/// Reads a pipe to its end. More than [`MAX_CLI_OUTPUT`] bytes is an error.
async fn read_limited<R: tokio::io::AsyncRead + Unpin>(pipe: R) -> Result<Vec<u8>, String> {
    let mut bytes = Vec::new();
    let limit = u64::try_from(MAX_CLI_OUTPUT).unwrap_or(u64::MAX);
    pipe.take(limit.saturating_add(1))
        .read_to_end(&mut bytes)
        .await
        .map_err(|error| format!("cannot read the output: {error}"))?;
    if bytes.len() > MAX_CLI_OUTPUT {
        return Err(format!("the output is larger than {MAX_CLI_OUTPUT} bytes"));
    }
    Ok(bytes)
}

/// The base environment of agent processes, the shell for `SHELL`, and
/// whether the probe failed.
async fn base_environment(probe: Probe) -> (BTreeMap<OsString, OsString>, Option<PathBuf>, bool) {
    match probe {
        Probe::Given(vars) => (vars, None, false),
        // A system with no login shell (Windows): a program that the desktop
        // starts has the environment of the user. This is not a failure.
        Probe::LoginShell(_) if !platform::HAS_LOGIN_SHELL => {
            tracing::info!("this system has no login shell: agents get the environment of the app");
            (platform::environment_for_programs(), None, false)
        }
        Probe::LoginShell(options) => match probe_login_shell_with(&options).await {
            Ok((vars, report)) => {
                tracing::info!(
                    shell = %report.shell.display(),
                    variables = report.count,
                    elapsed_ms = report.elapsed.as_millis(),
                    "the login-shell probe is complete"
                );
                (vars, Some(report.shell), false)
            }
            Err(error) => {
                tracing::warn!(
                    %error,
                    "the login-shell probe failed; agents get the environment of the app and the system PATH"
                );
                (
                    platform::environment_for_programs(),
                    app_shell(&options),
                    true,
                )
            }
        },
    }
}

/// The shell of the app when the probe failed: `SHELL`, else the shell of the
/// account.
fn app_shell(options: &ProbeOptions) -> Option<PathBuf> {
    options
        .shell_var
        .as_ref()
        .filter(|shell| !shell.is_empty())
        .map(PathBuf::from)
        .or_else(platform::account_shell)
}

/// Installed, no missing flag, and a route: the subscription, or the API key
/// that the user allowed (`docs/design-m4.md`, section 6.3). M1 to M3: the
/// subscription only.
fn is_usable(location: &Location, status: &ProviderStatus) -> bool {
    matches!(location, Location::Found(_))
        && status.missing_flags.is_empty()
        && status.route.is_some()
}

/// The values of the key variables of a provider in the probe result. An
/// empty value is no key.
fn key_values(
    base: &BTreeMap<OsString, OsString>,
    descriptor: &ProviderDescriptor,
) -> Vec<(OsString, OsString)> {
    descriptor
        .key_variables
        .iter()
        .filter_map(|name| {
            base.get(std::ffi::OsStr::new(name))
                .filter(|value| !value.is_empty())
                .map(|value| (OsString::from(name), value.clone()))
        })
        .collect()
}

/// The keyed environment of a provider: the stripped environment plus its
/// key variables (`docs/design-m4.md`, section 6.3, step 5).
fn keyed_env(stripped: &AgentEnv, keys: Vec<(OsString, OsString)>) -> AgentEnv {
    let mut vars: BTreeMap<OsString, OsString> = stripped
        .iter()
        .map(|(name, value)| (name.to_owned(), value.to_owned()))
        .collect();
    vars.extend(keys);
    AgentEnv::from_vars(vars)
}

/// The view of how the discovery found a CLI.
fn cli_source(found_by: FoundBy) -> CliSource {
    match found_by {
        FoundBy::Override => CliSource::Override,
        FoundBy::Setting => CliSource::Setting,
        FoundBy::Path => CliSource::Path,
        FoundBy::Fallback => CliSource::Fallback,
    }
}

/// A name of the source for the log.
fn source_name(source: CliSource) -> &'static str {
    match source {
        CliSource::Override => "override",
        CliSource::Setting => "setting",
        CliSource::Path => "path",
        CliSource::Fallback => "fallback",
    }
}

/// M4 (issue 1.1): the fields of a status that come from the catalog
/// (`docs/design-m4.md`, sections 5.3, 5.5 and 6.2): `version_tested` from
/// the version text of the CLI and `testedVersions`, `texts` of the entry,
/// and `catalog_note` when the app ignored the user file (each provider gets
/// the note). A provider with no entry gets only the note. An untested
/// version is a warning in the log and in the UI. It never blocks a start:
/// the flag check of `--help` stays the gate (PRD 13).
fn fill_from_catalog(
    status: &mut ProviderStatus,
    entry: Option<&ProviderEntry>,
    catalog: &Catalog,
) {
    status.catalog_note = catalog.overlay.note();
    let Some(entry) = entry else {
        status.version_tested = None;
        status.texts = Default::default();
        status.moderator_default = None;
        return;
    };
    status.texts = entry.texts.clone();
    // M5 (proposed, P12; `docs/design-m5.md`, section 14).
    status.moderator_default = entry.moderator_default.clone();
    status.version_tested = match &status.install {
        ProviderInstall::Installed { version, .. } => entry.version_tested(version),
        _ => None,
    };
    if let (Some(false), ProviderInstall::Installed { version, .. }) =
        (status.version_tested, &status.install)
    {
        // Only the version number: the first line of `--version` of a CLI
        // path that the user set can hold other text (M1 logs it only at
        // debug).
        tracing::warn!(
            provider = %status.id,
            version = crate::catalog::version_number(version).unwrap_or("none"),
            "the version of the CLI is not a tested version; the app uses it"
        );
    }
}

/// A name of the location for the log.
fn install_kind(location: &Location) -> &'static str {
    match location {
        Location::Found(_) => "installed",
        Location::NotFound => "not_found",
        Location::ConfiguredPathMissing(_) => "configured_path_missing",
    }
}

/// The first line of stdout that is not empty, else of stderr, trimmed and
/// cut to [`MAX_VERSION_CHARS`].
fn first_line(output: &CliOutput) -> String {
    [&output.stdout, &output.stderr]
        .into_iter()
        .find_map(|bytes| {
            String::from_utf8_lossy(bytes)
                .lines()
                .map(str::trim)
                .find(|line| !line.is_empty())
                .map(|line| line.chars().take(MAX_VERSION_CHARS).collect())
        })
        .unwrap_or_default()
}

#[cfg(test)]
mod tests {
    use std::ffi::OsStr;

    use async_trait::async_trait;

    use super::*;
    use crate::catalog::{Catalog, ProviderEntry};
    use crate::cli_env::probe::tests::{RcHome, shells};
    use crate::drivers::fake::{FakeControl, FakeProvider};
    use crate::drivers::{
        AgentDriver, DriverContext, DriverError, DriverResult, ProviderDescriptor,
    };
    use crate::events::RecordingSink;
    use crate::model::MemberErrorKind;
    use crate::process::ProcessManager;
    use crate::process::launcher::tests::{Started, is_gone, read_pid};
    use crate::process::platform::ProcessIdentity;
    use crate::store::DATABASE_FILE;

    const FAKE_HELP: &str =
        "Usage: fake [options]\n  -p, --print   Print\n  --model <m>   The model\n";

    /// A directory with a store and fake CLIs.
    struct Fixture {
        dir: tempfile::TempDir,
        store: Store,
        events: Arc<RecordingSink>,
        manager: Arc<ProcessManager>,
        /// M4: the catalog entries of [`Fixture::descriptor`]. `start` adds
        /// them to the catalog of its options.
        entries: Mutex<BTreeMap<ProviderId, ProviderEntry>>,
    }

    impl Fixture {
        async fn new() -> Self {
            let dir = tempfile::tempdir().unwrap();
            let store = Store::open(&dir.path().join(DATABASE_FILE)).await.unwrap();
            let manager = ProcessManager::without_watchdog(store.process_log());
            Self {
                dir,
                store,
                events: Arc::new(RecordingSink::new()),
                manager,
                entries: Mutex::new(BTreeMap::new()),
            }
        }

        /// A fixture whose manager has no descendant recorder (no poll and
        /// no fork recorder): the manager starts on a thread with no tokio
        /// runtime. For a test of a process that the record does not have.
        /// On macOS the fork recorder records a process whose parents live
        /// for some milliseconds (issue #454), so a test cannot make such a
        /// process in another way.
        async fn without_recorder() -> Self {
            let mut fixture = Self::new().await;
            let log = fixture.store.process_log();
            fixture.manager = std::thread::spawn(move || ProcessManager::without_watchdog(log))
                .join()
                .unwrap();
            fixture
        }

        /// The descriptor of a fake CLI. The fixture keeps its catalog
        /// entry: the name "Fake CLI", the executable name and the login
        /// command "fake-cli login".
        fn descriptor(
            &self,
            id: &str,
            executable_name: &str,
            required_flags: &'static [&'static str],
            undeclared_flags: &'static [&'static str],
        ) -> ProviderDescriptor {
            let entry = ProviderEntry {
                display_name: "Fake CLI".to_owned(),
                executable_name: executable_name.to_owned(),
                login_command: "fake-cli login".to_owned(),
                tested_versions: Vec::new(),
                fallback_models: Vec::new(),
                texts: Default::default(),
                moderator_default: None,
                remote_note: None,
            };
            self.entries
                .lock()
                .unwrap()
                .insert(ProviderId::from(id), entry);
            descriptor(id, required_flags, undeclared_flags)
        }

        /// Runs a CLI through the manager of the fixture, with the owner of
        /// the provider `p`.
        async fn run(
            &self,
            path: &Path,
            args: &[&str],
            env: &Arc<AgentEnv>,
            limit: Duration,
        ) -> Result<CliOutput, String> {
            let spec = cli_spec(&ProviderId::from("p"), path, args, env);
            run_cli(self.manager.as_ref(), spec, limit).await
        }

        /// Waits until the store has no open row and the manager no live
        /// child: each CLI run ended under the control of the manager.
        async fn assert_no_open_child(&self) {
            let deadline = std::time::Instant::now() + Duration::from_secs(3);
            loop {
                let open = self.store.process_log().open_children().await.unwrap();
                if open.is_empty() && self.manager.live_children().is_empty() {
                    return;
                }
                assert!(std::time::Instant::now() < deadline, "open rows: {open:?}");
                tokio::time::sleep(Duration::from_millis(20)).await;
            }
        }

        /// The path of `relative` in the fixture. Each part of `relative`
        /// (between `/`) is one component, so that the path has only the
        /// separators of the system.
        fn path(&self, relative: &str) -> PathBuf {
            relative
                .split('/')
                .fold(self.dir.path().to_path_buf(), |path, part| path.join(part))
        }

        /// A shell script that stands in for a CLI. `--version` writes the
        /// names of its environment to `<path>.env` and prints a version.
        /// `--help` prints `help`. Other arguments exit with 2.
        fn fake_cli(&self, relative: &str, help: &str) -> PathBuf {
            let path = self.path(relative);
            std::fs::create_dir_all(path.parent().unwrap()).unwrap();
            let script = format!(
                "#!/bin/sh\ncase \"$1\" in\n--version) /usr/bin/env > \"$0.env\"; pwd >> \"$0.env\"; echo; echo 'fake-cli 1.2.3' ;;\n--help) printf '%s\\n' '{help}' ;;\n*) exit 2 ;;\nesac\n"
            );
            std::fs::write(&path, script).unwrap();
            platform::set_mode(&path, 0o755).unwrap();
            path
        }

        /// An environment with `PATH` and `HOME` in the fixture, and these
        /// other variables.
        fn env(&self, path_dirs: &[&str], extra: &[(&str, &str)]) -> BTreeMap<OsString, OsString> {
            let path = std::env::join_paths(path_dirs.iter().map(|dir| self.path(dir))).unwrap();
            let mut vars = BTreeMap::from([
                (OsString::from("PATH"), path),
                (OsString::from("HOME"), self.path("home").into_os_string()),
            ]);
            for (name, value) in extra {
                vars.insert(name.into(), value.into());
            }
            vars
        }

        async fn start(
            &self,
            factories: Vec<Arc<dyn DriverFactory>>,
            options: ProviderOptions,
        ) -> Arc<ProviderService> {
            let mut catalog = options.catalog.clone();
            for (id, entry) in self.entries.lock().unwrap().iter() {
                catalog = catalog.with_entry(id.clone(), entry.clone());
            }
            let options = options.with_catalog(catalog);
            ProviderService::start_with(
                factories,
                self.store.clone(),
                Arc::clone(&self.events) as Arc<dyn EventSink>,
                Arc::clone(&self.manager) as Arc<dyn ProcessSpawner>,
                options,
            )
            .await
        }
    }

    /// A descriptor with no catalog entry. [`Fixture::descriptor`] adds the
    /// entry.
    fn descriptor(
        id: &str,
        required_flags: &'static [&'static str],
        undeclared_flags: &'static [&'static str],
    ) -> ProviderDescriptor {
        ProviderDescriptor {
            id: ProviderId::from(id),
            version_args: &["--version"],
            help_args: &["--help"],
            required_flags,
            undeclared_flags,
            route_variables: &["AICHATROOMS_FAKE_API_KEY"],
            key_variables: &[],
            project_files: &[],
        }
    }

    fn fake(descriptor: ProviderDescriptor) -> (Arc<dyn DriverFactory>, FakeControl) {
        let (provider, control) = FakeProvider::with_descriptor(descriptor);
        (provider, control)
    }

    fn status_of<'a>(statuses: &'a [ProviderStatus], id: &str) -> &'a ProviderStatus {
        statuses
            .iter()
            .find(|status| status.id.as_str() == id)
            .unwrap()
    }

    fn providers_changed(events: &RecordingSink) -> Vec<Vec<ProviderStatus>> {
        events
            .take()
            .into_iter()
            .filter_map(|event| match event {
                UiEvent::ProvidersChanged(statuses) => Some(statuses),
                _ => None,
            })
            .collect()
    }

    /// M4 (issue 1.1): `version_tested`, `texts` and `catalog_note` come
    /// from the catalog (`docs/design-m4.md`, sections 5.3 and 6.2).
    #[tokio::test]
    async fn the_catalog_fills_the_version_check_the_texts_and_the_note() {
        let fixture = Fixture::new().await;
        fixture.fake_cli("bin/aichatrooms-fake-cli-t", FAKE_HELP);
        let (tested, _) = fake(fixture.descriptor("tested", "aichatrooms-fake-cli-t", &[], &[]));
        let (untested, _) =
            fake(fixture.descriptor("untested", "aichatrooms-fake-cli-t", &[], &[]));
        let (absent, _) = fake(fixture.descriptor("absent", "aichatrooms-absent-cli-91", &[], &[]));
        // A provider with no catalog entry still gets the note.
        let (no_entry, _) = fake(descriptor("no-entry", &[], &[]));
        let texts = crate::model::ProviderTexts {
            preset_help: BTreeMap::from([(crate::model::PermissionPreset::Ask, "asks".to_owned())]),
            settings_note: Some("settings".to_owned()),
            adopt_note: None,
            approval_note: Some("approval".to_owned()),
        };
        {
            let mut entries = fixture.entries.lock().unwrap();
            for id in ["tested", "absent"] {
                let entry = entries.get_mut(&ProviderId::from(id)).unwrap();
                entry.tested_versions = vec!["1.2.3".to_owned()];
                entry.texts = texts.clone();
            }
            entries
                .get_mut(&ProviderId::from("untested"))
                .unwrap()
                .tested_versions = vec!["1.2.4".to_owned()];
        }
        let mut catalog = Catalog::default();
        catalog.overlay = crate::catalog::OverlayState::Ignored("it has no schema".to_owned());
        let options = ProviderOptions {
            probe: Probe::Given(fixture.env(&["bin"], &[])),
            cli_paths: BTreeMap::new(),
            check_cli: true,
            catalog,
        };
        let service = fixture
            .start(vec![tested, untested, absent, no_entry], options)
            .await;
        let statuses = service.statuses();
        let note = crate::catalog::OverlayState::Ignored("it has no schema".to_owned()).note();
        assert!(note.is_some());

        let tested = status_of(&statuses, "tested");
        assert_eq!(tested.version_tested, Some(true));
        assert_eq!(tested.texts, texts);
        assert!(tested.usable, "{tested:?}");

        // An untested version is a warning, not a block.
        let untested = status_of(&statuses, "untested");
        assert_eq!(untested.version_tested, Some(false));
        assert!(untested.usable, "{untested:?}");
        assert_eq!(untested.texts, Default::default());

        // No CLI: no version text.
        let absent = status_of(&statuses, "absent");
        assert_eq!(absent.version_tested, None);
        assert_eq!(absent.texts, texts);

        let no_entry = status_of(&statuses, "no-entry");
        assert_eq!(no_entry.install, ProviderInstall::NotFound);
        assert_eq!(no_entry.version_tested, None);

        // Each provider gets the note of the ignored user file.
        assert_eq!(statuses.len(), 4);
        for status in &statuses {
            assert_eq!(status.catalog_note, note, "{}", status.id);
        }
    }

    /// M5 (proposed, P12): the fill function copies `moderatorDefault` of
    /// the catalog (`docs/design-m5.md`, section 14).
    #[tokio::test]
    async fn the_catalog_fills_the_moderator_default() {
        let fixture = Fixture::new().await;
        fixture.fake_cli("bin/aichatrooms-fake-cli-t", FAKE_HELP);
        let (with, _) = fake(fixture.descriptor("with", "aichatrooms-fake-cli-t", &[], &[]));
        let (without, _) = fake(fixture.descriptor("without", "aichatrooms-fake-cli-t", &[], &[]));
        let (no_entry, _) = fake(descriptor("no-entry", &[], &[]));
        let default = crate::model::ModeratorDefault {
            model: "fast-1".to_owned(),
            effort: Some(crate::model::Effort::Low),
        };
        fixture
            .entries
            .lock()
            .unwrap()
            .get_mut(&ProviderId::from("with"))
            .unwrap()
            .moderator_default = Some(default.clone());
        let options = ProviderOptions {
            probe: Probe::Given(fixture.env(&["bin"], &[])),
            cli_paths: BTreeMap::new(),
            check_cli: true,
            catalog: Catalog::default(),
        };
        let service = fixture.start(vec![with, without, no_entry], options).await;
        let statuses = service.statuses();
        assert_eq!(
            status_of(&statuses, "with").moderator_default,
            Some(default)
        );
        assert_eq!(status_of(&statuses, "without").moderator_default, None);
        assert_eq!(status_of(&statuses, "no-entry").moderator_default, None);
    }

    #[tokio::test]
    async fn statuses_for_installed_not_found_configured_path_missing_and_a_missing_flag() {
        let fixture = Fixture::new().await;
        let cli = fixture.fake_cli("bin/aichatrooms-fake-cli-a", FAKE_HELP);
        let (installed, _) = fake(fixture.descriptor(
            "installed",
            "aichatrooms-fake-cli-a",
            &["--print", "-p", "--model", "--hidden"],
            &["--hidden"],
        ));
        let (absent, _) = fake(fixture.descriptor("absent", "aichatrooms-absent-cli-58", &[], &[]));
        let (configured, _) =
            fake(fixture.descriptor("configured", "aichatrooms-fake-cli-c", &[], &[]));
        let (flagless, _) = fake(fixture.descriptor(
            "flagless",
            "aichatrooms-fake-cli-a",
            &["--print", "--absent-flag", "--mod"],
            &[],
        ));
        // The status shows the capabilities of the factory (issue #273).
        let installed_capabilities = installed.capabilities().view();
        let missing_path = fixture.path("nowhere/aichatrooms-fake-cli-c");
        let options = ProviderOptions {
            probe: Probe::Given(fixture.env(&["empty", "bin"], &[])),
            cli_paths: BTreeMap::from([(ProviderId::from("configured"), missing_path.clone())]),
            check_cli: true,
            catalog: Catalog::default(),
        };
        let service = fixture
            .start(vec![installed, absent, configured, flagless], options)
            .await;

        let statuses = service.statuses();
        let ids: Vec<&str> = statuses.iter().map(|status| status.id.as_str()).collect();
        assert_eq!(ids, ["installed", "absent", "configured", "flagless"]);
        let installed_status = ProviderStatus {
            id: ProviderId::from("installed"),
            display_name: "Fake CLI".into(),
            install: ProviderInstall::Installed {
                path: cli.display().to_string(),
                version: "fake-cli 1.2.3".into(),
            },
            missing_flags: Vec::new(),
            credential: CredentialState::Subscription,
            login_command: "fake-cli login".into(),
            probe_failed: false,
            usable: true,
            capabilities: installed_capabilities,
            source: Some(CliSource::Path),
            // M4: the entry of the fixture has no tested version.
            version_tested: Some(false),
            route: Some(Route::Subscription),
            api_key_fallback: false,
            texts: Default::default(),
            catalog_note: None,
            moderator_default: None,
        };
        assert_eq!(status_of(&statuses, "installed"), &installed_status);

        let absent_status = status_of(&statuses, "absent");
        assert_eq!(absent_status.install, ProviderInstall::NotFound);
        assert_eq!(absent_status.credential, CredentialState::Unknown);
        assert!(!absent_status.usable);

        let configured_status = status_of(&statuses, "configured");
        assert_eq!(
            configured_status.install,
            ProviderInstall::ConfiguredPathMissing {
                path: missing_path.display().to_string()
            }
        );
        assert!(!configured_status.usable);

        let flagless_status = status_of(&statuses, "flagless");
        assert_eq!(flagless_status.missing_flags, ["--absent-flag", "--mod"]);
        assert_eq!(flagless_status.credential, CredentialState::Subscription);
        assert!(!flagless_status.usable);

        // `start` sent the statuses one time.
        assert_eq!(
            providers_changed(&fixture.events),
            std::slice::from_ref(&statuses)
        );

        // `ready` agrees with the statuses.
        let ready = service.ready(&ProviderId::from("installed")).await.unwrap();
        assert_eq!(ready.executable, cli);
        assert_eq!(ready.factory.descriptor().id.as_str(), "installed");
        let kinds = [
            ("absent", MemberErrorKind::ProviderNotFound),
            ("configured", MemberErrorKind::ProviderNotFound),
            ("flagless", MemberErrorKind::StartCheckFailed),
            ("unknown", MemberErrorKind::ProviderNotFound),
        ];
        for (id, kind) in kinds {
            let error = service.ready(&ProviderId::from(id)).await.unwrap_err();
            assert_eq!(error.member_error_kind(), kind, "{id}: {error}");
        }
        assert!(matches!(
            service.ready(&ProviderId::from("flagless")).await,
            Err(ProviderError::MissingFlags { flags, .. }) if flags == ["--absent-flag", "--mod"]
        ));
        assert!(matches!(
            service.ready(&ProviderId::from("configured")).await,
            Err(ProviderError::ConfiguredPathMissing { path, .. }) if path == missing_path
        ));
        assert!(matches!(
            service.ready(&ProviderId::from("unknown")).await,
            Err(ProviderError::UnknownProvider(_))
        ));

        // A refresh sends the statuses again.
        assert_eq!(service.refresh().await, statuses);
        assert_eq!(providers_changed(&fixture.events), [statuses]);
    }

    /// M4 (`docs/design-m4.md`, section 5.4): a provider with no catalog
    /// entry is not found. Its status shows the ID as the name and no login
    /// command, and `ready` gives `NotFound`.
    #[tokio::test]
    async fn a_provider_with_no_catalog_entry_is_not_found() {
        let fixture = Fixture::new().await;
        let (provider, _) = fake(descriptor("p", &[], &[]));
        let options = ProviderOptions {
            probe: Probe::Given(fixture.env(&["bin"], &[])),
            cli_paths: BTreeMap::new(),
            check_cli: true,
            catalog: Catalog::default(),
        };
        let service = fixture.start(vec![provider], options).await;
        let status = &service.statuses()[0];
        assert_eq!(status.install, ProviderInstall::NotFound);
        assert_eq!(status.display_name, "p");
        assert_eq!(status.login_command, "");
        assert_eq!(status.credential, CredentialState::Unknown);
        assert!(!status.usable);
        assert!(matches!(
            service.ready(&ProviderId::from("p")).await,
            Err(ProviderError::NotFound { provider }) if provider.as_str() == "p"
        ));
    }

    #[tokio::test]
    async fn the_cli_runs_with_the_agent_environment_in_the_root_directory() {
        let fixture = Fixture::new().await;
        let cli = fixture.fake_cli("bin/aichatrooms-fake-cli-a", FAKE_HELP);
        let (provider, _) = fake(fixture.descriptor("p", "aichatrooms-fake-cli-a", &[], &[]));
        let env = fixture.env(
            &["bin"],
            &[
                ("AICHATROOMS_FAKE_API_KEY", "sk-INVALID-test"),
                ("AICHATROOMS_KEPT", "1"),
                ("SHLVL", "3"),
            ],
        );
        let options = ProviderOptions {
            probe: Probe::Given(env),
            cli_paths: BTreeMap::new(),
            check_cli: true,
            catalog: Catalog::default(),
        };
        let service = fixture.start(vec![provider], options).await;
        assert!(service.statuses()[0].usable);
        let seen = std::fs::read_to_string(format!("{}.env", cli.display())).unwrap();
        assert!(seen.contains("AICHATROOMS_KEPT=1"), "{seen}");
        assert!(!seen.contains("AICHATROOMS_FAKE_API_KEY"), "{seen}");
        assert!(!seen.contains("SHLVL=3"), "{seen}");
        let cwd = seen.lines().last().unwrap_or_default();
        if platform::UNIX_PATHS {
            assert_eq!(cwd, "/", "{seen}");
        } else {
            // The root of a drive, as the shell of the script prints it: `/c`.
            let mut letters = cwd.strip_prefix('/').unwrap_or_default().chars();
            assert!(
                letters.next().is_some_and(|c| c.is_ascii_alphabetic()) && letters.next().is_none(),
                "{seen}"
            );
        }
    }

    #[tokio::test]
    async fn the_service_finds_a_cli_by_variable_path_and_fallback_in_order() {
        let fixture = Fixture::new().await;
        let name = "aichatrooms-fake-cli-order";
        let on_path = fixture.fake_cli(&format!("bin/{name}"), FAKE_HELP);
        let fallback = fixture.fake_cli(&format!("home/.local/bin/{name}"), FAKE_HELP);
        let by_variable = fixture.fake_cli("custom/any-name", FAKE_HELP);
        let by_option = fixture.fake_cli("option/any-name", FAKE_HELP);
        let variable = override_variable(name);
        let cases = [
            (fixture.env(&["bin"], &[]), None, on_path),
            (fixture.env(&["empty"], &[]), None, fallback),
            (
                fixture.env(
                    &["bin"],
                    &[(variable.as_str(), by_variable.to_str().unwrap())],
                ),
                None,
                by_variable.clone(),
            ),
            (
                fixture.env(
                    &["bin"],
                    &[(variable.as_str(), by_variable.to_str().unwrap())],
                ),
                Some(by_option.clone()),
                by_option,
            ),
        ];
        for (env, cli_path, expected) in cases {
            let (provider, _) =
                fake(fixture.descriptor("p", "aichatrooms-fake-cli-order", &[], &[]));
            let options = ProviderOptions {
                probe: Probe::Given(env),
                cli_paths: cli_path
                    .map(|path| BTreeMap::from([(ProviderId::from("p"), path)]))
                    .unwrap_or_default(),
                check_cli: true,
                catalog: Catalog::default(),
            };
            let service = fixture.start(vec![provider], options).await;
            let ready = service.ready(&ProviderId::from("p")).await.unwrap();
            assert_eq!(ready.executable, expected);
        }

        // A variable that names no file is `ConfiguredPathMissing`, also with
        // a hit on `PATH`.
        let (provider, _) = fake(fixture.descriptor("p", "aichatrooms-fake-cli-order", &[], &[]));
        let missing = fixture.path("none/cli");
        let options = ProviderOptions {
            probe: Probe::Given(
                fixture.env(&["bin"], &[(variable.as_str(), missing.to_str().unwrap())]),
            ),
            cli_paths: BTreeMap::new(),
            check_cli: true,
            catalog: Catalog::default(),
        };
        let service = fixture.start(vec![provider], options).await;
        assert_eq!(
            service.statuses()[0].install,
            ProviderInstall::ConfiguredPathMissing {
                path: missing.display().to_string()
            }
        );
        // The status names the source of the missing file (the review of
        // PR #354).
        assert_eq!(service.statuses()[0].source, Some(CliSource::Override));
    }

    /// A setting `cli.path.<id>` that names no file is
    /// `ConfiguredPathMissing` with the source `setting`, so that the UI can
    /// tell it apart from an override variable (the review of PR #354).
    #[tokio::test]
    async fn a_missing_file_of_the_setting_has_the_source_setting() {
        let fixture = Fixture::new().await;
        let missing = fixture.path("gone/any-name");
        fixture
            .store
            .set_setting_text("cli.path.p", missing.to_str().unwrap())
            .await
            .unwrap();
        let (provider, _) = fake(fixture.descriptor("p", "aichatrooms-absent-cli-354", &[], &[]));
        let options = ProviderOptions {
            probe: Probe::Given(fixture.env(&["empty"], &[])),
            cli_paths: BTreeMap::new(),
            check_cli: true,
            catalog: Catalog::default(),
        };
        let service = fixture.start(vec![provider], options).await;
        let status = service.statuses().remove(0);
        assert_eq!(
            status.install,
            ProviderInstall::ConfiguredPathMissing {
                path: missing.display().to_string()
            }
        );
        assert_eq!(status.source, Some(CliSource::Setting));
        assert!(!status.usable);
        // With no configured path, a CLI that is not found has no source.
        service
            .clear_cli_path(&ProviderId::from("p"))
            .await
            .unwrap();
        let status = service.statuses().remove(0);
        assert_eq!(status.install, ProviderInstall::NotFound);
        assert_eq!(status.source, None);
    }

    #[tokio::test]
    async fn a_help_text_that_is_not_available_makes_each_flag_missing() {
        let fixture = Fixture::new().await;
        let cli = fixture.path("bin/aichatrooms-fake-cli-broken");
        std::fs::create_dir_all(cli.parent().unwrap()).unwrap();
        std::fs::write(&cli, "#!/bin/sh\nexit 1\n").unwrap();
        platform::set_mode(&cli, 0o755).unwrap();
        let (provider, _) = fake(fixture.descriptor(
            "p",
            "aichatrooms-fake-cli-broken",
            &["--print", "--hidden"],
            &["--hidden"],
        ));
        let mut no_help = fixture.descriptor("q", "aichatrooms-fake-cli-broken", &["--print"], &[]);
        no_help.help_args = &[];
        let (no_help, _) = fake(no_help);
        let (no_flags, _) = fake(fixture.descriptor("r", "aichatrooms-fake-cli-broken", &[], &[]));
        let options = ProviderOptions {
            probe: Probe::Given(fixture.env(&["bin"], &[])),
            cli_paths: BTreeMap::new(),
            check_cli: true,
            catalog: Catalog::default(),
        };
        let service = fixture
            .start(vec![provider, no_help, no_flags], options)
            .await;
        let statuses = service.statuses();
        for (status, missing) in statuses
            .iter()
            .zip([vec!["--print"], vec!["--print"], vec![]])
        {
            assert_eq!(status.missing_flags, missing, "{}", status.id);
            assert_eq!(
                status.install,
                ProviderInstall::Installed {
                    path: cli.display().to_string(),
                    version: String::new(),
                }
            );
        }
        assert!(statuses[2].usable);
    }

    #[tokio::test]
    async fn each_credential_state_gives_its_status_and_ready_succeeds_only_for_subscription() {
        let fixture = Fixture::new().await;
        // `check_cli: false` runs no child process, so the clock can pause.
        tokio::time::pause();
        let (provider, control) = FakeProvider::new("fake");
        let id = ProviderId::from("fake");
        let options =
            ProviderOptions::for_fake_providers(BTreeMap::new(), std::slice::from_ref(&id));
        let service = fixture.start(vec![provider], options).await;
        for &state in CredentialState::ALL {
            control.set_credential_state(state);
            let status = service.refresh().await.remove(0);
            assert_eq!(status.credential, state);
            assert_eq!(
                status.usable,
                state == CredentialState::Subscription,
                "{state}"
            );
            assert!(matches!(status.install, ProviderInstall::Installed { .. }));
            // The opt-in is off: only the subscription is a route.
            let name = FakeProvider::entry().display_name;
            match (state, service.ready(&id).await) {
                (CredentialState::Subscription, Ok(ready)) => {
                    assert_eq!(ready.executable, PathBuf::from("/nonexistent/fake-cli"));
                    assert_eq!(ready.route, Route::Subscription);
                }
                (CredentialState::LoginNeeded | CredentialState::NoCredential, Err(error)) => {
                    assert_eq!(
                        error,
                        ProviderError::LoginNeeded {
                            provider: id.clone(),
                            name: name.clone(),
                            login_command: "aichatrooms-fake-cli login".into(),
                        }
                    );
                    assert_eq!(error.member_error_kind(), MemberErrorKind::LoginNeeded);
                    assert!(error.to_string().contains("Use my API key"), "{error}");
                }
                (state, Err(error)) => {
                    assert_eq!(
                        error,
                        ProviderError::NoSubscription {
                            provider: id.clone(),
                            name: name.clone(),
                            login_command: "aichatrooms-fake-cli login".into(),
                            credential: state,
                        }
                    );
                }
                (state, Ok(_)) => panic!("ready succeeded for {state}"),
            }
        }
    }

    #[tokio::test]
    async fn ready_checks_the_credential_state_again_at_each_call() {
        let fixture = Fixture::new().await;
        let (provider, control) = FakeProvider::new("fake");
        let id = ProviderId::from("fake");
        control.set_credential_state(CredentialState::LoginNeeded);
        let options =
            ProviderOptions::for_fake_providers(BTreeMap::new(), std::slice::from_ref(&id));
        let service = fixture.start(vec![provider], options).await;
        assert!(!service.statuses()[0].usable);
        assert!(matches!(
            service.ready(&id).await,
            Err(ProviderError::LoginNeeded { .. })
        ));
        fixture.events.take();

        // The user logs in. Retry works with no refresh.
        control.set_credential_state(CredentialState::Subscription);
        assert!(service.ready(&id).await.is_ok());
        let status = service.statuses().remove(0);
        assert_eq!(status.credential, CredentialState::Subscription);
        assert!(status.usable);
        assert_eq!(providers_changed(&fixture.events), [vec![status]]);
        // No change, no event.
        assert!(service.ready(&id).await.is_ok());
        assert!(providers_changed(&fixture.events).is_empty());
    }

    /// A factory that records the arguments of `credential_state`, or never
    /// answers.
    struct RecordingFactory {
        descriptor: ProviderDescriptor,
        hang: bool,
        seen: Mutex<Vec<(PathBuf, Vec<String>)>>,
    }

    #[async_trait]
    impl DriverFactory for RecordingFactory {
        fn descriptor(&self) -> &ProviderDescriptor {
            &self.descriptor
        }

        async fn credential_state(
            &self,
            executable: &Path,
            env: &AgentEnv,
            _spawner: &dyn ProcessSpawner,
        ) -> CredentialState {
            let names = env
                .iter()
                .map(|(name, _)| name.to_string_lossy().into_owned())
                .collect();
            self.seen
                .lock()
                .unwrap()
                .push((executable.to_path_buf(), names));
            if self.hang {
                std::future::pending::<()>().await;
            }
            CredentialState::Subscription
        }

        async fn create(&self, _ctx: DriverContext) -> DriverResult<Box<dyn AgentDriver>> {
            Err(DriverError::Unsupported("create"))
        }

        fn capabilities(&self) -> crate::drivers::Capabilities {
            crate::drivers::Capabilities::default()
        }
    }

    fn recording(id: &str, routes: &'static [&'static str], hang: bool) -> Arc<RecordingFactory> {
        let mut descriptor = descriptor(id, &[], &[]);
        descriptor.route_variables = routes;
        Arc::new(RecordingFactory {
            descriptor,
            hang,
            seen: Mutex::new(Vec::new()),
        })
    }

    #[tokio::test]
    async fn one_environment_without_the_route_variables_of_each_provider_goes_to_each_check() {
        let fixture = Fixture::new().await;
        let first = recording("first", &["ROUTE_ONE"], false);
        let second = recording("second", &["ROUTE_TWO"], false);
        let env = fixture.env(
            &[],
            &[
                ("ROUTE_ONE", "sk-INVALID-test"),
                ("ROUTE_TWO", "sk-INVALID-test"),
                ("_", "/usr/bin/env"),
                ("KEPT", "1"),
            ],
        );
        let ids = [ProviderId::from("first"), ProviderId::from("second")];
        let options = ProviderOptions::for_fake_providers(env, &ids);
        let factories: Vec<Arc<dyn DriverFactory>> = vec![first.clone(), second.clone()];
        let service = fixture.start(factories, options).await;
        let names: Vec<String> = service
            .env()
            .iter()
            .map(|(name, _)| name.to_string_lossy().into_owned())
            .collect();
        assert_eq!(names, ["HOME", "KEPT", "PATH"]);
        for factory in [first, second] {
            let seen = factory.seen.lock().unwrap().clone();
            assert_eq!(
                seen,
                [(PathBuf::from("/nonexistent/fake-cli"), names.clone())]
            );
        }
    }

    /// A factory whose credential check gives `stripped` with no key
    /// variable in the environment, and `keyed` with one. It records the key
    /// variables that each check saw (names only), and can wait at each
    /// check until the test lets it go on.
    struct RouteFactory {
        descriptor: ProviderDescriptor,
        stripped: Mutex<CredentialState>,
        keyed: CredentialState,
        seen: Mutex<Vec<bool>>,
        /// For each check: true when the environment had a test key
        /// variable of any provider (`KEY_A` or `KEY_B`).
        any_key: Mutex<Vec<bool>>,
        gate: Option<Arc<tokio::sync::Semaphore>>,
        /// When set, the keyed check turns the opt-in of this provider off
        /// in this store before it returns: the user clicks "off" while the
        /// check runs.
        turn_off: Option<Store>,
    }

    #[async_trait]
    impl DriverFactory for RouteFactory {
        fn descriptor(&self) -> &ProviderDescriptor {
            &self.descriptor
        }

        async fn credential_state(
            &self,
            _executable: &Path,
            env: &AgentEnv,
            _spawner: &dyn ProcessSpawner,
        ) -> CredentialState {
            if let Some(gate) = &self.gate {
                gate.acquire().await.unwrap().forget();
            }
            let has_key = self
                .descriptor
                .key_variables
                .iter()
                .any(|name| env.get(name).is_some());
            self.seen.lock().unwrap().push(has_key);
            self.any_key
                .lock()
                .unwrap()
                .push(env.get(KEY_A).is_some() || env.get(KEY_B).is_some());
            if has_key {
                if let Some(store) = &self.turn_off {
                    opt_in(store, &[(self.descriptor.id.as_str(), false)]).await;
                }
                self.keyed
            } else {
                *self.stripped.lock().unwrap()
            }
        }

        async fn create(&self, _ctx: DriverContext) -> DriverResult<Box<dyn AgentDriver>> {
            Err(DriverError::Unsupported("create"))
        }

        fn capabilities(&self) -> crate::drivers::Capabilities {
            crate::drivers::Capabilities::default()
        }
    }

    const KEY_A: &str = "AICHATROOMS_TEST_KEY_A";
    const KEY_B: &str = "AICHATROOMS_TEST_KEY_B";
    /// An obviously fake key value.
    const FAKE_KEY: &str = "sk-INVALID-test-key-0000";

    fn route_factory(
        id: &str,
        keys: &'static [&'static str],
        stripped: CredentialState,
        keyed: CredentialState,
    ) -> Arc<RouteFactory> {
        let mut descriptor = descriptor(id, &[], &[]);
        descriptor.route_variables = keys;
        descriptor.key_variables = keys;
        Arc::new(RouteFactory {
            descriptor,
            stripped: Mutex::new(stripped),
            keyed,
            seen: Mutex::new(Vec::new()),
            any_key: Mutex::new(Vec::new()),
            gate: None,
            turn_off: None,
        })
    }

    async fn opt_in(store: &Store, providers: &[(&str, bool)]) {
        let settings = crate::model::ProviderSettings {
            api_key_fallback: providers
                .iter()
                .map(|(id, on)| (ProviderId::from(*id), *on))
                .collect(),
        };
        store.set_provider_settings(&settings).await.unwrap();
    }

    /// Each branch of the route procedure (`docs/design-m4.md`, section
    /// 6.3) with the opt-in off and on.
    #[tokio::test]
    async fn the_route_procedure_gives_each_branch() {
        use CredentialState::{ApiKey, LoginNeeded, NoCredential, OtherCredential, Subscription};
        struct Case {
            id: &'static str,
            keys: &'static [&'static str],
            stripped: CredentialState,
            keyed: CredentialState,
            /// The route with the opt-in off, else the error credential (a
            /// login error is `LoginNeeded`).
            off: Result<Route, CredentialState>,
            on: Result<Route, CredentialState>,
        }
        let cases = [
            // Step 1.
            Case {
                id: "sub",
                keys: &[KEY_A],
                stripped: Subscription,
                keyed: ApiKey,
                off: Ok(Route::Subscription),
                on: Ok(Route::Subscription),
            },
            // Step 4, then step 5 with a key in the probe result.
            Case {
                id: "keyed",
                keys: &[KEY_A],
                stripped: LoginNeeded,
                keyed: ApiKey,
                off: Err(LoginNeeded),
                on: Ok(Route::ApiKey),
            },
            // Step 5 with no key in the probe result.
            Case {
                id: "nokey",
                keys: &[KEY_B],
                stripped: LoginNeeded,
                keyed: ApiKey,
                off: Err(LoginNeeded),
                on: Err(NoCredential),
            },
            // Step 2: a helper, a token, a cloud provider.
            Case {
                id: "other",
                keys: &[KEY_A],
                stripped: OtherCredential,
                keyed: ApiKey,
                off: Err(OtherCredential),
                on: Err(OtherCredential),
            },
            // Step 3: a key from a settings file of the CLI (no key
            // variable in the stripped environment).
            Case {
                id: "file",
                keys: &[KEY_B],
                stripped: ApiKey,
                keyed: ApiKey,
                off: Err(OtherCredential),
                on: Err(OtherCredential),
            },
            // Step 3: a stored key of a provider with no key variables.
            Case {
                id: "stored",
                keys: &[],
                stripped: ApiKey,
                keyed: ApiKey,
                off: Err(ApiKey),
                on: Ok(Route::ApiKey),
            },
            // Step 5: the keyed check does not prove a key.
            Case {
                id: "helper",
                keys: &[KEY_A],
                stripped: LoginNeeded,
                keyed: OtherCredential,
                off: Err(LoginNeeded),
                on: Err(OtherCredential),
            },
        ];
        let fixture = Fixture::new().await;
        let factories: Vec<Arc<dyn DriverFactory>> = cases
            .iter()
            .map(|case| {
                route_factory(case.id, case.keys, case.stripped, case.keyed)
                    as Arc<dyn DriverFactory>
            })
            .collect();
        let ids: Vec<ProviderId> = cases.iter().map(|case| ProviderId::from(case.id)).collect();
        // The probe result has a key of A, and no key of B.
        let env = BTreeMap::from([
            (OsString::from(KEY_A), OsString::from(FAKE_KEY)),
            (OsString::from(KEY_B), OsString::new()),
            (OsString::from("KEPT"), OsString::from("1")),
        ]);
        let service = fixture
            .start(factories, ProviderOptions::for_fake_providers(env, &ids))
            .await;
        assert!(service.env().get(KEY_A).is_none());
        for on in [false, true] {
            let all: Vec<(&str, bool)> = cases.iter().map(|case| (case.id, on)).collect();
            opt_in(&fixture.store, &all).await;
            let statuses = service.refresh().await;
            for case in &cases {
                let id = ProviderId::from(case.id);
                let expected = if on { case.on } else { case.off };
                let status = status_of(&statuses, case.id);
                assert_eq!(status.api_key_fallback, on, "{}", case.id);
                // A key of a settings file shows as `OtherCredential`.
                let shown = if case.stripped == ApiKey && !case.keys.is_empty() {
                    OtherCredential
                } else {
                    case.stripped
                };
                assert_eq!(status.credential, shown, "{}", case.id);
                match (expected, service.ready(&id).await) {
                    (Ok(route), Ok(ready)) => {
                        assert_eq!(ready.route, route, "{} on={on}", case.id);
                        assert_eq!(status.route, Some(route), "{}", case.id);
                        assert!(status.usable, "{}", case.id);
                        // Only the key route of a provider with key
                        // variables has the keyed environment.
                        let keyed = route == Route::ApiKey && !case.keys.is_empty();
                        assert_eq!(ready.env.get(KEY_A).is_some(), keyed, "{}", case.id);
                        assert_eq!(ready.env.get("KEPT"), Some(OsStr::new("1")));
                        if !keyed {
                            assert!(Arc::ptr_eq(&ready.env, &service.env()), "{}", case.id);
                        }
                        let debug = format!("{ready:?} {:?}", ready.env);
                        assert!(
                            !debug.contains(FAKE_KEY) && !debug.contains(KEY_A),
                            "{debug}"
                        );
                    }
                    (Err(LoginNeeded), Err(error)) => {
                        assert!(
                            matches!(error, ProviderError::LoginNeeded { .. }),
                            "{} on={on}: {error:?}",
                            case.id
                        );
                        assert!(error.to_string().contains("Use my API key"), "{error}");
                        assert_eq!(status.route, None);
                        assert!(!status.usable);
                    }
                    (Err(credential), Err(error)) => {
                        assert!(
                            matches!(
                                &error,
                                ProviderError::NoSubscription { credential: c, .. }
                                    if *c == credential
                            ),
                            "{} on={on}: {error:?}",
                            case.id
                        );
                        assert_eq!(status.route, None);
                        assert!(!status.usable);
                    }
                    (expected, got) => {
                        panic!("{} on={on}: expected {expected:?}, got {got:?}", case.id)
                    }
                }
            }
        }
        // The service never logs or shows the key.
        let debug = format!("{service:?} {:?}", service.statuses());
        assert!(!debug.contains(FAKE_KEY), "{debug}");
    }

    /// `ready` reads the opt-in at each call (the review notes of PR #341):
    /// after the setting goes off, the next `ready` refuses the key with no
    /// refresh, and the status follows.
    #[tokio::test]
    async fn ready_reads_the_opt_in_at_each_call() {
        let fixture = Fixture::new().await;
        let factory = route_factory(
            "p",
            &[KEY_A],
            CredentialState::LoginNeeded,
            CredentialState::ApiKey,
        );
        let id = ProviderId::from("p");
        let env = BTreeMap::from([(OsString::from(KEY_A), OsString::from(FAKE_KEY))]);
        let service = fixture
            .start(
                vec![factory.clone()],
                ProviderOptions::for_fake_providers(env, std::slice::from_ref(&id)),
            )
            .await;
        assert!(!service.statuses()[0].usable);
        opt_in(&fixture.store, &[("p", true)]).await;
        let ready = service.ready(&id).await.unwrap();
        assert_eq!(ready.route, Route::ApiKey);
        assert_eq!(service.statuses()[0].route, Some(Route::ApiKey));
        assert!(service.statuses()[0].usable);
        opt_in(&fixture.store, &[("p", false)]).await;
        assert!(matches!(
            service.ready(&id).await,
            Err(ProviderError::LoginNeeded { .. })
        ));
        let status = service.statuses().remove(0);
        assert_eq!(status.route, None);
        assert!(!status.api_key_fallback);
        assert!(!status.usable);
        // A login comes back: the subscription, with the stripped
        // environment.
        *factory.stripped.lock().unwrap() = CredentialState::Subscription;
        opt_in(&fixture.store, &[("p", true)]).await;
        let ready = service.ready(&id).await.unwrap();
        assert_eq!(ready.route, Route::Subscription);
        assert!(ready.env.get(KEY_A).is_none());
        // The keyed check ran only for the key route.
        assert_eq!(
            factory.seen.lock().unwrap().iter().filter(|k| **k).count(),
            1
        );
    }

    /// Step 5 gives the keyed check of a provider only the key of that
    /// provider (review of PR #349, P1-1): a provider with no key in the
    /// probe result never gets the keyed environment of another provider.
    #[tokio::test]
    async fn a_key_never_reaches_the_check_of_another_provider() {
        let fixture = Fixture::new().await;
        // "a" sorts first: a lookup that takes any keyed environment gives
        // the one of "a" to "b".
        let a = route_factory(
            "a",
            &[KEY_A],
            CredentialState::LoginNeeded,
            CredentialState::ApiKey,
        );
        let b = route_factory(
            "b",
            &[KEY_B],
            CredentialState::LoginNeeded,
            CredentialState::ApiKey,
        );
        let ids = [ProviderId::from("a"), ProviderId::from("b")];
        let env = BTreeMap::from([(OsString::from(KEY_A), OsString::from(FAKE_KEY))]);
        let factories: Vec<Arc<dyn DriverFactory>> = vec![a.clone(), b.clone()];
        let service = fixture
            .start(factories, ProviderOptions::for_fake_providers(env, &ids))
            .await;
        opt_in(&fixture.store, &[("a", true), ("b", true)]).await;
        service.refresh().await;
        let error = service.ready(&ids[1]).await.unwrap_err();
        assert!(
            matches!(
                error,
                ProviderError::NoSubscription {
                    credential: CredentialState::NoCredential,
                    ..
                }
            ),
            "{error:?}"
        );
        assert_eq!(service.ready(&ids[0]).await.unwrap().route, Route::ApiKey);
        let b_seen = b.any_key.lock().unwrap().clone();
        assert!(!b_seen.is_empty());
        assert!(b_seen.iter().all(|key| !key), "b saw a key: {b_seen:?}");
        assert!(a.any_key.lock().unwrap().iter().any(|key| *key));
    }

    /// A store that cannot read the settings reads as "each opt-in off"
    /// (review of PR #349, P1-1): `ready` refuses the key route and runs no
    /// keyed check.
    #[tokio::test]
    async fn a_store_read_error_reads_as_off() {
        let fixture = Fixture::new().await;
        let factory = route_factory(
            "p",
            &[KEY_A],
            CredentialState::LoginNeeded,
            CredentialState::ApiKey,
        );
        let id = ProviderId::from("p");
        let env = BTreeMap::from([(OsString::from(KEY_A), OsString::from(FAKE_KEY))]);
        let service = fixture
            .start(
                vec![factory.clone()],
                ProviderOptions::for_fake_providers(env, std::slice::from_ref(&id)),
            )
            .await;
        opt_in(&fixture.store, &[("p", true)]).await;
        // The opt-in is on: the key route.
        assert_eq!(service.ready(&id).await.unwrap().route, Route::ApiKey);
        let keyed_checks =
            |factory: &RouteFactory| factory.seen.lock().unwrap().iter().filter(|k| **k).count();
        let before = keyed_checks(&factory);
        // Each read of the store now fails.
        fixture.store.close().await;
        assert!(fixture.store.provider_settings().await.is_err());
        let error = service.ready(&id).await.unwrap_err();
        assert!(
            matches!(error, ProviderError::LoginNeeded { .. }),
            "{error:?}"
        );
        assert_eq!(keyed_checks(&factory), before, "a keyed check ran");
        let status = service.statuses().remove(0);
        assert_eq!(status.route, None);
        assert!(!status.api_key_fallback);
        assert!(!status.usable);
    }

    /// `ready` reads the opt-in again after the checks (review of PR #349,
    /// P1-1): when the user turns it off while the keyed check runs, the
    /// key route is refused.
    #[tokio::test]
    async fn ready_reads_the_opt_in_again_after_the_checks() {
        let fixture = Fixture::new().await;
        let mut descriptor = descriptor("p", &[], &[]);
        descriptor.route_variables = &[KEY_A];
        descriptor.key_variables = &[KEY_A];
        let factory = Arc::new(RouteFactory {
            descriptor,
            stripped: Mutex::new(CredentialState::LoginNeeded),
            keyed: CredentialState::ApiKey,
            seen: Mutex::new(Vec::new()),
            any_key: Mutex::new(Vec::new()),
            gate: None,
            turn_off: Some(fixture.store.clone()),
        });
        let id = ProviderId::from("p");
        let env = BTreeMap::from([(OsString::from(KEY_A), OsString::from(FAKE_KEY))]);
        let service = fixture
            .start(
                vec![factory.clone()],
                ProviderOptions::for_fake_providers(env, std::slice::from_ref(&id)),
            )
            .await;
        opt_in(&fixture.store, &[("p", true)]).await;
        let error = service.ready(&id).await.unwrap_err();
        assert!(
            matches!(error, ProviderError::LoginNeeded { .. }),
            "{error:?}"
        );
        // The keyed check ran: the opt-in was on at the first read.
        assert!(factory.seen.lock().unwrap().iter().any(|k| *k));
        let status = service.statuses().remove(0);
        assert_eq!(status.route, None);
        assert!(!status.api_key_fallback);
        assert!(!status.usable);
    }

    /// "Check again" (`docs/design-m4.md`, section 6.2): a refresh while a
    /// refresh runs joins it and runs no second check. `refresh_now` never
    /// joins.
    #[tokio::test]
    async fn a_refresh_during_a_refresh_joins_it() {
        let fixture = Fixture::new().await;
        let id = ProviderId::from("p");
        let mut descriptor = descriptor("p", &[], &[]);
        descriptor.route_variables = &[];
        let gate = Arc::new(tokio::sync::Semaphore::new(1));
        let factory = Arc::new(RouteFactory {
            descriptor,
            stripped: Mutex::new(CredentialState::Subscription),
            keyed: CredentialState::ApiKey,
            seen: Mutex::new(Vec::new()),
            any_key: Mutex::new(Vec::new()),
            gate: Some(Arc::clone(&gate)),
            turn_off: None,
        });
        let service = fixture
            .start(
                vec![factory.clone()],
                ProviderOptions::for_fake_providers(BTreeMap::new(), std::slice::from_ref(&id)),
            )
            .await;
        let before = service.refresh_count();
        let checks = factory.seen.lock().unwrap().len();
        // The start used the one permit: the gate is closed, and the first
        // refresh waits with the lock.
        assert_eq!(gate.available_permits(), 0);
        let first = service.refresh();
        tokio::pin!(first);
        assert!(futures::poll!(&mut first).is_pending());
        // The second click comes while the first refresh runs.
        let second = service.refresh();
        tokio::pin!(second);
        assert!(futures::poll!(&mut second).is_pending());
        gate.add_permits(10);
        let (a, b) = tokio::join!(first, second);
        assert_eq!(a, b);
        assert_eq!(service.refresh_count(), before + 1);
        assert_eq!(factory.seen.lock().unwrap().len(), checks + 1);
        // `refresh_now` runs its own check.
        service.refresh_now().await;
        assert_eq!(service.refresh_count(), before + 2);
    }

    /// `set_cli_path` refuses a file that is not executable and a relative
    /// path; it writes the setting and refreshes for an executable file;
    /// `clear_cli_path` removes it (`docs/design-m4.md`, section 6.2).
    #[tokio::test]
    async fn the_cli_path_setting_is_checked_written_and_removed() {
        let fixture = Fixture::new().await;
        let cli = fixture.fake_cli("chosen/any-name", FAKE_HELP);
        let plain = fixture.path("chosen/plain");
        // No `#!` line: a system with no permission bits also sees that the
        // file is not a program.
        std::fs::write(&plain, "plain text\n").unwrap();
        let (provider, _) = fake(fixture.descriptor("p", "aichatrooms-absent-cli-325", &[], &[]));
        let id = ProviderId::from("p");
        let options = ProviderOptions {
            probe: Probe::Given(fixture.env(&["empty"], &[])),
            cli_paths: BTreeMap::new(),
            check_cli: true,
            catalog: Catalog::default(),
        };
        let service = fixture.start(vec![provider], options).await;
        assert_eq!(service.statuses()[0].install, ProviderInstall::NotFound);
        for bad in [
            plain.clone(),
            fixture.path("chosen"),
            PathBuf::from("any-name"),
        ] {
            assert!(matches!(
                service.set_cli_path(&id, &bad).await,
                Err(CliPathError::NotExecutable(_))
            ));
        }
        assert!(matches!(
            service.set_cli_path(&ProviderId::from("q"), &cli).await,
            Err(CliPathError::UnknownProvider(_))
        ));
        assert_eq!(fixture.store.setting("cli.path.p").await.unwrap(), None);
        let text = service.set_cli_path(&id, &cli).await.unwrap();
        assert_eq!(text, cli.display().to_string());
        assert_eq!(
            fixture
                .store
                .setting("cli.path.p")
                .await
                .unwrap()
                .as_deref(),
            Some(text.as_str())
        );
        let status = service.statuses().remove(0);
        assert_eq!(status.source, Some(CliSource::Setting));
        assert!(status.usable, "{status:?}");
        service.clear_cli_path(&id).await.unwrap();
        assert_eq!(fixture.store.setting("cli.path.p").await.unwrap(), None);
        assert_eq!(service.statuses()[0].install, ProviderInstall::NotFound);
    }

    #[tokio::test]
    async fn a_credential_check_that_does_not_answer_gives_unknown() {
        let fixture = Fixture::new().await;
        tokio::time::pause();
        let factory = recording("slow", &[], true);
        let id = ProviderId::from("slow");
        let options =
            ProviderOptions::for_fake_providers(BTreeMap::new(), std::slice::from_ref(&id));
        let service = fixture.start(vec![factory], options).await;
        let status = service.statuses().remove(0);
        assert_eq!(status.credential, CredentialState::Unknown);
        assert!(!status.usable);
        assert!(matches!(
            service.ready(&id).await,
            Err(ProviderError::NoSubscription {
                credential: CredentialState::Unknown,
                ..
            })
        ));
    }

    #[tokio::test]
    async fn a_failed_probe_sets_probe_failed_and_the_service_uses_the_environment_of_the_app() {
        if !platform::HAS_LOGIN_SHELL {
            eprintln!("skipped: Windows has no login shell");
            return;
        }
        let fixture = Fixture::new().await;
        let quiet = fixture.path("quiet-shell");
        std::fs::write(&quiet, "#!/bin/sh\nexit 0\n").unwrap();
        platform::set_mode(&quiet, 0o755).unwrap();
        // A stand-in shell that records each start, for the guard case.
        let record = fixture.path("started");
        let recording = fixture.path("recording-shell");
        std::fs::write(
            &recording,
            format!("#!/bin/sh\necho started >> '{}'\n", record.display()),
        )
        .unwrap();
        platform::set_mode(&recording, 0o755).unwrap();
        let own = || {
            vec![
                ("HOME".into(), fixture.path("home").into_os_string()),
                ("ZDOTDIR".into(), fixture.path("home").into_os_string()),
            ]
        };
        // An rc file that exports a value too large for `exec`: `env` cannot
        // run, and the probe must not give an empty environment.
        let big = RcHome::new(concat!(
            "AICHATROOMS_BIG=$(/usr/bin/head -c 2500000 /dev/zero | /usr/bin/tr '\\0' a)\n",
            "export AICHATROOMS_BIG\n",
        ));
        let probes = [
            ProbeOptions {
                limit: Duration::from_secs(5),
                shell_var: Some(fixture.path("no-such-shell").into_os_string()),
                shell_env: own(),
            },
            ProbeOptions {
                limit: Duration::from_secs(5),
                shell_var: Some(quiet.into_os_string()),
                shell_env: own(),
            },
            // No `HOME` of its own: the guard of a test build refuses it, and
            // the recording shell does not start.
            ProbeOptions {
                limit: Duration::from_secs(5),
                shell_var: Some(recording.into_os_string()),
                shell_env: Vec::new(),
            },
            big.options(Some(&shells().remove(0)), Duration::from_secs(10)),
        ];
        for probe in probes {
            let (provider, _) = FakeProvider::new("fake");
            let id = ProviderId::from("fake");
            let mut options =
                ProviderOptions::for_fake_providers(BTreeMap::new(), std::slice::from_ref(&id));
            options.probe = Probe::LoginShell(probe);
            let service = fixture.start(vec![provider], options).await;
            let status = service.statuses().remove(0);
            assert!(status.probe_failed);
            assert!(status.usable);
            assert!(service.ready(&id).await.is_ok());
            let env = service.env();
            assert_eq!(env.get("PATH"), std::env::var_os("PATH").as_deref());
            assert_eq!(env.get("HOME"), std::env::var_os("HOME").as_deref());
            assert!(env.get("SHELL").is_some_and(|shell| !shell.is_empty()));
            assert!(providers_changed(&fixture.events)[0][0].probe_failed);
        }
        assert!(!record.exists(), "the guard let the recording shell start");
    }

    #[tokio::test]
    async fn the_service_uses_the_login_shell_and_logs_no_value_of_the_environment() {
        if !platform::HAS_LOGIN_SHELL {
            eprintln!("skipped: Windows has no login shell");
            return;
        }
        let secret = "sk-INVALID-test";
        let fixture = Fixture::new().await;
        let home = RcHome::new(&format!(
            "export AICHATROOMS_PROBE_SECRET={secret}\nexport AICHATROOMS_FAKE_API_KEY={secret}\n"
        ));
        let capture = crate::cli_env::probe::tests::capture_trace();
        let (provider, _) = FakeProvider::new("fake");
        let id = ProviderId::from("fake");
        let mut options =
            ProviderOptions::for_fake_providers(BTreeMap::new(), std::slice::from_ref(&id));
        let shell = shells().remove(0);
        options.probe = Probe::LoginShell(home.options(Some(&shell), Duration::from_secs(10)));
        let service = fixture.start(vec![provider], options).await;
        // A failed probe shows its log line (the exit of the shell).
        assert!(
            !service.statuses()[0].probe_failed,
            "the probe failed:\n{}",
            capture.logs.text()
        );
        let env = service.env();
        assert_eq!(
            env.get("AICHATROOMS_PROBE_SECRET"),
            Some(OsStr::new(secret))
        );
        assert_eq!(env.get("AICHATROOMS_FAKE_API_KEY"), None);
        assert_eq!(env.get("HOME"), Some(home.path().as_os_str()));
        let statuses = service.refresh().await;
        assert!(!statuses[0].probe_failed);
        let ready = service.ready(&id).await.unwrap();

        let text = capture.logs.text();
        assert!(text.contains("login-shell probe is complete"), "{text}");
        assert!(text.contains("agent environment is ready"), "{text}");
        let debug = format!("{service:?} {env:?} {statuses:?} {ready:?}");
        for output in [&text, &debug] {
            assert!(!output.contains(secret), "{output}");
        }
    }

    #[tokio::test]
    async fn a_cli_run_keeps_a_limited_output_and_stops_a_cli_that_prints_with_no_end() {
        let fixture = Fixture::new().await;
        let env = Arc::new(AgentEnv::from_vars(fixture.env(&[], &[])));
        let small = fixture.fake_cli("bin/small", FAKE_HELP);
        let output = fixture
            .run(&small, &["--help"], &env, Duration::from_secs(10))
            .await
            .unwrap();
        assert!(String::from_utf8_lossy(&output.stdout).contains("--print"));

        // A wrapper whose child prints with no end after 1 s. The test
        // records the child before it prints (`exec` keeps its identity), so
        // that it can check that the stop ended it.
        let pid_file = fixture.path("yes.pid");
        let endless = fixture.path("bin/endless");
        script(
            &endless,
            &format!(
                "(/bin/sleep 1; exec /usr/bin/yes) &\npid_of $! > '{}'\nwait\n",
                pid_file.display()
            ),
        );
        let begin = std::time::Instant::now();
        let run = fixture.run(&endless, &["--version"], &env, Duration::from_secs(10));
        let (result, (child, _started)) = tokio::join!(run, record_when_written(&pid_file));
        let error = result.unwrap_err();
        assert!(error.contains("larger than"), "{error}");
        assert!(
            begin.elapsed() < Duration::from_secs(5),
            "{:?}",
            begin.elapsed()
        );
        assert!(is_gone(&child).await, "the printing child is alive");
        fixture.assert_no_open_child().await;
    }

    /// Waits until `path` holds a pid and records that live process.
    async fn record_when_written(path: &Path) -> (ProcessIdentity, Started) {
        let pid = crate::process::launcher::tests::wait_for_pid(path).await;
        let mut started = Started::default();
        (started.record(pid), started)
    }

    /// Shell functions that print the pid that the system gives to the
    /// process `$1` of the shell. On Unix that is `$1`. The shell of Git for
    /// Windows has pids of its own, and `/proc/<pid>/winpid` holds the pid of
    /// Windows.
    ///
    /// `program_pid_of` is for a background command (`$!`). The shell of Git
    /// for Windows gives a new Windows process to each `exec`, so the
    /// function first waits until the process runs its program and not the
    /// shell any more. On Unix (no `exename` and no `winpid` file) it waits
    /// for nothing.
    const PID_FUNCTIONS: &str = concat!(
        "pid_of() { cat \"/proc/$1/winpid\" 2>/dev/null || echo \"$1\"; }\n",
        "program_pid_of() {\n",
        "  while [ -e \"/proc/$1/winpid\" ] && ",
        "[ \"$(cat \"/proc/$1/exename\" 2>/dev/null)\" = \"$(cat \"/proc/$$/exename\" 2>/dev/null)\" ]; ",
        "do /bin/sleep 0.02; done\n",
        "  pid_of \"$1\"\n",
        "}\n",
    );

    /// Writes an executable shell script. It can use [`PID_FUNCTIONS`].
    fn script(path: &Path, body: &str) {
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(path, format!("#!/bin/sh\n{PID_FUNCTIONS}{body}")).unwrap();
        platform::set_mode(path, 0o755).unwrap();
    }

    #[tokio::test]
    async fn a_cli_run_is_a_recorded_child_with_the_owner_of_its_provider() {
        let fixture = Fixture::new().await;
        let env = Arc::new(AgentEnv::from_vars(fixture.env(&[], &[])));
        let pid_file = fixture.path("cli.pid");
        let go = fixture.path("go");
        let cli = fixture.path("bin/recorded");
        script(
            &cli,
            &format!(
                "pid_of $$ > '{}'\nwhile [ ! -e '{}' ]; do /bin/sleep 0.05; done\necho 'recorded 1.0'\n",
                pid_file.display(),
                go.display()
            ),
        );
        let check = async {
            let (cli_process, started) = record_when_written(&pid_file).await;
            // The script writes its pid file before the spawner writes the pid
            // into the row, so wait for the row (with a time limit).
            let deadline = std::time::Instant::now() + Duration::from_secs(10);
            let (open, index, leader) = loop {
                let open = fixture.store.process_log().open_children().await.unwrap();
                // On Unix the recorded child is the script. On Windows the
                // shell of Git starts through a wrapper program: the
                // recorded child is the wrapper, and the script is a member
                // of its group.
                let leader = if platform::UNIX_PROCESSES {
                    Some(cli_process)
                } else {
                    fixture
                        .manager
                        .live_children()
                        .into_iter()
                        .find(|child| {
                            platform::group_members(&child.leader, child.pgid)
                                .contains(&cli_process)
                        })
                        .map(|child| child.leader)
                };
                if let Some(leader) = leader
                    && let Some(index) = open.iter().position(|row| row.pid == Some(leader.pid))
                {
                    break (open, index, leader);
                }
                assert!(
                    std::time::Instant::now() < deadline,
                    "no open row for the CLI: {open:?}"
                );
                tokio::time::sleep(Duration::from_millis(20)).await;
            };
            let row = &open[index];
            assert_eq!(row.owner, "provider:p");
            assert_eq!(row.started_at_us, Some(leader.started_at_us));
            let live = fixture.manager.live_children();
            assert!(
                live.iter()
                    .any(|child| child.owner == "provider:p" && child.leader == leader),
                "{live:?}"
            );
            std::fs::write(&go, "").unwrap();
            started
        };
        let run = fixture.run(&cli, &["--version"], &env, Duration::from_secs(10));
        let (output, _started) = tokio::join!(run, check);
        let output = output.unwrap();
        assert_eq!(output.exit.code, Some(0));
        assert_eq!(first_line(&output), "recorded 1.0");
        fixture.assert_no_open_child().await;
    }

    #[tokio::test]
    async fn a_helper_in_the_group_of_a_cli_that_exits_dies_with_the_cli() {
        // The CLI starts a helper that keeps the output open, and exits. The
        // end of the recorded child stops its group (I1), so the output
        // closes and the run ends normally. The CLI waits until the test
        // recorded the helper.
        let fixture = Fixture::new().await;
        let env = Arc::new(AgentEnv::from_vars(fixture.env(&[], &[])));
        let pid_file = fixture.path("helper.pid");
        let go = fixture.path("go");
        let cli = fixture.path("bin/exits");
        script(
            &cli,
            &format!(
                "/bin/sleep 45 &\nprogram_pid_of $! > '{}'\nwhile [ ! -e '{}' ]; do /bin/sleep 0.05; done\necho 'exits 1.0'\nexit 0\n",
                pid_file.display(),
                go.display()
            ),
        );
        let record = async {
            let recorded = record_when_written(&pid_file).await;
            std::fs::write(&go, "").unwrap();
            recorded
        };
        let begin = std::time::Instant::now();
        let run = fixture.run(&cli, &["--version"], &env, Duration::from_secs(10));
        let (result, (helper, _started)) = tokio::join!(run, record);
        let output = result.unwrap();
        assert_eq!(first_line(&output), "exits 1.0");
        assert!(
            begin.elapsed() < Duration::from_secs(4),
            "{:?}",
            begin.elapsed()
        );
        assert!(
            is_gone(&helper).await,
            "the helper of the exited CLI is alive"
        );
        fixture.assert_no_open_child().await;
    }

    #[tokio::test]
    async fn a_cli_that_exits_while_a_process_outside_its_group_keeps_the_output_open_is_stopped_at_once()
     {
        if !platform::UNIX_PROCESSES {
            // The group is a job object, and no process can leave it.
            eprintln!("skipped: Windows has no session, and no process leaves its group");
            return;
        }
        // A daemon in a session of its own (two forks and `setsid`) is not
        // in the group of the CLI, and it is not a descendant after the
        // forks. The run waits `PIPE_GRACE`, not the full limit. The manager
        // has no recorder, so the daemon has no record (on macOS the fork
        // recorder would record it while its first parent waits, #454).
        let fixture = Fixture::without_recorder().await;
        let env = Arc::new(AgentEnv::from_vars(fixture.env(&[], &[])));
        let pid_file = fixture.path("daemon.pid");
        // The first process waits until the daemon wrote its pid, so that
        // the daemon is in its own session before the CLI exits.
        let daemon_script = fixture.path("daemon.pl");
        std::fs::write(
            &daemon_script,
            "use POSIX;\nmy $file = shift;\nif (fork) { select(undef, undef, undef, 0.02) until -s $file; exit 0; }\nPOSIX::setsid();\nexit 0 if fork;\nopen(my $out, '>', $file) or die;\nprint $out \"$$\\n\";\nclose $out;\nexec '/bin/sleep', '45';\n",
        )
        .unwrap();
        let cli = fixture.path("bin/daemon");
        script(
            &cli,
            &format!(
                "/usr/bin/perl '{}' '{}'\nexit 0\n",
                daemon_script.display(),
                pid_file.display()
            ),
        );
        let begin = std::time::Instant::now();
        let run = fixture.run(&cli, &["--version"], &env, Duration::from_secs(10));
        let (result, (daemon, _started)) = tokio::join!(run, record_when_written(&pid_file));
        let error = result.unwrap_err();
        assert!(error.contains("keeps its output open"), "{error}");
        assert!(
            begin.elapsed() < Duration::from_secs(4),
            "{:?}",
            begin.elapsed()
        );
        // The daemon is outside the group and has no record: the run cannot
        // stop it. The test stops it.
        assert_eq!(platform::check(&daemon), platform::IdentityCheck::Same);
        assert!(platform::signal(&daemon, platform::Signal::Kill));
        assert!(is_gone(&daemon).await, "the daemon is alive after the kill");
        fixture.assert_no_open_child().await;
    }

    #[tokio::test]
    async fn a_cli_run_that_does_not_exit_in_time_stops_its_group_and_descendants() {
        // The limit starts before the spawn. On a busy machine it can end
        // before the wrapper wrote the pid of its child, or before the test
        // recorded that child. Such an attempt checks nothing, so the test
        // tries again with a limit two times longer. Each attempt that
        // recorded the live child is a full check (issue #204).
        let fixture = Fixture::new().await;
        let env = Arc::new(AgentEnv::from_vars(fixture.env(&[], &[])));
        let mut started = Started::default();
        let mut limit = Duration::from_secs(1);
        for attempt in 0..5 {
            let pid_file = fixture.path(&format!("child-{attempt}.pid"));
            // A wrapper script: its child keeps running in the same group.
            let wrapper = fixture.path(&format!("bin/wrapper-{attempt}"));
            script(
                &wrapper,
                &format!(
                    "/bin/sleep 600 &\nprogram_pid_of $! > '{}'\nwait\n",
                    pid_file.display()
                ),
            );
            let run = fixture.run(&wrapper, &["--version"], &env, limit);
            tokio::pin!(run);
            let mut child = None;
            let mut seen = false;
            let result = loop {
                tokio::select! {
                    result = &mut run => break result,
                    () = tokio::time::sleep(Duration::from_millis(10)), if !seen => {
                        if let Some(pid) = read_pid(&pid_file) {
                            seen = true;
                            child = started.try_record(pid);
                        }
                    }
                }
            };
            let error = result.unwrap_err();
            assert!(error.contains("did not exit"), "{error}");
            if let Some(child) = &child {
                assert!(is_gone(child).await, "the child of the wrapper is alive");
            }
            fixture.assert_no_open_child().await;
            if child.is_some() {
                return;
            }
            limit *= 2;
        }
        panic!("no attempt recorded the child of the wrapper before the limit");
    }

    #[tokio::test]
    async fn a_cli_that_reads_stdin_gets_end_of_file() {
        let fixture = Fixture::new().await;
        let env = Arc::new(AgentEnv::from_vars(fixture.env(&[], &[])));
        let cli = fixture.path("bin/reads");
        script(&cli, "read line\necho 'reader 1.0'\n");
        let begin = std::time::Instant::now();
        let output = fixture
            .run(&cli, &["--version"], &env, Duration::from_secs(5))
            .await
            .unwrap();
        assert_eq!(first_line(&output), "reader 1.0");
        assert!(
            begin.elapsed() < Duration::from_secs(3),
            "{:?}",
            begin.elapsed()
        );
    }

    #[tokio::test]
    async fn a_cli_that_runs_exec_again_gives_the_output_of_the_last_program() {
        // A CLI is often a script that runs `exec` (`#!/usr/bin/env node`).
        // `exec` keeps the pid and the pipes, so the run gets the output and
        // the exit code of the last program of the chain, and its row ends.
        // One run is sufficient. An earlier form of this test ran 30 times to
        // find a moment inside `execve` in which the process has no facts.
        // The review of PR #165 did not find such a moment (11.5 million
        // checks of `proc_pidinfo` against 600 `exec` calls), so a repeat
        // only gave a test that cannot fail (issue #169).
        let fixture = Fixture::new().await;
        let env = Arc::new(AgentEnv::from_vars(fixture.env(&[], &[])));
        let last = fixture.path("bin/chain-3");
        script(&last, "echo 'chain 1.0'\nexit 3\n");
        let middle = fixture.path("bin/chain-2");
        script(&middle, &format!("exec '{}'\n", last.display()));
        let cli = fixture.path("bin/chain-1");
        script(&cli, &format!("exec '{}'\n", middle.display()));
        let output = fixture
            .run(&cli, &["--version"], &env, Duration::from_secs(10))
            .await
            .unwrap();
        assert_eq!(output.exit.code, Some(3), "{:?}", output.exit);
        assert_eq!(first_line(&output), "chain 1.0");
        fixture.assert_no_open_child().await;
    }

    #[tokio::test]
    async fn a_cli_run_that_ends_normally_stops_its_group_and_ends_its_row() {
        // The CLI leaves a helper with no output. The CLI runs have no
        // daemon to keep (owner decision, #141): the end of the recorded
        // child stops its group (I1). The CLI waits until the test recorded
        // the helper.
        let fixture = Fixture::new().await;
        let env = Arc::new(AgentEnv::from_vars(fixture.env(&[], &[])));
        let pid_file = fixture.path("helper.pid");
        let go = fixture.path("go");
        let cli = fixture.path("bin/helper");
        script(
            &cli,
            &format!(
                "/bin/sleep 30 </dev/null >/dev/null 2>&1 &\nprogram_pid_of $! > '{}'\nwhile [ ! -e '{}' ]; do /bin/sleep 0.05; done\necho 'helper 1.0'\n",
                pid_file.display(),
                go.display()
            ),
        );
        let record = async {
            let recorded = record_when_written(&pid_file).await;
            std::fs::write(&go, "").unwrap();
            recorded
        };
        let run = fixture.run(&cli, &["--version"], &env, Duration::from_secs(10));
        let (output, (helper, _started)) = tokio::join!(run, record);
        assert_eq!(first_line(&output.unwrap()), "helper 1.0");
        assert!(is_gone(&helper).await, "the helper of the CLI is alive");
        fixture.assert_no_open_child().await;
    }

    #[test]
    fn the_first_line_of_the_version_output_is_the_version() {
        let output = |stdout: &str, stderr: &str| CliOutput {
            exit: ExitInfo {
                code: Some(0),
                signal: None,
            },
            stdout: stdout.as_bytes().to_vec(),
            stderr: stderr.as_bytes().to_vec(),
        };
        assert_eq!(
            first_line(&output("\n  1.2.3 (tool)  \nmore\n", "")),
            "1.2.3 (tool)"
        );
        assert_eq!(first_line(&output("", "v9\n")), "v9");
        assert_eq!(first_line(&output("", "")), "");
        assert_eq!(
            first_line(&output(&"x".repeat(500), "")).len(),
            MAX_VERSION_CHARS
        );
    }
}
