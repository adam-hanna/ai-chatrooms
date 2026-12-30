//! #459 (`docs/design-agent-view.md`, section 6.3): `ModeratorControl`, the
//! control tools `stop_turn`, `compact` and `restart` of the moderator.
//!
//! The checks, in this order (section 6.3):
//!
//! 1. The caller is the active moderator (`NotModerator`), and its session
//!    was not replaced (`SessionReplaced`). The bus made the same checks
//!    first; the state can change between the two reads. Then, for
//!    `compact` and `restart`: the hold on new work of the updater is off
//!    (`AppUpdating`, `docs/design-updater.md`, section 7.1). `stop_turn`
//!    stops work, so the hold permits it.
//! 2. The room is not `closed` (`InvalidRoomState`). A paused room is no
//!    reason to refuse: a request waits for `idle`, and a stop asks only.
//! 3. The name is an active agent of the room (`compact_target`,
//!    `UnknownMember` with the list).
//! 4. `stop_turn` of the caller itself: `ControlSelf`. The moderator can
//!    compact or restart itself.
//! 5. The stored state of the target is `error` or `stopped`:
//!    `ControlUnavailable`.
//! 6. The guardrail of section 6.6, from the stored `moderator_control`
//!    room events of the last hour (`Store::control_count`): `ControlLimit`
//!    or `RoomControlLimit`. The count is of stored rows, so it holds also
//!    after a restart of the app, and the events of a moderator that was
//!    replaced count in the room.
//! 7. From the stored status of the target, with no write and no count:
//!    `not_running` for a stop when the target runs no turn, and
//!    `already_queued` for a compaction or a restart while a request waits
//!    (`status.queued`) or a step runs (`compacting`).
//! 8. The write of the room event `ModeratorControl`. A failed write fails
//!    the call: the event is the record and the count of the guardrail.
//!    After the commit: `room://event`, then the signal to the supervisor,
//!    then the answer.
//!
//! The hub never waits for the supervisor: the signals of
//! [`super::SupervisorLink`] do not wait. The stored status can be late by
//! one status write: the supervisor then drops the request (section 6.3,
//! "The race that stays").

use super::actor::{After, Hub};
use super::routing::moderator_of;
use super::validate::compact_target;
use super::{ControlAction, ControlReceipt, HubError};
use crate::model::{
    ContextRequest, ContextTrigger, ControlKind, ControlStatus, MAX_CONTROLS_PER_AGENT_HOUR,
    MAX_CONTROLS_PER_ROOM_HOUR, Member, MemberId, MemberState, RoomEventKind, RoomState, StopBy,
    UnixMillis,
};

/// The window of the guardrail of section 6.6: one hour.
const CONTROL_WINDOW: UnixMillis = 60 * 60 * 1000;

impl Hub {
    /// `ModeratorControl`: a control tool of the moderator `caller` on the
    /// agent named `target`. The checks and the effects of section 6.3, in
    /// the order of the module documentation.
    pub(super) async fn moderator_control(
        &mut self,
        caller: &MemberId,
        target: &str,
        action: ControlAction,
    ) -> Result<(ControlReceipt, After), HubError> {
        let kind = action.kind();
        // Step 1.
        let caller = self.member_row(caller).await?;
        if caller.removed_at.is_some() {
            return Err(HubError::NotModerator);
        }
        let room = self.room_row(&caller.room_id).await?;
        let roster = self.store.members(&room.id).await?;
        if moderator_of(&roster).map(|member| &member.id) != Some(&caller.id) {
            return Err(HubError::NotModerator);
        }
        if self.session_replaced(&caller.id).await? {
            tracing::debug!(member = %caller.id, "the hub refused a control tool of a session that was replaced");
            return Err(HubError::SessionReplaced);
        }
        if matches!(kind, ControlKind::Compact | ControlKind::Restart) {
            self.refuse_during_hold("moderator_control")?;
        }
        // Step 2.
        if room.state == RoomState::Closed {
            return Err(HubError::InvalidRoomState { state: room.state });
        }
        // Step 3.
        let agent = compact_target(target, &roster)?;
        // Step 4.
        if kind == ControlKind::StopTurn && agent.id == caller.id {
            return Err(HubError::ControlSelf);
        }
        // Step 5.
        let state = agent.status.state;
        if matches!(state, MemberState::Error | MemberState::Stopped) {
            return Err(HubError::ControlUnavailable {
                name: agent.name.clone(),
                state,
            });
        }
        // Step 6.
        let since = self.clock.now().saturating_sub(CONTROL_WINDOW);
        if self
            .store
            .control_count(&room.id, Some(&agent.id), since)
            .await?
            >= MAX_CONTROLS_PER_AGENT_HOUR
        {
            return Err(HubError::ControlLimit {
                name: agent.name.clone(),
            });
        }
        if self.store.control_count(&room.id, None, since).await? >= MAX_CONTROLS_PER_ROOM_HOUR {
            return Err(HubError::RoomControlLimit);
        }
        let receipt = |status| ControlReceipt {
            member: agent.name.clone(),
            action: kind,
            status,
        };
        // Step 7.
        if let Some(status) = no_action(agent, kind) {
            tracing::debug!(
                room = %room.id,
                member = %agent.id,
                action = kind.as_str(),
                status = status.as_str(),
                "a control tool of the moderator changes nothing"
            );
            return Ok((receipt(status), After::default()));
        }
        // Step 8: the event is the record and the count of the guardrail.
        let mut after = After::default();
        let event = RoomEventKind::ModeratorControl {
            member: agent.id.clone(),
            by: caller.id.clone(),
            action: kind,
            keep: matches!(&action, ControlAction::Compact { keep: Some(_) }),
        };
        self.room_event(&room.id, event, &mut after).await?;
        tracing::info!(
            room = %room.id,
            member = %agent.id,
            by = %caller.id,
            action = kind.as_str(),
            "the moderator asked for a control action"
        );
        let member = agent.id.clone();
        let receipt = receipt(match kind {
            ControlKind::StopTurn => ControlStatus::Asked,
            ControlKind::Compact | ControlKind::Restart => ControlStatus::Queued,
        });
        // The events first, then the signal, then the answer.
        self.apply(after);
        match action {
            ControlAction::StopTurn => self.link.stop_turn(member, StopBy::Moderator),
            ControlAction::Compact { keep } => self.link.context_request(
                member,
                ContextRequest::Compact { keep },
                ContextTrigger::Moderator,
            ),
            ControlAction::Restart => self.link.context_request(
                member,
                ContextRequest::Restart,
                ContextTrigger::Moderator,
            ),
        }
        Ok((receipt, After::default()))
    }
}

/// Step 7 of section 6.3: the answer that changes nothing, from the stored
/// status of the target, or `None` when the action goes on.
///
/// - A stop when the target runs no turn: `not_running`. Only `running` and
///   `needs_approval` run a turn. A compaction step and a handoff turn
///   (`compacting`) are not stoppable (section 6.4), and a held member runs
///   no turn (section 6.5).
/// - A compaction or a restart while a request waits or a step runs:
///   `already_queued`. The machine drops each request of the moderator
///   then (`queue_context`), so the hub gives the same answer.
fn no_action(agent: &Member, kind: ControlKind) -> Option<ControlStatus> {
    let status = &agent.status;
    match kind {
        ControlKind::StopTurn => (!matches!(
            status.state,
            MemberState::Running | MemberState::NeedsApproval
        ))
        .then_some(ControlStatus::NotRunning),
        ControlKind::Compact | ControlKind::Restart => (status.queued.is_some()
            || status.state == MemberState::Compacting)
            .then_some(ControlStatus::AlreadyQueued),
    }
}
