//! Commands about room templates (PRD F1, 11.4; `docs/design-m2.md`,
//! sections 10 and 11.1).
//!
//! `templates` is not a hub table: the commands call the store directly.
//! Each command waits for the core and calls a plain function `<name>_with`
//! that takes the [`Core`].

use tauri::State;

use super::support::{hub_error, ready, room_not_found, store_error};
use crate::error::{CommandError, ErrorKind};
use crate::hub::validate::{check_new_moderator, validate_new_room};
use crate::model::{
    NewAgent, NewRoom, PermissionPreset, RoomId, RoomTemplate, TemplateId, TemplateSummary,
};
use crate::state::{Core, CoreState};
use crate::store::StoreError;

/// The room name that the check of a template uses when the template has no
/// room name (`docs/design-m2.md`, section 10).
pub const TEMPLATE_PLACEHOLDER_ROOM_NAME: &str = "template";

/// Returns each room template.
///
/// # Errors
///
/// Returns a [`CommandError`].
#[tauri::command]
pub async fn list_templates(
    core: State<'_, CoreState>,
) -> Result<Vec<TemplateSummary>, CommandError> {
    list_templates_with(&*ready(&core, "list_templates").await?).await
}

/// The body of [`list_templates`].
///
/// # Errors
///
/// Returns a [`CommandError`].
pub async fn list_templates_with(core: &Core) -> Result<Vec<TemplateSummary>, CommandError> {
    const COMMAND: &str = "list_templates";
    tracing::debug!(command = COMMAND, "command");
    core.store()
        .templates()
        .await
        .map_err(|error| store_error(COMMAND, error))
}

/// Returns one room template.
///
/// # Errors
///
/// Returns a [`CommandError`] of the kind `not_found` for an unknown ID.
#[tauri::command]
pub async fn get_template(
    core: State<'_, CoreState>,
    id: TemplateId,
) -> Result<RoomTemplate, CommandError> {
    get_template_with(&*ready(&core, "get_template").await?, id).await
}

/// The body of [`get_template`].
///
/// # Errors
///
/// Returns a [`CommandError`].
pub async fn get_template_with(core: &Core, id: TemplateId) -> Result<RoomTemplate, CommandError> {
    const COMMAND: &str = "get_template";
    tracing::debug!(command = COMMAND, template = %id, "command");
    let template = core
        .store()
        .template(&id)
        .await
        .map_err(|error| store_error(COMMAND, error))?
        .ok_or_else(|| store_error(COMMAND, StoreError::NotFound(format!("template {id}"))))?;
    // M5 (`docs/design-m5.md`, sections 6.3 and 13.3): a template of an
    // earlier version gets the form of M5.
    Ok(RoomTemplate {
        spec: template.spec.upgraded(),
        ..template
    })
}

/// Saves a room template. With a name that exists, `replace: true` replaces
/// it, and `replace: false` rejects with `invalid`.
///
/// # Errors
///
/// Returns a [`CommandError`]. The kind is `invalid` when the user can
/// correct the spec or the name.
#[tauri::command]
pub async fn save_template(
    core: State<'_, CoreState>,
    name: String,
    spec: NewRoom,
    replace: bool,
) -> Result<TemplateSummary, CommandError> {
    save_template_with(&*ready(&core, "save_template").await?, name, spec, replace).await
}

/// The body of [`save_template`]. The spec gets the check of a new room
/// first, with [`TEMPLATE_PLACEHOLDER_ROOM_NAME`] when it has no room name.
///
/// # Errors
///
/// Returns a [`CommandError`].
pub async fn save_template_with(
    core: &Core,
    name: String,
    spec: NewRoom,
    replace: bool,
) -> Result<TemplateSummary, CommandError> {
    const COMMAND: &str = "save_template";
    tracing::debug!(
        command = COMMAND,
        agents = spec.agents.len(),
        replace,
        "command"
    );
    // The name check of the store compares the names as they are, so the
    // spaces at the ends are not a part of the name.
    let name = name.trim();
    if name.is_empty() {
        tracing::debug!(command = COMMAND, "the template name is empty");
        return Err(CommandError::new(
            ErrorKind::Invalid,
            "the template needs a name",
        ));
    }
    let mut checked = spec.clone();
    if checked.name.trim().is_empty() {
        TEMPLATE_PLACEHOLDER_ROOM_NAME.clone_into(&mut checked.name);
    }
    validate_new_room(&checked, &[]).map_err(|error| hub_error(COMMAND, error))?;
    // M5 (`docs/design-m5.md`, section 13.2): the moderator of the template,
    // when it has one, by the rules of a create.
    check_new_moderator(&checked).map_err(|error| hub_error(COMMAND, error))?;
    let template = core
        .store()
        .save_template(name, &spec, replace)
        .await
        .map_err(|error| store_error(COMMAND, error))?;
    Ok(TemplateSummary::from_template(&template))
}

/// Deletes a room template.
///
/// # Errors
///
/// Returns a [`CommandError`] of the kind `not_found` for an unknown ID.
#[tauri::command]
pub async fn delete_template(
    core: State<'_, CoreState>,
    id: TemplateId,
) -> Result<(), CommandError> {
    delete_template_with(&*ready(&core, "delete_template").await?, id).await
}

/// The body of [`delete_template`].
///
/// # Errors
///
/// Returns a [`CommandError`].
pub async fn delete_template_with(core: &Core, id: TemplateId) -> Result<(), CommandError> {
    const COMMAND: &str = "delete_template";
    tracing::debug!(command = COMMAND, template = %id, "command");
    core.store()
        .delete_template(&id)
        .await
        .map_err(|error| store_error(COMMAND, error))
}

/// Returns the spec of a room as a template spec (Save as template, PRD
/// 11.4).
///
/// # Errors
///
/// Returns a [`CommandError`] of the kind `not_found` for an unknown room.
#[tauri::command]
pub async fn room_template(
    core: State<'_, CoreState>,
    room_id: RoomId,
) -> Result<NewRoom, CommandError> {
    room_template_with(&*ready(&core, "room_template").await?, room_id).await
}

/// The body of [`room_template`]: the name, the brief, the repository path,
/// the base branch, the settings, and each active agent with its fields.
///
/// # Errors
///
/// Returns a [`CommandError`].
pub async fn room_template_with(core: &Core, room_id: RoomId) -> Result<NewRoom, CommandError> {
    const COMMAND: &str = "room_template";
    tracing::debug!(command = COMMAND, room = %room_id, "command");
    let Some(rows) = core
        .store()
        .room_snapshot(&room_id)
        .await
        .map_err(|error| store_error(COMMAND, error))?
    else {
        return Err(room_not_found(COMMAND, room_id));
    };
    let agents = rows
        .members
        .iter()
        .filter(|member| member.removed_at.is_none())
        .filter_map(|member| {
            Some(NewAgent {
                name: member.name.clone(),
                role: member.role.clone(),
                // The human has no provider, so it is not an agent here.
                provider: member.provider.clone()?,
                model: member.model.clone(),
                effort: member.effort,
                prompt: member.prompt.clone(),
                is_moderator: member.is_moderator,
                worktree: member.worktree_path.is_some(),
                permission_preset: member
                    .permission_preset
                    .unwrap_or(PermissionPreset::EditWorktree),
                context_policy: Some(member.context_policy),
                compact_threshold: Some(member.compact_threshold),
            })
        })
        .collect();
    Ok(NewRoom {
        name: rows.room.name,
        brief: rows.room.brief,
        repo_path: rows.room.repo_path.unwrap_or_default(),
        base_branch: rows.room.base_branch,
        settings: rows.room.settings,
        agents,
        moderator: None,
    }
    // M5 (`docs/design-m5.md`, sections 6.3 and 13.3): the moderator row
    // moves to `moderator`.
    .upgraded())
}
