//! The settings page, group "Defaults for new agents" (`docs/design-m3.md`,
//! section 12; PRD 11.8, #52): the `app_meta` key
//! [`AGENT_DEFAULTS_KEY`](crate::model::AGENT_DEFAULTS_KEY), as JSON.
//!
//! M4 (`docs/design-m4.md`, section 4.3): the keys [`ROOM_DEFAULTS_KEY`],
//! [`PROVIDER_SETTINGS_KEY`] and [`NOTIFICATION_SETTINGS_KEY`], as JSON. A
//! missing key gives the `Default`. A value that does not parse gives the
//! `Default` and a warning in the log, with the key and no value. (The M3
//! key keeps its M3 rule: a bad value is `Corrupt`.)
//!
//! The updater (`docs/design-updater.md`, section 5.2): the key
//! [`UPDATE_SETTINGS_KEY`]. A missing key gives the `Default`, but a value
//! that does not parse gives [`UpdateSettings::OFF`], so that the app sends
//! no request when it cannot read the switch.

use serde::Serialize;
use serde::de::DeserializeOwned;

use super::{Store, StoreError, StoreResult, rows};
use crate::model::{
    AGENT_DEFAULTS_KEY, AgentDefaults, NotificationSettings, PermissionPreset, ProviderSettings,
    RoomSettings, UpdateSettings, clamp_compact_threshold,
};

/// M4: the `app_meta` key of the defaults for new rooms (`RoomSettings`).
pub const ROOM_DEFAULTS_KEY: &str = "settings.room_defaults";
/// M4: the `app_meta` key of the provider settings (decision 1).
pub const PROVIDER_SETTINGS_KEY: &str = "settings.providers";
/// M4: the `app_meta` key of the notification settings (decision 6).
pub const NOTIFICATION_SETTINGS_KEY: &str = "settings.notifications";
/// The updater: the `app_meta` key of [`UpdateSettings`]
/// (`docs/design-updater.md`, section 5.2).
pub const UPDATE_SETTINGS_KEY: &str = "settings.updates";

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
        parse_agent_defaults(self.setting(AGENT_DEFAULTS_KEY).await?.as_deref())
    }

    /// Writes the defaults for new agents when the stored preset is
    /// `expected_preset`, the preset that the form loaded (phone issue 1.3;
    /// `docs/design-phone.md`, section 11.2). The read, the compare and the
    /// write are one transaction with `BEGIN IMMEDIATE` on the write
    /// connection, so no other write comes between them. Returns `false`,
    /// and writes nothing, when the stored preset differs. The caller checks
    /// the range of the threshold.
    ///
    /// The role defaults (`roles`) hold no preset, so the one preset of the
    /// defaults is the only value to compare.
    ///
    /// # Errors
    ///
    /// Returns a [`StoreError`](super::StoreError):
    /// [`StoreError::Corrupt`] when the stored value is not JSON of the type
    /// (as [`Store::agent_defaults`]). Then the store writes nothing.
    pub async fn set_agent_defaults(
        &self,
        defaults: &AgentDefaults,
        expected_preset: PermissionPreset,
    ) -> StoreResult<bool> {
        let json = rows::to_json(defaults, AGENT_DEFAULTS_KEY)?;
        let mut tx = rows::begin_write(&self.writer).await?;
        let stored: Option<String> = sqlx::query_scalar("SELECT value FROM app_meta WHERE key = ?")
            .bind(AGENT_DEFAULTS_KEY)
            .fetch_optional(&mut *tx)
            .await?;
        let stored = parse_agent_defaults(stored.as_deref())?;
        if stored.permission_preset != expected_preset {
            // The drop of `tx` rolls back. Nothing was written.
            return Ok(false);
        }
        sqlx::query(
            "INSERT INTO app_meta (key, value) VALUES (?, ?) \
             ON CONFLICT (key) DO UPDATE SET value = excluded.value",
        )
        .bind(AGENT_DEFAULTS_KEY)
        .bind(json)
        .execute(&mut *tx)
        .await?;
        tx.commit().await?;
        Ok(true)
    }

    // A number that is not a `u8` (300, 74.6) does not fail the read.

    // ---- M4 (`docs/design-m4.md`, section 4.3) ----

    /// The defaults for new rooms. The wizard reads them.
    ///
    /// # Errors
    ///
    /// Returns a [`StoreError`] when the read fails. A bad value gives the
    /// default.
    pub async fn room_defaults(&self) -> StoreResult<RoomSettings> {
        self.lenient_setting(ROOM_DEFAULTS_KEY).await
    }

    /// Writes the defaults for new rooms. The caller checks the ranges.
    ///
    /// # Errors
    ///
    /// Returns a [`StoreError`].
    pub async fn set_room_defaults(&self, settings: &RoomSettings) -> StoreResult<()> {
        self.write_setting(ROOM_DEFAULTS_KEY, settings).await
    }

    /// The provider settings (decision 1). `cli_env` reads them at each
    /// `ready` and `refresh`.
    ///
    /// # Errors
    ///
    /// Returns a [`StoreError`] when the read fails. A bad value gives the
    /// default: no provider uses an API key.
    pub async fn provider_settings(&self) -> StoreResult<ProviderSettings> {
        self.lenient_setting(PROVIDER_SETTINGS_KEY).await
    }

    /// Writes the provider settings.
    ///
    /// # Errors
    ///
    /// Returns a [`StoreError`].
    pub async fn set_provider_settings(&self, settings: &ProviderSettings) -> StoreResult<()> {
        self.write_setting(PROVIDER_SETTINGS_KEY, settings).await
    }

    /// The notification settings (decision 6). `notify` reads them at each
    /// notice.
    ///
    /// # Errors
    ///
    /// Returns a [`StoreError`] when the read fails. A bad value gives the
    /// default.
    pub async fn notification_settings(&self) -> StoreResult<NotificationSettings> {
        self.lenient_setting(NOTIFICATION_SETTINGS_KEY).await
    }

    /// Writes the notification settings.
    ///
    /// # Errors
    ///
    /// Returns a [`StoreError`].
    pub async fn set_notification_settings(
        &self,
        settings: &NotificationSettings,
    ) -> StoreResult<()> {
        self.write_setting(NOTIFICATION_SETTINGS_KEY, settings)
            .await
    }

    /// The settings of the updater (`docs/design-updater.md`, section 5.2).
    /// The updater reads them before each request.
    ///
    /// # Errors
    ///
    /// Returns a [`StoreError`] when the read fails: then the caller sends no
    /// request. A missing key gives the default. A value that does not parse
    /// gives [`UpdateSettings::OFF`], with a warning that names only the key.
    pub async fn update_settings(&self) -> StoreResult<UpdateSettings> {
        let Some(text) = self.setting(UPDATE_SETTINGS_KEY).await? else {
            return Ok(UpdateSettings::default());
        };
        match serde_json::from_str(&text) {
            Ok(value) => Ok(value),
            Err(error) => {
                tracing::warn!(
                    key = UPDATE_SETTINGS_KEY,
                    line = error.line(),
                    column = error.column(),
                    "a setting does not parse; the app checks for no update"
                );
                Ok(UpdateSettings::OFF)
            }
        }
    }

    /// Writes the settings of the updater.
    ///
    /// # Errors
    ///
    /// Returns a [`StoreError`].
    pub async fn set_update_settings(&self, settings: &UpdateSettings) -> StoreResult<()> {
        self.write_setting(UPDATE_SETTINGS_KEY, settings).await
    }

    /// The value of an M4 key: the `Default` for a missing key, and for a
    /// value that does not parse (with a warning that names only the key).
    async fn lenient_setting<T: DeserializeOwned + Default>(&self, key: &str) -> StoreResult<T> {
        let Some(text) = self.setting(key).await? else {
            return Ok(T::default());
        };
        match serde_json::from_str(&text) {
            Ok(value) => Ok(value),
            Err(error) => {
                // The error names a line and a column; it holds no value.
                tracing::warn!(
                    key,
                    line = error.line(),
                    column = error.column(),
                    "a setting does not parse; the default applies"
                );
                Ok(T::default())
            }
        }
    }

    /// M4 (issue 3.2, `docs/design-m4.md`, section 6.2): writes one
    /// `app_meta` key as plain text, for example the CLI path setting
    /// `cli.path.<provider id>` that `Store::setting` reads. A second write
    /// replaces the first.
    ///
    /// # Errors
    ///
    /// Returns a [`StoreError`].
    pub async fn set_setting_text(&self, key: &str, value: &str) -> StoreResult<()> {
        sqlx::query(
            "INSERT INTO app_meta (key, value) VALUES (?, ?) \
             ON CONFLICT (key) DO UPDATE SET value = excluded.value",
        )
        .bind(key)
        .bind(value)
        .execute(&self.writer)
        .await?;
        Ok(())
    }

    /// M4 (issue 3.2): removes one `app_meta` key. Returns true when the key
    /// existed.
    ///
    /// # Errors
    ///
    /// Returns a [`StoreError`].
    pub async fn remove_setting(&self, key: &str) -> StoreResult<bool> {
        let done = sqlx::query("DELETE FROM app_meta WHERE key = ?")
            .bind(key)
            .execute(&self.writer)
            .await?;
        Ok(done.rows_affected() > 0)
    }

    /// Writes one `app_meta` key as JSON. A second write replaces the first.
    async fn write_setting<T: Serialize>(&self, key: &str, value: &T) -> StoreResult<()> {
        sqlx::query(
            "INSERT INTO app_meta (key, value) VALUES (?, ?) \
             ON CONFLICT (key) DO UPDATE SET value = excluded.value",
        )
        .bind(key)
        .bind(rows::to_json(value, key)?)
        .execute(&self.writer)
        .await?;
        Ok(())
    }
}

/// The defaults for new agents from the stored text of
/// [`AGENT_DEFAULTS_KEY`]. `None` (no key) and a missing field give the
/// default. The threshold is read as a number, rounded and clamped to its
/// range, as the row mapping of `members.compact_threshold` does.
fn parse_agent_defaults(text: Option<&str>) -> StoreResult<AgentDefaults> {
    let Some(text) = text else {
        return Ok(AgentDefaults::default());
    };
    let mut value: serde_json::Value = rows::parse_json(text, AGENT_DEFAULTS_KEY)?;
    let threshold = value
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
    defaults.compact_threshold =
        clamp_compact_threshold(threshold.unwrap_or_else(|| f64::from(defaults.compact_threshold)));
    Ok(defaults)
}

#[cfg(test)]
mod tests {
    use super::super::hub::testing::open;
    use super::*;
    use crate::model::ContextPolicy;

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
        // No key: the stored preset is the default, Edit in worktree.
        assert!(
            store
                .set_agent_defaults(&defaults, PermissionPreset::EditWorktree)
                .await
                .unwrap()
        );
        assert_eq!(store.agent_defaults().await.unwrap(), defaults);
        // A second write replaces the first.
        let again = AgentDefaults {
            compact_threshold: 90,
            ..defaults.clone()
        };
        assert!(
            store
                .set_agent_defaults(&again, PermissionPreset::FullAuto)
                .await
                .unwrap()
        );
        assert_eq!(store.agent_defaults().await.unwrap(), again);
    }

    /// Phone issue 1.3 (`docs/design-phone.md`, section 11.2): a write with
    /// a preset that is not the stored preset writes nothing, also with no
    /// key and also when the new value has the stored preset.
    #[tokio::test]
    async fn a_write_with_another_expected_preset_writes_nothing() {
        let (_dir, store, _writer) = open().await;
        let full_auto = AgentDefaults {
            permission_preset: PermissionPreset::FullAuto,
            compact_threshold: 60,
            ..AgentDefaults::default()
        };
        // No key: a form that loaded Ask is stale.
        assert!(
            !store
                .set_agent_defaults(&full_auto, PermissionPreset::Ask)
                .await
                .unwrap()
        );
        assert_eq!(store.setting(AGENT_DEFAULTS_KEY).await.unwrap(), None);

        let ask = AgentDefaults {
            permission_preset: PermissionPreset::Ask,
            ..AgentDefaults::default()
        };
        assert!(
            store
                .set_agent_defaults(&ask, PermissionPreset::EditWorktree)
                .await
                .unwrap()
        );
        // The stored preset is Ask now: a form that loaded Edit in worktree
        // cannot write Full auto, and cannot write Ask with other fields.
        for stale in [
            full_auto.clone(),
            AgentDefaults {
                compact_threshold: 90,
                ..ask.clone()
            },
        ] {
            assert!(
                !store
                    .set_agent_defaults(&stale, PermissionPreset::EditWorktree)
                    .await
                    .unwrap()
            );
            assert_eq!(store.agent_defaults().await.unwrap(), ask);
        }
        // A stored value that is not JSON of the type is `Corrupt`, and
        // stays.
        write_raw(&store, "not json").await;
        assert!(matches!(
            store
                .set_agent_defaults(&full_auto, PermissionPreset::Ask)
                .await,
            Err(StoreError::Corrupt(_))
        ));
        assert_eq!(
            store.setting(AGENT_DEFAULTS_KEY).await.unwrap().as_deref(),
            Some("not json")
        );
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

    async fn write_key(store: &Store, key: &str, value: &str) {
        sqlx::query("INSERT OR REPLACE INTO app_meta (key, value) VALUES (?, ?)")
            .bind(key)
            .bind(value)
            .execute(&store.writer)
            .await
            .unwrap();
    }

    #[tokio::test]
    async fn the_m4_keys_give_the_default_then_the_written_value() {
        let (_dir, store, _writer) = open().await;
        assert_eq!(
            store.room_defaults().await.unwrap(),
            RoomSettings::default()
        );
        assert_eq!(
            store.provider_settings().await.unwrap(),
            ProviderSettings::default()
        );
        assert_eq!(
            store.notification_settings().await.unwrap(),
            NotificationSettings::default()
        );

        let room = RoomSettings {
            depth_cap: Some(5),
            turn_budget: Some(40),
            ..RoomSettings::default()
        };
        store.set_room_defaults(&room).await.unwrap();
        assert_eq!(store.room_defaults().await.unwrap(), room);
        // Issue #447: a default with no limit reads back with no limit.
        let unlimited = RoomSettings {
            turns_per_agent_per_hour: None,
            depth_cap: None,
            ..room
        };
        store.set_room_defaults(&unlimited).await.unwrap();
        assert_eq!(store.room_defaults().await.unwrap(), unlimited);
        store.set_room_defaults(&room).await.unwrap();
        assert_eq!(store.room_defaults().await.unwrap(), room);

        let mut providers = ProviderSettings::default();
        providers
            .api_key_fallback
            .insert(crate::model::ProviderId::from("p"), true);
        store.set_provider_settings(&providers).await.unwrap();
        assert_eq!(store.provider_settings().await.unwrap(), providers);

        let notifications = NotificationSettings {
            approval: false,
            quiet: true,
            ..NotificationSettings::default()
        };
        store
            .set_notification_settings(&notifications)
            .await
            .unwrap();
        assert_eq!(store.notification_settings().await.unwrap(), notifications);

        // A second write replaces the first, and the keys do not mix.
        let again = NotificationSettings {
            api_key_route: false,
            ..notifications
        };
        store.set_notification_settings(&again).await.unwrap();
        assert_eq!(store.notification_settings().await.unwrap(), again);
        assert_eq!(store.room_defaults().await.unwrap(), room);
        assert_eq!(store.provider_settings().await.unwrap(), providers);
        assert_eq!(
            store.agent_defaults().await.unwrap(),
            AgentDefaults::default()
        );
    }

    /// The updater (`docs/design-updater.md`, section 5.2): the default,
    /// a write, a second write and the other keys.
    #[tokio::test]
    async fn the_update_settings_give_the_default_then_the_written_value() {
        let (_dir, store, _writer) = open().await;
        let default = store.update_settings().await.unwrap();
        assert_eq!(default, UpdateSettings::default());
        assert_eq!(default.auto_check, crate::model::DEFAULT_UPDATE_AUTO_CHECK);
        assert_eq!(default.skipped_version, None);

        let off = UpdateSettings {
            auto_check: false,
            skipped_version: Some("0.3.0".into()),
        };
        store.set_update_settings(&off).await.unwrap();
        assert_eq!(store.update_settings().await.unwrap(), off);
        // The stored JSON has the form of the design.
        assert_eq!(
            store.setting(UPDATE_SETTINGS_KEY).await.unwrap().unwrap(),
            r#"{"autoCheck":false,"skippedVersion":"0.3.0"}"#
        );
        let on = UpdateSettings {
            auto_check: true,
            ..off
        };
        store.set_update_settings(&on).await.unwrap();
        assert_eq!(store.update_settings().await.unwrap(), on);
        // The keys do not mix.
        assert_eq!(
            store.notification_settings().await.unwrap(),
            NotificationSettings::default()
        );
    }

    /// A stored value that does not parse turns the check off: when the
    /// switch cannot be read, the app sends no request (section 5.2). A
    /// missing field gives its default.
    #[tokio::test]
    async fn a_bad_update_setting_turns_the_check_off() {
        let (_dir, store, _writer) = open().await;
        for bad in ["not json", r#"{"autoCheck":"yes"}"#, "null", "true"] {
            write_key(&store, UPDATE_SETTINGS_KEY, bad).await;
            assert_eq!(
                store.update_settings().await.unwrap(),
                UpdateSettings::OFF,
                "{bad}"
            );
        }
        write_key(&store, UPDATE_SETTINGS_KEY, r#"{"skippedVersion":"0.4.0"}"#).await;
        assert_eq!(
            store.update_settings().await.unwrap(),
            UpdateSettings {
                skipped_version: Some("0.4.0".into()),
                ..UpdateSettings::default()
            }
        );
        write_key(&store, UPDATE_SETTINGS_KEY, r#"{"autoCheck":false}"#).await;
        assert_eq!(store.update_settings().await.unwrap(), UpdateSettings::OFF);
        // A write after a bad value replaces it.
        store
            .set_update_settings(&UpdateSettings::default())
            .await
            .unwrap();
        assert_eq!(
            store.update_settings().await.unwrap(),
            UpdateSettings::default()
        );
    }

    #[tokio::test]
    async fn an_m4_key_that_does_not_parse_gives_the_default() {
        let (_dir, store, _writer) = open().await;
        for key in [
            ROOM_DEFAULTS_KEY,
            PROVIDER_SETTINGS_KEY,
            NOTIFICATION_SETTINGS_KEY,
        ] {
            write_key(&store, key, "not json").await;
        }
        assert_eq!(
            store.room_defaults().await.unwrap(),
            RoomSettings::default()
        );
        assert_eq!(
            store.provider_settings().await.unwrap(),
            ProviderSettings::default()
        );
        assert_eq!(
            store.notification_settings().await.unwrap(),
            NotificationSettings::default()
        );
        // A value of the wrong type also gives the default.
        write_key(&store, ROOM_DEFAULTS_KEY, r#"{"depthCap":"deep"}"#).await;
        assert_eq!(
            store.room_defaults().await.unwrap(),
            RoomSettings::default()
        );
        // A missing field gives its default (`serde(default)` on each type).
        write_key(&store, NOTIFICATION_SETTINGS_KEY, r#"{"quiet":true}"#).await;
        assert_eq!(
            store.notification_settings().await.unwrap(),
            NotificationSettings {
                quiet: true,
                ..NotificationSettings::default()
            }
        );
        write_key(&store, ROOM_DEFAULTS_KEY, r#"{"depthCap":7}"#).await;
        assert_eq!(
            store.room_defaults().await.unwrap(),
            RoomSettings {
                depth_cap: Some(7),
                ..RoomSettings::default()
            }
        );
        write_key(&store, PROVIDER_SETTINGS_KEY, "{}").await;
        assert_eq!(
            store.provider_settings().await.unwrap(),
            ProviderSettings::default()
        );
    }
}
