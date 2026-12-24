//! Commands of the human about routing and closing (PRD 7.3, 11.2;
//! `docs/design-m2.md`, section 11.1).
//!
//! Each command waits for the core and calls a plain function `<name>_with`
//! that takes the [`Core`]. Each body makes one call to the hub or to a
//! store read. The hub decides each rule.

use tauri::{Runtime, State, Webview};

use super::agent_window::{UNKNOWN_WINDOW, label_member};
use super::support::{hub_error, ready, store_error};
use crate::MAIN_WINDOW;
use crate::error::{CommandError, ErrorKind};
use crate::hub::PostOrigin;
use crate::model::{DecisionDraft, MemberId, PostReceipt, RoomEventView, RoomId, RoomSummary, Seq};
use crate::state::{Core, CoreState};

/// The error text of a `read_room_events` of an agent window for another
/// room (#459, issue 5 (d)).
pub const OTHER_ROOM: &str = "this window shows an agent of another room";

/// The most room events that `read_room_events` returns. `ROOM_EVENTS_LIMIT`
/// in `src/state/controller.ts` and `EVENT_PAGE` in
/// `src/features/agentWindow/controller.ts` must have the same value: the UI
/// takes a shorter page as the first page of the room (`docs/design-m2.md`,
/// 11.3). A test of `controller.test.ts` of the agent window checks it.
pub const READ_ROOM_EVENTS_LIMIT: u32 = 200;

/// Routes or dismisses a message that needs routing, as the human.
///
/// # Errors
///
/// Returns a [`CommandError`]. The kind is `invalid` when the message needs
/// no routing or the decision is not valid.
#[tauri::command]
pub async fn decide_message(
    core: State<'_, CoreState>,
    room_id: RoomId,
    seq: Seq,
    decision: DecisionDraft,
) -> Result<PostReceipt, CommandError> {
    decide_message_with(
        &*ready(&core, "decide_message").await?,
        room_id,
        seq,
        decision,
    )
    .await
}

/// The body of [`decide_message`]. The decider is always the human of the
/// room.
///
/// # Errors
///
/// Returns a [`CommandError`].
pub async fn decide_message_with(
    core: &Core,
    room_id: RoomId,
    seq: Seq,
    decision: DecisionDraft,
) -> Result<PostReceipt, CommandError> {
    const COMMAND: &str = "decide_message";
    // A note or a reason is text of the user: do not log it.
    tracing::debug!(command = COMMAND, room = %room_id, seq, "command");
    let origin = PostOrigin::Human {
        room: room_id.clone(),
    };
    core.hub()
        .decide(origin, room_id, seq, decision)
        .await
        .map_err(|error| hub_error(COMMAND, error))
}

/// Delivers a message that the depth cap held, at depth 0 (Continue).
///
/// # Errors
///
/// Returns a [`CommandError`].
#[tauri::command]
pub async fn continue_message(
    core: State<'_, CoreState>,
    room_id: RoomId,
    seq: Seq,
) -> Result<PostReceipt, CommandError> {
    continue_message_with(&*ready(&core, "continue_message").await?, room_id, seq).await
}

/// The body of [`continue_message`].
///
/// # Errors
///
/// Returns a [`CommandError`].
pub async fn continue_message_with(
    core: &Core,
    room_id: RoomId,
    seq: Seq,
) -> Result<PostReceipt, CommandError> {
    const COMMAND: &str = "continue_message";
    tracing::debug!(command = COMMAND, room = %room_id, seq, "command");
    core.hub()
        .continue_message(room_id, seq)
        .await
        .map_err(|error| hub_error(COMMAND, error))
}

/// Accepts or declines the close proposal of the moderator.
///
/// # Errors
///
/// Returns a [`CommandError`].
#[tauri::command]
pub async fn answer_close(
    core: State<'_, CoreState>,
    room_id: RoomId,
    accept: bool,
) -> Result<RoomSummary, CommandError> {
    answer_close_with(&*ready(&core, "answer_close").await?, room_id, accept).await
}

/// The body of [`answer_close`].
///
/// # Errors
///
/// Returns a [`CommandError`].
pub async fn answer_close_with(
    core: &Core,
    room_id: RoomId,
    accept: bool,
) -> Result<RoomSummary, CommandError> {
    const COMMAND: &str = "answer_close";
    tracing::debug!(command = COMMAND, room = %room_id, accept, "command");
    core.hub()
        .answer_close(room_id, accept)
        .await
        .map_err(|error| hub_error(COMMAND, error))
}

/// Returns the room events with `id > afterId`, in order. With `beforeId`,
/// the last `limit` events with `id < beforeId` (the page before the oldest
/// event that the UI has). With neither, the last `limit` events. At most
/// [`READ_ROOM_EVENTS_LIMIT`] events. `afterId` and `beforeId` together are
/// `invalid`.
///
/// # Errors
///
/// Returns a [`CommandError`].
///
/// #459, issue 5 (d) (`docs/design-agent-view.md`, section 12): an agent
/// window reads only the room events of the room of its own member
/// ([`check_room_window`]).
#[tauri::command]
pub async fn read_room_events<R: Runtime>(
    webview: Webview<R>,
    core: State<'_, CoreState>,
    room_id: RoomId,
    after_id: Option<i64>,
    before_id: Option<i64>,
    limit: Option<u32>,
) -> Result<Vec<RoomEventView>, CommandError> {
    const COMMAND: &str = "read_room_events";
    let core = ready(&core, COMMAND).await?;
    let label = webview.label();
    let own = match label_member(label) {
        Some(member) => core
            .store()
            .member(&member)
            .await
            .map_err(|error| store_error(COMMAND, error))?,
        None => None,
    };
    let own = own.as_ref().map(|member| (&member.id, &member.room_id));
    check_room_window(label, own, &room_id).inspect_err(|error| {
        tracing::warn!(
            command = COMMAND,
            window = label,
            room = %room_id,
            reason = %error.message,
            "the window check refused the command"
        );
    })?;
    read_room_events_with(&core, room_id, after_id, before_id, limit).await
}

/// #459, issue 5 (d): the window check of `read_room_events`. The main
/// window reads each room. An agent window (`agent-<X>`) reads only the room
/// of the member X: `own` is the ID and the room of the member row of X
/// (`None` when it does not exist). Each other label is refused.
///
/// # Errors
///
/// Returns a [`CommandError`] of the kind `invalid`.
pub fn check_room_window(
    label: &str,
    own: Option<(&MemberId, &RoomId)>,
    room: &RoomId,
) -> Result<(), CommandError> {
    if label == MAIN_WINDOW {
        return Ok(());
    }
    let Some(member) = label_member(label) else {
        return Err(CommandError::new(ErrorKind::Invalid, UNKNOWN_WINDOW));
    };
    match own {
        Some((id, own_room)) if *id == member && own_room == room => Ok(()),
        _ => Err(CommandError::new(ErrorKind::Invalid, OTHER_ROOM)),
    }
}

/// The body of [`read_room_events`]. `limit: None` and a limit above
/// [`READ_ROOM_EVENTS_LIMIT`] give [`READ_ROOM_EVENTS_LIMIT`].
///
/// # Errors
///
/// Returns a [`CommandError`].
pub async fn read_room_events_with(
    core: &Core,
    room_id: RoomId,
    after_id: Option<i64>,
    before_id: Option<i64>,
    limit: Option<u32>,
) -> Result<Vec<RoomEventView>, CommandError> {
    const COMMAND: &str = "read_room_events";
    let limit = limit.map_or(READ_ROOM_EVENTS_LIMIT, |limit| {
        limit.min(READ_ROOM_EVENTS_LIMIT)
    });
    tracing::debug!(command = COMMAND, room = %room_id, ?after_id, ?before_id, limit, "command");
    let store = core.store();
    let events = match (after_id, before_id) {
        (Some(_), Some(_)) => {
            return Err(CommandError::new(
                ErrorKind::Invalid,
                "give afterId or beforeId, not both",
            ));
        }
        (None, Some(before)) => store.room_events_before(&room_id, before, limit).await,
        (after, None) => store.room_events(&room_id, after, limit).await,
    }
    .map_err(|error| store_error(COMMAND, error))?;
    Ok(events.iter().map(RoomEventView::from_event).collect())
}

#[cfg(test)]
mod tests {
    use super::*;

    /// #459, issue 5 (d): the main window reads each room; an agent window
    /// only the room of its own member; each other label nothing.
    #[test]
    fn the_window_check_of_read_room_events() {
        let room = RoomId::from("r1");
        let other = RoomId::from("r2");
        let member = MemberId::from("m1");
        let stranger = MemberId::from("m2");
        assert!(check_room_window(MAIN_WINDOW, None, &room).is_ok());
        assert!(check_room_window("agent-m1", Some((&member, &room)), &room).is_ok());
        for (label, own, wanted, text) in [
            ("agent-m1", Some((&member, &room)), &other, OTHER_ROOM),
            ("agent-m1", None, &room, OTHER_ROOM),
            ("agent-m1", Some((&stranger, &room)), &room, OTHER_ROOM),
            ("agent-", None, &room, UNKNOWN_WINDOW),
            ("agent-m_1", None, &room, UNKNOWN_WINDOW),
            ("settings", None, &room, UNKNOWN_WINDOW),
        ] {
            let error = check_room_window(label, own, wanted).unwrap_err();
            assert_eq!(error.kind, ErrorKind::Invalid, "{label}");
            assert_eq!(error.message, text, "{label}");
        }
    }
}
