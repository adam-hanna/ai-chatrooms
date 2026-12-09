//! The moderator flow (PRD 7.3; `docs/design-m2.md`, sections 5.3, 5.4 and
//! 5.8): route, dismiss, their checks, the re-flag, the escalation timer,
//! the close proposal and Continue.
//!
//! Each method is a hook of `actor.rs` or `lifecycle.rs`
//! (`docs/design-m2.md`, section 5.2). Wave 0 (#213) gives stubs: a command
//! returns [`HubError::NotImplemented`], and each other hook does nothing.
//! Issue #219 writes them.

use super::actor::{After, Hub};
use super::{HubError, PostOrigin};
use crate::model::{
    DecisionDraft, InputId, Member, MemberId, Message, PostReceipt, Room, RoomId, RoomSummary, Seq,
};
use crate::store::InputOutcome;

impl Hub {
    /// `Decide`: a route or a dismiss of a message in `needs_routing` or
    /// `needs_human`, from the moderator or the human. The first decision
    /// wins.
    pub(super) async fn decide(
        &mut self,
        origin: PostOrigin,
        room: &RoomId,
        seq: Seq,
        decision: DecisionDraft,
    ) -> Result<(PostReceipt, After), HubError> {
        let _ = (origin, room, seq, decision);
        Err(HubError::NotImplemented("decide"))
    }

    /// `Continue`: the human delivers a `capped` message at depth 0, by the
    /// routing rules 3 to 5, with the room event `Continued`.
    pub(super) async fn continue_capped(
        &mut self,
        room: &RoomId,
        seq: Seq,
    ) -> Result<(PostReceipt, After), HubError> {
        let _ = (room, seq);
        Err(HubError::NotImplemented("continue"))
    }

    /// `ProposeClose`: `close_room` of the moderator (`docs/design-m2.md`,
    /// section 5.8).
    pub(super) async fn propose_close(
        &mut self,
        member: &MemberId,
        summary: String,
    ) -> Result<(PostReceipt, After), HubError> {
        let _ = (member, summary);
        Err(HubError::NotImplemented("propose_close"))
    }

    /// `AnswerClose`: `accept: true` closes the room, `false` clears the
    /// proposal with the room event `CloseDeclined`.
    pub(super) async fn answer_close(
        &mut self,
        room: &RoomId,
        accept: bool,
    ) -> Result<(RoomSummary, After), HubError> {
        let _ = (room, accept);
        Err(HubError::NotImplemented("answer_close"))
    }

    /// After the commit of a post: a message of rule 4 gets the deadline
    /// `created_at + routing_timeout_secs` in `deadlines`.
    pub(super) fn after_post(&mut self, room: &Room, message: &Message) {
        let _ = (room, message);
    }

    /// After the commit of `FinishInputs`: the re-flag of PRD 7.3. At `Done`
    /// of the moderator, each `needs_routing` delivery of the inputs whose
    /// message is still undecided and has `reflagged = 0` goes back to
    /// `pending` with `reflagged = 1`. A failure is logged.
    pub(super) async fn after_finish(
        &mut self,
        member: &Member,
        inputs: &[InputId],
        outcome: InputOutcome,
        after: &mut After,
    ) {
        let _ = (member, inputs, outcome, after);
    }

    /// At a reopen: adds the deadline of each undecided message of the room
    /// again (`Store::undecided`).
    // `allow`, not `expect`: #218 calls it from `lifecycle.rs` and must not
    // edit this file (#219 owns it). #219 removes the attribute.
    #[allow(dead_code, reason = "lifecycle.rs calls it at a reopen (#218)")]
    pub(super) async fn rearm_room(&mut self, room: &Room) -> Result<(), HubError> {
        let _ = room;
        Ok(())
    }

    /// At the remove of the moderator: each undecided message of the room
    /// goes to `needs_human` at once, and its deadline goes.
    #[allow(dead_code, reason = "lifecycle.rs calls it at a remove (#218)")]
    pub(super) async fn moderator_removed(
        &mut self,
        room: &Room,
        member: &MemberId,
        after: &mut After,
    ) -> Result<(), HubError> {
        let _ = (room, member, after);
        Ok(())
    }

    /// The timer branch of the loop: the first deadline is due. Each due
    /// message that is still `needs_routing` goes to `needs_human`, with the
    /// room event `RoutingEscalated`, `MessageAppended` and `RoomChanged`.
    /// It must remove each due deadline, else the loop calls it again at
    /// once. The stub of wave 0 only removes them.
    pub(super) async fn on_deadline(&mut self) {
        let now = self.clock.now();
        while self.deadlines.first().is_some_and(|(at, _, _)| *at <= now) {
            self.deadlines.pop_first();
        }
    }
}
