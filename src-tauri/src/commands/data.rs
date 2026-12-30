//! Commands of the settings group "Data" and of the room actions Export and
//! Delete room (`docs/design-m4.md`, sections 8 and 9; PRD 11.8, 12).
//!
//! No command takes a path from the UI to write or to show: the core opens
//! the save panel itself (section 6.5), and "Show in file manager" takes only the
//! name of a known folder. The webview gets no dialog or opener permission.
//!
//! Each command waits for the core and calls a plain function `<name>_with`
//! that takes the [`Core`]. Tests with no Tauri runtime call that function:
//! [`export_room_with`] with a stand-in [`SavePanel`], [`reveal_data_dir_with`]
//! with a stand-in [`Reveal`], and [`export_room_to`] with a temporary path.

use std::path::{Component, Path, PathBuf};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use async_trait::async_trait;
use tauri::{AppHandle, Runtime, State};
use tauri_plugin_dialog::DialogExt;

use super::support::{hub_error, ready, room_not_found, store_error, supervisor_error};
use crate::bus_mcp::BusEndpoints;
use crate::error::{CommandError, ErrorKind};
use crate::export::{self, ExportError, Header, SavePanel};
use crate::hub::HubError;
use crate::logging::LOG_DIR;
use crate::model::{
    DataInfo, ExportFormat, ExportReceipt, MemberId, RoomId, RoomState, UnixMillis,
};
use crate::state::{Core, CoreState, SCRATCH_DIR};
use crate::store::DATABASE_FILE;

/// The longest time that Delete room waits for the child processes of the
/// members after `forget_room` (the drop of a driver stops its process in a
/// thread of `process/`, at most about 5 s).
const CHILD_WAIT: Duration = Duration::from_secs(10);

/// The time between two checks of the child processes.
const CHILD_RECHECK: Duration = Duration::from_millis(25);

/// The text of a core with no data directory (a test core).
const NO_DATA_DIR: &str = "the core has no data directory";

/// The paths and the size of the data (section 9, the group "Data").
///
/// # Errors
///
/// Returns a [`CommandError`].
#[tauri::command]
pub async fn get_data_info(core: State<'_, CoreState>) -> Result<DataInfo, CommandError> {
    get_data_info_with(&*ready(&core, "get_data_info").await?).await
}

/// The body of [`get_data_info`]. The size counts the database file and its
/// `-wal` file.
///
/// # Errors
///
/// Returns a [`CommandError`]: `unavailable` for a core with no data
/// directory.
pub async fn get_data_info_with(core: &Core) -> Result<DataInfo, CommandError> {
    const COMMAND: &str = "get_data_info";
    tracing::debug!(command = COMMAND, "command");
    let dir = core
        .data_dir()
        .ok_or_else(|| CommandError::unavailable(NO_DATA_DIR))?;
    let database = dir.join(DATABASE_FILE);
    let mut wal = database.clone().into_os_string();
    wal.push("-wal");
    let mut bytes = 0_u64;
    for file in [database.clone(), PathBuf::from(wal)] {
        match tokio::fs::metadata(&file).await {
            Ok(meta) => bytes = bytes.saturating_add(meta.len()),
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
            Err(error) => {
                tracing::warn!(command = COMMAND, %error, "cannot read the size of a database file");
                return Err(CommandError::new(
                    ErrorKind::Io,
                    "cannot read the size of the database",
                ));
            }
        }
    }
    Ok(DataInfo {
        database_path: database.to_string_lossy().into_owned(),
        log_dir: dir.join(LOG_DIR).to_string_lossy().into_owned(),
        database_bytes: bytes,
        // The updater: issue U2 lists the copies (`store::copy::list_copies`,
        // `docs/design-updater.md`, section 8.3).
        copies: Vec::new(),
    })
}

/// The updater: deletes each database copy (`docs/design-updater.md`,
/// section 8.3). It takes no name and no path.
///
/// # Errors
///
/// Returns a [`CommandError`]. Until issue U2: "not implemented"
/// (`internal`).
#[tauri::command]
pub async fn delete_database_copies(core: State<'_, CoreState>) -> Result<(), CommandError> {
    delete_database_copies_with(&*ready(&core, "delete_database_copies").await?).await
}

/// The body of [`delete_database_copies`].
///
/// # Errors
///
/// Returns a [`CommandError`]: `unavailable` for a core with no data
/// directory. Until issue U2: "not implemented" (`internal`) from
/// `store::copy::delete_copies`.
pub async fn delete_database_copies_with(core: &Core) -> Result<(), CommandError> {
    const COMMAND: &str = "delete_database_copies";
    tracing::debug!(command = COMMAND, "command");
    let dir = core
        .data_dir()
        .ok_or_else(|| CommandError::unavailable(NO_DATA_DIR))?;
    crate::store::copy::delete_copies(dir).map_err(|error| store_error(COMMAND, error))
}

/// Shows an item in the file manager ("Show in file manager"). The app uses the
/// Rust side of the opener plugin ([`OpenerReveal`]). Tests use a stand-in.
pub trait Reveal: Send + Sync {
    /// Shows `path` selected in its folder. It can block.
    ///
    /// # Errors
    ///
    /// Returns the text of the failure.
    fn reveal(&self, path: &Path) -> Result<(), String>;
}

/// [`Reveal`] with `tauri_plugin_opener::reveal_item_in_dir`.
pub struct OpenerReveal;

impl Reveal for OpenerReveal {
    fn reveal(&self, path: &Path) -> Result<(), String> {
        tauri_plugin_opener::reveal_item_in_dir(path).map_err(|error| error.to_string())
    }
}

/// "Show in file manager" for the database or the log folder. `which` is
/// `"database"` or `"logs"`. The core uses the Rust side of the opener
/// plugin; the webview gets no opener permission (section 9).
///
/// # Errors
///
/// Returns a [`CommandError`].
#[tauri::command]
pub async fn reveal_data_dir(
    core: State<'_, CoreState>,
    which: String,
) -> Result<(), CommandError> {
    reveal_data_dir_with(
        &*ready(&core, "reveal_data_dir").await?,
        which,
        std::sync::Arc::new(OpenerReveal),
    )
    .await
}

/// The body of [`reveal_data_dir`]. The reveal runs off the async runtime.
///
/// # Errors
///
/// Returns a [`CommandError`]: `invalid` for another `which`, `not_found`
/// when the item does not exist yet, `unavailable` for a core with no data
/// directory.
pub async fn reveal_data_dir_with(
    core: &Core,
    which: String,
    reveal: std::sync::Arc<dyn Reveal>,
) -> Result<(), CommandError> {
    const COMMAND: &str = "reveal_data_dir";
    tracing::debug!(command = COMMAND, %which, "command");
    let dir = core
        .data_dir()
        .ok_or_else(|| CommandError::unavailable(NO_DATA_DIR))?;
    let path = match which.as_str() {
        "database" => dir.join(DATABASE_FILE),
        "logs" => dir.join(LOG_DIR),
        _ => {
            return Err(CommandError::new(
                ErrorKind::Invalid,
                "show only the database or the logs",
            ));
        }
    };
    if tokio::fs::symlink_metadata(&path).await.is_err() {
        return Err(CommandError::new(
            ErrorKind::NotFound,
            "the item does not exist yet",
        ));
    }
    match tokio::task::spawn_blocking(move || reveal.reveal(&path)).await {
        Ok(Ok(())) => Ok(()),
        Ok(Err(error)) => {
            tracing::warn!(command = COMMAND, %error, "the file manager did not open");
            Err(CommandError::new(
                ErrorKind::Internal,
                "the file manager did not open",
            ))
        }
        Err(error) => {
            tracing::warn!(command = COMMAND, %error, "the reveal task stopped");
            Err(CommandError::new(
                ErrorKind::Internal,
                "the file manager did not open",
            ))
        }
    }
}

/// [`SavePanel`] with the Rust side of the dialog plugin. The blocking call
/// runs off the main thread and off the async runtime (section 6.5).
pub struct DialogPanel<R: Runtime>(pub AppHandle<R>);

#[async_trait]
impl<R: Runtime> SavePanel for DialogPanel<R> {
    async fn choose(
        &self,
        suggested: &str,
        format: ExportFormat,
    ) -> Result<Option<PathBuf>, ExportError> {
        let (filter, extension) = match format {
            ExportFormat::Markdown => ("Markdown", export::extension(format)),
            ExportFormat::Json => ("JSON", export::extension(format)),
        };
        let dialog = self
            .0
            .dialog()
            .file()
            .set_title("Export room")
            .set_file_name(suggested)
            .add_filter(filter, &[extension])
            .set_can_create_directories(true);
        let chosen = tokio::task::spawn_blocking(move || dialog.blocking_save_file())
            .await
            .map_err(|error| ExportError::Panel(error.to_string()))?;
        match chosen {
            None => Ok(None),
            Some(file) => file
                .into_path()
                .map(Some)
                .map_err(|error| ExportError::Panel(error.to_string())),
        }
    }
}

/// Exports a room as Markdown or JSON (section 8.2). The core opens the
/// save panel. `None`: the user cancelled.
///
/// # Errors
///
/// Returns a [`CommandError`].
#[tauri::command]
pub async fn export_room<R: Runtime>(
    app: AppHandle<R>,
    core: State<'_, CoreState>,
    room_id: RoomId,
    format: ExportFormat,
) -> Result<Option<ExportReceipt>, CommandError> {
    let panel = DialogPanel(app);
    export_room_with(
        &*ready(&core, "export_room").await?,
        &panel,
        room_id,
        format,
    )
    .await
}

/// The body of [`export_room`]: reads the room (an unknown room opens no
/// panel), opens `panel` with the name `<room slug>-<YYYY-MM-DD>.<ext>`, and
/// writes the file with [`export_room_to`].
///
/// # Errors
///
/// Returns a [`CommandError`].
pub async fn export_room_with(
    core: &Core,
    panel: &dyn SavePanel,
    room_id: RoomId,
    format: ExportFormat,
) -> Result<Option<ExportReceipt>, CommandError> {
    const COMMAND: &str = "export_room";
    tracing::debug!(command = COMMAND, room = %room_id, "command");
    let room = core
        .store()
        .room(&room_id)
        .await
        .map_err(|error| store_error(COMMAND, error))?
        .ok_or_else(|| room_not_found(COMMAND, room_id.clone()))?;
    let suggested = export::suggested_file_name(&room.name, format, now());
    let Some(path) = panel
        .choose(&suggested, format)
        .await
        .map_err(|error| export_error(COMMAND, error))?
    else {
        tracing::debug!(command = COMMAND, "the user cancelled the export");
        return Ok(None);
    };
    export_room_to(core, room_id, format, &path).await.map(Some)
}

/// Writes the export of a room to `path` (section 8.2): the plain function
/// under [`export_room`]. It is not a command: only the save panel of the
/// core gives the path.
///
/// # Errors
///
/// Returns a [`CommandError`]. Then no file is left at `path` from this
/// call, and no temporary file.
pub async fn export_room_to(
    core: &Core,
    room_id: RoomId,
    format: ExportFormat,
    path: &Path,
) -> Result<ExportReceipt, CommandError> {
    const COMMAND: &str = "export_room";
    let version = core
        .app_info()
        .await
        .map(|info| info.version)
        .unwrap_or_else(|_| env!("CARGO_PKG_VERSION").to_owned());
    let header = Header {
        app_version: version,
        exported_at: now(),
    };
    let receipt = export::write_room(core.store(), &room_id, format, path, &header)
        .await
        .map_err(|error| export_error(COMMAND, error))?;
    tracing::info!(room = %room_id, bytes = receipt.bytes, "a room was exported");
    Ok(receipt)
}

/// Maps an [`ExportError`]. The text of an I/O error holds no path.
fn export_error(command: &'static str, error: ExportError) -> CommandError {
    match error {
        ExportError::Store(store) => store_error(command, store),
        ExportError::Io(io) => {
            tracing::warn!(command, error = %io, "the export file could not be written");
            CommandError::new(
                ErrorKind::Io,
                format!("the export file could not be written: {}", io.kind()),
            )
        }
        ExportError::InvalidPath => {
            CommandError::new(ErrorKind::Invalid, ExportError::InvalidPath.to_string())
        }
        ExportError::NoProgress(turn) => {
            tracing::error!(command, turn = %turn, "the transcript pages of an export did not move");
            CommandError::new(
                ErrorKind::Internal,
                "the export stopped: the transcript read did not move",
            )
        }
        ExportError::Panel(text) => {
            tracing::warn!(command, error = %text, "the save panel failed");
            CommandError::new(ErrorKind::Internal, "the save panel failed")
        }
    }
}

/// The time now.
fn now() -> UnixMillis {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |since| {
            UnixMillis::try_from(since.as_millis()).unwrap_or(UnixMillis::MAX)
        })
}

/// Deletes a closed room (section 8.3): `SupervisorHandle::forget_room`,
/// then `HubCommand::DeleteRoom`, then the scratch folders of its members.
///
/// # Errors
///
/// Returns a [`CommandError`].
#[tauri::command]
pub async fn delete_room(core: State<'_, CoreState>, room_id: RoomId) -> Result<(), CommandError> {
    delete_room_with(&*ready(&core, "delete_room").await?, room_id).await
}

/// The body of [`delete_room`] (section 8.3), in this order:
///
/// 1. The room must be `closed`, else `InvalidRoomState` before any step:
///    `forget_room` stops actors, so a running room is never forgotten.
/// 2. `forget_room` with each member of the room, also the removed ones. An
///    error stops the delete before the hub: no row goes while an actor of
///    the room can still run.
/// 3. The bus token of each member is revoked. An actor that `forget_room`
///    aborted at its limit did not revoke its own token (the abort drops it
///    before `drop_driver`), so this step makes sure that no token of the
///    room works.
/// 4. A bounded wait until no child process of a member is live (the drop
///    of an aborted driver stops its process in a thread of `process/`). A
///    process that is still live is logged; its `child_processes` row stays
///    open for the startup sweep.
/// 5. `HubHandle::delete_room`: the hub checks `closed` again and deletes
///    each row in one transaction. The hub never waits for the supervisor.
/// 6. The scratch folder of each member. An error there is only logged.
///
/// # Errors
///
/// Returns a [`CommandError`].
pub async fn delete_room_with(core: &Core, room_id: RoomId) -> Result<(), CommandError> {
    const COMMAND: &str = "delete_room";
    tracing::debug!(command = COMMAND, room = %room_id, "command");
    let room = core
        .store()
        .room(&room_id)
        .await
        .map_err(|error| store_error(COMMAND, error))?
        .ok_or_else(|| room_not_found(COMMAND, room_id.clone()))?;
    if room.state != RoomState::Closed {
        return Err(hub_error(
            COMMAND,
            HubError::InvalidRoomState { state: room.state },
        ));
    }
    let members: Vec<MemberId> = core
        .store()
        .members(&room_id)
        .await
        .map_err(|error| store_error(COMMAND, error))?
        .into_iter()
        .map(|member| member.id)
        .collect();
    core.supervisors()
        .forget_room(room_id.clone(), members.clone())
        .await
        .map_err(|error| supervisor_error(COMMAND, error))?;
    if let Some(bus) = core.bus() {
        for member in &members {
            bus.revoke(member);
        }
    }
    wait_for_children(core, &members).await;
    let deleted = core
        .hub()
        .delete_room(room_id.clone())
        .await
        .map_err(|error| hub_error(COMMAND, error))?;
    tracing::info!(
        room = %room_id,
        members = deleted.members.len(),
        worktrees = deleted.worktrees.len(),
        "a room was deleted; its worktrees stay on disk"
    );
    if let Some(dir) = core.data_dir() {
        remove_scratch(dir.join(SCRATCH_DIR), deleted.members).await;
    }
    Ok(())
}

/// Waits at most [`CHILD_WAIT`] until no live child process belongs to one
/// of `members`.
async fn wait_for_children(core: &Core, members: &[MemberId]) {
    let Some(processes) = core.processes() else {
        return;
    };
    let deadline = tokio::time::Instant::now() + CHILD_WAIT;
    loop {
        let live = processes
            .live_children()
            .into_iter()
            .filter(|child| members.iter().any(|member| member.as_str() == child.owner))
            .count();
        if live == 0 {
            return;
        }
        if tokio::time::Instant::now() >= deadline {
            tracing::warn!(
                live,
                "a child process of a deleted room is still live; the startup sweep stops it"
            );
            return;
        }
        tokio::time::sleep(CHILD_RECHECK).await;
    }
}

/// Removes `<scratch root>/<member id>` of each member, off the async
/// runtime. A member ID that is not one plain path part is skipped. The
/// remove does not follow a symbolic link at the folder. An error is only
/// logged (section 8.3).
async fn remove_scratch(root: PathBuf, members: Vec<MemberId>) {
    let result = tokio::task::spawn_blocking(move || {
        // M5 (`docs/design-m5.md`, section 10.1): the folder of a moderator
        // in the temporary folder of the OS, when it has one.
        crate::supervisor::actor::remove_moderator_temp_folders(&root, &members);
        for member in members {
            let mut parts = Path::new(member.as_str()).components();
            if !matches!(
                (parts.next(), parts.next()),
                (Some(Component::Normal(_)), None)
            ) {
                tracing::warn!(member = %member, "a member ID is not a folder name; no scratch folder is removed");
                continue;
            }
            let folder = root.join(member.as_str());
            let removed = match std::fs::symlink_metadata(&folder) {
                Ok(meta) if meta.is_dir() => std::fs::remove_dir_all(&folder),
                Ok(_) => std::fs::remove_file(&folder),
                Err(error) => Err(error),
            };
            match removed {
                Ok(()) => tracing::debug!(member = %member, "the scratch folder was removed"),
                Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
                Err(error) => {
                    tracing::warn!(member = %member, %error, "the scratch folder of a deleted member stays");
                }
            }
        }
    })
    .await;
    if let Err(error) = result {
        tracing::warn!(%error, "the removal of the scratch folders stopped");
    }
}
