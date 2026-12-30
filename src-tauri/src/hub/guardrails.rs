//! The guardrails of PRD 7.5 as pure functions (`docs/design-m2.md`, section
//! 5.5). The actor reads the facts from the store and calls them. No
//! function here reads the store, the clock or a channel.

use super::HubError;
use crate::model::{
    Hold, HoldReason, Member, MemberId, MemberKind, MemberState, Message, Room, RoomSettings,
    RoomState, UnixMillis,
};

/// M5 (`docs/design-m5.md`, sections 5.1 and 16): the waiting limit. `waiting`
/// is the count of undecided messages of the sender. Pure.
///
/// # Errors
///
/// [`HubError::WaitingLimit`] when the sender has `waiting_per_agent`
/// undecided messages (or more: a lowered limit). With no limit (`None`,
/// issue #447), never.
pub fn check_waiting(waiting: usize, settings: &RoomSettings) -> Result<(), HubError> {
    let Some(limit) = settings.waiting_per_agent else {
        return Ok(());
    };
    if waiting >= usize::try_from(limit).unwrap_or(usize::MAX) {
        return Err(HubError::WaitingLimit { limit });
    }
    Ok(())
}

/// M5 (`docs/design-m5.md`, section 5.1): the refused resend. The body (byte
/// for byte) and the set of recipients equal a message of `refused` whose
/// decision is `refuse` and is younger than `REFUSED_RESEND_WINDOW`. Pure.
///
/// # Errors
///
/// [`HubError::RefusedBefore`] with the `seq` of the refused message. When
/// more than one matches, the newest one.
///
/// The window is on the time of the refusal, and a [`Message`] does not
/// carry that time. So the caller gives in `refused` only the messages of
/// the sender that were refused since `now - REFUSED_RESEND_WINDOW`
/// (`Store::refused_of`), and this function compares only the body and the
/// recipients. `now` stays in the signature of the contract and is not read.
pub fn check_refused_resend(
    body: &str,
    to: &[MemberId],
    refused: &[Message],
    now: UnixMillis,
) -> Result<(), HubError> {
    let _ = now;
    let wanted = recipient_set(to);
    match refused
        .iter()
        .filter(|message| message.body == body && recipient_set(&message.to) == wanted)
        .max_by_key(|message| message.seq)
    {
        Some(message) => Err(HubError::RefusedBefore { seq: message.seq }),
        None => Ok(()),
    }
}

/// The window of the turn rate: one hour (PRD 7.5, "Turns per agent per
/// hour").
pub const TURN_RATE_WINDOW: UnixMillis = 3_600_000;

/// `true` when a message of this depth is over the depth cap and is stored
/// `capped`, with no delivery. A message at the cap passes. With no cap
/// (`None`, issue #447), no message is capped.
pub fn depth_capped(depth: u32, settings: &RoomSettings) -> bool {
    settings.depth_cap.is_some_and(|cap| depth > cap)
}

/// The duplicate send check: the same sender, the same body (byte for byte),
/// the same set of recipients after the expansion, in the window. `recent`
/// holds the messages of the sender in the window, newest first. The caller
/// gives only messages of the sender; this function checks the time again,
/// so that a message on the edge of the window passes.
///
/// # Errors
///
/// Returns [`HubError::DuplicateSend`] with the age of the earlier message in
/// whole seconds.
pub fn check_duplicate(
    body: &str,
    to: &[MemberId],
    recent: &[Message],
    settings: &RoomSettings,
    now: UnixMillis,
) -> Result<(), HubError> {
    let window = UnixMillis::from(settings.duplicate_window_secs) * 1000;
    if window == 0 {
        return Ok(());
    }
    let wanted = recipient_set(to);
    let duplicate = recent.iter().find(|message| {
        now.saturating_sub(message.created_at) < window
            && message.body == body
            && recipient_set(&message.to) == wanted
    });
    match duplicate {
        Some(message) => Err(HubError::DuplicateSend {
            seconds: u64::try_from(now.saturating_sub(message.created_at).max(0) / 1000)
                .unwrap_or(0),
        }),
        None => Ok(()),
    }
}

/// The recipients as a set: the order and repeats of `to` do not count.
fn recipient_set(to: &[MemberId]) -> Vec<&MemberId> {
    let mut set: Vec<&MemberId> = to.iter().collect();
    set.sort();
    set.dedup();
    set
}

/// The facts that the claim gate needs. The actor reads them before the
/// claim.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ClaimFacts {
    pub room_state: RoomState,
    pub turns_used: u32,
    /// The turn starts of the member in the last hour.
    pub member_turn_starts: Vec<UnixMillis>,
    /// The `in_turn` recipients of the room: the delivery turns that run.
    pub slots_taken: Vec<MemberId>,
    /// The `pending` deliveries of the member. With none, the claim takes
    /// nothing, so no guardrail holds it.
    pub pending: u32,
    /// M5 (`docs/design-m5.md`, section 16): the member is the moderator: its
    /// own turn limit, and no turn slot (issue 1.1).
    pub is_moderator: bool,
    /// M5 (section 16): the active moderator of the room, when the member is
    /// not the moderator. Its slot in `slots_taken` does not count for the
    /// concurrency of another member: the moderator takes no slot. It still
    /// counts for the budget, as each turn that runs. `None` in a room with
    /// no moderator (a room of an earlier version).
    pub moderator: Option<MemberId>,
    /// The updater (`docs/design-updater.md`, section 7.1): the hold on new
    /// work is on. The flag of the hub, in memory only.
    pub update_hold: bool,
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

/// The gate of a claim: a closed room, the hold on new work, the room state,
/// the budget, the turn rate and the concurrency, in this order
/// (`docs/design-m2.md`, section 5.5; `docs/design-updater.md`, section 7.1).
///
/// - A member with no `pending` delivery gives `Open` (the claim takes
///   nothing): a guardrail holds deliveries (PRD 8.1, `held`), and the state
///   `held` or the room event of a hold must not come for a member with
///   nothing to deliver.
/// - A `closed` room gives `Open`: the store claims nothing there, so the
///   claim answers `Nothing`, also during the hold on new work.
/// - The hold on new work (`update_hold`) gives `Held(AppUpdate)` with no
///   time, for each member, also the moderator, in a running and in a paused
///   room. It comes before the other rules, so the hold never pauses a room
///   for its budget and adds no room event. The member waits for the wake of
///   the hub at "off".
/// - A `paused` room gives `Held(RoomPaused)`.
/// - The budget: `turns_used` counts each delivery turn that started. When
///   it reached the budget, the claim pauses the room. While the turns that
///   run can still reach it, the claim waits for a slot (`RoomBusy`), so that
///   the room does not run more turns than the budget.
/// - The turn rate: the starts of the last hour. `until` is the time at which
///   the count falls below the limit: with the limit `n` and the starts
///   `s` (oldest first), `s[len - n]` plus one hour. For `len == n` it is the
///   oldest start plus one hour.
/// - The concurrency: the slots of the other members. A member that holds a
///   slot already does not wait for itself.
///
/// M5 (`docs/design-m5.md`, section 16): the
/// moderator (`is_moderator`) has its own turn limit,
/// `moderator_turns_per_hour`, in place of `turns_per_agent_per_hour`. It
/// takes no slot and waits for none: the concurrency does not hold it, and
/// the slot of the moderator (`moderator`) does not hold another member.
/// The room can thus run one turn more than `concurrent_turns` while the
/// moderator runs. The room state and the budget hold the moderator as each
/// member.
///
/// Issue #447: a limit that is `None` (no limit) never holds. The room state
/// and the other limits still apply.
pub fn claim_gate(
    member: &MemberId,
    facts: &ClaimFacts,
    settings: &RoomSettings,
    now: UnixMillis,
) -> ClaimGate {
    if facts.pending == 0 {
        return ClaimGate::Open;
    }
    if facts.room_state == RoomState::Closed {
        return ClaimGate::Open;
    }
    if facts.update_hold {
        return ClaimGate::Hold(hold(HoldReason::AppUpdate, None));
    }
    if facts.room_state == RoomState::Paused {
        return ClaimGate::Hold(hold(HoldReason::RoomPaused, None));
    }
    let running = u32::try_from(facts.slots_taken.len()).unwrap_or(u32::MAX);
    if let Some(budget) = settings.turn_budget {
        if facts.turns_used >= budget {
            return ClaimGate::PauseRoom;
        }
        if facts.turns_used.saturating_add(running) >= budget {
            return ClaimGate::Hold(hold(HoldReason::RoomBusy, None));
        }
    }
    let mut starts: Vec<UnixMillis> = facts
        .member_turn_starts
        .iter()
        .copied()
        .filter(|start| start.saturating_add(TURN_RATE_WINDOW) > now)
        .collect();
    starts.sort_unstable();
    let per_hour = if facts.is_moderator {
        settings.moderator_turns_per_hour
    } else {
        settings.turns_per_agent_per_hour
    };
    let limit = per_hour.map(|limit| usize::try_from(limit).unwrap_or(usize::MAX));
    if let Some(limit) = limit
        && starts.len() >= limit
    {
        // `limit` is at least 1 (`SETTINGS_LIMITS`). A limit of 0 holds
        // until the newest start is one hour old.
        let index = starts.len().saturating_sub(limit.max(1));
        let until = starts
            .get(index)
            .map_or(now, |start| start.saturating_add(TURN_RATE_WINDOW));
        return ClaimGate::Hold(hold(HoldReason::TurnLimit, Some(until)));
    }
    if facts.is_moderator {
        return ClaimGate::Open;
    }
    let others = facts
        .slots_taken
        .iter()
        .filter(|taken| *taken != member && Some(*taken) != facts.moderator.as_ref())
        .count();
    if let Some(concurrent) = settings.concurrent_turns
        && others >= usize::try_from(concurrent).unwrap_or(usize::MAX)
    {
        return ClaimGate::Hold(hold(HoldReason::RoomBusy, None));
    }
    ClaimGate::Open
}

fn hold(reason: HoldReason, until: Option<UnixMillis>) -> Hold {
    Hold { reason, until }
}

/// `true` when the room is quiet: it is `running`, no active agent works
/// (`starting`, `running`, `compacting` or `needs_approval`), and nothing is
/// `pending` or `in_turn`. `pending` holds the count of `pending` deliveries
/// of each member. `slots_taken` is the count of members with an `in_turn`
/// delivery. A removed member does not count.
pub fn is_quiet(
    room: &Room,
    members: &[Member],
    pending: &[(MemberId, u32)],
    slots_taken: usize,
) -> bool {
    if room.state != RoomState::Running || slots_taken > 0 {
        return false;
    }
    if pending.iter().any(|(_, count)| *count > 0) {
        return false;
    }
    !members.iter().any(|member| {
        member.kind == MemberKind::Agent
            && member.removed_at.is_none()
            && matches!(
                member.status.state,
                MemberState::Starting
                    | MemberState::Running
                    | MemberState::Compacting
                    | MemberState::NeedsApproval
            )
    })
}

#[cfg(test)]
mod tests {
    use super::super::validate::fixtures::{agent, human, room};
    use super::*;
    use crate::model::{MemberStatus, MessageKind, PauseReason, RoutingState};

    const MINUTE: UnixMillis = 60_000;
    const NOW: UnixMillis = 1_800_000_000_000;

    fn id(name: &str) -> MemberId {
        MemberId::from(format!("id-{name}"))
    }

    fn sent(body: &str, to: &[&str], created_at: UnixMillis) -> Message {
        Message {
            room_id: room(0).id,
            seq: 1,
            from: id("impl"),
            to: to.iter().map(|name| id(name)).collect(),
            kind: MessageKind::Message,
            body: body.into(),
            reply_to: None,
            depth: 1,
            urgent: false,
            routing_state: RoutingState::Addressed,
            sent_in_turn: None,
            created_at,
        }
    }

    fn facts(pending: u32) -> ClaimFacts {
        ClaimFacts {
            room_state: RoomState::Running,
            turns_used: 0,
            member_turn_starts: Vec::new(),
            slots_taken: Vec::new(),
            pending,
            is_moderator: false,
            moderator: None,
            update_hold: false,
        }
    }

    fn gate(facts: &ClaimFacts, settings: &RoomSettings) -> ClaimGate {
        claim_gate(&id("impl"), facts, settings, NOW)
    }

    fn held(reason: HoldReason, until: Option<UnixMillis>) -> ClaimGate {
        ClaimGate::Hold(Hold { reason, until })
    }

    #[test]
    fn a_depth_over_the_cap_is_capped_and_a_depth_at_the_cap_is_not() {
        let settings = RoomSettings {
            depth_cap: Some(4),
            ..RoomSettings::default()
        };
        assert!(!depth_capped(0, &settings));
        assert!(!depth_capped(4, &settings));
        assert!(depth_capped(5, &settings));
        assert!(!depth_capped(12, &RoomSettings::default()));
        assert!(depth_capped(13, &RoomSettings::default()));
    }

    #[test]
    fn the_same_body_to_the_same_set_in_the_window_is_a_duplicate() {
        let settings = RoomSettings::default();
        let recent = [sent("done", &["reviewer", "tester"], NOW - 12_500)];
        let to = [id("tester"), id("reviewer"), id("tester")];
        assert!(matches!(
            check_duplicate("done", &to, &recent, &settings, NOW),
            Err(HubError::DuplicateSend { seconds: 12 })
        ));
    }

    #[test]
    fn another_body_another_set_or_an_older_message_is_not_a_duplicate() {
        let settings = RoomSettings::default();
        let to = [id("reviewer")];
        // Another body: the compare is byte for byte.
        let recent = [sent("Done", &["reviewer"], NOW - 1_000)];
        assert!(check_duplicate("done", &to, &recent, &settings, NOW).is_ok());
        // Another set of recipients.
        let recent = [sent("done", &["reviewer", "tester"], NOW - 1_000)];
        assert!(check_duplicate("done", &to, &recent, &settings, NOW).is_ok());
        let recent = [sent("done", &[], NOW - 1_000)];
        assert!(check_duplicate("done", &to, &recent, &settings, NOW).is_ok());
        // A message on the edge of the window, and an older one.
        let recent = [
            sent("done", &["reviewer"], NOW - MINUTE),
            sent("done", &["reviewer"], NOW - 2 * MINUTE),
        ];
        assert!(check_duplicate("done", &to, &recent, &settings, NOW).is_ok());
        // One millisecond in the window.
        let recent = [sent("done", &["reviewer"], NOW - MINUTE + 1)];
        assert!(matches!(
            check_duplicate("done", &to, &recent, &settings, NOW),
            Err(HubError::DuplicateSend { seconds: 59 })
        ));
    }

    #[test]
    fn a_window_of_0_turns_the_duplicate_check_off() {
        let settings = RoomSettings {
            duplicate_window_secs: 0,
            ..RoomSettings::default()
        };
        let recent = [sent("done", &["reviewer"], NOW)];
        assert!(check_duplicate("done", &[id("reviewer")], &recent, &settings, NOW).is_ok());
    }

    #[test]
    fn an_empty_to_is_a_set_too() {
        let recent = [sent("who takes this?", &[], NOW - 1_000)];
        assert!(
            check_duplicate(
                "who takes this?",
                &[],
                &recent,
                &RoomSettings::default(),
                NOW
            )
            .is_err()
        );
    }

    #[test]
    fn a_closed_room_opens_the_gate_and_a_paused_room_holds_each_claim() {
        let settings = RoomSettings::default();
        let mut closed = facts(2);
        closed.room_state = RoomState::Closed;
        assert_eq!(gate(&closed, &settings), ClaimGate::Open);
        // A paused room holds before the budget.
        let mut paused = facts(2);
        paused.room_state = RoomState::Paused;
        paused.turns_used = 100;
        let budget = RoomSettings {
            turn_budget: Some(5),
            ..settings
        };
        assert_eq!(gate(&paused, &budget), held(HoldReason::RoomPaused, None));
        // A member with nothing pending is not held: the claim takes nothing.
        paused.pending = 0;
        assert_eq!(gate(&paused, &budget), ClaimGate::Open);
    }

    #[test]
    fn a_member_with_nothing_pending_is_never_held_by_a_limit() {
        let settings = RoomSettings {
            turn_budget: Some(1),
            turns_per_agent_per_hour: Some(1),
            concurrent_turns: Some(1),
            ..RoomSettings::default()
        };
        let mut nothing = facts(0);
        nothing.turns_used = 5;
        nothing.member_turn_starts = vec![NOW - MINUTE];
        nothing.slots_taken = vec![id("reviewer")];
        assert_eq!(gate(&nothing, &settings), ClaimGate::Open);
    }

    #[test]
    fn a_used_budget_pauses_the_room_and_running_turns_reserve_it() {
        let settings = RoomSettings {
            turn_budget: Some(3),
            ..RoomSettings::default()
        };
        let mut f = facts(1);
        f.turns_used = 2;
        assert_eq!(gate(&f, &settings), ClaimGate::Open);
        f.turns_used = 3;
        assert_eq!(gate(&f, &settings), ClaimGate::PauseRoom);
        f.turns_used = 7;
        assert_eq!(gate(&f, &settings), ClaimGate::PauseRoom);
        // Two started turns and one that runs: the running turn can use the
        // last turn of the budget, so the claim waits for it.
        f.turns_used = 2;
        f.slots_taken = vec![id("reviewer")];
        assert_eq!(gate(&f, &settings), held(HoldReason::RoomBusy, None));
        // No budget: no limit.
        f.turns_used = 1_000;
        assert_eq!(gate(&f, &RoomSettings::default()), ClaimGate::Open);
    }

    #[test]
    fn the_budget_comes_before_the_turn_rate_and_the_turn_rate_before_the_concurrency() {
        let settings = RoomSettings {
            turn_budget: Some(3),
            turns_per_agent_per_hour: Some(1),
            concurrent_turns: Some(1),
            ..RoomSettings::default()
        };
        let mut f = facts(1);
        f.turns_used = 3;
        f.member_turn_starts = vec![NOW - MINUTE];
        f.slots_taken = vec![id("reviewer")];
        assert_eq!(gate(&f, &settings), ClaimGate::PauseRoom);
        f.turns_used = 0;
        assert_eq!(
            gate(&f, &settings),
            held(HoldReason::TurnLimit, Some(NOW - MINUTE + TURN_RATE_WINDOW))
        );
        f.member_turn_starts.clear();
        assert_eq!(gate(&f, &settings), held(HoldReason::RoomBusy, None));
    }

    #[test]
    fn the_31st_turn_in_an_hour_is_held_until_the_oldest_start_is_an_hour_old() {
        let settings = RoomSettings::default();
        let mut f = facts(1);
        // 30 starts, one each minute; the oldest is 30 minutes old.
        f.member_turn_starts = (0..30).map(|i| NOW - 30 * MINUTE + i * MINUTE).collect();
        let oldest = NOW - 30 * MINUTE;
        assert_eq!(
            gate(&f, &settings),
            held(HoldReason::TurnLimit, Some(oldest + TURN_RATE_WINDOW))
        );
        // 29 starts pass.
        f.member_turn_starts.remove(0);
        assert_eq!(gate(&f, &settings), ClaimGate::Open);
        // At `until`, the oldest start is out of the window.
        let mut f = facts(1);
        f.member_turn_starts = (0..30).map(|i| NOW - 30 * MINUTE + i * MINUTE).collect();
        assert_eq!(
            claim_gate(&id("impl"), &f, &settings, oldest + TURN_RATE_WINDOW),
            ClaimGate::Open
        );
        assert!(matches!(
            claim_gate(&id("impl"), &f, &settings, oldest + TURN_RATE_WINDOW - 1),
            ClaimGate::Hold(_)
        ));
    }

    #[test]
    fn a_lowered_turn_limit_holds_until_the_count_falls_below_it() {
        let settings = RoomSettings {
            turns_per_agent_per_hour: Some(2),
            ..RoomSettings::default()
        };
        let mut f = facts(1);
        // Five starts, newest last, given in another order.
        let starts = [50, 10, 40, 20, 30].map(|minutes| NOW - minutes * MINUTE);
        f.member_turn_starts = starts.to_vec();
        // The count falls to 1 when the start of 20 minutes ago is out.
        assert_eq!(
            gate(&f, &settings),
            held(
                HoldReason::TurnLimit,
                Some(NOW - 20 * MINUTE + TURN_RATE_WINDOW)
            )
        );
        // A start older than one hour does not count.
        f.member_turn_starts = vec![NOW - 61 * MINUTE, NOW - 70 * MINUTE, NOW - MINUTE];
        assert_eq!(gate(&f, &settings), ClaimGate::Open);
    }

    #[test]
    fn a_fourth_claim_waits_and_a_member_with_a_slot_does_not_wait_for_itself() {
        let settings = RoomSettings::default();
        let mut f = facts(1);
        f.slots_taken = vec![id("a"), id("b")];
        assert_eq!(gate(&f, &settings), ClaimGate::Open);
        f.slots_taken.push(id("c"));
        assert_eq!(gate(&f, &settings), held(HoldReason::RoomBusy, None));
        // The member holds one of the 3 slots: 2 others.
        f.slots_taken = vec![id("a"), id("impl"), id("c")];
        assert_eq!(gate(&f, &settings), ClaimGate::Open);
    }

    // ----- M5 (`docs/design-m5.md`, sections 5.1 and 16) -----

    #[test]
    fn check_waiting_refuses_at_the_limit_and_passes_below_it() {
        let settings = RoomSettings::default();
        assert_eq!(settings.waiting_per_agent, Some(5));
        for waiting in 0..5 {
            assert!(check_waiting(waiting, &settings).is_ok(), "{waiting}");
        }
        for waiting in [5, 6, 50] {
            assert!(matches!(
                check_waiting(waiting, &settings),
                Err(HubError::WaitingLimit { limit: 5 })
            ));
        }
        let low = RoomSettings {
            waiting_per_agent: Some(1),
            ..RoomSettings::default()
        };
        assert!(check_waiting(0, &low).is_ok());
        assert!(matches!(
            check_waiting(1, &low),
            Err(HubError::WaitingLimit { limit: 1 })
        ));
    }

    /// `seq` as `sent`, with another `seq`.
    fn refused(seq: i64, body: &str, to: &[&str]) -> Message {
        Message {
            seq,
            routing_state: RoutingState::Dismissed,
            ..sent(body, to, NOW - 10 * MINUTE)
        }
    }

    #[test]
    fn check_refused_resend_matches_the_body_and_the_recipients() {
        let to = [id("reviewer"), id("tester")];
        let rows = [
            refused(4, "fix the bug", &["reviewer", "tester"]),
            refused(7, "other text", &["reviewer", "tester"]),
        ];
        // The same body and the same set, in another order and with a
        // repeat: refused, with the seq of the refused message.
        let again = [id("tester"), id("reviewer"), id("tester")];
        assert!(matches!(
            check_refused_resend("fix the bug", &again, &rows, NOW),
            Err(HubError::RefusedBefore { seq: 4 })
        ));
        assert!(matches!(
            check_refused_resend("fix the bug", &to, &rows, NOW),
            Err(HubError::RefusedBefore { seq: 4 })
        ));
        // Another body (byte for byte), another set, or no refused row: it
        // passes.
        for body in ["fix the bug ", "Fix the bug", "fix  the bug"] {
            assert!(
                check_refused_resend(body, &to, &rows, NOW).is_ok(),
                "{body:?}"
            );
        }
        for set in [
            &[id("reviewer")][..],
            &[id("reviewer"), id("tester"), id("human")],
            &[],
        ] {
            assert!(check_refused_resend("fix the bug", set, &rows, NOW).is_ok());
        }
        assert!(check_refused_resend("fix the bug", &to, &[], NOW).is_ok());
        // A message to nobody, refused, and sent again to nobody.
        let nobody = [refused(9, "where does this go", &[])];
        assert!(matches!(
            check_refused_resend("where does this go", &[], &nobody, NOW),
            Err(HubError::RefusedBefore { seq: 9 })
        ));
        // Two matches: the newest one.
        let twice = [
            refused(3, "fix the bug", &["reviewer", "tester"]),
            refused(8, "fix the bug", &["tester", "reviewer"]),
        ];
        assert!(matches!(
            check_refused_resend("fix the bug", &to, &twice, NOW),
            Err(HubError::RefusedBefore { seq: 8 })
        ));
    }

    fn moderator_facts(pending: u32) -> ClaimFacts {
        ClaimFacts {
            is_moderator: true,
            ..facts(pending)
        }
    }

    #[test]
    fn the_moderator_has_its_own_turn_limit_and_not_the_agent_limit() {
        let settings = RoomSettings::default();
        let mut f = moderator_facts(1);
        // 30 starts hold an agent, not the moderator.
        f.member_turn_starts = (1..=30).map(|minute| NOW - minute * MINUTE / 2).collect();
        assert_eq!(gate(&f, &settings), ClaimGate::Open);
        // 120 starts in the last hour hold it until the oldest is one hour
        // old.
        f.member_turn_starts = (0..120).map(|index| NOW - 30 * MINUTE + index).collect();
        assert_eq!(
            gate(&f, &settings),
            held(
                HoldReason::TurnLimit,
                Some(NOW - 30 * MINUTE + TURN_RATE_WINDOW)
            )
        );
        f.member_turn_starts.remove(0);
        assert_eq!(gate(&f, &settings), ClaimGate::Open);
        // The same starts of an agent (`is_moderator: false`): the agent
        // limit.
        f.is_moderator = false;
        assert!(matches!(gate(&f, &settings), ClaimGate::Hold(_)));
    }

    #[test]
    fn the_moderator_waits_for_no_slot_and_its_slot_holds_no_other_member() {
        let settings = RoomSettings {
            concurrent_turns: Some(1),
            ..RoomSettings::default()
        };
        // Each slot is taken: the moderator claims.
        let mut f = moderator_facts(1);
        f.slots_taken = vec![id("a")];
        assert_eq!(gate(&f, &settings), ClaimGate::Open);
        // The slot of the moderator holds no other member.
        let mut other = facts(1);
        other.slots_taken = vec![id("lead")];
        other.moderator = Some(id("lead"));
        assert_eq!(gate(&other, &settings), ClaimGate::Open);
        other.slots_taken.push(id("a"));
        assert_eq!(gate(&other, &settings), held(HoldReason::RoomBusy, None));
        // A room with no moderator (`moderator: None`): the slot of the
        // agent `lead` holds the other member.
        other.slots_taken = vec![id("lead")];
        other.moderator = None;
        assert_eq!(gate(&other, &settings), held(HoldReason::RoomBusy, None));
    }

    #[test]
    fn the_room_state_and_the_budget_hold_the_moderator_as_each_member() {
        let budget = RoomSettings {
            turn_budget: Some(10),
            ..RoomSettings::default()
        };
        let mut f = moderator_facts(1);
        f.room_state = RoomState::Paused;
        assert_eq!(gate(&f, &budget), held(HoldReason::RoomPaused, None));
        f.room_state = RoomState::Running;
        f.turns_used = 10;
        assert_eq!(gate(&f, &budget), ClaimGate::PauseRoom);
        // The turn of the moderator that runs counts for the budget of
        // another member.
        let mut other = facts(1);
        other.turns_used = 9;
        other.slots_taken = vec![id("lead")];
        other.moderator = Some(id("lead"));
        assert_eq!(gate(&other, &budget), held(HoldReason::RoomBusy, None));
        // Nothing pending: the moderator is never held.
        let nothing = ClaimFacts {
            room_state: RoomState::Paused,
            ..moderator_facts(0)
        };
        assert_eq!(gate(&nothing, &budget), ClaimGate::Open);
    }

    // ----- The updater (`docs/design-updater.md`, section 7.1) -----

    /// The hold on new work is the first rule after "no pending delivery":
    /// it holds each member, also the moderator, in each room state, before
    /// the budget pause and before each limit, and with no time.
    #[test]
    fn the_hold_on_new_work_holds_each_member_with_a_pending_delivery() {
        let tight = RoomSettings {
            turn_budget: Some(3),
            turns_per_agent_per_hour: Some(1),
            concurrent_turns: Some(1),
            ..RoomSettings::default()
        };
        let app_update = held(HoldReason::AppUpdate, None);
        let base = [facts(2), moderator_facts(2)];
        for start in base {
            // A closed room claims nothing, also during the hold.
            let closed = ClaimFacts {
                room_state: RoomState::Closed,
                update_hold: true,
                ..start.clone()
            };
            assert_eq!(gate(&closed, &tight), ClaimGate::Open);
            for room_state in [RoomState::Running, RoomState::Paused] {
                let f = ClaimFacts {
                    room_state,
                    update_hold: true,
                    ..start.clone()
                };
                assert_eq!(gate(&f, &tight), app_update, "{room_state:?}");
                // A used budget does not pause the room during the hold.
                let used = ClaimFacts {
                    turns_used: 3,
                    ..f.clone()
                };
                assert_eq!(gate(&used, &tight), app_update, "{room_state:?}");
                // A turn rate and a busy room do not hold it for their own
                // reason.
                let limits = ClaimFacts {
                    member_turn_starts: vec![NOW - MINUTE],
                    slots_taken: vec![id("other")],
                    ..f.clone()
                };
                assert_eq!(gate(&limits, &tight), app_update, "{room_state:?}");
                // Nothing pending: the claim takes nothing, and nobody shows
                // the hold.
                let nothing = ClaimFacts { pending: 0, ..f };
                assert_eq!(gate(&nothing, &tight), ClaimGate::Open, "{room_state:?}");
            }
        }
        // With no hold the same facts give the old rules.
        let used = ClaimFacts {
            turns_used: 3,
            ..facts(2)
        };
        assert_eq!(gate(&used, &tight), ClaimGate::PauseRoom);
    }

    // ----- Issue #447: a limit with no value is no limit -----

    /// The settings with each count limit off (`None`).
    fn no_limits() -> RoomSettings {
        RoomSettings {
            depth_cap: None,
            turns_per_agent_per_hour: None,
            concurrent_turns: None,
            turn_budget: None,
            moderator_turns_per_hour: None,
            waiting_per_agent: None,
            ..RoomSettings::default()
        }
    }

    #[test]
    fn no_depth_cap_caps_no_message() {
        let settings = no_limits();
        for depth in [0, 12, 13, 100, 101, u32::MAX] {
            assert!(!depth_capped(depth, &settings), "{depth}");
        }
        // Each other limit is off, and the default cap still holds.
        assert!(depth_capped(
            13,
            &RoomSettings {
                depth_cap: Some(12),
                ..settings
            }
        ));
    }

    #[test]
    fn no_waiting_limit_refuses_no_message() {
        let settings = no_limits();
        for waiting in [0, 5, 50, 51, usize::MAX] {
            assert!(check_waiting(waiting, &settings).is_ok(), "{waiting}");
        }
    }

    #[test]
    fn no_turn_limit_lets_an_agent_and_the_moderator_run_past_the_old_limit() {
        let settings = RoomSettings {
            turns_per_agent_per_hour: None,
            moderator_turns_per_hour: None,
            ..RoomSettings::default()
        };
        // 601 starts in the last hour: more than the highest limit.
        let starts: Vec<UnixMillis> = (0..601).map(|index| NOW - 30 * MINUTE + index).collect();
        let mut agent = facts(1);
        agent.member_turn_starts.clone_from(&starts);
        assert_eq!(gate(&agent, &settings), ClaimGate::Open);
        let mut moderator = moderator_facts(1);
        moderator.member_turn_starts = starts;
        assert_eq!(gate(&moderator, &settings), ClaimGate::Open);
        // Only the limit of the agents is off: the moderator is held.
        let only_agents = RoomSettings {
            turns_per_agent_per_hour: None,
            ..RoomSettings::default()
        };
        assert_eq!(gate(&agent, &only_agents), ClaimGate::Open);
        assert!(matches!(gate(&moderator, &only_agents), ClaimGate::Hold(_)));
    }

    #[test]
    fn no_concurrency_limit_holds_no_claim_for_a_slot() {
        let settings = RoomSettings {
            concurrent_turns: None,
            ..RoomSettings::default()
        };
        let mut f = facts(1);
        f.slots_taken = (0..20).map(|index| id(&format!("agent-{index}"))).collect();
        assert_eq!(gate(&f, &settings), ClaimGate::Open);
        // The budget still holds when it is set.
        let budget = RoomSettings {
            turn_budget: Some(25),
            ..settings
        };
        f.turns_used = 5;
        assert_eq!(gate(&f, &budget), held(HoldReason::RoomBusy, None));
    }

    #[test]
    fn with_no_limits_only_the_room_state_holds_a_claim() {
        let settings = no_limits();
        let mut f = facts(1);
        f.turns_used = u32::MAX;
        f.member_turn_starts = (0..1_000).map(|index| NOW - index).collect();
        f.slots_taken = (0..50).map(|index| id(&format!("agent-{index}"))).collect();
        assert_eq!(gate(&f, &settings), ClaimGate::Open);
        f.room_state = RoomState::Paused;
        assert_eq!(gate(&f, &settings), held(HoldReason::RoomPaused, None));
    }

    fn quiet_room() -> (Room, Vec<Member>) {
        (room(3), vec![agent("impl"), agent("reviewer"), human()])
    }

    #[test]
    fn the_room_is_quiet_when_each_agent_is_idle_and_nothing_is_pending() {
        let (room, members) = quiet_room();
        assert!(is_quiet(&room, &members, &[], 0));
        assert!(is_quiet(&room, &members, &[(id("impl"), 0)], 0));
        // A pending delivery or an `in_turn` delivery.
        assert!(!is_quiet(&room, &members, &[(id("impl"), 1)], 0));
        assert!(!is_quiet(&room, &members, &[], 1));
    }

    #[test]
    fn an_agent_that_works_makes_the_room_not_quiet() {
        let (room, members) = quiet_room();
        for state in [
            MemberState::Starting,
            MemberState::Running,
            MemberState::Compacting,
            MemberState::NeedsApproval,
        ] {
            let mut busy = members.clone();
            busy[1].status = MemberStatus::new(state);
            assert!(!is_quiet(&room, &busy, &[], 0), "{state:?}");
        }
        // A held, failed or stopped agent does not work.
        for state in [MemberState::Held, MemberState::Error, MemberState::Stopped] {
            let mut other = members.clone();
            other[1].status = MemberStatus::new(state);
            assert!(is_quiet(&room, &other, &[], 0), "{state:?}");
        }
        // A removed agent does not count, and the human does not count.
        let mut removed = members.clone();
        removed[1].status = MemberStatus::new(MemberState::Running);
        removed[1].removed_at = Some(NOW);
        removed[2].status = MemberStatus::new(MemberState::Running);
        assert!(is_quiet(&room, &removed, &[], 0));
    }

    #[test]
    fn a_paused_or_closed_room_is_not_quiet() {
        let (mut room, members) = quiet_room();
        room.state = RoomState::Paused;
        room.pause_reason = Some(PauseReason::Human);
        assert!(!is_quiet(&room, &members, &[], 0));
        room.state = RoomState::Closed;
        room.pause_reason = None;
        assert!(!is_quiet(&room, &members, &[], 0));
    }
}
