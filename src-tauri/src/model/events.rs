//! Room events (`docs/design-m2.md`, section 3.4; PRD 11.2).
//!
//! A room event is a line of the timeline that is not a message. It has no
//! `seq`, gets no delivery and is not in `read_log`. `at_seq` is the last
//! `seq` of the room when the event occurred: the timeline shows the event
//! after that message.

use serde::{Deserialize, Serialize};

use super::{CatchUpKind, MemberId, PauseReason, RoomEvent, RoomId, Seq, UnixMillis};

/// The kind of a room event and its facts. The store writes the tag to
/// `room_events.type` and the other fields to `room_events.payload_json`.
/// Compactions and restarts (PRD 11.2) are M3 values of this enum.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(test, derive(ts_rs::TS), ts(export))]
#[serde(
    tag = "type",
    rename_all = "snake_case",
    rename_all_fields = "camelCase"
)]
pub enum RoomEventKind {
    MemberJoined {
        member: MemberId,
        catch_up: CatchUpKind,
    },
    MemberLeft {
        member: MemberId,
    },
    Paused {
        reason: PauseReason,
    },
    Resumed,
    Closed,
    Reopened,
    /// The timeline shows Continue on it while its message is `capped`.
    DepthCapped {
        seq: Seq,
        depth: u32,
        cap: u32,
    },
    Continued {
        seq: Seq,
    },
    TurnLimitHit {
        member: MemberId,
        limit: u32,
        until: UnixMillis,
    },
    /// The timeout of PRD 7.3.
    RoutingEscalated {
        seq: Seq,
    },
    /// The timeline shows Accept and Keep open while the proposal is open.
    CloseProposed {
        seq: Seq,
        by: MemberId,
    },
    CloseDeclined {
        seq: Seq,
    },
    SettingsChanged,
    BriefChanged,
}

impl RoomEventKind {
    /// The text of the tag: the column `room_events.type`.
    pub fn type_str(&self) -> &'static str {
        match self {
            Self::MemberJoined { .. } => "member_joined",
            Self::MemberLeft { .. } => "member_left",
            Self::Paused { .. } => "paused",
            Self::Resumed => "resumed",
            Self::Closed => "closed",
            Self::Reopened => "reopened",
            Self::DepthCapped { .. } => "depth_capped",
            Self::Continued { .. } => "continued",
            Self::TurnLimitHit { .. } => "turn_limit_hit",
            Self::RoutingEscalated { .. } => "routing_escalated",
            Self::CloseProposed { .. } => "close_proposed",
            Self::CloseDeclined { .. } => "close_declined",
            Self::SettingsChanged => "settings_changed",
            Self::BriefChanged => "brief_changed",
        }
    }
}

/// A room event as the UI shows it (`room://event`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(test, derive(ts_rs::TS), ts(export))]
#[serde(rename_all = "camelCase")]
pub struct RoomEventView {
    pub id: i64,
    pub room_id: RoomId,
    pub at_seq: Seq,
    pub kind: RoomEventKind,
    pub created_at: UnixMillis,
}

impl RoomEventView {
    /// The view of a room event row.
    pub fn from_event(event: &RoomEvent) -> Self {
        Self {
            id: event.id,
            room_id: event.room_id.clone(),
            at_seq: event.at_seq,
            kind: event.kind.clone(),
            created_at: event.created_at,
        }
    }
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    fn each_kind() -> Vec<RoomEventKind> {
        let m = MemberId::from("m");
        vec![
            RoomEventKind::MemberJoined {
                member: m.clone(),
                catch_up: CatchUpKind::LastMessages,
            },
            RoomEventKind::MemberLeft { member: m.clone() },
            RoomEventKind::Paused {
                reason: PauseReason::TurnBudget,
            },
            RoomEventKind::Resumed,
            RoomEventKind::Closed,
            RoomEventKind::Reopened,
            RoomEventKind::DepthCapped {
                seq: 4,
                depth: 13,
                cap: 12,
            },
            RoomEventKind::Continued { seq: 4 },
            RoomEventKind::TurnLimitHit {
                member: m.clone(),
                limit: 30,
                until: 9,
            },
            RoomEventKind::RoutingEscalated { seq: 2 },
            RoomEventKind::CloseProposed { seq: 7, by: m },
            RoomEventKind::CloseDeclined { seq: 7 },
            RoomEventKind::SettingsChanged,
            RoomEventKind::BriefChanged,
        ]
    }

    #[test]
    fn the_tag_is_the_type_text_and_the_fields_are_camel_case() {
        for kind in each_kind() {
            let value = serde_json::to_value(&kind).unwrap();
            assert_eq!(value["type"], json!(kind.type_str()), "{kind:?}");
            let back: RoomEventKind = serde_json::from_value(value).unwrap();
            assert_eq!(back, kind);
        }
        assert_eq!(
            serde_json::to_value(RoomEventKind::MemberJoined {
                member: MemberId::from("m"),
                catch_up: CatchUpKind::ModeratorSummary,
            })
            .unwrap(),
            json!({ "type": "member_joined", "member": "m", "catchUp": "moderator_summary" })
        );
    }
}
