//! Room events (`docs/design-m2.md`, section 3.4; `docs/design-m3.md`,
//! section 3.4; PRD 11.2).
//!
//! A room event is a line of the timeline that is not a message. It has no
//! `seq`, gets no delivery and is not in `read_log`. `at_seq` is the last
//! `seq` of the room when the event occurred: the timeline shows the event
//! after that message.

use serde::{Deserialize, Serialize};

use super::{
    CatchUpKind, CompactionCause, ContextTrigger, ControlKind, MemberId, PauseReason,
    RestartReason, RoomEvent, RoomId, Route, Seq, UnixMillis,
};

/// The kind of a room event and its facts. The store writes the tag to
/// `room_events.type` and the other fields to `room_events.payload_json`.
/// M3 adds the compactions, the restarts, the edits and the Full auto
/// notice (`docs/design-m3.md`, section 3.4).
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
        /// M3: the member adopted an existing session (section 9.2). An M2
        /// row has no such field.
        #[serde(default)]
        adopted: bool,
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
    // M3 (`docs/design-m3.md`, section 3.4).
    /// `trigger` is `None` for a compaction of the provider. `after_tokens`
    /// is `None` when the hub appends the event: `MeasureCompaction` writes
    /// it later into the same row.
    Compacted {
        member: MemberId,
        cause: CompactionCause,
        trigger: Option<ContextTrigger>,
        before_tokens: Option<u64>,
        after_tokens: Option<u64>,
    },
    CompactionFailed {
        member: MemberId,
        trigger: ContextTrigger,
    },
    Restarted {
        member: MemberId,
        reason: RestartReason,
        trigger: Option<ContextTrigger>,
    },
    RestartFailed {
        member: MemberId,
    },
    MemberEdited {
        member: MemberId,
    },
    /// Only the M3 migration writes it (decision 8): the agents that run on
    /// Full auto because an earlier version had no other preset.
    FullAutoNotice {
        members: Vec<MemberId>,
    },
    // M4 (`docs/design-m4.md`, section 3.3).
    /// A member started a session on another route than its last session
    /// (section 6.3). The UI shows it; the notifier uses it (section 10).
    RouteChanged {
        member: MemberId,
        route: Route,
    },
    /// Only the migration of issue #370 writes it (`docs/design-m4.md`,
    /// section 20.7): the room existed before the trust of a repository,
    /// so its agents now start as "not trusted".
    RepoTrustNotice,
    // M5 (`docs/design-m5.md`, section 6.1).
    /// A moderator was added to a room that had none, or was replaced.
    ModeratorSet {
        member: MemberId,
        replaced: bool,
    },
    /// The migration adds it one time to each room with an active agent
    /// (`docs/design-m5.md`, section 8.1).
    GateNotice,
    /// The app replaced the moderator of an M2 to M4 room at the first start
    /// of the room on M5 (`docs/design-m5.md`, section 13.6). The path and
    /// the branch are those of its row.
    EarlierModeratorReplaced {
        member: MemberId,
        worktree_path: Option<String>,
        branch: Option<String>,
    },
    // #459 (`docs/design-agent-view.md`, section 7).
    /// The moderator `by` asked for a control action on the agent `member`.
    /// Only the hub task writes it, before its signal to the supervisor. The
    /// event holds no keep text: `keep` tells only if the moderator gave
    /// one.
    ModeratorControl {
        member: MemberId,
        by: MemberId,
        action: ControlKind,
        keep: bool,
    },
    // Issue #500 (`docs/design-m3.md`, section 19.1).
    /// The human turned the room switch "Full auto for every agent" on or
    /// off. `members` holds the active agents that the switch changes: each
    /// one that is not the moderator, at the time of the change.
    FullAutoSwitched {
        on: bool,
        members: Vec<MemberId>,
    },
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
            Self::Compacted { .. } => "compacted",
            Self::CompactionFailed { .. } => "compaction_failed",
            Self::Restarted { .. } => "restarted",
            Self::RestartFailed { .. } => "restart_failed",
            Self::MemberEdited { .. } => "member_edited",
            Self::FullAutoNotice { .. } => "full_auto_notice",
            Self::RouteChanged { .. } => "route_changed",
            Self::RepoTrustNotice => "repo_trust_notice",
            Self::ModeratorSet { .. } => "moderator_set",
            Self::GateNotice => "gate_notice",
            Self::EarlierModeratorReplaced { .. } => "earlier_moderator_replaced",
            Self::ModeratorControl { .. } => "moderator_control",
            Self::FullAutoSwitched { .. } => "full_auto_switched",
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
                adopted: false,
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
            RoomEventKind::CloseProposed {
                seq: 7,
                by: m.clone(),
            },
            RoomEventKind::CloseDeclined { seq: 7 },
            RoomEventKind::SettingsChanged,
            RoomEventKind::BriefChanged,
            RoomEventKind::Compacted {
                member: m.clone(),
                cause: CompactionCause::Requested,
                trigger: Some(ContextTrigger::Threshold),
                before_tokens: Some(9),
                after_tokens: None,
            },
            RoomEventKind::CompactionFailed {
                member: m.clone(),
                trigger: ContextTrigger::Human,
            },
            RoomEventKind::Restarted {
                member: m.clone(),
                reason: RestartReason::Handoff,
                trigger: None,
            },
            RoomEventKind::RestartFailed { member: m.clone() },
            RoomEventKind::MemberEdited { member: m.clone() },
            RoomEventKind::FullAutoNotice {
                members: vec![m.clone()],
            },
            RoomEventKind::RouteChanged {
                member: m.clone(),
                route: Route::ApiKey,
            },
            RoomEventKind::RepoTrustNotice,
            RoomEventKind::ModeratorSet {
                member: m.clone(),
                replaced: true,
            },
            RoomEventKind::GateNotice,
            RoomEventKind::EarlierModeratorReplaced {
                member: m.clone(),
                worktree_path: Some("/repo/.aichatrooms/worktrees/r/lead".to_owned()),
                branch: None,
            },
            RoomEventKind::ModeratorControl {
                member: m.clone(),
                by: MemberId::from("lead"),
                action: ControlKind::Compact,
                keep: true,
            },
            RoomEventKind::FullAutoSwitched {
                on: true,
                members: vec![m],
            },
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
                adopted: false,
            })
            .unwrap(),
            json!({ "type": "member_joined", "member": "m", "catchUp": "moderator_summary",
                    "adopted": false })
        );
    }

    #[test]
    fn an_m2_member_joined_reads_as_not_adopted() {
        let kind: RoomEventKind = serde_json::from_value(
            json!({ "type": "member_joined", "member": "m", "catchUp": "none" }),
        )
        .unwrap();
        assert_eq!(
            kind,
            RoomEventKind::MemberJoined {
                member: MemberId::from("m"),
                catch_up: CatchUpKind::None,
                adopted: false,
            }
        );
    }

    #[test]
    fn the_notice_of_the_migration_reads() {
        // The data step of the M3 migration writes this payload.
        let kind: RoomEventKind =
            serde_json::from_value(json!({ "type": "full_auto_notice", "members": ["a", "b"] }))
                .unwrap();
        assert_eq!(
            kind,
            RoomEventKind::FullAutoNotice {
                members: vec![MemberId::from("a"), MemberId::from("b")]
            }
        );
    }

    #[test]
    fn the_trust_notice_of_the_migration_reads() {
        // The migration of issue #370 writes this payload.
        let kind: RoomEventKind =
            serde_json::from_value(json!({ "type": "repo_trust_notice" })).unwrap();
        assert_eq!(kind, RoomEventKind::RepoTrustNotice);
    }

    #[test]
    fn the_m5_events_have_their_texts_and_camel_case_fields() {
        // The M5 migration writes this payload (`docs/design-m5.md`, 8.1).
        let kind: RoomEventKind = serde_json::from_value(json!({ "type": "gate_notice" })).unwrap();
        assert_eq!(kind, RoomEventKind::GateNotice);
        assert_eq!(
            serde_json::to_value(RoomEventKind::EarlierModeratorReplaced {
                member: MemberId::from("m"),
                worktree_path: Some("/w".to_owned()),
                branch: Some("b".to_owned()),
            })
            .unwrap(),
            json!({ "type": "earlier_moderator_replaced", "member": "m",
                    "worktreePath": "/w", "branch": "b" })
        );
        assert_eq!(
            serde_json::to_value(RoomEventKind::ModeratorSet {
                member: MemberId::from("m"),
                replaced: false,
            })
            .unwrap(),
            json!({ "type": "moderator_set", "member": "m", "replaced": false })
        );
    }

    #[test]
    fn the_control_event_has_its_text_and_camel_case_fields() {
        // #459 (`docs/design-agent-view.md`, section 7).
        let kind = RoomEventKind::ModeratorControl {
            member: MemberId::from("m"),
            by: MemberId::from("lead"),
            action: ControlKind::StopTurn,
            keep: false,
        };
        assert_eq!(
            serde_json::to_value(&kind).unwrap(),
            json!({ "type": "moderator_control", "member": "m", "by": "lead",
                    "action": "stop_turn", "keep": false })
        );
    }
}
