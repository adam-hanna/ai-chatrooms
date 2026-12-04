//! `ProviderService`: the environment of agent processes and the status of
//! each provider (`docs/design.md`, section 6).
//!
//! Stub of wave 0 (#56). Issue #58 writes the body: the probe, the build of
//! the environment, and `refresh` (discovery, `--version`, the flag check and
//! the credential state of each factory, then `UiEvent::ProvidersChanged`).
//!
//! The stub fails closed: each provider is "not found" and not usable, and
//! `ready` fails for each provider.

use std::fmt;
use std::sync::{Arc, Mutex, PoisonError};

use super::{AgentEnv, ProviderError, ReadyProvider};
use crate::drivers::DriverFactory;
use crate::events::EventSink;
use crate::model::{CredentialState, ProviderId, ProviderInstall, ProviderStatus};
use crate::store::Store;

/// The factories, the agent environment and the provider statuses.
pub struct ProviderService {
    factories: Vec<Arc<dyn DriverFactory>>,
    env: Arc<AgentEnv>,
    statuses: Mutex<Vec<ProviderStatus>>,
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
            .finish_non_exhaustive()
    }
}

impl ProviderService {
    /// Runs the probe, builds the environment, and does the first `refresh`.
    pub async fn start(
        factories: Vec<Arc<dyn DriverFactory>>,
        _store: Store,
        _events: Arc<dyn EventSink>,
    ) -> Arc<Self> {
        let service = Arc::new(Self {
            factories,
            env: Arc::new(AgentEnv::default()),
            statuses: Mutex::new(Vec::new()),
        });
        service.refresh().await;
        service
    }

    /// Finds each CLI again, checks it, and stores and returns the statuses.
    pub async fn refresh(&self) -> Vec<ProviderStatus> {
        let statuses: Vec<ProviderStatus> = self
            .factories
            .iter()
            .map(|factory| {
                let descriptor = factory.descriptor();
                ProviderStatus {
                    id: descriptor.id.clone(),
                    display_name: descriptor.display_name.to_owned(),
                    install: ProviderInstall::NotFound,
                    missing_flags: Vec::new(),
                    credential: CredentialState::Unknown,
                    login_command: descriptor.login_command.to_owned(),
                    probe_failed: true,
                    usable: false,
                }
            })
            .collect();
        *self.statuses.lock().unwrap_or_else(PoisonError::into_inner) = statuses.clone();
        statuses
    }

    /// The statuses of the last refresh.
    pub fn statuses(&self) -> Vec<ProviderStatus> {
        self.statuses
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .clone()
    }

    /// The environment of agent processes.
    pub fn env(&self) -> Arc<AgentEnv> {
        Arc::clone(&self.env)
    }

    /// Fails unless the provider is installed, has each flag, and is on the
    /// subscription login.
    ///
    /// # Errors
    ///
    /// Returns a [`ProviderError`]. The stub of wave 0 returns
    /// [`ProviderError::NotFound`] for each known provider.
    pub async fn ready(&self, provider: &ProviderId) -> Result<ReadyProvider, ProviderError> {
        if self
            .factories
            .iter()
            .any(|factory| &factory.descriptor().id == provider)
        {
            Err(ProviderError::NotFound {
                provider: provider.clone(),
            })
        } else {
            Err(ProviderError::UnknownProvider(provider.clone()))
        }
    }
}
