//! Commands about room templates (PRD F1, 11.4; `docs/design-m2.md`,
//! sections 10 and 11.1).
//!
//! `templates` is not a hub table: the commands call the store directly.
//! Each command waits for the core and calls a plain function `<name>_with`
//! that takes the [`Core`].

use std::path::{Path, PathBuf};

use async_trait::async_trait;
use tauri::{AppHandle, Manager, Runtime, State};
use tauri_plugin_dialog::Dialog;

use super::support::{hub_error, ready, room_not_found, store_error};
use crate::error::{CommandError, ErrorKind};
use crate::events::DataPart;
use crate::hub::HubError;
use crate::hub::validate::validate_template;
use crate::model::{
    ExportReceipt, Member, NewAgent, NewRoom, PermissionPreset, Room, RoomId, RoomTemplate,
    TemplateFile, TemplateId, TemplateSummary,
};
use crate::state::{Core, CoreState};
use crate::store::StoreError;
use crate::template_file::{self, FileError, Format, OpenPanel, SavePanel as TemplateSavePanel};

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

/// The body of [`save_template`]. The spec gets the check of a template
/// first ([`check_template`]).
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
    check_template(&spec).map_err(|error| hub_error(COMMAND, error))?;
    let template = core
        .store()
        .save_template(name, &spec, replace)
        .await
        .map_err(|error| store_error(COMMAND, error))?;
    core.data_changed(DataPart::Templates);
    Ok(TemplateSummary::from_template(&template))
}

/// The check of a template spec, with [`TEMPLATE_PLACEHOLDER_ROOM_NAME`]
/// when it has no room name. A spec with a moderator gets each rule of a
/// create with the gate (`docs/design-m5.md`, sections 12.2 and 13.2): the
/// moderator, 1 to 11 agents with the moderator, and the prompt limit of
/// the room. A spec with no moderator gets the check of a new room (section
/// 13.3): the wizard fills the moderator step from the defaults.
///
/// The check does not read the file system: the folder of the path can be
/// missing (`docs/design-m2.md`, section 10). `CreateRoom` checks the folder.
fn check_template(spec: &NewRoom) -> Result<(), HubError> {
    let mut checked = spec.clone();
    if checked.name.trim().is_empty() {
        TEMPLATE_PLACEHOLDER_ROOM_NAME.clone_into(&mut checked.name);
    }
    validate_template(&checked)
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
        .map_err(|error| store_error(COMMAND, error))?;
    core.data_changed(DataPart::Templates);
    Ok(())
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
    Ok(room_spec(rows.room, &rows.members))
}

/// The template spec of a room and its members (also the removed ones): each
/// active agent with its fields. M5 (`docs/design-m5.md`, sections 6.3 and
/// 13.3): the moderator row moves to `moderator`, so a room of an earlier
/// version with no moderator gives `moderator: None`.
fn room_spec(room: Room, members: &[Member]) -> NewRoom {
    let agents = members
        .iter()
        .filter(|member| member.removed_at.is_none())
        .filter_map(|member| {
            Some(NewAgent {
                name: member.name.clone(),
                role: member.role.clone(),
                about: member.about.clone(),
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
    NewRoom {
        // Issue #500: a template holds the room switch. Each agent keeps its
        // own preset, so the switch off gives the same presets again.
        full_auto: room.full_auto,
        name: room.name,
        brief: room.brief,
        repo_path: room.repo_path.unwrap_or_default(),
        base_branch: room.base_branch,
        settings: room.settings,
        agents,
        moderator: None,
    }
    .upgraded()
}

/// The dialog plugin of the app. A test runtime with no plugin gets an error,
/// not a panic of `state()`.
fn dialog_of<R: Runtime>(app: &AppHandle<R>) -> Result<&Dialog<R>, FileError> {
    app.try_state::<Dialog<R>>()
        .map(|state| state.inner())
        .ok_or_else(|| FileError::Panel("the dialog plugin is not loaded".to_owned()))
}

/// [`OpenPanel`] with the Rust side of the dialog plugin
/// (`docs/design-template-files.md`, section 11). The blocking call runs off
/// the main thread and off the async runtime.
pub struct TemplateOpenDialog<R: Runtime>(pub AppHandle<R>);

#[async_trait]
impl<R: Runtime> OpenPanel for TemplateOpenDialog<R> {
    async fn choose(&self) -> Result<Option<PathBuf>, FileError> {
        let dialog = dialog_of(&self.0)?
            .file()
            .set_title("Import template")
            .add_filter("Template file", template_file::EXTENSIONS);
        let chosen = tokio::task::spawn_blocking(move || dialog.blocking_pick_file())
            .await
            .map_err(|error| FileError::Panel(error.to_string()))?;
        match chosen {
            None => Ok(None),
            Some(file) => file
                .into_path()
                .map(Some)
                .map_err(|error| FileError::Panel(error.to_string())),
        }
    }
}

/// [`TemplateSavePanel`] with the Rust side of the dialog plugin. The
/// encoding comes from the extension of the chosen name.
pub struct TemplateSaveDialog<R: Runtime>(pub AppHandle<R>);

#[async_trait]
impl<R: Runtime> TemplateSavePanel for TemplateSaveDialog<R> {
    async fn choose(&self, suggested: &str) -> Result<Option<PathBuf>, FileError> {
        let dialog = dialog_of(&self.0)?
            .file()
            .set_title("Export template")
            .set_file_name(suggested)
            .add_filter("TOML", &["toml"])
            .add_filter("YAML", &["yaml", "yml"])
            .add_filter("JSON", &["json"])
            .set_can_create_directories(true);
        let chosen = tokio::task::spawn_blocking(move || dialog.blocking_save_file())
            .await
            .map_err(|error| FileError::Panel(error.to_string()))?;
        match chosen {
            None => Ok(None),
            Some(file) => file
                .into_path()
                .map(Some)
                .map_err(|error| FileError::Panel(error.to_string())),
        }
    }
}

/// Maps a [`FileError`]. Its text holds no value of the file
/// (`docs/design-template-files.md`, section 9).
fn file_error(command: &'static str, error: FileError) -> CommandError {
    let kind = match error {
        FileError::Io(_) => ErrorKind::Io,
        FileError::Panel(_) => ErrorKind::Internal,
        _ => ErrorKind::Invalid,
    };
    let mapped = CommandError::new(kind, error.to_string());
    if kind == ErrorKind::Invalid {
        tracing::debug!(command, %error, "the command failed");
    } else {
        tracing::warn!(command, %error, "the command failed");
    }
    mapped
}

/// Reads a template file that the user picks in the open panel of the core
/// (`docs/design-template-files.md`, section 11). The answer fills the New
/// room wizard; the command writes nothing. `None`: the user cancelled.
///
/// # Errors
///
/// Returns a [`CommandError`] of the kind `invalid` for a file that is not
/// valid. Its text names the field and the line.
#[tauri::command]
pub async fn import_template_file<R: Runtime>(
    app: AppHandle<R>,
    core: State<'_, CoreState>,
) -> Result<Option<TemplateFile>, CommandError> {
    let _core = ready(&core, "import_template_file").await?;
    import_template_file_with(&TemplateOpenDialog(app)).await
}

/// The body of [`import_template_file`], with the panel as an argument.
///
/// # Errors
///
/// Returns a [`CommandError`].
pub async fn import_template_file_with(
    panel: &dyn OpenPanel,
) -> Result<Option<TemplateFile>, CommandError> {
    const COMMAND: &str = "import_template_file";
    tracing::debug!(command = COMMAND, "command");
    let Some(path) = panel
        .choose()
        .await
        .map_err(|error| file_error(COMMAND, error))?
    else {
        tracing::debug!(command = COMMAND, "the user cancelled the import");
        return Ok(None);
    };
    let file_name = path
        .file_name()
        .map(|name| name.to_string_lossy().into_owned())
        .unwrap_or_default();
    let read = template_file::read_path(&path)
        .await
        .map_err(|error| file_error(COMMAND, error))?;
    tracing::info!(agents = read.room.agents.len(), "a template file was read");
    Ok(Some(read.into_template_file(file_name)))
}

/// Exports a template as a file that the user names in the save panel of
/// the core (`docs/design-template-files.md`, section 11). The extension
/// selects the encoding. `None`: the user cancelled.
///
/// # Errors
///
/// Returns a [`CommandError`] of the kind `not_found` for an unknown ID.
#[tauri::command]
pub async fn export_template_file<R: Runtime>(
    app: AppHandle<R>,
    core: State<'_, CoreState>,
    id: TemplateId,
) -> Result<Option<ExportReceipt>, CommandError> {
    export_template_file_with(
        &*ready(&core, "export_template_file").await?,
        &TemplateSaveDialog(app),
        id,
    )
    .await
}

/// The body of [`export_template_file`], with the panel as an argument. An
/// unknown template opens no panel.
///
/// # Errors
///
/// Returns a [`CommandError`]. Then no file is left at the path from this
/// call, and no temporary file.
pub async fn export_template_file_with(
    core: &Core,
    panel: &dyn TemplateSavePanel,
    id: TemplateId,
) -> Result<Option<ExportReceipt>, CommandError> {
    const COMMAND: &str = "export_template_file";
    tracing::debug!(command = COMMAND, template = %id, "command");
    let template = get_template_with(core, id).await?;
    let suggested = template_file::suggested_file_name(&template.name);
    let Some(path) = panel
        .choose(&suggested)
        .await
        .map_err(|error| file_error(COMMAND, error))?
    else {
        tracing::debug!(command = COMMAND, "the user cancelled the export");
        return Ok(None);
    };
    let format = Format::of_path(&path).map_err(|error| file_error(COMMAND, error))?;
    let folder = path.parent().map(Path::to_path_buf).unwrap_or_default();
    let text = template_file::write(&template.name, &template.spec, format, &folder)
        .map_err(|error| file_error(COMMAND, error))?;
    let bytes = template_file::write_path(&path, &text)
        .await
        .map_err(|error| file_error(COMMAND, error))?;
    tracing::info!(bytes, "a template was exported");
    Ok(Some(ExportReceipt {
        path: path.to_string_lossy().into_owned(),
        bytes,
    }))
}

#[cfg(test)]
mod tests {
    //! M5 (`docs/design-m5.md`, section 13.3; issue 3.1): the templates of
    //! an earlier version, and a spec with no moderator.

    use super::*;
    use crate::model::{
        DEFAULT_COMPACT_THRESHOLD, MODERATOR_ROLE, ModeratorSettings, NewModerator, ProviderId,
        RoomSettings, RoomState,
    };

    fn agent(name: &str, is_moderator: bool) -> NewAgent {
        NewAgent {
            about: String::new(),
            name: name.into(),
            role: if is_moderator {
                MODERATOR_ROLE
            } else {
                "builder"
            }
            .into(),
            provider: ProviderId::from("fake"),
            model: Some("small".into()),
            effort: None,
            prompt: format!("the prompt of {name}"),
            is_moderator,
            worktree: false,
            permission_preset: PermissionPreset::FullAuto,
            context_policy: None,
            compact_threshold: None,
        }
    }

    fn spec(agents: Vec<NewAgent>, moderator: Option<NewModerator>) -> NewRoom {
        NewRoom {
            full_auto: false,
            name: String::new(),
            brief: String::new(),
            repo_path: std::env::temp_dir().to_string_lossy().into_owned(),
            base_branch: None,
            settings: RoomSettings::default(),
            agents,
            moderator,
        }
    }

    /// `save_template` accepts a spec with no moderator, and a spec of an
    /// earlier version with a marked agent. A spec with a moderator and a
    /// marked agent is refused.
    #[test]
    fn save_template_accepts_a_spec_with_no_moderator() {
        check_template(&spec(vec![agent("dev", false)], None)).unwrap();
        check_template(&spec(vec![agent("lead", true), agent("dev", false)], None)).unwrap();
        let moderator = NewModerator {
            name: "moderator".into(),
            settings: ModeratorSettings {
                about: String::new(),
                provider: ProviderId::from("fake"),
                model: None,
                effort: None,
                prompt: String::new(),
                context_policy: None,
                compact_threshold: None,
            },
        };
        check_template(&spec(vec![agent("dev", false)], Some(moderator.clone()))).unwrap();
        assert!(matches!(
            check_template(&spec(vec![agent("lead", true)], Some(moderator))),
            Err(HubError::InvalidRoom(_))
        ));
    }

    /// Review of PR #413, P3-4: a template with a moderator gets the agent
    /// limit and the prompt limit of a create.
    #[test]
    fn a_template_with_a_moderator_has_the_limits_of_a_create() {
        let moderator = |prompt: String| NewModerator {
            name: "moderator".into(),
            settings: ModeratorSettings {
                about: String::new(),
                provider: ProviderId::from("fake"),
                model: None,
                effort: None,
                prompt,
                context_policy: None,
                compact_threshold: None,
            },
        };
        let agents = |count: usize| -> Vec<NewAgent> {
            (0..count)
                .map(|index| agent(&format!("dev{index}"), false))
                .collect()
        };
        let limit = crate::hub::validate::MAX_AGENTS - 1;
        check_template(&spec(agents(limit), Some(moderator(String::new())))).unwrap();
        let error =
            check_template(&spec(agents(limit + 1), Some(moderator(String::new())))).unwrap_err();
        assert!(matches!(error, HubError::InvalidRoom(_)), "{error:?}");
        // The same agent count with no moderator: the check of a new room.
        check_template(&spec(agents(limit), None)).unwrap();

        // The prompt limit of the room: each agent prompt counts with the
        // prompt of the moderator. Each prompt stays in its own limit.
        let each = crate::hub::validate::MAX_PROMPT_BYTES;
        let room = crate::model::MAX_ROSTER_PROMPT_BYTES;
        let rest = room - each / 2;
        let build = |extra: usize| {
            let mut checked = spec(agents(2), Some(moderator("a".repeat(each / 2))));
            checked.agents[0].prompt = "b".repeat(rest / 2);
            checked.agents[1].prompt = "c".repeat(rest - rest / 2 + extra);
            assert!(checked.agents[1].prompt.len() <= each);
            checked
        };
        let (fits, over) = (build(0), build(1));
        check_template(&fits).unwrap();
        assert!(matches!(
            check_template(&over),
            Err(HubError::RosterTooLarge { .. })
        ));
    }

    /// The owner decision of 2026-12-28: the folder of a template can be
    /// missing, with a moderator and without one. The form of the path and
    /// each other rule stay.
    #[test]
    fn a_template_with_a_missing_folder_is_accepted() {
        let dir = tempfile::tempdir().unwrap();
        let gone = dir.path().join("gone").to_string_lossy().into_owned();
        let moderator = NewModerator {
            name: "moderator".into(),
            settings: ModeratorSettings {
                about: String::new(),
                provider: ProviderId::from("fake"),
                model: None,
                effort: None,
                prompt: String::new(),
                context_policy: None,
                compact_threshold: None,
            },
        };
        for moderator in [None, Some(moderator)] {
            let missing = NewRoom {
                repo_path: gone.clone(),
                ..spec(vec![agent("dev", false)], moderator)
            };
            check_template(&missing).unwrap();

            for path in ["", "relative/repo"] {
                let error = check_template(&NewRoom {
                    repo_path: path.into(),
                    ..missing.clone()
                })
                .unwrap_err();
                assert!(error.to_string().contains("is not an absolute path"));
            }
            let refused = |change: fn(&mut NewRoom)| {
                let mut checked = missing.clone();
                change(&mut checked);
                check_template(&checked).unwrap_err()
            };
            refused(|spec| spec.agents.clear());
            refused(|spec| spec.agents[0].name = "human".into());
            refused(|spec| spec.agents.push(spec.agents[0].clone()));
            refused(|spec| spec.name = "x".repeat(200));
            let error = refused(|spec| spec.settings.duplicate_window_secs = u32::MAX);
            assert!(matches!(error, HubError::InvalidSettings(_)), "{error:?}");
        }
    }

    /// A template of an earlier version with a marked agent gets that agent
    /// as its moderator; one with none has no moderator (the read of
    /// `get_template`).
    #[test]
    fn a_template_of_an_earlier_version_gets_the_form_of_m5() {
        let marked = spec(vec![agent("lead", true), agent("dev", false)], None).upgraded();
        let moderator = marked.moderator.unwrap();
        assert_eq!(moderator.name, "lead");
        assert_eq!(moderator.settings.prompt, "the prompt of lead");
        assert_eq!(moderator.settings.model.as_deref(), Some("small"));
        let names: Vec<&str> = marked.agents.iter().map(|a| a.name.as_str()).collect();
        assert_eq!(names, ["dev"]);
        assert!(marked.agents.iter().all(|agent| !agent.is_moderator));

        let none = spec(vec![agent("dev", false)], None).upgraded();
        assert_eq!(none.moderator, None);
        assert_eq!(none.agents.len(), 1);
    }

    fn member(name: &str, is_moderator: bool) -> Member {
        Member {
            about: String::new(),
            id: crate::model::MemberId::from(name),
            room_id: RoomId::from("r"),
            name: name.into(),
            kind: crate::model::MemberKind::Agent,
            role: if is_moderator {
                MODERATOR_ROLE
            } else {
                "builder"
            }
            .into(),
            is_moderator,
            provider: Some(ProviderId::from("fake")),
            model: None,
            effort: None,
            prompt: format!("the prompt of {name}"),
            permission_preset: Some(PermissionPreset::Ask),
            launch_env: crate::model::LaunchEnv::Native,
            cwd: None,
            status: crate::model::MemberStatus::new(crate::model::MemberState::Idle),
            joined_seq: 0,
            removed_at: None,
            worktree_path: None,
            branch: None,
            catch_up: Default::default(),
            seen: Default::default(),
            context_policy: crate::model::ContextPolicy::Restart,
            compact_threshold: DEFAULT_COMPACT_THRESHOLD,
            prompt_rev: 0,
            adopt_session: None,
            replace_count: 0,
            roster_at: 0,
        }
    }

    fn room() -> Room {
        Room {
            full_auto: false,
            id: RoomId::from("r"),
            name: "billing".into(),
            brief: String::new(),
            repo_path: Some("/repo".into()),
            state: RoomState::Running,
            next_seq: 1,
            created_at: 0,
            base_branch: None,
            settings: RoomSettings::default(),
            pause_reason: None,
            quiet: false,
            read_seq: 0,
            turns_used: 0,
            roster_rev: 0,
            brief_rev: 0,
            close_proposal: None,
            moderator_turns: 0,
        }
    }

    /// `room_template` builds `moderator` from the moderator row, also from
    /// the row of a moderator of an earlier version with a worktree. A room
    /// with no moderator gives none.
    #[test]
    fn room_template_builds_the_moderator_from_the_moderator_row() {
        let mut lead = member("lead", true);
        lead.worktree_path = Some("/repo/.worktrees/lead".into());
        let mut gone = member("gone", false);
        gone.removed_at = Some(1);
        let spec = room_spec(room(), &[member("dev", false), lead, gone]);
        let moderator = spec.moderator.unwrap();
        assert_eq!(moderator.name, "lead");
        assert_eq!(moderator.settings.prompt, "the prompt of lead");
        assert_eq!(
            moderator.settings.context_policy,
            Some(crate::model::ContextPolicy::Restart)
        );
        let names: Vec<&str> = spec.agents.iter().map(|a| a.name.as_str()).collect();
        assert_eq!(names, ["dev"]);

        let none = room_spec(room(), &[member("dev", false)]);
        assert_eq!(none.moderator, None);
    }
}
