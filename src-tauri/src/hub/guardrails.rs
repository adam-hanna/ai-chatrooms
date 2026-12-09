//! The guardrails of PRD 7.5 as pure functions (`docs/design-m2.md`, section
//! 5.5). The actor reads the facts from the store and calls them. No
//! function here reads the store, the clock or a channel.
//!
//! Wave 0 (#213) gives the M1 behaviour: no depth cap, no duplicate check,
//! the claim gate is open, and a room is never quiet. Issue #220 writes the
//! rules.

use super::HubError;
use crate::model::{Hold, Member, MemberId, Message, Room, RoomSettings, RoomState, UnixMillis};

/// `true` when a message of this depth is over the depth cap and is stored
/// `capped`, with no delivery.
pub fn depth_capped(depth: u32, settings: &RoomSettings) -> bool {
    let _ = (depth, settings);
    false
}

/// The duplicate send check: the same sender, the same body (byte for byte),
/// the same set of recipients after the expansion, in the window. `recent`
/// holds the messages of the sender in the window, newest first.
///
/// # Errors
///
/// Returns [`HubError::DuplicateSend`].
pub fn check_duplicate(
    body: &str,
    to: &[MemberId],
    recent: &[Message],
    settings: &RoomSettings,
    now: UnixMillis,
) -> Result<(), HubError> {
    let _ = (body, to, recent, settings, now);
    Ok(())
}

/// The facts that the claim gate needs. The actor reads them before the
/// claim.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ClaimFacts {
    pub room_state: RoomState,
    pub turns_used: u32,
    /// The turn starts of the member in the last hour.
    pub member_turn_starts: Vec<UnixMillis>,
    /// The `in_turn` recipients of the room.
    pub slots_taken: Vec<MemberId>,
}

/// What the claim gate decides.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ClaimGate {
    /// The claim can take the deliveries.
    Open,
    /// The member gets `Claim::Held` with this hold.
    Hold(Hold),
    /// The turn budget is used: the claim pauses the room.
    PauseRoom,
}

/// The gate of a claim: the room state, the budget, the turn rate and the
/// concurrency, in this order (`docs/design-m2.md`, section 5.5).
pub fn claim_gate(
    member: &MemberId,
    facts: &ClaimFacts,
    settings: &RoomSettings,
    now: UnixMillis,
) -> ClaimGate {
    let _ = (member, facts, settings, now);
    ClaimGate::Open
}

/// `true` when the room is quiet: it is `running`, no agent is `starting` or
/// `running`, and nothing is `pending` or `in_turn`. `pending` holds the
/// count of `pending` deliveries of each member.
pub fn is_quiet(
    room: &Room,
    members: &[Member],
    pending: &[(MemberId, u32)],
    slots_taken: usize,
) -> bool {
    let _ = (room, members, pending, slots_taken);
    false
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_wave_0_functions_keep_the_m1_behaviour() {
        let settings = RoomSettings::default();
        assert!(!depth_capped(1_000, &settings));
        assert!(check_duplicate("b", &[], &[], &settings, 0).is_ok());
        let facts = ClaimFacts {
            room_state: RoomState::Running,
            turns_used: 0,
            member_turn_starts: Vec::new(),
            slots_taken: Vec::new(),
        };
        assert_eq!(
            claim_gate(&MemberId::from("m"), &facts, &settings, 0),
            ClaimGate::Open
        );
    }
}
