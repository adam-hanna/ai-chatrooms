//! The settings page, group "Defaults for new agents" (`docs/design-m3.md`,
//! section 12; PRD 11.8, #52): the `app_meta` key
//! [`AGENT_DEFAULTS_KEY`](crate::model::AGENT_DEFAULTS_KEY), as JSON.
//!
//! Wave 0 (#270) gives the signatures. Each method returns
//! [`StoreError::NotImplemented`] until issue #273 writes it.

use super::{Store, StoreError, StoreResult};
use crate::model::AgentDefaults;

impl Store {
    /// The defaults for new agents. A missing key or field gives the
    /// default.
    ///
    /// # Errors
    ///
    /// Returns a [`StoreError`].
    pub async fn agent_defaults(&self) -> StoreResult<AgentDefaults> {
        Err(StoreError::NotImplemented)
    }

    /// Writes the defaults for new agents. The caller checks the range of
    /// the threshold.
    ///
    /// # Errors
    ///
    /// Returns a [`StoreError`].
    pub async fn set_agent_defaults(&self, defaults: &AgentDefaults) -> StoreResult<()> {
        let _ = defaults;
        Err(StoreError::NotImplemented)
    }
}
