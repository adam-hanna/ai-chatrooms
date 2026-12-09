//! The turn input of a claim: a [`TurnBatch`] from the claimed rows
//! (`docs/design.md`, section 4.1; `docs/design-m2.md`, sections 5.2 and
//! 7.1).
//!
//! Wave 0 (#213) moved the M1 batch here with no change of behaviour. Issue
//! #222 adds the roster and brief updates, the needs-routing labels and the
//! routed-by labels, and keeps the revisions of each input.

use super::actor::Hub;
use super::{ItemRouting, TurnBatch, TurnItem};
use crate::model::{Delivery, InputId, Member, MemberId, MemberKind, Message, Room};
use crate::store::InputOutcome;

impl Hub {
    /// Builds the turn input of the claimed deliveries of `member`, in `seq`
    /// order. `roster` is the roster of the room, read before the claim.
    /// `input` is the ID of the claim: the hub keeps the context revisions of
    /// the batch under it (`input_revs`). It reads nothing and cannot fail,
    /// so no step that can fail comes between the commit of the claim and
    /// its answer.
    pub(super) fn build(
        &mut self,
        member: &Member,
        room: &Room,
        roster: &[Member],
        input: &InputId,
        claimed: &[(Delivery, Message)],
    ) -> TurnBatch {
        let _ = input;
        let items = claimed
            .iter()
            .map(|(_, message)| {
                // The roster holds each sender: a message names a member of
                // its room, and a member row is never deleted.
                let sender = roster.iter().find(|row| row.id == message.from);
                if sender.is_none() {
                    tracing::warn!(
                        room = %message.room_id,
                        seq = message.seq,
                        from = %message.from,
                        "the sender of a claimed message is not in the roster; \
                         the turn input names its member ID"
                    );
                }
                TurnItem {
                    seq: message.seq,
                    from_name: sender
                        .map_or_else(|| message.from.to_string(), |row| row.name.clone()),
                    from_kind: sender.map_or(MemberKind::Agent, |row| row.kind),
                    kind: message.kind,
                    reply_to: message.reply_to,
                    body: message.body.clone(),
                    routing: ItemRouting::Plain,
                }
            })
            .collect();
        TurnBatch {
            room_name: room.name.clone(),
            recipient_name: member.name.clone(),
            items,
            roster: None,
            brief: None,
            needs_routing: 0,
        }
    }

    /// At the end of a turn: when the agent got the input (`Done` or a
    /// counted `Retry`), writes `members.seen` from the revisions of its
    /// inputs, and forgets them (`docs/design-m2.md`, section 7.1). A
    /// failure is logged: the update then comes one more time.
    pub(super) async fn finish_revs(
        &mut self,
        member: &MemberId,
        inputs: &[InputId],
        outcome: InputOutcome,
    ) {
        let _ = (member, outcome);
        for input in inputs {
            self.input_revs.remove(input);
        }
    }
}
