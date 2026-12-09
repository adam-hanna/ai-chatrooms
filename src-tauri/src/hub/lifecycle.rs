//! The room lifecycle and the members of a room (PRD F2, F7;
//! `docs/design-m2.md`, sections 5.6 and 5.7): pause, resume, close,
//! reopen, add and remove a member, the room settings and the read `seq`.
//!
//! Each method is a hook of the dispatch in `actor.rs`
//! (`docs/design-m2.md`, section 5.2). Wave 0 (#213) gives stubs that
//! return [`HubError::NotImplemented`]. Issue #218 writes them.

use super::HubError;
use super::actor::{After, Hub};
use crate::model::{
    MemberId, MemberView, NewMember, RoomAction, RoomId, RoomPatch, RoomSummary, Seq,
};

impl Hub {
    /// `UpdateRoom`: a new brief (`brief_rev + 1`, room event
    /// `BriefChanged`) or new settings (room event `SettingsChanged`, a wake
    /// for each active agent). Allowed in `running` and `paused`.
    pub(super) async fn update_room(
        &mut self,
        room: &RoomId,
        patch: RoomPatch,
    ) -> Result<(RoomSummary, After), HubError> {
        let _ = (room, patch);
        Err(HubError::NotImplemented("update_room"))
    }

    /// `SetRoomState`: the table of `docs/design-m2.md`, section 5.6.
    pub(super) async fn set_room_state(
        &mut self,
        room: &RoomId,
        action: RoomAction,
    ) -> Result<(RoomSummary, After), HubError> {
        let _ = (room, action);
        Err(HubError::NotImplemented("set_room_state"))
    }

    /// `AddMember`: a late joiner with its catch-up (`docs/design-m2.md`,
    /// section 5.7).
    pub(super) async fn add_member(
        &mut self,
        room: &RoomId,
        member: NewMember,
    ) -> Result<(MemberView, After), HubError> {
        let _ = (room, member);
        Err(HubError::NotImplemented("add_member"))
    }

    /// `RemoveMember`: `removed_at`, `roster_rev + 1`, room event
    /// `MemberLeft`, each `pending` delivery to `failed`, and
    /// `stop_member(m, end_session: true)`. A removed moderator calls
    /// `moderation::moderator_removed`.
    pub(super) async fn remove_member(
        &mut self,
        member: &MemberId,
    ) -> Result<((), After), HubError> {
        let _ = member;
        Err(HubError::NotImplemented("remove_member"))
    }

    /// `MarkRead`: moves `rooms.read_seq` forward only, and emits
    /// `RoomChanged` when it moved.
    pub(super) async fn mark_read(
        &mut self,
        room: &RoomId,
        seq: Seq,
    ) -> Result<((), After), HubError> {
        let _ = (room, seq);
        Err(HubError::NotImplemented("mark_read"))
    }
}
