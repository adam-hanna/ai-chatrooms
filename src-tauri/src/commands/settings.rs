//! Commands of the settings page, group "Defaults for new agents"
//! (`docs/design-m3.md`, section 12; PRD 11.8, #52). They call the store
//! directly (section 2).
//!
//! M4 (`docs/design-m4.md`, sections 4.3, 9 and 14.1): the group "Defaults
//! for new rooms" (`get_room_defaults`, `set_room_defaults`). A change of a
//! default changes no room that exists (PRD 11.8).

use tauri::State;

use super::support::{hub_error, ready, store_error};
use crate::error::{CommandError, ErrorKind};
use crate::events::DataPart;
use crate::hub::validate::validate_settings;
use crate::model::{AgentDefaults, COMPACT_THRESHOLD_RANGE, RoomSettings};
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

/// Writes the defaults for new agents. Returns them.
///
/// # Errors
///
/// Returns a [`CommandError`].
#[tauri::command]
pub async fn set_agent_defaults(
    core: State<'_, CoreState>,
    defaults: AgentDefaults,
) -> Result<AgentDefaults, CommandError> {
    set_agent_defaults_with(&*ready(&core, "set_agent_defaults").await?, defaults).await
}

/// The body of [`set_agent_defaults`]. A threshold out of its range gives
/// `invalid`.
///
/// # Errors
///
/// Returns a [`CommandError`].
pub async fn set_agent_defaults_with(
    core: &Core,
    defaults: AgentDefaults,
) -> Result<AgentDefaults, CommandError> {
    const COMMAND: &str = "set_agent_defaults";
    tracing::debug!(command = COMMAND, "command");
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
    core.store()
        .set_agent_defaults(&defaults)
        .await
        .map_err(|error| store_error(COMMAND, error))?;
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
