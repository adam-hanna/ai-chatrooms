//! Commands about rooms and messages (`docs/design.md`, section 8.2).
//!
//! Each command waits for the core and calls a plain function `<name>_with`
//! that takes the [`Core`]. Tests with no Tauri runtime (issue #75) call that
//! function.
//!
//! The reads go to the store and map each row to its view with the `from_*`
//! functions of `model`, so that a read gives the same view as the event of
//! the hub. The writes go to the hub. No command decides a rule of the hub.
//! No log line holds a message body.

use std::collections::{BTreeMap, HashMap};

use tauri::State;

use super::support::{hub_error, ready, room_not_found, store_error};
use super::worktrees::check_worktree_repo;
use crate::error::CommandError;
use crate::hub::{HubError, PostOrigin};
use crate::model::{
    MemberId, MemberView, MessageDraft, MessageView, NewRoom, PostReceipt, RoomId, RoomSnapshot,
    RoomSummary, RoutingDecision, Seq,
};
use crate::state::{Core, CoreState};

/// The most messages that `read_messages` returns.
pub const READ_MESSAGES_LIMIT: u32 = 200;

/// Returns each room.
///
/// # Errors
///
/// Returns a [`CommandError`].
#[tauri::command]
pub async fn list_rooms(core: State<'_, CoreState>) -> Result<Vec<RoomSummary>, CommandError> {
    list_rooms_with(&*ready(&core, "list_rooms").await?).await
}

/// The body of [`list_rooms`]: each room, in the order of creation, with
/// its moderator flag and its count of messages that wait for the human.
///
/// # Errors
///
/// Returns a [`CommandError`].
pub async fn list_rooms_with(core: &Core) -> Result<Vec<RoomSummary>, CommandError> {
    const COMMAND: &str = "list_rooms";
    tracing::debug!(command = COMMAND, "command");
    let store = core.store();
    let rooms = store
        .rooms()
        .await
        .map_err(|error| store_error(COMMAND, error))?;
    let mut summaries = Vec::with_capacity(rooms.len());
    for room in &rooms {
        let members = store
            .members(&room.id)
            .await
            .map_err(|error| store_error(COMMAND, error))?;
        let needs_human = store
            .needs_human_count(&room.id)
            .await
            .map_err(|error| store_error(COMMAND, error))?;
        // M5 (`docs/design-m5.md`, section 6.3): the count of the messages
        // that wait for the moderator.
        let waiting = store
            .waiting_count(&room.id)
            .await
            .map_err(|error| store_error(COMMAND, error))?;
        summaries.push(RoomSummary::from_room(room, &members, needs_human).with_waiting(waiting));
    }
    Ok(summaries)
}

/// Makes a room in the state `running`, with one human member named `human`
/// and the agents. The supervisor starts the agents.
///
/// # Errors
///
/// Returns a [`CommandError`]. The kind is `invalid` when the user can
/// correct the spec.
#[tauri::command]
pub async fn create_room(
    core: State<'_, CoreState>,
    spec: NewRoom,
) -> Result<RoomSnapshot, CommandError> {
    create_room_with(&*ready(&core, "create_room").await?, spec).await
}

/// The body of [`create_room`]. The hub checks the spec and writes the room.
/// When an agent has a worktree, the command first checks that the
/// repository path is the top-level folder of a git repository
/// (`docs/design-m2.md`, section 10): the hub runs no git. M5 (section 13.2
/// of `docs/design-m5.md`): the provider of `spec.moderator` must be a
/// provider of the app. The hub has no catalog, so the command checks it.
///
/// # Errors
///
/// Returns a [`CommandError`].
pub async fn create_room_with(core: &Core, spec: NewRoom) -> Result<RoomSnapshot, CommandError> {
    const COMMAND: &str = "create_room";
    tracing::debug!(command = COMMAND, agents = spec.agents.len(), "command");
    if let Some(moderator) = &spec.moderator
        && core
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
    if spec.agents.iter().any(|agent| agent.worktree) {
        check_worktree_repo(core, COMMAND, &spec.repo_path).await?;
    }
    core.hub()
        .create_room(spec)
        .await
        .map_err(|error| hub_error(COMMAND, error))
}

/// Returns a room with its members.
///
/// # Errors
///
/// Returns a [`CommandError`] of the kind `not_found` for an unknown room.
#[tauri::command]
pub async fn get_room(
    core: State<'_, CoreState>,
    room_id: RoomId,
) -> Result<RoomSnapshot, CommandError> {
    get_room_with(&*ready(&core, "get_room").await?, room_id).await
}

/// The body of [`get_room`]. The room, its members and their pending
/// counts come from one read transaction (`Store::room_snapshot`), so the
/// snapshot is one point in time. It has each member in the order in which
/// they joined, also a removed member (`removed: true`), so that the UI can
/// show the name of each sender.
///
/// # Errors
///
/// Returns a [`CommandError`].
pub async fn get_room_with(core: &Core, room_id: RoomId) -> Result<RoomSnapshot, CommandError> {
    const COMMAND: &str = "get_room";
    tracing::debug!(command = COMMAND, room = %room_id, "command");
    let Some(rows) = core
        .store()
        .room_snapshot(&room_id)
        .await
        .map_err(|error| store_error(COMMAND, error))?
    else {
        return Err(room_not_found(COMMAND, room_id));
    };
    let needs_human = core
        .store()
        .needs_human_count(&room_id)
        .await
        .map_err(|error| store_error(COMMAND, error))?;
    // M5 (`docs/design-m5.md`, section 6.3).
    let waiting = core
        .store()
        .waiting_count(&room_id)
        .await
        .map_err(|error| store_error(COMMAND, error))?;
    let pending: HashMap<MemberId, u32> = rows.pending.into_iter().collect();
    let members = rows
        .members
        .iter()
        .map(|member| {
            let count = pending.get(&member.id).copied().unwrap_or(0);
            MemberView::from_member(member, count)
        })
        .collect();
    Ok(RoomSnapshot {
        room: RoomSummary::from_room(&rows.room, &rows.members, needs_human).with_waiting(waiting),
        members,
    })
}

/// Returns the messages of a room with `seq > after_seq`, in order. With no
/// `after_seq`, the last `limit` messages. At most [`READ_MESSAGES_LIMIT`]
/// messages.
///
/// # Errors
///
/// Returns a [`CommandError`].
#[tauri::command]
pub async fn read_messages(
    core: State<'_, CoreState>,
    room_id: RoomId,
    after_seq: Option<Seq>,
    limit: Option<u32>,
) -> Result<Vec<MessageView>, CommandError> {
    read_messages_with(
        &*ready(&core, "read_messages").await?,
        room_id,
        after_seq,
        limit,
    )
    .await
}

/// The body of [`read_messages`]. `limit: None` and a limit above
/// [`READ_MESSAGES_LIMIT`] give [`READ_MESSAGES_LIMIT`]. `failedFor` of each
/// message comes from one read of `Store::failed_deliveries`, and `decision`
/// from one read of `Store::decisions`.
///
/// # Errors
///
/// Returns a [`CommandError`] of the kind `not_found` for an unknown room.
pub async fn read_messages_with(
    core: &Core,
    room_id: RoomId,
    after_seq: Option<Seq>,
    limit: Option<u32>,
) -> Result<Vec<MessageView>, CommandError> {
    const COMMAND: &str = "read_messages";
    let limit = limit.map_or(READ_MESSAGES_LIMIT, |limit| limit.min(READ_MESSAGES_LIMIT));
    tracing::debug!(command = COMMAND, room = %room_id, ?after_seq, limit, "command");
    let store = core.store();
    // An unknown room has no messages. Tell the UI that the room is unknown,
    // not that it is empty.
    if store
        .room(&room_id)
        .await
        .map_err(|error| store_error(COMMAND, error))?
        .is_none()
    {
        return Err(room_not_found(COMMAND, room_id));
    }
    let messages = store
        .messages(&room_id, after_seq, limit, None)
        .await
        .map_err(|error| store_error(COMMAND, error))?;
    let (Some(first), Some(last)) = (messages.first(), messages.last()) else {
        return Ok(Vec::new());
    };
    let mut failed: BTreeMap<Seq, Vec<MemberId>> = BTreeMap::new();
    for (seq, member) in store
        .failed_deliveries(&room_id, first.seq, last.seq)
        .await
        .map_err(|error| store_error(COMMAND, error))?
    {
        failed.entry(seq).or_default().push(member);
    }
    let decisions: BTreeMap<Seq, RoutingDecision> = store
        .decisions(&room_id, first.seq, last.seq)
        .await
        .map_err(|error| store_error(COMMAND, error))?
        .into_iter()
        .map(|decision| (decision.seq, decision))
        .collect();
    Ok(messages
        .iter()
        .map(|message| {
            let failed_for = failed.remove(&message.seq).unwrap_or_default();
            MessageView::from_message(message, failed_for)
                .with_decision(decisions.get(&message.seq))
        })
        .collect())
}

/// Posts a message as the human.
///
/// # Errors
///
/// Returns a [`CommandError`]. The kind is `invalid` when the user can
/// correct the draft.
#[tauri::command]
pub async fn post_message(
    core: State<'_, CoreState>,
    room_id: RoomId,
    draft: MessageDraft,
) -> Result<PostReceipt, CommandError> {
    post_message_with(&*ready(&core, "post_message").await?, room_id, draft).await
}

/// The body of [`post_message`]. The sender is always the human of the room:
/// the hub finds the human member from the room. The UI cannot give a member
/// ID as the sender.
///
/// M4 (`docs/design-m4.md`, section 7.4): `draft.urgent` goes to the hub as
/// it is. The hub refuses or stores it (issue 2.1).
///
/// # Errors
///
/// Returns a [`CommandError`].
pub async fn post_message_with(
    core: &Core,
    room_id: RoomId,
    draft: MessageDraft,
) -> Result<PostReceipt, CommandError> {
    const COMMAND: &str = "post_message";
    // The draft holds the body. Log only its size.
    tracing::debug!(
        command = COMMAND,
        room = %room_id,
        recipients = draft.to.len(),
        bytes = draft.body.len(),
        urgent = draft.urgent,
        "command"
    );
    core.hub()
        .post(PostOrigin::Human { room: room_id }, draft)
        .await
        .map_err(|error| hub_error(COMMAND, error))
}
