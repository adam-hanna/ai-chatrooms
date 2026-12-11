//! Commands of the settings page, group "Defaults for new agents"
//! (`docs/design-m3.md`, section 12; PRD 11.8, #52). They call the store
//! directly (section 2).

use tauri::State;

use super::support::{ready, store_error};
use crate::error::{CommandError, ErrorKind};
use crate::model::{AgentDefaults, COMPACT_THRESHOLD_RANGE};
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
    Ok(defaults)
}
