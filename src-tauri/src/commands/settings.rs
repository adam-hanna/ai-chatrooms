//! Commands of the settings page, group "Defaults for new agents"
//! (`docs/design-m3.md`, section 12; PRD 11.8, #52). They call the store
//! directly (section 2).
//!
//! M4 (`docs/design-m4.md`, sections 4.3, 9 and 14.1): the group "Defaults
//! for new rooms" (`get_room_defaults`, `set_room_defaults`). A change of a
//! default changes no room that exists (PRD 11.8).
//!
//! Phone issue 1.3 (`docs/design-phone.md`, section 11.2):
//! `set_agent_defaults` takes the preset that the form loaded
//! (`expectedPreset`). The store compares it with the stored preset in the
//! transaction of its write.

use tauri::State;

use super::support::{hub_error, ready, store_error};
use crate::error::{CommandError, ErrorKind};
use crate::events::DataPart;
use crate::hub::HubError;
use crate::hub::validate::validate_settings;
use crate::model::{AgentDefaults, COMPACT_THRESHOLD_RANGE, PermissionPreset, RoomSettings};
use crate::state::{Core, CoreState};

/// The defaults for new agents.
///
/// # Errors
///
/// Returns a [`CommandError`].
#[tauri::command]
pub async fn get_agent_defaults(core: State<'_, CoreState>) -> Result<AgentDefaults, CommandError> {
    get_agent_defaults_with(&*ready(&core, "get_agent_defaults").await?).await
}

/// The body of [`get_agent_defaults`].
///
/// # Errors
///
/// Returns a [`CommandError`].
pub async fn get_agent_defaults_with(core: &Core) -> Result<AgentDefaults, CommandError> {
    const COMMAND: &str = "get_agent_defaults";
    tracing::debug!(command = COMMAND, "command");
    core.store()
        .agent_defaults()
        .await
        .map_err(|error| store_error(COMMAND, error))
}

/// Writes the defaults for new agents. Returns them. `expected_preset` is
/// the preset that the form loaded (`get_agent_defaults`).
///
/// # Errors
///
/// Returns a [`CommandError`].
#[tauri::command]
pub async fn set_agent_defaults(
    core: State<'_, CoreState>,
    defaults: AgentDefaults,
    expected_preset: PermissionPreset,
) -> Result<AgentDefaults, CommandError> {
    set_agent_defaults_with(
        &*ready(&core, "set_agent_defaults").await?,
        defaults,
        expected_preset,
    )
    .await
}

/// The body of [`set_agent_defaults`]. A threshold out of its range gives
/// `invalid`.
///
/// # Errors
///
/// Returns a [`CommandError`]. The kind is `conflict`, with the text of
/// [`HubError::Changed`], when the stored preset is not `expected_preset`:
/// then the core wrote nothing and sends no `data://changed`.
pub async fn set_agent_defaults_with(
    core: &Core,
    defaults: AgentDefaults,
    expected_preset: PermissionPreset,
) -> Result<AgentDefaults, CommandError> {
    const COMMAND: &str = "set_agent_defaults";
    tracing::debug!(command = COMMAND, expected = ?expected_preset, "command");
    if !COMPACT_THRESHOLD_RANGE.contains(&defaults.compact_threshold) {
        return Err(CommandError::new(
            ErrorKind::Invalid,
            format!(
                "the compaction threshold must be from {} to {} percent",
                COMPACT_THRESHOLD_RANGE.start(),
                COMPACT_THRESHOLD_RANGE.end()
            ),
        ));
    }
    let written = core
        .store()
        .set_agent_defaults(&defaults, expected_preset)
        .await
        .map_err(|error| store_error(COMMAND, error))?;
    if !written {
        return Err(hub_error(COMMAND, HubError::Changed));
    }
    core.data_changed(DataPart::AgentDefaults);
    Ok(defaults)
}

/// M4: the defaults for new rooms (the guardrail limits of PRD 7.5). The
/// wizard fills a new room with them.
///
/// # Errors
///
/// Returns a [`CommandError`].
#[tauri::command]
pub async fn get_room_defaults(core: State<'_, CoreState>) -> Result<RoomSettings, CommandError> {
    get_room_defaults_with(&*ready(&core, "get_room_defaults").await?).await
}

/// The body of [`get_room_defaults`]. A stored value out of the ranges of
/// the room settings gives the default.
///
/// # Errors
///
/// Returns a [`CommandError`].
pub async fn get_room_defaults_with(core: &Core) -> Result<RoomSettings, CommandError> {
    const COMMAND: &str = "get_room_defaults";
    tracing::debug!(command = COMMAND, "command");
    let stored = core
        .store()
        .room_defaults()
        .await
        .map_err(|error| store_error(COMMAND, error))?;
    // A stored value out of its range (an edit by hand) gives the default,
    // as a value that does not parse (section 4.3), so that the wizard never
    // gets a value that the hub refuses.
    if let Err(error) = validate_settings(&stored) {
        tracing::warn!(command = COMMAND, %error, "the stored room defaults are out of range; the defaults apply");
        return Ok(RoomSettings::default());
    }
    Ok(stored)
}

/// M4: writes the defaults for new rooms.
///
/// # Errors
///
/// Returns a [`CommandError`].
#[tauri::command]
pub async fn set_room_defaults(
    core: State<'_, CoreState>,
    settings: RoomSettings,
) -> Result<(), CommandError> {
    set_room_defaults_with(&*ready(&core, "set_room_defaults").await?, settings).await
}

/// The body of [`set_room_defaults`]. A value out of the range of the room
/// settings dialog gives `invalid`, with the text of the hub that names the
/// field and its range.
///
/// # Errors
///
/// Returns a [`CommandError`].
pub async fn set_room_defaults_with(
    core: &Core,
    settings: RoomSettings,
) -> Result<(), CommandError> {
    const COMMAND: &str = "set_room_defaults";
    tracing::debug!(command = COMMAND, "command");
    validate_settings(&settings).map_err(|error| hub_error(COMMAND, error))?;
    core.store()
        .set_room_defaults(&settings)
        .await
        .map_err(|error| store_error(COMMAND, error))?;
    core.data_changed(DataPart::RoomDefaults);
    Ok(())
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeMap;
    use std::sync::Arc;

    use super::*;
    use crate::cli_env::ProviderOptions;
    use crate::events::{RecordingSink, UiEvent};
    use crate::model::ContextPolicy;
    use crate::state::CoreConfig;

    /// The text of the conflict error (`docs/design-phone.md`, section 11.2).
    const CHANGED: &str = "This changed in the meantime. Look at the new values and try again.";

    async fn core(data: &std::path::Path, sink: Arc<RecordingSink>) -> Core {
        let config = CoreConfig::new(
            "test",
            "9.8.7",
            data,
            Vec::new(),
            sink,
            ProviderOptions::for_fake_providers(BTreeMap::new(), &[]),
        );
        Core::start_with(config).await.unwrap()
    }

    fn data_events(sink: &RecordingSink) -> usize {
        sink.events()
            .iter()
            .filter(|event| {
                matches!(event, UiEvent::DataChanged(changed) if changed.part == DataPart::AgentDefaults)
            })
            .count()
    }

    /// Phone issue 1.3 (`docs/design-phone.md`, section 11.2): a stale
    /// `set_agent_defaults` with Full auto writes nothing, gives `conflict`
    /// and sends no `data://changed`. Two forms of one window give the same
    /// result. A save with the stored preset works as before.
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn a_stale_save_of_the_agent_defaults_gives_conflict_and_writes_nothing() {
        let dir = tempfile::tempdir().unwrap();
        let sink = Arc::new(RecordingSink::default());
        let core = core(dir.path(), sink.clone()).await;
        let full_auto = AgentDefaults {
            permission_preset: PermissionPreset::FullAuto,
            ..AgentDefaults::default()
        };

        // Nothing is stored: the stored preset is the default.
        let error = set_agent_defaults_with(&core, full_auto.clone(), PermissionPreset::Ask)
            .await
            .unwrap_err();
        assert_eq!(error.kind, ErrorKind::Conflict);
        assert_eq!(error.message, CHANGED);
        assert_eq!(
            get_agent_defaults_with(&core).await.unwrap(),
            AgentDefaults::default()
        );
        assert_eq!(data_events(&sink), 0);

        // One window, two forms: both load the defaults. The first saves
        // Ask with another policy. The second cannot save Full auto, and
        // cannot save a field of its own with the old preset.
        let loaded = get_agent_defaults_with(&core).await.unwrap();
        let first = AgentDefaults {
            permission_preset: PermissionPreset::Ask,
            worker_policy: ContextPolicy::Manual,
            ..loaded.clone()
        };
        set_agent_defaults_with(&core, first.clone(), loaded.permission_preset)
            .await
            .unwrap();
        assert_eq!(data_events(&sink), 1);
        for stale in [
            full_auto.clone(),
            AgentDefaults {
                compact_threshold: 90,
                ..loaded.clone()
            },
        ] {
            let error = set_agent_defaults_with(&core, stale, loaded.permission_preset)
                .await
                .unwrap_err();
            assert_eq!(error.kind, ErrorKind::Conflict);
            assert_eq!(get_agent_defaults_with(&core).await.unwrap(), first);
        }
        assert_eq!(data_events(&sink), 1);

        // A threshold out of its range is `invalid` before the compare.
        let error = set_agent_defaults_with(
            &core,
            AgentDefaults {
                compact_threshold: 5,
                ..full_auto.clone()
            },
            PermissionPreset::EditWorktree,
        )
        .await
        .unwrap_err();
        assert_eq!(error.kind, ErrorKind::Invalid);

        // A form that loaded the stored preset saves Full auto.
        let current = get_agent_defaults_with(&core).await.unwrap();
        let saved = set_agent_defaults_with(&core, full_auto.clone(), current.permission_preset)
            .await
            .unwrap();
        assert_eq!(saved, full_auto);
        assert_eq!(get_agent_defaults_with(&core).await.unwrap(), full_auto);
        assert_eq!(data_events(&sink), 2);
        core.shutdown().await;
    }
}
