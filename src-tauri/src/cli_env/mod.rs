//! The environment and the executable of each agent process, and the status of
//! each provider (`docs/design.md`, section 6; PRD 5, "Agent process
//! environment").
//!
//! An app that Finder starts does not have the `PATH` of the user. This module
//! probes the login shell one time, builds one environment for all agent
//! processes, finds each CLI by its full path, checks its flags and asks its
//! factory for the credential state.
//!
//! This module knows no provider. Flags, route variables and the credential
//! check come from each `DriverFactory`. M4: the display name, the executable
//! name and the login command come from the catalog entry of the provider
//! (`ProviderOptions::catalog`, `docs/design-m4.md`, section 5.4). Never log
//! a value of the environment: log the shell, the count and the time.
//!
//! This file is the contract. Issue #58 writes `probe.rs`, `build.rs`,
//! `discover.rs`, `help.rs` and `service.rs`.

use std::collections::BTreeMap;
use std::ffi::{OsStr, OsString};
use std::fmt;
use std::path::PathBuf;
use std::sync::Arc;
use std::time::Duration;

use crate::catalog::Catalog;
use crate::drivers::DriverFactory;
use crate::model::{CredentialState, MemberErrorKind, ProviderId, Route};

pub mod build;
pub mod discover;
pub mod help;
pub mod probe;
pub mod service;

pub use build::build_agent_env;
pub use discover::discover;
pub use help::missing_flags;
pub use probe::{probe_login_shell, probe_login_shell_with};
pub use service::ProviderService;

/// The time limit of the login-shell probe at startup.
pub const PROBE_LIMIT: Duration = Duration::from_secs(10);

/// The inputs of one probe. `probe_login_shell(limit)` reads them from the
/// environment of the app. A test gives them, so that it changes no variable
/// of its own process (`std::env::set_var` is `unsafe`).
#[derive(Clone, PartialEq, Eq)]
pub struct ProbeOptions {
    pub limit: Duration,
    /// The value of `SHELL`. `None`: use `process::platform::account_shell`.
    pub shell_var: Option<OsString>,
    /// Variables for the probe shell only, for example a throwaway `HOME` or
    /// `ZDOTDIR` with test rc files. They go to no agent.
    pub shell_env: Vec<(OsString, OsString)>,
}

impl ProbeOptions {
    /// The options of the app: its own `SHELL`, no extra variable.
    pub fn from_app_env(limit: Duration) -> Self {
        Self {
            limit,
            shell_var: std::env::var_os("SHELL").filter(|shell| !shell.is_empty()),
            shell_env: Vec::new(),
        }
    }
}

impl fmt::Debug for ProbeOptions {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let names: Vec<&OsString> = self.shell_env.iter().map(|(name, _)| name).collect();
        f.debug_struct("ProbeOptions")
            .field("limit", &self.limit)
            .field("shell_var", &self.shell_var)
            .field("shell_env", &names)
            .finish()
    }
}

/// Where the base environment of agent processes comes from.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Probe {
    /// Run the login shell (`docs/design.md`, section 6). The app uses it.
    LoginShell(ProbeOptions),
    /// Use these variables as the probe result, with no shell. Tests use it.
    Given(BTreeMap<OsString, OsString>),
}

/// The options of [`ProviderService::start_with`]. The type has no
/// `Default`: each caller says where the environment comes from. Only the
/// entry point of the app (`lib.rs`) uses [`ProviderOptions::login_shell`];
/// a test gives [`Probe::Given`] or a probe with a throwaway `HOME` and
/// `ZDOTDIR` (`tests/architecture.rs` checks it).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ProviderOptions {
    pub probe: Probe,
    /// A path for the CLI of a provider. It has the place of the override
    /// variable in the discovery order: it wins, and a path that is not an
    /// executable file is `ConfiguredPathMissing`.
    pub cli_paths: BTreeMap<ProviderId, PathBuf>,
    /// `false`: do not run the CLI (no `--version`, no `--help`, no check of
    /// the path) for a provider with an entry in `cli_paths`. The credential
    /// state still comes from the factory. Tests with `FakeProvider` and
    /// `tokio::time::pause` use it: a paused clock and a child process do not
    /// mix.
    pub check_cli: bool,
    /// M4: the provider catalog (`docs/design-m4.md`, section 5.4). The
    /// service reads the names and the login command of each provider from
    /// it. A provider with no entry is not found. `state::start` sets the
    /// catalog that it loaded ([`Self::with_catalog`]).
    pub catalog: Catalog,
}

impl ProviderOptions {
    /// The options of the app: the login shell of the user with the
    /// environment of the app, no path of its own, and each check. Only the
    /// entry point of the app calls it.
    ///
    /// The catalog is empty: `state::start` loads it after the data
    /// directory is known and sets it with [`Self::with_catalog`].
    pub fn login_shell() -> Self {
        Self {
            probe: Probe::LoginShell(ProbeOptions::from_app_env(PROBE_LIMIT)),
            cli_paths: BTreeMap::new(),
            check_cli: true,
            catalog: Catalog::default(),
        }
    }

    /// Options for a test: the given environment, and `FakeProvider` paths
    /// that are not run. Each provider of `providers` is then installed,
    /// unless its credential state says otherwise. The catalog is the
    /// built-in catalog, with the entry of a fake provider
    /// (`FakeProvider::entry`) for each provider of `providers` that it does
    /// not have.
    pub fn for_fake_providers(env: BTreeMap<OsString, OsString>, providers: &[ProviderId]) -> Self {
        Self {
            probe: Probe::Given(env),
            cli_paths: providers
                .iter()
                .map(|id| (id.clone(), PathBuf::from("/nonexistent/fake-cli")))
                .collect(),
            check_cli: false,
            catalog: test_catalog(providers),
        }
    }

    /// These options with this catalog.
    #[must_use]
    pub fn with_catalog(mut self, catalog: Catalog) -> Self {
        self.catalog = catalog;
        self
    }
}

/// The built-in catalog with the entry of a fake provider for each provider
/// of `providers` that it does not have. A test that gives its own options
/// uses it too. A built-in file that does not parse gives only the fake
/// entries: the catalog test reports that error.
pub fn test_catalog(providers: &[ProviderId]) -> Catalog {
    let mut catalog = crate::catalog::builtin().unwrap_or_default();
    for id in providers {
        if catalog.entry(id).is_none() {
            catalog = catalog.with_entry(id.clone(), crate::drivers::fake::FakeProvider::entry());
        }
    }
    catalog
}

/// The environment of agent processes. `Debug` prints only the count of
/// variables, never a name or a value.
#[derive(Clone, Default, PartialEq, Eq)]
pub struct AgentEnv {
    vars: BTreeMap<OsString, OsString>,
}

impl AgentEnv {
    /// An environment with exactly these variables. `build_agent_env` is the
    /// constructor of the core. Tests use this one.
    pub fn from_vars(vars: BTreeMap<OsString, OsString>) -> Self {
        Self { vars }
    }

    /// The value of a variable.
    pub fn get(&self, name: &str) -> Option<&OsStr> {
        self.vars.get(OsStr::new(name)).map(OsString::as_os_str)
    }

    /// The home directory of the user: `HOME`, else the variable of the
    /// system for it (`platform::PROFILE_VARIABLE`). `None` when neither is
    /// set, or the value is empty.
    pub fn home(&self) -> Option<&OsStr> {
        let non_empty = |name: &str| self.get(name).filter(|value| !value.is_empty());
        non_empty("HOME").or_else(|| crate::process::platform::PROFILE_VARIABLE.and_then(non_empty))
    }

    /// Each variable, in the order of the names.
    pub fn iter(&self) -> impl Iterator<Item = (&OsStr, &OsStr)> {
        self.vars
            .iter()
            .map(|(name, value)| (name.as_os_str(), value.as_os_str()))
    }

    /// The count of variables.
    pub fn len(&self) -> usize {
        self.vars.len()
    }

    /// Tells if the environment has no variable.
    pub fn is_empty(&self) -> bool {
        self.vars.is_empty()
    }
}

impl fmt::Debug for AgentEnv {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "AgentEnv({} variables)", self.vars.len())
    }
}

/// The facts about one probe of the login shell. It holds no variable.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ProbeReport {
    pub shell: PathBuf,
    /// The count of variables.
    pub count: usize,
    pub elapsed: Duration,
}

/// Why the probe of the login shell failed. The core then uses the
/// environment of the app and sets `ProviderStatus.probe_failed`.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum ProbeError {
    #[error("the login shell did not answer in time")]
    Timeout,
    #[error("cannot start the login shell: {0}")]
    Spawn(String),
    #[error("the output of the login shell has no markers")]
    NoMarkers,
    #[error("no login shell is known for this account")]
    NoShell,
    /// A test build, or `AICHATROOMS_NO_LOGIN_SHELL=1`, and the options do
    /// not give the probe shell both a `HOME` and a `ZDOTDIR` of its own: the
    /// probe would run the rc files of the user.
    #[error("the login-shell probe is off in tests unless it gets a HOME and a ZDOTDIR of its own")]
    Disabled,
}

/// How `discover` found a CLI.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FoundBy {
    /// The variable `AICHATROOMS_CLI_<EXECUTABLE NAME IN UPPER CASE>`.
    Override,
    /// The setting `cli.path.<provider id>` in `app_meta`.
    Setting,
    /// The `PATH` of the probe.
    Path,
    /// The fallback list: `~/.local/bin`, `/opt/homebrew/bin`, `/usr/local/bin`.
    Fallback,
}

/// A CLI that `discover` found.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Discovered {
    /// The full path. The core starts the CLI by this path.
    pub path: PathBuf,
    pub found_by: FoundBy,
}

/// Why `discover` found no CLI.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum DiscoverError {
    /// The override or the setting names a path that is not an executable
    /// file. It is not a fall-through.
    #[error("the configured path {0} is not an executable file")]
    ConfiguredPathMissing(PathBuf),
    #[error("the CLI is not found")]
    NotFound,
}

/// Why a provider is not ready to start an agent.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum ProviderError {
    #[error("unknown provider {0}")]
    UnknownProvider(ProviderId),
    #[error("the CLI of {provider} is not found")]
    NotFound { provider: ProviderId },
    #[error("the configured path {path} of {provider} is not an executable file")]
    ConfiguredPathMissing { provider: ProviderId, path: PathBuf },
    #[error("the CLI of {provider} does not have the flags {}", flags.join(", "))]
    MissingFlags {
        provider: ProviderId,
        flags: Vec<String>,
    },
    /// No subscription login, and the user did not turn on "Use my API key"
    /// for the provider (`docs/design-m4.md`, section 6.3, step 4). `name`
    /// and `login_command` come from the catalog.
    #[error("{}", login_needed_text(name, login_command))]
    LoginNeeded {
        provider: ProviderId,
        name: String,
        login_command: String,
    },
    /// The route procedure of `docs/design-m4.md`, section 6.3, refused the
    /// credential of the CLI: `Unknown`, `OtherCredential` (steps 2 and 3),
    /// a stored key with the opt-in off (`ApiKey`, step 3), or no login and
    /// no key with the opt-in on (`NoCredential`, step 5).
    #[error("{}", no_subscription_text(name, login_command, *credential))]
    NoSubscription {
        provider: ProviderId,
        name: String,
        login_command: String,
        credential: CredentialState,
    },
}

/// The name of the setting of decision 1, as the settings page shows it.
pub const API_KEY_SETTING: &str = "Use my API key";

/// The text of [`ProviderError::LoginNeeded`] (`docs/design-m4.md`, section
/// 6.3, step 4). It names the setting.
fn login_needed_text(name: &str, login_command: &str) -> String {
    format!(
        "{name} has no subscription login. Run `{login_command}`, or turn on \
         '{API_KEY_SETTING}' in Settings, Providers."
    )
}

/// The text of [`ProviderError::NoSubscription`] for each credential state.
fn no_subscription_text(name: &str, login_command: &str, credential: CredentialState) -> String {
    match credential {
        CredentialState::OtherCredential => format!(
            "{name} uses a credential that the app does not use (an API key helper, a token or \
             a cloud provider). Log in with your subscription."
        ),
        // A stored key with the opt-in off: the same text as step 4.
        CredentialState::ApiKey | CredentialState::LoginNeeded => {
            login_needed_text(name, login_command)
        }
        CredentialState::NoCredential => format!(
            "{name} has no login and no API key. Run `{login_command}`. A key that you export in \
             your shell needs a restart of the app."
        ),
        CredentialState::Unknown | CredentialState::Subscription => format!(
            "The app cannot read the login state of {name}. Run `{login_command}` in a \
             terminal, then retry."
        ),
    }
}

impl ProviderError {
    /// The kind of the member error that this error gives (`docs/design.md`,
    /// section 7).
    pub fn member_error_kind(&self) -> MemberErrorKind {
        match self {
            Self::UnknownProvider(_)
            | Self::NotFound { .. }
            | Self::ConfiguredPathMissing { .. } => MemberErrorKind::ProviderNotFound,
            Self::MissingFlags { .. } => MemberErrorKind::StartCheckFailed,
            // A stored key with the opt-in off (step 3, Codex) has the text
            // of step 4 and the same remedy: a login, or the opt-in. The L5
            // run of 15 December 2026 showed it as `Other`, whose hint
            // ("Click Retry") does not help.
            Self::LoginNeeded { .. }
            | Self::NoSubscription {
                credential:
                    CredentialState::LoginNeeded
                    | CredentialState::NoCredential
                    | CredentialState::ApiKey,
                ..
            } => MemberErrorKind::LoginNeeded,
            Self::NoSubscription { .. } => MemberErrorKind::Other,
        }
    }
}

/// A provider that can start an agent now.
///
/// M4 (`docs/design-m4.md`, section 6.3): the supervisor builds each
/// `DriverContext` from it, with `env` and `route`, and never from
/// `ProviderService::env()`.
#[derive(Clone)]
pub struct ReadyProvider {
    pub factory: Arc<dyn DriverFactory>,
    /// The full path of the CLI.
    pub executable: PathBuf,
    /// The environment of the drivers of this provider: the shared stripped
    /// environment, or on the API-key route of a provider with
    /// `key_variables` the keyed environment of that provider (the stripped
    /// one plus its key variables). `Debug` shows only its count.
    pub env: Arc<AgentEnv>,
    /// The route that the procedure of section 6.3 chose.
    pub route: Route,
}

impl fmt::Debug for ReadyProvider {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("ReadyProvider")
            .field("provider", &self.factory.descriptor().id)
            .field("executable", &self.executable)
            .field("env", &self.env)
            .field("route", &self.route)
            .finish()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn debug_of_agent_env_holds_no_name_and_no_value() {
        let mut vars = BTreeMap::new();
        vars.insert(
            OsString::from("SECRET_NAME"),
            OsString::from("secret-value-123"),
        );
        vars.insert(OsString::from("PATH"), OsString::from("/usr/bin"));
        let env = AgentEnv::from_vars(vars);
        let debug = format!("{env:?} {:?}", Arc::new(env.clone()));
        assert!(!debug.contains("secret-value-123"), "{debug}");
        assert!(!debug.contains("SECRET_NAME"), "{debug}");
        assert!(!debug.contains("/usr/bin"), "{debug}");
        assert!(debug.contains("2 variables"), "{debug}");
    }

    #[test]
    fn agent_env_reads_its_variables() {
        let mut vars = BTreeMap::new();
        vars.insert(OsString::from("B"), OsString::from("2"));
        vars.insert(OsString::from("A"), OsString::from("1"));
        let env = AgentEnv::from_vars(vars);
        assert_eq!(env.get("A"), Some(OsStr::new("1")));
        assert_eq!(env.get("C"), None);
        assert_eq!(env.len(), 2);
        assert!(!env.is_empty());
        let names: Vec<&OsStr> = env.iter().map(|(name, _)| name).collect();
        assert_eq!(names, [OsStr::new("A"), OsStr::new("B")]);
    }

    #[test]
    fn debug_of_ready_provider_holds_no_name_and_no_value() {
        let (factory, _control) = crate::drivers::fake::FakeProvider::new("p");
        let mut vars = BTreeMap::new();
        vars.insert(
            OsString::from("SECRET_NAME"),
            OsString::from("secret-value-123"),
        );
        let ready = ReadyProvider {
            factory,
            executable: "/bin/p".into(),
            env: Arc::new(AgentEnv::from_vars(vars)),
            route: Route::ApiKey,
        };
        let debug = format!("{ready:?}");
        assert!(!debug.contains("secret-value-123"), "{debug}");
        assert!(!debug.contains("SECRET_NAME"), "{debug}");
        assert!(debug.contains("1 variables"), "{debug}");
        assert!(debug.contains("ApiKey"), "{debug}");
    }

    #[test]
    fn the_test_catalog_adds_a_fake_entry_only_for_a_new_provider() {
        let builtin = crate::catalog::builtin().unwrap();
        let known = builtin.ids().next().unwrap().clone();
        let catalog = test_catalog(&[known.clone(), ProviderId::from("fake-x")]);
        assert_eq!(catalog.entry(&known), builtin.entry(&known));
        assert_eq!(
            catalog.entry(&ProviderId::from("fake-x")),
            Some(&crate::drivers::fake::FakeProvider::entry())
        );
    }

    #[test]
    fn each_provider_error_maps_to_a_member_error_kind() {
        let p = ProviderId::from("p");
        let cases = [
            (
                ProviderError::UnknownProvider(p.clone()),
                MemberErrorKind::ProviderNotFound,
            ),
            (
                ProviderError::NotFound {
                    provider: p.clone(),
                },
                MemberErrorKind::ProviderNotFound,
            ),
            (
                ProviderError::ConfiguredPathMissing {
                    provider: p.clone(),
                    path: "/x".into(),
                },
                MemberErrorKind::ProviderNotFound,
            ),
            (
                ProviderError::MissingFlags {
                    provider: p.clone(),
                    flags: vec!["--a".into()],
                },
                MemberErrorKind::StartCheckFailed,
            ),
            (
                ProviderError::LoginNeeded {
                    provider: p.clone(),
                    name: "P CLI".into(),
                    login_command: "x login".into(),
                },
                MemberErrorKind::LoginNeeded,
            ),
            (
                ProviderError::NoSubscription {
                    provider: p.clone(),
                    name: "P CLI".into(),
                    login_command: "x login".into(),
                    credential: CredentialState::NoCredential,
                },
                MemberErrorKind::LoginNeeded,
            ),
            // A stored key with the opt-in off: the remedy of a login (the
            // L5 run of 15 December 2026).
            (
                ProviderError::NoSubscription {
                    provider: p.clone(),
                    name: "P CLI".into(),
                    login_command: "x login".into(),
                    credential: CredentialState::ApiKey,
                },
                MemberErrorKind::LoginNeeded,
            ),
            // Another credential, or a state that the app cannot read: a
            // login does not help by itself.
            (
                ProviderError::NoSubscription {
                    provider: p.clone(),
                    name: "P CLI".into(),
                    login_command: "x login".into(),
                    credential: CredentialState::OtherCredential,
                },
                MemberErrorKind::Other,
            ),
            (
                ProviderError::NoSubscription {
                    provider: p,
                    name: "P CLI".into(),
                    login_command: "x login".into(),
                    credential: CredentialState::Unknown,
                },
                MemberErrorKind::Other,
            ),
        ];
        for (error, kind) in cases {
            assert_eq!(error.member_error_kind(), kind, "{error}");
        }
    }

    /// `docs/design-m4.md`, section 6.3: the texts name the provider and the
    /// login command of the catalog. The text of a missing login names the
    /// setting "Use my API key"; the text of another credential does not
    /// offer the key.
    #[test]
    fn each_route_error_has_its_own_text() {
        let error = |credential| ProviderError::NoSubscription {
            provider: ProviderId::from("p"),
            name: "P CLI".into(),
            login_command: "p login".into(),
            credential,
        };
        let login = ProviderError::LoginNeeded {
            provider: ProviderId::from("p"),
            name: "P CLI".into(),
            login_command: "p login".into(),
        }
        .to_string();
        assert_eq!(
            login,
            "P CLI has no subscription login. Run `p login`, or turn on 'Use my API key' in \
             Settings, Providers."
        );
        // A stored key with the opt-in off: the same text.
        assert_eq!(error(CredentialState::ApiKey).to_string(), login);
        let other = error(CredentialState::OtherCredential).to_string();
        assert!(other.starts_with("P CLI uses a credential that the app does not use"));
        assert!(!other.contains(API_KEY_SETTING), "{other}");
        let none = error(CredentialState::NoCredential).to_string();
        assert!(
            none.starts_with("P CLI has no login and no API key. Run `p login`."),
            "{none}"
        );
        let unknown = error(CredentialState::Unknown).to_string();
        assert!(unknown.contains("P CLI") && unknown.contains("`p login`"));
    }
}
