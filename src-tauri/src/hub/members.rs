//! The M3 commands of the hub (`docs/design-m3.md`, sections 9.2, 10.1 and
//! 11): `EditMember`, `RequestCompact`, `ResetSeen`, the room events of the
//! supervisor (`MemberEvent`, `MeasureCompaction`), and the M3 fields of a
//! new agent.
//!
//! `actor.rs` dispatches each command to this file. Wave 0 (#270) gives the
//! hooks. Each command returns [`HubError::NotImplemented`] until issue #276
//! writes it. [`agent_fields`] keeps the interim rule of M1 and M2 (each
//! agent runs on Full auto) until #276 ends it (section 7.1).

use super::actor::{After, Hub};
use super::{ContextAction, HubError};
use crate::model::{
    AgentSettings, ContextPolicy, ContextRevs, DEFAULT_COMPACT_THRESHOLD, MemberId, MemberView,
    NewAgent, NewMember, PermissionPreset, RoomEvent, RoomEventKind, SessionId,
    clamp_compact_threshold,
};

/// The M3 fields of the member row of a new agent (`docs/design-m3.md`,
/// sections 3.3 and 7.1).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct AgentFields {
    pub permission_preset: PermissionPreset,
    pub context_policy: ContextPolicy,
    pub compact_threshold: u8,
}

/// The M3 fields of a new agent. `create_room` and `add_member` call it.
///
/// The context policy and the threshold come from the form, else from the
/// defaults of section 8.7. The preset stays Full auto until issue #276:
/// the drivers map the other presets from waves 1 (#274, #275), and the
/// interim rule of M1 and M2 ends with the approvals tray (section 7.1).
pub fn agent_fields(agent: &NewAgent) -> AgentFields {
    AgentFields {
        permission_preset: PermissionPreset::FullAuto,
        context_policy: agent
            .context_policy
            .unwrap_or_else(|| ContextPolicy::default_for(agent.is_moderator)),
        compact_threshold: agent
            .compact_threshold
            .map_or(DEFAULT_COMPACT_THRESHOLD, |threshold| {
                clamp_compact_threshold(f64::from(threshold))
            }),
    }
}

/// The adopted session of a new member (section 9.2): the vendor ID that
/// goes into `members.adopt_session`, with the working directory from the
/// CLI. `None` for a member that starts a new session.
///
/// # Errors
///
/// Wave 0: [`HubError::NotImplemented`] for a member with `adopt`, until
/// issue #276 writes the checks of section 9.2.
pub fn adoption_of(member: &NewMember) -> Result<Option<(SessionId, String)>, HubError> {
    match &member.adopt {
        None => Ok(None),
        Some(_) => Err(HubError::NotImplemented("add_member with adopt")),
    }
}

impl Hub {
    /// `EditMember` (section 10.1).
    pub(super) async fn edit_member(
        &mut self,
        member: &MemberId,
        settings: &AgentSettings,
    ) -> Result<(MemberView, After), HubError> {
        let _ = (member, settings);
        Err(HubError::NotImplemented("edit_member"))
    }

    /// `RequestCompact`: the bus tool `request_compact` of the moderator
    /// (section 11.3).
    pub(super) async fn request_compact(
        &mut self,
        caller: &MemberId,
        target: &str,
    ) -> Result<(ContextAction, After), HubError> {
        let _ = (caller, target);
        Err(HubError::NotImplemented("request_compact"))
    }

    /// `ResetSeen` (section 8.5).
    pub(super) async fn reset_seen(
        &mut self,
        member: &MemberId,
        card: &ContextRevs,
    ) -> Result<((), After), HubError> {
        let _ = (member, card);
        Err(HubError::NotImplemented("reset_seen"))
    }

    /// `MemberEvent`: a room event of the supervisor (section 11.2).
    pub(super) async fn member_event(
        &mut self,
        member: &MemberId,
        kind: RoomEventKind,
    ) -> Result<(RoomEvent, After), HubError> {
        let _ = (member, kind);
        Err(HubError::NotImplemented("member_event"))
    }

    /// `MeasureCompaction` (sections 8.3 and 11.2).
    pub(super) async fn measure_compaction(
        &mut self,
        member: &MemberId,
        after: u64,
    ) -> Result<((), After), HubError> {
        let _ = (member, after);
        Err(HubError::NotImplemented("measure_compaction"))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::{CatchUp, ProviderId};

    fn agent() -> NewAgent {
        NewAgent {
            name: "a".into(),
            role: "r".into(),
            provider: ProviderId::from("p"),
            model: None,
            effort: None,
            prompt: String::new(),
            is_moderator: false,
            worktree: false,
            permission_preset: PermissionPreset::Ask,
            context_policy: None,
            compact_threshold: None,
        }
    }

    #[test]
    fn the_fields_take_the_defaults_of_the_role_and_keep_full_auto() {
        let fields = agent_fields(&agent());
        assert_eq!(fields.permission_preset, PermissionPreset::FullAuto);
        assert_eq!(fields.context_policy, ContextPolicy::Compact);
        assert_eq!(fields.compact_threshold, DEFAULT_COMPACT_THRESHOLD);
        let moderator = NewAgent {
            is_moderator: true,
            compact_threshold: Some(99),
            ..agent()
        };
        let fields = agent_fields(&moderator);
        assert_eq!(fields.context_policy, ContextPolicy::Restart);
        assert_eq!(fields.compact_threshold, 95);
    }

    #[test]
    fn a_member_with_no_adopt_starts_a_new_session() {
        let member = NewMember {
            agent: agent(),
            catch_up: CatchUp::default(),
            adopt: None,
        };
        assert_eq!(adoption_of(&member).unwrap(), None);
    }
}
