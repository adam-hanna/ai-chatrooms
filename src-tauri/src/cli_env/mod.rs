//! The environment and the executable of each agent process, and the status of
//! each provider (`docs/design.md`, section 6; PRD 5, "Agent process
//! environment").
//!
//! An app that Finder starts does not have the `PATH` of the user. This module
//! probes the login shell one time, builds one environment for all agent
//! processes, finds each CLI by its full path, checks its flags and asks its
//! factory for the credential state.
//!
//! This module knows no provider. Names, flags, route variables and the
//! credential check come from each `DriverFactory`. Never log a value of the
//! environment: log the shell, the count and the time.
//!
//! This file is the contract. Issue #58 writes `probe.rs`, `build.rs`,
//! `discover.rs`, `help.rs` and `service.rs`.

use std::collections::BTreeMap;
use std::ffi::{OsStr, OsString};
use std::fmt;
use std::path::PathBuf;
use std::sync::Arc;
use std::time::Duration;

use crate::drivers::DriverFactory;
use crate::model::{CredentialState, MemberErrorKind, ProviderId};

pub mod build;
pub mod discover;
pub mod help;
pub mod probe;
pub mod service;

pub use build::build_agent_env;
pub use discover::discover;
pub use help::missing_flags;
pub use probe::probe_login_shell;
pub use service::ProviderService;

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
    #[error("{provider} needs a login: run {login_command}")]
    LoginNeeded {
        provider: ProviderId,
        login_command: String,
    },
    /// M1 starts an agent only on the subscription login (`docs/design.md`,
    /// section 2.2).
    #[error("{provider} is not on the subscription login (credential state: {credential})")]
    NoSubscription {
        provider: ProviderId,
        credential: CredentialState,
    },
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
            Self::LoginNeeded { .. }
            | Self::NoSubscription {
                credential: CredentialState::LoginNeeded | CredentialState::NoCredential,
                ..
            } => MemberErrorKind::LoginNeeded,
            Self::NoSubscription { .. } => MemberErrorKind::Other,
        }
    }
}

/// A provider that can start an agent now.
#[derive(Clone)]
pub struct ReadyProvider {
    pub factory: Arc<dyn DriverFactory>,
    /// The full path of the CLI.
    pub executable: PathBuf,
}

impl fmt::Debug for ReadyProvider {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("ReadyProvider")
            .field("provider", &self.factory.descriptor().id)
            .field("executable", &self.executable)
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
                    login_command: "x login".into(),
                },
                MemberErrorKind::LoginNeeded,
            ),
            (
                ProviderError::NoSubscription {
                    provider: p.clone(),
                    credential: CredentialState::NoCredential,
                },
                MemberErrorKind::LoginNeeded,
            ),
            (
                ProviderError::NoSubscription {
                    provider: p,
                    credential: CredentialState::ApiKey,
                },
                MemberErrorKind::Other,
            ),
        ];
        for (error, kind) in cases {
            assert_eq!(error.member_error_kind(), kind, "{error}");
        }
    }
}
