//! The settings page, group "Defaults for new agents" (`docs/design-m3.md`,
//! section 12; PRD 11.8, #52): the `app_meta` key
//! [`AGENT_DEFAULTS_KEY`](crate::model::AGENT_DEFAULTS_KEY), as JSON.

use super::{Store, StoreError, StoreResult, rows};
use crate::model::{AGENT_DEFAULTS_KEY, AgentDefaults, clamp_compact_threshold};

/// The JSON name of `AgentDefaults::compact_threshold`.
const THRESHOLD_FIELD: &str = "compactThreshold";

impl Store {
    /// The defaults for new agents. A missing key or field gives the
    /// default. The threshold is read as a number, rounded and clamped to
    /// its range, as the row mapping of `members.compact_threshold` does.
    ///
    /// # Errors
    ///
    /// Returns [`StoreError::Corrupt`](super::StoreError::Corrupt) when the
    /// value is not JSON of the type.
    pub async fn agent_defaults(&self) -> StoreResult<AgentDefaults> {
        let Some(text) = self.setting(AGENT_DEFAULTS_KEY).await? else {
            return Ok(AgentDefaults::default());
        };
        let mut value: serde_json::Value = rows::parse_json(&text, AGENT_DEFAULTS_KEY)?;
        // A number that is not a `u8` (300, 74.6) does not fail the read.
        let threshold =
            value
                .as_object_mut()
                .and_then(|fields| match fields.get(THRESHOLD_FIELD) {
                    Some(serde_json::Value::Number(number)) => {
                        let number = number.as_f64();
                        fields.remove(THRESHOLD_FIELD);
                        number
                    }
                    _ => None,
                });
        let mut defaults: AgentDefaults = serde_json::from_value(value)
            .map_err(|error| StoreError::Corrupt(format!("{AGENT_DEFAULTS_KEY}: {error}")))?;
        defaults.compact_threshold = clamp_compact_threshold(
            threshold.unwrap_or_else(|| f64::from(defaults.compact_threshold)),
        );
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
            roles: Default::default(),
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
        for (stored, read) in [("300", 95), ("74.6", 75), ("10", 50)] {
            write_raw(&store, &format!(r#"{{"compactThreshold":{stored}}}"#)).await;
            assert_eq!(
                store.agent_defaults().await.unwrap().compact_threshold,
                read,
                "{stored}"
            );
        }
        // The field name is the serde name of the type.
        assert!(
            serde_json::to_value(AgentDefaults::default())
                .unwrap()
                .get(THRESHOLD_FIELD)
                .is_some()
        );
        write_raw(&store, r#"{"compactThreshold":"high"}"#).await;
        assert!(matches!(
            store.agent_defaults().await,
            Err(StoreError::Corrupt(_))
        ));
        write_raw(&store, "not json").await;
        assert!(matches!(
            store.agent_defaults().await,
            Err(StoreError::Corrupt(_))
        ));
    }
}
