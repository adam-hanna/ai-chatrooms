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
//! The service knows no provider. Each name, flag and route variable comes
//! from a `ProviderDescriptor`. It never logs a value of the environment.

use std::collections::BTreeMap;
use std::ffi::OsString;
use std::fmt;
use std::path::{Path, PathBuf};
use std::process::{Output, Stdio};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::Duration;

use tokio::io::AsyncReadExt;
use tokio::time::Instant;

use super::discover::override_variable;
use super::probe::{Isolation, LEADER_POLL, Launcher, PIPE_GRACE, Watched};
use super::{
    AgentEnv, DiscoverError, Discovered, FoundBy, Probe, ProbeOptions, ProviderError,
    ProviderOptions, ReadyProvider, build_agent_env, discover, missing_flags,
    probe_login_shell_with,
};
use crate::drivers::DriverFactory;
use crate::events::{EventSink, UiEvent};
use crate::model::{CredentialState, ProviderId, ProviderInstall, ProviderStatus};
use crate::process::platform;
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

/// The factories, the agent environment and the provider statuses.
pub struct ProviderService {
    factories: Vec<Arc<dyn DriverFactory>>,
    env: Arc<AgentEnv>,
    store: Store,
    events: Arc<dyn EventSink>,
    cli_paths: BTreeMap<ProviderId, PathBuf>,
    check_cli: bool,
    probe_failed: bool,
    /// The result of the last refresh, in the order of `factories`.
    checks: Mutex<Vec<Check>>,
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
    pub async fn start_with(
        factories: Vec<Arc<dyn DriverFactory>>,
        store: Store,
        events: Arc<dyn EventSink>,
        options: ProviderOptions,
    ) -> Arc<Self> {
        let (base, shell, probe_failed) = base_environment(options.probe).await;
        let route_variables: Vec<&str> = factories
            .iter()
            .flat_map(|factory| factory.descriptor().route_variables.iter().copied())
            .collect();
        let env = build_agent_env(base, &route_variables, shell.as_deref());
        tracing::info!(
            variables = env.len(),
            route_variables = route_variables.len(),
            probe_failed,
            "the agent environment is ready"
        );
        let service = Arc::new(Self {
            factories,
            env: Arc::new(env),
            store,
            events,
            cli_paths: options.cli_paths,
            check_cli: options.check_cli,
            probe_failed,
            checks: Mutex::new(Vec::new()),
        });
        service.refresh().await;
        service
    }

    /// Finds each CLI again, checks it, and stores and returns the statuses.
    /// It sends `UiEvent::ProvidersChanged` with the statuses.
    pub async fn refresh(&self) -> Vec<ProviderStatus> {
        let checks =
            futures::future::join_all(self.factories.iter().map(|factory| self.check(factory)))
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

    /// The environment of agent processes.
    pub fn env(&self) -> Arc<AgentEnv> {
        Arc::clone(&self.env)
    }

    /// Fails unless the provider is installed, has each flag, and is on the
    /// subscription login. It runs the credential check of the factory again
    /// at each call, so that a Retry after a login works with no refresh.
    /// When the credential state changed, it updates the status and sends
    /// `UiEvent::ProvidersChanged`.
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
        let credential = self.credential_state(factory.as_ref(), &executable).await;
        self.update_credential(provider, credential);
        match credential {
            CredentialState::Subscription => Ok(ReadyProvider {
                factory: Arc::clone(factory),
                executable,
            }),
            CredentialState::LoginNeeded => Err(ProviderError::LoginNeeded {
                provider: provider.clone(),
                login_command: factory.descriptor().login_command.to_owned(),
            }),
            credential => Err(ProviderError::NoSubscription {
                provider: provider.clone(),
                credential,
            }),
        }
    }

    fn lock(&self) -> MutexGuard<'_, Vec<Check>> {
        self.checks.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// Stores a new credential state of a provider. Sends
    /// `UiEvent::ProvidersChanged` when the state changed.
    fn update_credential(&self, provider: &ProviderId, credential: CredentialState) {
        let statuses = {
            let mut checks = self.lock();
            let Some(check) = checks.iter_mut().find(|check| &check.status.id == provider) else {
                return;
            };
            if check.status.credential == credential {
                return;
            }
            check.status.credential = credential;
            check.status.usable = is_usable(&check.location, &check.status);
            checks
                .iter()
                .map(|check| check.status.clone())
                .collect::<Vec<_>>()
        };
        tracing::info!(
            provider = %provider,
            credential = %credential,
            "the credential state of a provider changed"
        );
        self.events.emit(UiEvent::ProvidersChanged(statuses));
    }

    /// Finds, runs and checks the CLI of one provider.
    async fn check(&self, factory: &Arc<dyn DriverFactory>) -> Check {
        let descriptor = factory.descriptor();
        let (located, run_cli) = self
            .locate(&descriptor.id, descriptor.executable_name)
            .await;
        let mut status = ProviderStatus {
            id: descriptor.id.clone(),
            display_name: descriptor.display_name.to_owned(),
            install: ProviderInstall::NotFound,
            missing_flags: Vec::new(),
            credential: CredentialState::Unknown,
            login_command: descriptor.login_command.to_owned(),
            probe_failed: self.probe_failed,
            usable: false,
        };
        let location = match located {
            Err(DiscoverError::NotFound) => Location::NotFound,
            Err(DiscoverError::ConfiguredPathMissing(path)) => {
                status.install = ProviderInstall::ConfiguredPathMissing {
                    path: path.display().to_string(),
                };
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
        status.usable = is_usable(&location, &status);
        tracing::info!(
            provider = %descriptor.id,
            install = install_kind(&location),
            missing_flags = status.missing_flags.len(),
            credential = %status.credential,
            usable = status.usable,
            "a provider is checked"
        );
        Check { location, status }
    }

    /// Finds the CLI of a provider. The second value tells if the CLI must be
    /// run: it is `false` for a path of `cli_paths` when `check_cli` is
    /// `false`.
    async fn locate(
        &self,
        provider: &ProviderId,
        executable_name: &str,
    ) -> (Result<Discovered, DiscoverError>, bool) {
        let path_var = self.env.get("PATH");
        let home = self.env.get("HOME").map(PathBuf::from).unwrap_or_default();
        if let Some(path) = self.cli_paths.get(provider) {
            if !self.check_cli {
                let found = Discovered {
                    path: path.clone(),
                    found_by: FoundBy::Override,
                };
                return (Ok(found), false);
            }
            let found = discover(executable_name, Some(path), None, path_var, &home);
            return (found, true);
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
        let found = discover(
            executable_name,
            variable.as_deref(),
            setting.as_deref(),
            path_var,
            &home,
        );
        (found, true)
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
        match self.run_cli(path, args).await {
            Ok(output) if output.status.success() => first_line(&output),
            Ok(output) => {
                tracing::warn!(provider = %provider, status = %output.status, "the version check of a CLI failed");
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
        match self.run_cli(path, help_args).await {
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
    async fn credential_state(&self, factory: &dyn DriverFactory, path: &Path) -> CredentialState {
        match tokio::time::timeout(CHECK_LIMIT, factory.credential_state(path, &self.env)).await {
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

    /// Runs the CLI with the agent environment and [`CHECK_LIMIT`].
    async fn run_cli(&self, path: &Path, args: &[&str]) -> Result<Output, String> {
        run_cli(path, args, &self.env, CHECK_LIMIT).await
    }
}

/// Runs a CLI with this environment, in `/`, with no stdin, in a new process
/// group, through the watched launcher: when the core dies during the run,
/// the group of the CLI dies too. It keeps at most [`MAX_CLI_OUTPUT`] bytes of
/// stdout and of stderr. When the CLI prints more, does not exit before
/// `limit`, or exits while a process that it started keeps its output open,
/// the one stop procedure of `process/` stops its group and its descendants.
async fn run_cli(
    path: &Path,
    args: &[&str],
    env: &AgentEnv,
    limit: Duration,
) -> Result<Output, String> {
    let deadline = Instant::now() + limit;
    let mut launcher = Launcher::new(path, Isolation::Group);
    launcher
        .args(args)
        .env_exactly(env.iter())
        .current_dir("/")
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    let mut watched = launcher
        .spawn()
        .await
        .map_err(|error| format!("cannot start {}: {error}", path.display()))?;
    let (Some(stdout), Some(stderr)) = (watched.child.stdout.take(), watched.child.stderr.take())
    else {
        watched.stop().await;
        return Err(format!("{} has no pipes", path.display()));
    };
    // The first error (too much output) ends the reads at once.
    let reads = async { tokio::try_join!(read_limited(stdout), read_limited(stderr)) };
    let outcome = match tokio::time::timeout_at(deadline, collect(reads, &watched)).await {
        Ok(Ok(output)) => match tokio::time::timeout_at(deadline, watched.child.wait()).await {
            Ok(Ok(status)) => Ok((status, output)),
            Ok(Err(error)) => Err(format!("cannot wait for {}: {error}", path.display())),
            Err(_) => Err(timeout_text(path, limit)),
        },
        Ok(Err(error)) => Err(error),
        Err(_) => Err(timeout_text(path, limit)),
    };
    match outcome {
        Ok((status, (stdout, stderr))) => {
            watched.release().await;
            Ok(Output {
                status,
                stdout,
                stderr,
            })
        }
        Err(error) => {
            let status = watched.stop().await;
            tracing::debug!(
                path = %path.display(),
                status = ?status,
                "a CLI run is stopped"
            );
            Err(error)
        }
    }
}

fn timeout_text(path: &Path, limit: Duration) -> String {
    format!(
        "{} did not exit in {} ms",
        path.display(),
        limit.as_millis()
    )
}

/// Waits for the reads of the output. When the leader stays gone for
/// [`PIPE_GRACE`] and the reads do not end (a process that the CLI started
/// keeps the output open), it is an error. A short "gone" (a process inside
/// `execve`) does not count.
async fn collect<F>(reads: F, watched: &Watched) -> Result<(Vec<u8>, Vec<u8>), String>
where
    F: std::future::Future<Output = Result<(Vec<u8>, Vec<u8>), String>>,
{
    tokio::pin!(reads);
    let mut gone_since: Option<Instant> = None;
    loop {
        if let Ok(result) = tokio::time::timeout(LEADER_POLL, &mut reads).await {
            return result;
        }
        if watched.exited() {
            let since = *gone_since.get_or_insert_with(Instant::now);
            if since.elapsed() >= PIPE_GRACE {
                return Err(
                    "the CLI exited, and a process that it started keeps its output open"
                        .to_owned(),
                );
            }
        } else {
            gone_since = None;
        }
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
                (std::env::vars_os().collect(), app_shell(&options), true)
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

/// Installed, no missing flag, and on the subscription login (M1 interim rule,
/// `docs/design.md`, section 2.2).
fn is_usable(location: &Location, status: &ProviderStatus) -> bool {
    matches!(location, Location::Found(_))
        && status.missing_flags.is_empty()
        && status.credential == CredentialState::Subscription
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
fn first_line(output: &Output) -> String {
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
    use crate::cli_env::probe::tests::{RcHome, Started, is_gone, shells};
    use crate::drivers::fake::{FakeControl, FakeProvider};
    use crate::drivers::{
        AgentDriver, DriverContext, DriverError, DriverResult, ProviderDescriptor,
    };
    use crate::events::RecordingSink;
    use crate::model::MemberErrorKind;
    use crate::process::platform::ProcessIdentity;
    use crate::store::DATABASE_FILE;

    const FAKE_HELP: &str =
        "Usage: fake [options]\n  -p, --print   Print\n  --model <m>   The model\n";

    /// A directory with a store and fake CLIs.
    struct Fixture {
        dir: tempfile::TempDir,
        store: Store,
        events: Arc<RecordingSink>,
    }

    impl Fixture {
        async fn new() -> Self {
            let dir = tempfile::tempdir().unwrap();
            let store = Store::open(&dir.path().join(DATABASE_FILE)).await.unwrap();
            Self {
                dir,
                store,
                events: Arc::new(RecordingSink::new()),
            }
        }

        fn path(&self, relative: &str) -> PathBuf {
            self.dir.path().join(relative)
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
            ProviderService::start_with(
                factories,
                self.store.clone(),
                Arc::clone(&self.events) as Arc<dyn EventSink>,
                options,
            )
            .await
        }
    }

    fn descriptor(
        id: &str,
        executable_name: &'static str,
        required_flags: &'static [&'static str],
        undeclared_flags: &'static [&'static str],
    ) -> ProviderDescriptor {
        ProviderDescriptor {
            id: ProviderId::from(id),
            display_name: "Fake CLI",
            executable_name,
            version_args: &["--version"],
            help_args: &["--help"],
            required_flags,
            undeclared_flags,
            route_variables: &["AICHATROOMS_FAKE_API_KEY"],
            login_command: "fake-cli login",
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

    #[tokio::test]
    async fn statuses_for_installed_not_found_configured_path_missing_and_a_missing_flag() {
        let fixture = Fixture::new().await;
        let cli = fixture.fake_cli("bin/aichatrooms-fake-cli-a", FAKE_HELP);
        let (installed, _) = fake(descriptor(
            "installed",
            "aichatrooms-fake-cli-a",
            &["--print", "-p", "--model", "--hidden"],
            &["--hidden"],
        ));
        let (absent, _) = fake(descriptor("absent", "aichatrooms-absent-cli-58", &[], &[]));
        let (configured, _) = fake(descriptor("configured", "aichatrooms-fake-cli-c", &[], &[]));
        let (flagless, _) = fake(descriptor(
            "flagless",
            "aichatrooms-fake-cli-a",
            &["--print", "--absent-flag", "--mod"],
            &[],
        ));
        let missing_path = fixture.path("nowhere/aichatrooms-fake-cli-c");
        let options = ProviderOptions {
            probe: Probe::Given(fixture.env(&["empty", "bin"], &[])),
            cli_paths: BTreeMap::from([(ProviderId::from("configured"), missing_path.clone())]),
            check_cli: true,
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

    #[tokio::test]
    async fn the_cli_runs_with_the_agent_environment_in_the_root_directory() {
        let fixture = Fixture::new().await;
        let cli = fixture.fake_cli("bin/aichatrooms-fake-cli-a", FAKE_HELP);
        let (provider, _) = fake(descriptor("p", "aichatrooms-fake-cli-a", &[], &[]));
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
        };
        let service = fixture.start(vec![provider], options).await;
        assert!(service.statuses()[0].usable);
        let seen = std::fs::read_to_string(format!("{}.env", cli.display())).unwrap();
        assert!(seen.contains("AICHATROOMS_KEPT=1"), "{seen}");
        assert!(!seen.contains("AICHATROOMS_FAKE_API_KEY"), "{seen}");
        assert!(!seen.contains("SHLVL=3"), "{seen}");
        assert_eq!(seen.lines().last(), Some("/"), "{seen}");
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
            let (provider, _) = fake(descriptor("p", "aichatrooms-fake-cli-order", &[], &[]));
            let options = ProviderOptions {
                probe: Probe::Given(env),
                cli_paths: cli_path
                    .map(|path| BTreeMap::from([(ProviderId::from("p"), path)]))
                    .unwrap_or_default(),
                check_cli: true,
            };
            let service = fixture.start(vec![provider], options).await;
            let ready = service.ready(&ProviderId::from("p")).await.unwrap();
            assert_eq!(ready.executable, expected);
        }

        // A variable that names no file is `ConfiguredPathMissing`, also with
        // a hit on `PATH`.
        let (provider, _) = fake(descriptor("p", "aichatrooms-fake-cli-order", &[], &[]));
        let missing = fixture.path("none/cli");
        let options = ProviderOptions {
            probe: Probe::Given(
                fixture.env(&["bin"], &[(variable.as_str(), missing.to_str().unwrap())]),
            ),
            cli_paths: BTreeMap::new(),
            check_cli: true,
        };
        let service = fixture.start(vec![provider], options).await;
        assert_eq!(
            service.statuses()[0].install,
            ProviderInstall::ConfiguredPathMissing {
                path: missing.display().to_string()
            }
        );
    }

    #[tokio::test]
    async fn a_help_text_that_is_not_available_makes_each_flag_missing() {
        let fixture = Fixture::new().await;
        let cli = fixture.path("bin/aichatrooms-fake-cli-broken");
        std::fs::create_dir_all(cli.parent().unwrap()).unwrap();
        std::fs::write(&cli, "#!/bin/sh\nexit 1\n").unwrap();
        platform::set_mode(&cli, 0o755).unwrap();
        let (provider, _) = fake(descriptor(
            "p",
            "aichatrooms-fake-cli-broken",
            &["--print", "--hidden"],
            &["--hidden"],
        ));
        let mut no_help = descriptor("q", "aichatrooms-fake-cli-broken", &["--print"], &[]);
        no_help.help_args = &[];
        let (no_help, _) = fake(no_help);
        let (no_flags, _) = fake(descriptor("r", "aichatrooms-fake-cli-broken", &[], &[]));
        let options = ProviderOptions {
            probe: Probe::Given(fixture.env(&["bin"], &[])),
            cli_paths: BTreeMap::new(),
            check_cli: true,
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
            match (state, service.ready(&id).await) {
                (CredentialState::Subscription, Ok(ready)) => {
                    assert_eq!(ready.executable, PathBuf::from("/nonexistent/fake-cli"));
                }
                (CredentialState::LoginNeeded, Err(error)) => {
                    assert_eq!(
                        error,
                        ProviderError::LoginNeeded {
                            provider: id.clone(),
                            login_command: "aichatrooms-fake-cli login".into(),
                        }
                    );
                    assert_eq!(error.member_error_kind(), MemberErrorKind::LoginNeeded);
                }
                (state, Err(error)) => {
                    assert_eq!(
                        error,
                        ProviderError::NoSubscription {
                            provider: id.clone(),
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

        async fn credential_state(&self, executable: &Path, env: &AgentEnv) -> CredentialState {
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
    }

    fn recording(id: &str, routes: &'static [&'static str], hang: bool) -> Arc<RecordingFactory> {
        let mut descriptor = descriptor(id, "aichatrooms-fake-cli-rec", &[], &[]);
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
        let env = AgentEnv::from_vars(fixture.env(&[], &[]));
        let small = fixture.fake_cli("bin/small", FAKE_HELP);
        let output = run_cli(&small, &["--help"], &env, Duration::from_secs(10))
            .await
            .unwrap();
        assert!(String::from_utf8_lossy(&output.stdout).contains("--print"));

        // A wrapper whose child prints with no end after 1 s. The test
        // records the child before it prints (`exec` keeps its identity), so
        // that it can check that the stop ended it.
        let pid_file = fixture.path("yes.pid");
        let endless = fixture.path("bin/endless");
        std::fs::write(
            &endless,
            format!(
                "#!/bin/sh\n(/bin/sleep 1; exec /usr/bin/yes) &\necho $! > '{}'\nwait\n",
                pid_file.display()
            ),
        )
        .unwrap();
        platform::set_mode(&endless, 0o755).unwrap();
        let begin = std::time::Instant::now();
        let run = run_cli(&endless, &["--version"], &env, Duration::from_secs(10));
        let (result, (child, _started)) = tokio::join!(run, record_when_written(&pid_file));
        let error = result.unwrap_err();
        assert!(error.contains("larger than"), "{error}");
        assert!(
            begin.elapsed() < Duration::from_secs(5),
            "{:?}",
            begin.elapsed()
        );
        assert!(is_gone(&child).await, "the printing child is alive");
    }

    /// Waits until `path` holds a pid and records that live process.
    async fn record_when_written(path: &Path) -> (ProcessIdentity, Started) {
        let deadline = std::time::Instant::now() + Duration::from_secs(5);
        loop {
            if let Some(pid) = std::fs::read_to_string(path)
                .ok()
                .filter(|text| text.ends_with('\n'))
                .and_then(|text| text.trim().parse::<u32>().ok())
            {
                let mut started = Started::default();
                break (started.record(pid), started);
            }
            assert!(std::time::Instant::now() < deadline, "no pid file");
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    }

    #[tokio::test]
    async fn a_cli_that_exits_while_its_child_keeps_the_output_open_is_stopped_at_once() {
        let fixture = Fixture::new().await;
        let env = AgentEnv::from_vars(fixture.env(&[], &[]));
        let pid_file = fixture.path("helper.pid");
        // The wrapper starts a helper that keeps the output open, and exits.
        let wrapper = fixture.path("bin/exits");
        std::fs::create_dir_all(wrapper.parent().unwrap()).unwrap();
        std::fs::write(
            &wrapper,
            format!(
                "#!/bin/sh\n/bin/sleep 45 &\necho $! > '{}'\nexit 0\n",
                pid_file.display()
            ),
        )
        .unwrap();
        platform::set_mode(&wrapper, 0o755).unwrap();
        let begin = std::time::Instant::now();
        let run = run_cli(&wrapper, &["--version"], &env, Duration::from_secs(10));
        let (result, (helper, _started)) = tokio::join!(run, record_when_written(&pid_file));
        let error = result.unwrap_err();
        assert!(error.contains("keeps its output open"), "{error}");
        assert!(
            begin.elapsed() < Duration::from_secs(4),
            "{:?}",
            begin.elapsed()
        );
        assert!(
            is_gone(&helper).await,
            "the helper of the exited CLI is alive"
        );
    }

    #[tokio::test]
    async fn a_cli_run_that_does_not_exit_in_time_stops_its_group_and_descendants() {
        let fixture = Fixture::new().await;
        let env = AgentEnv::from_vars(fixture.env(&[], &[]));
        let pid_file = fixture.path("child.pid");
        // A wrapper script: its child keeps running in the same group.
        let wrapper = fixture.path("bin/wrapper");
        std::fs::create_dir_all(wrapper.parent().unwrap()).unwrap();
        std::fs::write(
            &wrapper,
            format!(
                "#!/bin/sh\n/bin/sleep 600 &\necho $! > '{}'\nwait\n",
                pid_file.display()
            ),
        )
        .unwrap();
        platform::set_mode(&wrapper, 0o755).unwrap();
        let run = run_cli(&wrapper, &["--version"], &env, Duration::from_secs(1));
        let (result, (child, _started)) = tokio::join!(run, record_when_written(&pid_file));
        let error = result.unwrap_err();
        assert!(error.contains("did not exit"), "{error}");
        assert!(is_gone(&child).await, "the child of the wrapper is alive");
    }

    #[tokio::test]
    async fn a_cli_that_reads_stdin_gets_end_of_file() {
        let fixture = Fixture::new().await;
        let env = AgentEnv::from_vars(fixture.env(&[], &[]));
        let cli = fixture.path("bin/reads");
        std::fs::create_dir_all(cli.parent().unwrap()).unwrap();
        std::fs::write(&cli, "#!/bin/sh\nread line\necho 'reader 1.0'\n").unwrap();
        platform::set_mode(&cli, 0o755).unwrap();
        let begin = std::time::Instant::now();
        let output = run_cli(&cli, &["--version"], &env, Duration::from_secs(5))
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
    async fn exported_shell_functions_do_not_replace_the_builtins_of_the_launcher() {
        // bash, which is `/bin/sh` on macOS, imports `BASH_FUNC_<name>%%`. A
        // `read` that returns at once would end the launcher before `go`.
        let fixture = Fixture::new().await;
        let env = AgentEnv::from_vars(fixture.env(
            &[],
            &[
                ("BASH_FUNC_read%%", "() { return 0; }"),
                ("BASH_FUNC_kill%%", "() { return 0; }"),
            ],
        ));
        let cli = fixture.fake_cli("bin/plain", FAKE_HELP);
        let output = run_cli(&cli, &["--help"], &env, Duration::from_secs(5))
            .await
            .unwrap();
        assert!(String::from_utf8_lossy(&output.stdout).contains("--print"));
    }

    #[tokio::test]
    async fn a_cli_run_that_ends_normally_releases_the_watch() {
        // The CLI leaves a helper with no output. After a normal end the
        // watcher exits with no kill, so the helper stays.
        let fixture = Fixture::new().await;
        let env = AgentEnv::from_vars(fixture.env(&[], &[]));
        let pid_file = fixture.path("helper.pid");
        let cli = fixture.path("bin/helper");
        std::fs::create_dir_all(cli.parent().unwrap()).unwrap();
        std::fs::write(
            &cli,
            format!(
                "#!/bin/sh\n/bin/sleep 30 </dev/null >/dev/null 2>&1 &\necho $! > '{}'\necho 'helper 1.0'\n",
                pid_file.display()
            ),
        )
        .unwrap();
        platform::set_mode(&cli, 0o755).unwrap();
        let output = run_cli(&cli, &["--version"], &env, Duration::from_secs(5))
            .await
            .unwrap();
        assert_eq!(first_line(&output), "helper 1.0");
        let (helper, _started) = record_when_written(&pid_file).await;
        tokio::time::sleep(Duration::from_millis(500)).await;
        assert_eq!(
            platform::check(&helper),
            platform::IdentityCheck::Same,
            "the watcher killed the group after a normal end"
        );
    }

    #[test]
    fn the_first_line_of_the_version_output_is_the_version() {
        let output = |stdout: &str, stderr: &str| Output {
            status: std::process::ExitStatus::default(),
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
