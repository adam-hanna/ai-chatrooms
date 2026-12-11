//! The settings page, group "Defaults for new agents" (`docs/design-m3.md`,
//! section 12; PRD 11.8, #52): the `app_meta` key
//! [`AGENT_DEFAULTS_KEY`](crate::model::AGENT_DEFAULTS_KEY), as JSON.

use super::{Store, StoreResult, rows};
use crate::model::{AGENT_DEFAULTS_KEY, AgentDefaults, clamp_compact_threshold};

impl Store {
    /// The defaults for new agents. A missing key or field gives the
    /// default. The threshold is clamped to its range.
    ///
    /// # Errors
    ///
    /// Returns [`StoreError::Corrupt`](super::StoreError::Corrupt) when the
    /// value is not JSON of the type.
    pub async fn agent_defaults(&self) -> StoreResult<AgentDefaults> {
        let Some(text) = self.setting(AGENT_DEFAULTS_KEY).await? else {
            return Ok(AgentDefaults::default());
        };
        let mut defaults: AgentDefaults = rows::parse_json(&text, AGENT_DEFAULTS_KEY)?;
        defaults.compact_threshold = clamp_compact_threshold(f64::from(defaults.compact_threshold));
        Ok(defaults)
    }

    /// Writes the defaults for new agents. The caller checks the range of
    /// the threshold.
    ///
    /// # Errors
    ///
    /// Returns a [`StoreError`](super::StoreError).
    pub async fn set_agent_defaults(&self, defaults: &AgentDefaults) -> StoreResult<()> {
        sqlx::query(
            "INSERT INTO app_meta (key, value) VALUES (?, ?) \
             ON CONFLICT (key) DO UPDATE SET value = excluded.value",
        )
        .bind(AGENT_DEFAULTS_KEY)
        .bind(rows::to_json(defaults, AGENT_DEFAULTS_KEY)?)
        .execute(&self.writer)
        .await?;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::super::StoreError;
    use super::super::hub::testing::open;
    use super::*;
    use crate::model::{ContextPolicy, PermissionPreset};

    async fn write_raw(store: &Store, value: &str) {
        sqlx::query("INSERT OR REPLACE INTO app_meta (key, value) VALUES (?, ?)")
            .bind(AGENT_DEFAULTS_KEY)
            .bind(value)
            .execute(&store.writer)
            .await
            .unwrap();
    }

    #[tokio::test]
    async fn agent_defaults_give_the_default_then_the_written_value() {
        let (_dir, store, _writer) = open().await;
        assert_eq!(
            store.agent_defaults().await.unwrap(),
            AgentDefaults::default()
        );
        let defaults = AgentDefaults {
            permission_preset: PermissionPreset::FullAuto,
            worker_policy: ContextPolicy::Manual,
            moderator_policy: ContextPolicy::Compact,
            compact_threshold: 60,
            worktree: false,
        };
        store.set_agent_defaults(&defaults).await.unwrap();
        assert_eq!(store.agent_defaults().await.unwrap(), defaults);
        // A second write replaces the first.
        let again = AgentDefaults {
            compact_threshold: 90,
            ..defaults
        };
        store.set_agent_defaults(&again).await.unwrap();
        assert_eq!(store.agent_defaults().await.unwrap(), again);
    }

    #[tokio::test]
    async fn a_missing_field_gives_its_default_and_a_bad_value_is_corrupt() {
        let (_dir, store, _writer) = open().await;
        write_raw(
            &store,
            r#"{"workerPolicy":"manual","compactThreshold":120}"#,
        )
        .await;
        assert_eq!(
            store.agent_defaults().await.unwrap(),
            AgentDefaults {
                worker_policy: ContextPolicy::Manual,
                compact_threshold: 95,
                ..AgentDefaults::default()
            }
        );
        write_raw(&store, "not json").await;
        assert!(matches!(
            store.agent_defaults().await,
            Err(StoreError::Corrupt(_))
        ));
    }
}
