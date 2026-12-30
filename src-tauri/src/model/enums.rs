//! Enums (`docs/design.md`, section 2.1).
//!
//! Each enum serializes as snake_case text. `as_str` gives the same text. The
//! store writes `as_str()`, and the same text goes to the UI. `FromStr` reads
//! it back. A test checks that `as_str` and serde agree for each value.

use std::fmt;
use std::str::FromStr;

use serde::{Deserialize, Serialize};

/// A text that is not a value of the enum.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
#[error("{value:?} is not a value of {kind}")]
pub struct ParseEnumError {
    /// The name of the enum.
    pub kind: &'static str,
    /// The text that did not match.
    pub value: String,
}

/// Adds `ALL`, `as_str`, `Display` and `FromStr` to an enum of unit variants.
macro_rules! text_enum {
    ($name:ident { $($variant:ident => $text:literal),* $(,)? }) => {
        impl $name {
            /// Each value, in declaration order.
            pub const ALL: &'static [Self] = &[$(Self::$variant),*];

            /// The snake_case text of the value. The store writes it.
            pub fn as_str(&self) -> &'static str {
                match self {
                    $(Self::$variant => $text),*
                }
            }
        }

        impl fmt::Display for $name {
            fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
                f.write_str(self.as_str())
            }
        }

        impl FromStr for $name {
            type Err = ParseEnumError;

            fn from_str(text: &str) -> Result<Self, Self::Err> {
                match text {
                    $($text => Ok(Self::$variant),)*
                    _ => Err(ParseEnumError {
                        kind: stringify!($name),
                        value: text.to_owned(),
                    }),
                }
            }
        }
    };
}

pub(super) use text_enum;

/// The state of a room.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[cfg_attr(test, derive(ts_rs::TS), ts(export))]
#[serde(rename_all = "snake_case")]
pub enum RoomState {
    Running,
    Paused,
    Closed,
}
text_enum!(RoomState { Running => "running", Paused => "paused", Closed => "closed" });

/// The kind of a member.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[cfg_attr(test, derive(ts_rs::TS), ts(export))]
#[serde(rename_all = "snake_case")]
pub enum MemberKind {
    Agent,
    Human,
    /// Deferred until after v1 (PRD 6.5). v1 makes no such member.
    External,
}
text_enum!(MemberKind { Agent => "agent", Human => "human", External => "external" });

/// The state of a member (PRD 8.1).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[cfg_attr(test, derive(ts_rs::TS), ts(export))]
#[serde(rename_all = "snake_case")]
pub enum MemberState {
    Starting,
    Idle,
    Running,
    /// M3.
    NeedsApproval,
    /// M2.
    Compacting,
    /// M2.
    Held,
    Error,
    Stopped,
}
text_enum!(MemberState {
    Starting => "starting",
    Idle => "idle",
    Running => "running",
    NeedsApproval => "needs_approval",
    Compacting => "compacting",
    Held => "held",
    Error => "error",
    Stopped => "stopped",
});

/// The kind of a message (PRD 7.1).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[cfg_attr(test, derive(ts_rs::TS), ts(export))]
#[serde(rename_all = "snake_case")]
pub enum MessageKind {
    Message,
    Task,
    Result,
    Question,
    Fyi,
    /// Only the app makes it. An agent and the human cannot send it (PRD 9).
    System,
    /// M5: the decision notice. Only the hub makes it, at a redirect or a
    /// refusal (`docs/design-m5.md`, section 5.4). `send` and `post_message`
    /// refuse it.
    Decision,
}
text_enum!(MessageKind {
    Message => "message",
    Task => "task",
    Result => "result",
    Question => "question",
    Fyi => "fyi",
    System => "system",
    Decision => "decision",
});

/// The routing state of a message (PRD 7.2, PRD 10).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[cfg_attr(test, derive(ts_rs::TS), ts(export))]
#[serde(rename_all = "snake_case")]
pub enum RoutingState {
    Addressed,
    NeedsRouting,
    /// M2.
    Routed,
    /// M2.
    Dismissed,
    StoredOnly,
    /// No moderator decides it: rule 5, a timeout, or a removed moderator.
    /// The human decides it; the moderator still can (`docs/design-m2.md`,
    /// section 3.1).
    NeedsHuman,
    /// The moderator or the human answered it with `send(reply_to)`.
    Answered,
    /// The depth cap held it. Continue delivers it.
    Capped,
}
text_enum!(RoutingState {
    Addressed => "addressed",
    NeedsRouting => "needs_routing",
    Routed => "routed",
    Dismissed => "dismissed",
    StoredOnly => "stored_only",
    NeedsHuman => "needs_human",
    Answered => "answered",
    Capped => "capped",
});

/// The state of a delivery (PRD 7.4).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum DeliveryState {
    Pending,
    InTurn,
    Done,
    Failed,
}
text_enum!(DeliveryState {
    Pending => "pending",
    InTurn => "in_turn",
    Done => "done",
    Failed => "failed",
});

/// A normalized effort level (PRD 6.3).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[cfg_attr(test, derive(ts_rs::TS), ts(export))]
#[serde(rename_all = "snake_case")]
pub enum Effort {
    Low,
    Medium,
    High,
    Max,
}
text_enum!(Effort { Low => "low", Medium => "medium", High => "high", Max => "max" });

/// A permission preset (PRD 6.4). M1 runs each agent on `FullAuto`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[cfg_attr(test, derive(ts_rs::TS), ts(export))]
#[serde(rename_all = "snake_case")]
pub enum PermissionPreset {
    Ask,
    EditWorktree,
    FullAuto,
}
text_enum!(PermissionPreset {
    Ask => "ask",
    EditWorktree => "edit_worktree",
    FullAuto => "full_auto",
});

/// A launch environment. v1 has only `Native`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum LaunchEnv {
    Native,
}
text_enum!(LaunchEnv { Native => "native" });

/// The credential route of a session (PRD 5, "Agent process environment").
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[cfg_attr(test, derive(ts_rs::TS), ts(export))]
#[serde(rename_all = "snake_case")]
pub enum Route {
    Subscription,
    ApiKey,
}
text_enum!(Route { Subscription => "subscription", ApiKey => "api_key" });

/// How a session row started (PRD 10).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SessionOrigin {
    Started,
    /// M2.
    Adopted,
    /// M2.
    Restarted,
}
text_enum!(SessionOrigin {
    Started => "started",
    Adopted => "adopted",
    Restarted => "restarted",
});

/// The kind of the error of a member in the state `error` (`docs/design.md`,
/// section 7).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[cfg_attr(test, derive(ts_rs::TS), ts(export))]
#[serde(rename_all = "snake_case")]
pub enum MemberErrorKind {
    LoginNeeded,
    ProviderNotFound,
    StartCheckFailed,
    ProcessExited,
    Other,
    /// The worktree step of the start failed (`docs/design-m2.md`, section
    /// 6.4).
    WorktreeFailed,
    /// The provider reported a rate limit at too many turns in a row
    /// (`docs/design-m2.md`, section 6.2). The messages wait; Retry tries
    /// again.
    RateLimited,
    /// M3: the resume of an adopted session found no such session
    /// (`docs/design-m3.md`, section 9.3).
    SessionNotFound,
    /// #308: another process of the CLI still has the session open. Retry
    /// resumes the same session again (`docs/design-m3.md`, section 9.3).
    SessionBusy,
    /// M4 (#371): on the API-key route, the provider refused the API key, or
    /// its account has no credit. The message of the driver says which. The
    /// messages wait; Retry tries again after the user acted.
    ApiKeyRefused,
    /// #471: the working directory of the member does not exist, is not a
    /// folder, or the app cannot open it. The CLI did not start. The message
    /// names the folder and the cause. The messages wait; Retry tries again
    /// after the user corrected the folder.
    WorkingDirectoryFailed,
}
text_enum!(MemberErrorKind {
    LoginNeeded => "login_needed",
    ProviderNotFound => "provider_not_found",
    StartCheckFailed => "start_check_failed",
    ProcessExited => "process_exited",
    Other => "other",
    WorktreeFailed => "worktree_failed",
    RateLimited => "rate_limited",
    SessionNotFound => "session_not_found",
    SessionBusy => "session_busy",
    ApiKeyRefused => "api_key_refused",
    WorkingDirectoryFailed => "working_directory_failed",
});

/// Why a turn ended (PRD 6.1). The UI shows it, so it lives here and
/// `drivers` re-exports it.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[cfg_attr(test, derive(ts_rs::TS), ts(export))]
#[serde(rename_all = "snake_case")]
pub enum StopReason {
    Completed,
    Interrupted,
    Failed,
}
text_enum!(StopReason {
    Completed => "completed",
    Interrupted => "interrupted",
    Failed => "failed",
});

/// The credential state of a provider (PRD 5 (e)). The UI shows it, so it
/// lives here and `drivers` re-exports it.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[cfg_attr(test, derive(ts_rs::TS), ts(export))]
#[serde(rename_all = "snake_case")]
pub enum CredentialState {
    Subscription,
    LoginNeeded,
    ApiKey,
    NoCredential,
    /// M4: a credential that the app does not use for an agent: an
    /// `apiKeyHelper`, a token variable, a cloud provider, or a key in a
    /// variable that is not in `key_variables` (`docs/design-m4.md`, section
    /// 6.3).
    OtherCredential,
    Unknown,
}
text_enum!(CredentialState {
    Subscription => "subscription",
    LoginNeeded => "login_needed",
    ApiKey => "api_key",
    NoCredential => "no_credential",
    OtherCredential => "other_credential",
    Unknown => "unknown",
});

/// What started a turn: the column `turns.trigger` (PRD 10). M1 writes
/// `Start`, `Delivery` and `Cli`. M3 writes `Handoff` for the turn that asks
/// for the handoff note (`docs/design-m3.md`, section 3.1).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[cfg_attr(test, derive(ts_rs::TS), ts(export))]
#[serde(rename_all = "snake_case")]
pub enum TurnTrigger {
    Start,
    Delivery,
    Compact,
    Handoff,
    Human,
    /// The CLI started the turn by itself, with no input of the supervisor,
    /// for example when a background task of the agent ended (issue #195).
    Cli,
}
text_enum!(TurnTrigger {
    Start => "start",
    Delivery => "delivery",
    Compact => "compact",
    Handoff => "handoff",
    Human => "human",
    Cli => "cli",
});

/// The state of a turn: the column `turns.state` (PRD 10).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[cfg_attr(test, derive(ts_rs::TS), ts(export))]
#[serde(rename_all = "snake_case")]
pub enum TurnState {
    Running,
    Completed,
    Interrupted,
    Failed,
}
text_enum!(TurnState {
    Running => "running",
    Completed => "completed",
    Interrupted => "interrupted",
    Failed => "failed",
});

impl From<StopReason> for TurnState {
    fn from(stop: StopReason) -> Self {
        match stop {
            StopReason::Completed => Self::Completed,
            StopReason::Interrupted => Self::Interrupted,
            StopReason::Failed => Self::Failed,
        }
    }
}

/// The type of a transcript row: the column `turn_events.type` (PRD 10).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[cfg_attr(test, derive(ts_rs::TS), ts(export))]
#[serde(rename_all = "snake_case")]
pub enum TurnEventKind {
    Text,
    ToolCall,
    ToolResult,
    Error,
    /// M3: a permission request and its answer (`docs/design-m3.md`,
    /// section 7.5).
    Permission,
    /// M4: an urgent input that reached the running turn
    /// (`docs/design-m4.md`, section 7.7).
    Steered,
    /// #459, issue 5 (b): the whole plan of the agent after a change
    /// (`docs/design-agent-view.md`, section 12). An older build cannot read
    /// such a row: the marker migration `history_gaps` keeps it from the
    /// database.
    Plan,
    /// #490: the thinking summary of the model, `{ "text" }`
    /// (`docs/design-agent-view.md`, section 4.6). For the user only: never
    /// in `read_turns`, a handoff note or a message. The marker migration
    /// `thinking_rows` keeps an older build from the database.
    Thinking,
}
text_enum!(TurnEventKind {
    Text => "text",
    ToolCall => "tool_call",
    ToolResult => "tool_result",
    Error => "error",
    Permission => "permission",
    Steered => "steered",
    Plan => "plan",
    Thinking => "thinking",
});

/// Why a child process row ended: the column `child_processes.end_reason`
/// (`docs/design.md`, section 3.1).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum EndReason {
    /// The child exited on its own.
    Exited,
    /// The core stopped it.
    Stopped,
    /// The startup sweep found it from an earlier run.
    Swept,
}
text_enum!(EndReason { Exited => "exited", Stopped => "stopped", Swept => "swept" });

/// Why a room is paused (`docs/design-m2.md`, section 3.1). The column
/// `rooms.pause_reason`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[cfg_attr(test, derive(ts_rs::TS), ts(export))]
#[serde(rename_all = "snake_case")]
pub enum PauseReason {
    /// The human paused the room.
    Human,
    /// The room turn budget is used (PRD 7.5).
    TurnBudget,
}
text_enum!(PauseReason { Human => "human", TurnBudget => "turn_budget" });

/// Why a member does not get its deliveries now (PRD 8.1, `held`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[cfg_attr(test, derive(ts_rs::TS), ts(export))]
#[serde(rename_all = "snake_case")]
pub enum HoldReason {
    RoomPaused,
    /// The concurrent turns of the room are all taken.
    RoomBusy,
    /// The turns per agent per hour are used.
    TurnLimit,
    /// The provider gave a rate or usage limit.
    RateLimited,
    /// The app is about to update: no new turn starts until the restart
    /// (`docs/design-updater.md`, section 7.1). In memory only: `recover`
    /// gives a member with this stored reason its start status.
    AppUpdate,
}
text_enum!(HoldReason {
    RoomPaused => "room_paused",
    RoomBusy => "room_busy",
    TurnLimit => "turn_limit",
    RateLimited => "rate_limited",
    AppUpdate => "app_update",
});

/// The action of a routing decision: the column `routing_decisions.action`.
/// `Route`, `Reply` and `Dismiss` occur only in rows of M2 to M4. M5 writes
/// `Allow`, `Redirect` and `Refuse` (`docs/design-m5.md`, section 6.1).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[cfg_attr(test, derive(ts_rs::TS), ts(export))]
#[serde(rename_all = "snake_case")]
pub enum DecisionAction {
    Route,
    Reply,
    Dismiss,
    /// M5: a gate decision that delivers the message to its named agents.
    Allow,
    /// M5: a gate decision that delivers the message to other members.
    Redirect,
    /// M5: a gate decision that delivers the message to no member.
    Refuse,
}
text_enum!(DecisionAction {
    Route => "route",
    Reply => "reply",
    Dismiss => "dismiss",
    Allow => "allow",
    Redirect => "redirect",
    Refuse => "refuse",
});

/// M5: why a message waits at the gate, for the receipt of a post
/// (`docs/design-m5.md`, sections 5.1 and 7.1).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[cfg_attr(test, derive(ts_rs::TS), ts(export))]
#[serde(rename_all = "snake_case")]
pub enum WaitReason {
    /// The moderator decides it (rule 6).
    Moderator,
    /// It waits, and the stored state of the moderator is `error`, `held` or
    /// `stopped` (rule 6).
    ModeratorUnavailable,
    /// The room has no moderator, and the human decides it (rule 7).
    NoModerator,
}
text_enum!(WaitReason {
    Moderator => "moderator",
    ModeratorUnavailable => "moderator_unavailable",
    NoModerator => "no_moderator",
});

/// A change of the state of a room that the human asks for (PRD F7).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[cfg_attr(test, derive(ts_rs::TS), ts(export))]
#[serde(rename_all = "snake_case")]
pub enum RoomAction {
    Pause,
    Resume,
    Close,
    Reopen,
}
text_enum!(RoomAction {
    Pause => "pause",
    Resume => "resume",
    Close => "close",
    Reopen => "reopen",
});

/// What the first turn of a late joiner holds (PRD F2).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default, Serialize, Deserialize)]
#[cfg_attr(test, derive(ts_rs::TS), ts(export))]
#[serde(rename_all = "snake_case")]
pub enum CatchUpKind {
    /// A member of the new room: the first turn of M1.
    #[default]
    None,
    LastMessages,
    ModeratorSummary,
}
text_enum!(CatchUpKind {
    None => "none",
    LastMessages => "last_messages",
    ModeratorSummary => "moderator_summary",
});

#[cfg(test)]
mod tests {
    use super::*;

    /// Checks one enum: `as_str` equals the serde text, `FromStr` reads it
    /// back, and an unknown text is an error.
    fn check<T>(all: &[T])
    where
        T: Copy + PartialEq + fmt::Debug + fmt::Display + Serialize + FromStr<Err = ParseEnumError>,
    {
        assert!(!all.is_empty());
        for value in all {
            let text = value.to_string();
            assert_eq!(
                serde_json::to_value(value).unwrap(),
                serde_json::json!(text)
            );
            assert_eq!(text.parse::<T>().unwrap(), *value);
            assert!(
                text.chars()
                    .all(|c| c.is_ascii_lowercase() || c == '_' || c.is_ascii_digit()),
                "{text} is snake_case"
            );
        }
        let error = "Not A Value".parse::<T>().unwrap_err();
        assert_eq!(error.value, "Not A Value");
    }

    #[test]
    fn as_str_serde_and_from_str_agree_for_each_enum() {
        check(RoomState::ALL);
        check(MemberKind::ALL);
        check(MemberState::ALL);
        check(MessageKind::ALL);
        check(RoutingState::ALL);
        check(DeliveryState::ALL);
        check(Effort::ALL);
        check(PermissionPreset::ALL);
        check(LaunchEnv::ALL);
        check(Route::ALL);
        check(SessionOrigin::ALL);
        check(MemberErrorKind::ALL);
        check(StopReason::ALL);
        check(CredentialState::ALL);
        check(TurnTrigger::ALL);
        check(TurnState::ALL);
        check(TurnEventKind::ALL);
        check(EndReason::ALL);
        check(PauseReason::ALL);
        check(HoldReason::ALL);
        check(DecisionAction::ALL);
        check(WaitReason::ALL);
        check(RoomAction::ALL);
        check(CatchUpKind::ALL);
        check(super::super::ContextPolicy::ALL);
        check(super::super::ContextTrigger::ALL);
        check(super::super::CompactionCause::ALL);
        check(super::super::RestartReason::ALL);
        check(super::super::ApprovalState::ALL);
        check(super::super::FirstTurnKind::ALL);
        check(super::super::QueuedContext::ALL);
    }

    #[test]
    fn the_texts_of_the_design_are_kept() {
        // The schema comments of PRD 10 and the UI use these exact texts.
        assert_eq!(DeliveryState::InTurn.as_str(), "in_turn");
        assert_eq!(RoutingState::NeedsRouting.as_str(), "needs_routing");
        // The data step of the M2 migration writes this text.
        assert_eq!(RoutingState::NeedsHuman.as_str(), "needs_human");
        assert_eq!(PermissionPreset::FullAuto.as_str(), "full_auto");
        assert_eq!(MemberState::NeedsApproval.as_str(), "needs_approval");
        assert_eq!(CredentialState::LoginNeeded.as_str(), "login_needed");
        // M5 (`docs/design-m5.md`, sections 6.1 and 7.1): the stored and the
        // bus texts.
        assert_eq!(MessageKind::Decision.as_str(), "decision");
        assert_eq!(DecisionAction::Allow.as_str(), "allow");
        assert_eq!(DecisionAction::Redirect.as_str(), "redirect");
        assert_eq!(DecisionAction::Refuse.as_str(), "refuse");
        assert_eq!(
            WaitReason::ModeratorUnavailable.as_str(),
            "moderator_unavailable"
        );
        assert_eq!(WaitReason::NoModerator.as_str(), "no_moderator");
    }
}
