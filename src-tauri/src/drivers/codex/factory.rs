//! The factory of the Codex driver: `new_factory` and the `ProviderDescriptor`.
//!
//! Stub of wave 0 (#56). Issue #67 writes it: the full descriptor, the
//! credential check and `create`. Until then the factory fails closed: the
//! credential state is `Unknown`, and `create` returns
//! `DriverError::Unsupported`.

use std::path::Path;
use std::sync::Arc;

use async_trait::async_trait;

use crate::cli_env::AgentEnv;
use crate::drivers::{
    AgentDriver, CredentialState, DriverContext, DriverError, DriverFactory, DriverResult,
    ProviderDescriptor,
};
use crate::model::ProviderId;

/// Makes the factory of the Codex driver. `state.rs` calls it.
pub fn new_factory() -> Arc<dyn DriverFactory> {
    Arc::new(CodexFactory {
        descriptor: ProviderDescriptor {
            id: ProviderId::from("codex"),
            display_name: "Codex",
            executable_name: "codex",
            version_args: &["--version"],
            help_args: &[],
            required_flags: &[],
            undeclared_flags: &[],
            route_variables: &[],
            login_command: "",
        },
    })
}

struct CodexFactory {
    descriptor: ProviderDescriptor,
}

#[async_trait]
impl DriverFactory for CodexFactory {
    fn descriptor(&self) -> &ProviderDescriptor {
        &self.descriptor
    }

    async fn credential_state(&self, _executable: &Path, _env: &AgentEnv) -> CredentialState {
        CredentialState::Unknown
    }

    async fn create(&self, _ctx: DriverContext) -> DriverResult<Box<dyn AgentDriver>> {
        Err(DriverError::Unsupported(
            "create: the Codex driver is not implemented (issue #67)",
        ))
    }
}
