//! Commands about members (`docs/design.md`, section 8.2;
//! `docs/design-m3.md`, sections 9.4, 10 and 13.1).
//!
//! Each command waits for the core and calls a plain function `<name>_with`
//! that takes the [`Core`]. Tests with no Tauri runtime (issue #75) call that
//! function.
//!
//! The updater (`docs/design-updater.md`, section 7.1): while the hold on new
//! work is on, `set_moderator`, `retry_member`, `start_fresh` and
//! `edit_member` give `invalid` with the text of `HubError::AppUpdating`
//! (`super::context::refuse_during_update`): each one starts a session.
//! `stop_turn` and `get_member_settings` stop work or read, and stay
//! permitted.
//!
//! Phone issue 1.3 (`docs/design-phone.md`, section 11.2): `edit_member`
//! takes the preset that the form loaded (`expectedPreset`). The hub
//! compares it with the stored preset before its write.

use tauri::State;

use super::context::refuse_during_update;
use super::support::{hub_error, ready, store_error, supervisor_error};
use crate::error::CommandError;
use crate::hub::HubError;
use crate::model::{
    AgentSettings, Member, MemberId, MemberKind, MemberView, NewModerator, PermissionPreset, RoomId,
};
use crate::state::{Core, CoreState, UpdateHold};

/// M5 (`docs/design-m5.md`, sections 9.1 and 13.4): adds the moderator of a
/// room that has none, or replaces the settings of the moderator.
///
/// # Errors
///
/// Returns a [`CommandError`].
#[tauri::command]
pub async fn set_moderator(
    core: State<'_, CoreState>,
    hold: State<'_, UpdateHold>,
    room_id: RoomId,
    moderator: NewModerator,
) -> Result<MemberView, CommandError> {
    refuse_during_update(&hold, "set_moderator")?;
    set_moderator_with(&*ready(&core, "set_moderator").await?, room_id, moderator).await
}

/// The body of [`set_moderator`]. The hub checks the settings and the room
/// (issue 3.1 of M5). The provider must be a provider of the app, as at
/// `create_room`: the hub has no catalog, so the command checks it, and a
/// replace with an unknown provider never stops a working moderator.
///
/// # Errors
///
/// Returns a [`CommandError`].
pub async fn set_moderator_with(
    core: &Core,
    room_id: RoomId,
    moderator: NewModerator,
) -> Result<MemberView, CommandError> {
    const COMMAND: &str = "set_moderator";
    tracing::debug!(command = COMMAND, room = %room_id, name = %moderator.name, "command");
    if core
        .providers()
        .capabilities(&moderator.settings.provider)
        .is_none()
    {
        return Err(hub_error(
            COMMAND,
            HubError::InvalidRoom(
                "the provider of the moderator is not a provider of the app; select a provider"
                    .to_owned(),
            ),
        ));
    }
    core.hub()
        .set_moderator(room_id, moderator)
        .await
        .map_err(|error| hub_error(COMMAND, error))
}

/// Starts a member in the state `error` again.
///
/// # Errors
///
/// Returns a [`CommandError`].
#[tauri::command]
pub async fn retry_member(
    core: State<'_, CoreState>,
    hold: State<'_, UpdateHold>,
    member_id: MemberId,
) -> Result<(), CommandError> {
    refuse_during_update(&hold, "retry_member")?;
    retry_member_with(&*ready(&core, "retry_member").await?, member_id).await
}

/// The body of [`retry_member`]. The supervisor decides if the member can
/// start again.
///
/// # Errors
///
/// Returns a [`CommandError`]. The kind is `not_found` when no agent runs for
/// the member, and `unavailable` when the supervisor stopped.
pub async fn retry_member_with(core: &Core, member_id: MemberId) -> Result<(), CommandError> {
    const COMMAND: &str = "retry_member";
    tracing::debug!(command = COMMAND, member = %member_id, "command");
    core.supervisors()
        .retry(member_id)
        .await
        .map_err(|error| supervisor_error(COMMAND, error))
}

/// Stop the running turn of an agent (`docs/design-m3.md`, section 10.2).
///
/// # Errors
///
/// Returns a [`CommandError`].
#[tauri::command]
pub async fn stop_turn(
    core: State<'_, CoreState>,
    member_id: MemberId,
) -> Result<(), CommandError> {
    stop_turn_with(&*ready(&core, "stop_turn").await?, member_id).await
}

/// The body of [`stop_turn`]. A member with no turn gives `invalid`.
///
/// # Errors
///
/// Returns a [`CommandError`].
pub async fn stop_turn_with(core: &Core, member_id: MemberId) -> Result<(), CommandError> {
    const COMMAND: &str = "stop_turn";
    tracing::debug!(command = COMMAND, member = %member_id, "command");
    core.supervisors()
        .stop_turn(member_id)
        .await
        .map_err(|error| supervisor_error(COMMAND, error))
}

/// Start a new session for an agent in `error` (section 9.4).
///
/// # Errors
///
/// Returns a [`CommandError`].
#[tauri::command]
pub async fn start_fresh(
    core: State<'_, CoreState>,
    hold: State<'_, UpdateHold>,
    member_id: MemberId,
) -> Result<(), CommandError> {
    refuse_during_update(&hold, "start_fresh")?;
    start_fresh_with(&*ready(&core, "start_fresh").await?, member_id).await
}

/// The body of [`start_fresh`].
///
/// # Errors
///
/// Returns a [`CommandError`].
pub async fn start_fresh_with(core: &Core, member_id: MemberId) -> Result<(), CommandError> {
    const COMMAND: &str = "start_fresh";
    tracing::debug!(command = COMMAND, member = %member_id, "command");
    core.supervisors()
        .start_fresh(member_id)
        .await
        .map_err(|error| supervisor_error(COMMAND, error))
}

/// Replaces the settings of an agent (section 10.1). `expected_preset` is
/// the preset that the form loaded (`get_member_settings`).
///
/// # Errors
///
/// Returns a [`CommandError`].
#[tauri::command]
pub async fn edit_member(
    core: State<'_, CoreState>,
    hold: State<'_, UpdateHold>,
    member_id: MemberId,
    settings: AgentSettings,
    expected_preset: PermissionPreset,
) -> Result<MemberView, CommandError> {
    refuse_during_update(&hold, "edit_member")?;
    edit_member_with(
        &*ready(&core, "edit_member").await?,
        member_id,
        settings,
        expected_preset,
    )
    .await
}

/// The body of [`edit_member`]. The hub checks the settings, and compares
/// `expected_preset` with the stored preset in the same step as its write.
///
/// # Errors
///
/// Returns a [`CommandError`]. The kind is `conflict` when the stored preset
/// of the agent is not `expected_preset`: then the core wrote nothing.
pub async fn edit_member_with(
    core: &Core,
    member_id: MemberId,
    settings: AgentSettings,
    expected_preset: PermissionPreset,
) -> Result<MemberView, CommandError> {
    const COMMAND: &str = "edit_member";
    tracing::debug!(command = COMMAND, member = %member_id, expected = ?expected_preset, "command");
    core.hub()
        .edit_member(member_id, settings, expected_preset)
        .await
        .map_err(|error| hub_error(COMMAND, error))
}

/// The current settings of an agent, for the Edit dialog (section 10.1).
/// `MemberView` has no prompt, because `member://changed` sends the view at
/// each status change; the dialog reads the prompt with this command
/// (`docs/design-m3.md`, section 13.1).
///
/// # Errors
///
/// Returns a [`CommandError`].
#[tauri::command]
pub async fn get_member_settings(
    core: State<'_, CoreState>,
    member_id: MemberId,
) -> Result<AgentSettings, CommandError> {
    get_member_settings_with(&*ready(&core, "get_member_settings").await?, member_id).await
}

/// The body of [`get_member_settings`]. It reads the member row.
///
/// # Errors
///
/// Returns a [`CommandError`]: `not_found` for an unknown member, a removed
/// member or a member that is not an agent, as `edit_member` refuses them.
pub async fn get_member_settings_with(
    core: &Core,
    member_id: MemberId,
) -> Result<AgentSettings, CommandError> {
    const COMMAND: &str = "get_member_settings";
    tracing::debug!(command = COMMAND, member = %member_id, "command");
    let member = core
        .store()
        .member(&member_id)
        .await
        .map_err(|error| store_error(COMMAND, error))?;
    settings_of(member, &member_id).map_err(|error| hub_error(COMMAND, error))
}

/// The settings of an active agent ([`Member::agent_settings`]: a member
/// with no stored preset gives Edit in worktree, the preset of its launch,
/// issue #361). Each other member gives the error of `edit_member` for it.
fn settings_of(member: Option<Member>, id: &MemberId) -> Result<AgentSettings, HubError> {
    match member {
        Some(member) if member.kind == MemberKind::Agent && member.removed_at.is_none() => {
            Ok(member.agent_settings())
        }
        _ => Err(HubError::MemberNotFound(id.clone())),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::{
        ContextPolicy, Effort, LaunchEnv, MemberState, MemberStatus, PermissionPreset, ProviderId,
        RoomId,
    };

    fn agent() -> Member {
        Member {
            about: String::new(),
            id: MemberId::from("m1"),
            room_id: RoomId::from("r1"),
            name: "impl".into(),
            kind: MemberKind::Agent,
            role: "implementer".into(),
            is_moderator: false,
            provider: Some(ProviderId::from("p1")),
            model: Some("m".into()),
            effort: Some(Effort::High),
            prompt: "Fix the parser.\nKeep the tests.".into(),
            permission_preset: Some(PermissionPreset::Ask),
            launch_env: LaunchEnv::Native,
            cwd: Some("/repo".into()),
            status: MemberStatus {
                process_preset: None,
                state: MemberState::Idle,
                error: None,
                route: None,
                hold: None,
                context: None,
                queued: None,
            },
            joined_seq: 0,
            removed_at: None,
            worktree_path: None,
            branch: None,
            catch_up: Default::default(),
            seen: Default::default(),
            context_policy: ContextPolicy::Restart,
            compact_threshold: 60,
            prompt_rev: 3,
            adopt_session: None,
            replace_count: 0,
            roster_at: 0,
        }
    }

    fn id() -> MemberId {
        MemberId::from("m1")
    }

    #[test]
    fn an_active_agent_gives_the_settings_of_its_row() {
        assert_eq!(
            settings_of(Some(agent()), &id()).unwrap(),
            AgentSettings {
                about: String::new(),
                role: "implementer".into(),
                prompt: "Fix the parser.\nKeep the tests.".into(),
                model: Some("m".into()),
                effort: Some(Effort::High),
                permission_preset: PermissionPreset::Ask,
                context_policy: ContextPolicy::Restart,
                compact_threshold: 60,
            }
        );
    }

    /// Issue #361 (PRD 6.4, F15 of the review): a row with no preset shows
    /// "Edit in worktree", the preset that its launch uses. Before #361 it
    /// was Full auto.
    #[test]
    fn no_stored_preset_is_edit_in_worktree() {
        let member = Member {
            permission_preset: None,
            ..agent()
        };
        assert_eq!(
            settings_of(Some(member), &id()).unwrap().permission_preset,
            PermissionPreset::EditWorktree
        );
    }

    // ---- Phone issue 1.3 (`docs/design-phone.md`, section 11.2) ----

    /// The text of the conflict error of the design.
    const CHANGED: &str = "This changed in the meantime. Look at the new values and try again.";

    /// A paused room with one agent on Ask, then a start of the core. The
    /// core has no driver for the provider, so the agent goes to `error`:
    /// the hub takes an Edit in each state of an active agent.
    async fn core_with_agent(data: &std::path::Path) -> Core {
        use crate::cli_env::ProviderOptions;
        use crate::events::RecordingSink;
        use crate::model::Room;
        use crate::state::CoreConfig;
        use crate::store::{DATABASE_FILE, Store};
        use std::collections::BTreeMap;
        use std::sync::Arc;

        let store = Store::open(&data.join(DATABASE_FILE)).await.unwrap();
        let mut writer = store.take_hub_writer().unwrap();
        let room = Room {
            id: RoomId::from("r1"),
            name: "the room".to_owned(),
            brief: String::new(),
            repo_path: Some("/repo".to_owned()),
            state: crate::model::RoomState::Paused,
            next_seq: 1,
            created_at: 1_000,
            base_branch: None,
            settings: Default::default(),
            pause_reason: None,
            quiet: false,
            read_seq: 0,
            turns_used: 0,
            roster_rev: 0,
            brief_rev: 0,
            close_proposal: None,
            moderator_turns: 0,
            full_auto: false,
        };
        writer.create_room(&room, &[agent()]).await.unwrap();
        drop(writer);
        store.close().await;
        let config = CoreConfig::new(
            "test",
            "9.8.7",
            data,
            Vec::new(),
            Arc::new(RecordingSink::default()),
            ProviderOptions::for_fake_providers(BTreeMap::new(), &[]),
        );
        Core::start_with(config).await.unwrap()
    }

    async fn stored(core: &Core) -> Member {
        core.store().member(&id()).await.unwrap().unwrap()
    }

    /// The settings of the row and their revision. The status of the row
    /// changes by itself (the actor goes to `error`), so the tests compare
    /// only these.
    async fn written(core: &Core) -> (AgentSettings, Option<PermissionPreset>, u32) {
        let row = stored(core).await;
        (row.agent_settings(), row.permission_preset, row.prompt_rev)
    }

    /// A form that loaded Edit in worktree while the stored preset is Ask
    /// (another screen changed it) cannot write Full auto, and cannot write
    /// another field either: the core gives `conflict` and writes nothing.
    /// The same holds for two forms in one window. A save with the stored
    /// preset works as before, also to Full auto.
    #[tokio::test(flavor = "multi_thread", worker_threads = 4)]
    async fn a_stale_edit_gives_conflict_and_writes_nothing() {
        let dir = tempfile::tempdir().unwrap();
        let core = core_with_agent(dir.path()).await;
        let before = stored(&core).await;
        assert_eq!(before.permission_preset, Some(PermissionPreset::Ask));
        let unchanged = written(&core).await;

        let full_auto = AgentSettings {
            permission_preset: PermissionPreset::FullAuto,
            prompt: "a new prompt".to_owned(),
            ..before.agent_settings()
        };
        let error = edit_member_with(
            &core,
            id(),
            full_auto.clone(),
            PermissionPreset::EditWorktree,
        )
        .await
        .unwrap_err();
        assert_eq!(error.kind, crate::error::ErrorKind::Conflict);
        assert_eq!(error.message, CHANGED);
        assert_eq!(written(&core).await, unchanged);
        // The same settings with the preset of the row: still stale.
        let prompt_only = AgentSettings {
            prompt: "a new prompt".to_owned(),
            ..before.agent_settings()
        };
        let error = edit_member_with(&core, id(), prompt_only, PermissionPreset::FullAuto)
            .await
            .unwrap_err();
        assert_eq!(error.kind, crate::error::ErrorKind::Conflict);
        assert_eq!(written(&core).await, unchanged);

        // One window, two forms: both load Ask. The first saves Edit in
        // worktree. The second, which still has Ask, cannot save Full auto.
        let loaded = get_member_settings_with(&core, id()).await.unwrap();
        let first = AgentSettings {
            permission_preset: PermissionPreset::EditWorktree,
            ..loaded.clone()
        };
        let view = edit_member_with(&core, id(), first, loaded.permission_preset)
            .await
            .unwrap();
        assert_eq!(view.permission_preset, Some(PermissionPreset::EditWorktree));
        let after_first = written(&core).await;
        let error = edit_member_with(&core, id(), full_auto.clone(), loaded.permission_preset)
            .await
            .unwrap_err();
        assert_eq!(error.kind, crate::error::ErrorKind::Conflict);
        assert_eq!(written(&core).await, after_first);

        // A form that loaded the stored preset saves, also Full auto.
        let current = get_member_settings_with(&core, id())
            .await
            .unwrap()
            .permission_preset;
        let view = edit_member_with(&core, id(), full_auto, current)
            .await
            .unwrap();
        assert_eq!(view.permission_preset, Some(PermissionPreset::FullAuto));
        let row = stored(&core).await;
        assert_eq!(row.permission_preset, Some(PermissionPreset::FullAuto));
        assert_eq!(row.prompt, "a new prompt");
        core.shutdown().await;
    }

    #[test]
    fn an_unknown_a_removed_and_a_human_member_are_not_found() {
        let removed = Member {
            removed_at: Some(5),
            ..agent()
        };
        let human = Member {
            kind: MemberKind::Human,
            ..agent()
        };
        for member in [None, Some(removed), Some(human)] {
            let error = settings_of(member, &id()).unwrap_err();
            assert!(matches!(&error, HubError::MemberNotFound(member) if *member == id()));
            assert_eq!(
                hub_error("get_member_settings", error).kind,
                crate::error::ErrorKind::NotFound
            );
        }
    }
}
