//! #459 (`docs/design-agent-view.md`, sections 3 and 4.1): the agent output
//! window. `open_agent_window` makes or focuses the window `agent-<member
//! id>` (main window only). `get_agent` and `read_turn` are in the agent
//! list of `command_list.rs`: each window can call them.
//!
//! Issue 1 of #459 gives the contract only: each command waits for the
//! startup, then answers `internal` with "not implemented". Issue 2 writes
//! the commands and the window check of section 3.2 (each command of the
//! agent list takes the calling `Webview`).

use tauri::{AppHandle, Runtime, State, Webview};

use super::support::ready;
use crate::error::{CommandError, ErrorKind};
use crate::model::{AgentHeader, MemberId, TranscriptTurn, TurnId};
use crate::state::CoreState;

/// The error of a command that issue 2 of #459 writes.
fn not_implemented(command: &'static str) -> CommandError {
    tracing::debug!(command, "the command is not implemented");
    CommandError::new(
        ErrorKind::Internal,
        format!("the command {command} is not implemented"),
    )
}

/// Makes the agent window of `member_id`, or focuses it when it exists
/// (section 3.1). An `async` command: it holds no lock while the window is
/// made.
///
/// # Errors
///
/// Returns a [`CommandError`].
#[tauri::command]
pub async fn open_agent_window<R: Runtime>(
    app: AppHandle<R>,
    core: State<'_, CoreState>,
    member_id: MemberId,
) -> Result<(), CommandError> {
    const COMMAND: &str = "open_agent_window";
    let _core = ready(&core, COMMAND).await?;
    let _ = (app, member_id);
    Err(not_implemented(COMMAND))
}

/// The header of the agent window: the member and its room (section 4.1).
///
/// # Errors
///
/// Returns a [`CommandError`].
#[tauri::command]
pub async fn get_agent<R: Runtime>(
    webview: Webview<R>,
    core: State<'_, CoreState>,
    member_id: MemberId,
) -> Result<AgentHeader, CommandError> {
    const COMMAND: &str = "get_agent";
    let _core = ready(&core, COMMAND).await?;
    let _ = (webview, member_id);
    Err(not_implemented(COMMAND))
}

/// One turn of `member_id` with only the rows with `idx > after_idx` (each
/// row when `None`; section 4.1).
///
/// # Errors
///
/// Returns a [`CommandError`].
#[tauri::command]
pub async fn read_turn<R: Runtime>(
    webview: Webview<R>,
    core: State<'_, CoreState>,
    member_id: MemberId,
    turn_id: TurnId,
    after_idx: Option<u32>,
) -> Result<TranscriptTurn, CommandError> {
    const COMMAND: &str = "read_turn";
    let _core = ready(&core, COMMAND).await?;
    let _ = (webview, member_id, turn_id, after_idx);
    Err(not_implemented(COMMAND))
}
