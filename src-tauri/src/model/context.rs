//! The context of an agent: the meter, compaction and restart
//! (`docs/design-m3.md`, sections 3.1, 3.2 and 8; PRD 8.4, 8.5, 11.4).

use std::fmt;
use std::str::FromStr;

use serde::{Deserialize, Serialize};

use super::UnixMillis;
use super::enums::{ParseEnumError, text_enum};

/// What the app does when the context of an agent is full: the column
/// `members.context_policy` (PRD 8.5). An M1 or M2 row has `NULL`: the
/// moderator then has `Restart`, each other agent `Compact`
/// ([`ContextPolicy::default_for`]).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[cfg_attr(test, derive(ts_rs::TS), ts(export))]
#[serde(rename_all = "snake_case")]
pub enum ContextPolicy {
    Compact,
    Restart,
    Manual,
}
text_enum!(ContextPolicy {
    Compact => "compact",
    Restart => "restart",
    Manual => "manual",
});

impl Default for ContextPolicy {
    /// `Compact`: the default of an agent that is not the moderator. A
    /// member row uses [`ContextPolicy::default_for`].
    fn default() -> Self {
        Self::Compact
    }
}

impl ContextPolicy {
    /// The default of an agent (section 8.7): `Restart` for the moderator,
    /// `Compact` for each other agent.
    pub fn default_for(is_moderator: bool) -> Self {
        if is_moderator {
            Self::Restart
        } else {
            Self::Compact
        }
    }
}

/// Who asked for a compaction or a restart.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[cfg_attr(test, derive(ts_rs::TS), ts(export))]
#[serde(rename_all = "snake_case")]
pub enum ContextTrigger {
    Human,
    Moderator,
    Threshold,
}
text_enum!(ContextTrigger {
    Human => "human",
    Moderator => "moderator",
    Threshold => "threshold",
});

/// Why a compaction occurred. `drivers` re-exports it.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[cfg_attr(test, derive(ts_rs::TS), ts(export))]
#[serde(rename_all = "snake_case")]
pub enum CompactionCause {
    /// The driver requested it (`compact`).
    Requested,
    /// The CLI started it.
    Provider,
}
text_enum!(CompactionCause {
    Requested => "requested",
    Provider => "provider",
});

/// Why the app restarted the session of an agent.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[cfg_attr(test, derive(ts_rs::TS), ts(export))]
#[serde(rename_all = "snake_case")]
pub enum RestartReason {
    /// Restart with handoff (PRD 8.5).
    Handoff,
    /// Start fresh after a failure (PRD 8.6).
    StartFresh,
}
text_enum!(RestartReason {
    Handoff => "handoff",
    StartFresh => "start_fresh",
});

/// Which first turn a new or a resumed session gets (`docs/design-m3.md`,
/// section 6.5). The supervisor keeps it; the UI does not see it.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum FirstTurnKind {
    /// The first turn of M1 and M2: `first_turn.txt` or the catch-up.
    Plain,
    /// The first turn of an adopted session (PRD 8.2 step 3).
    Adopted,
    /// The first turn after a restart with handoff (PRD 8.5).
    Handoff,
    /// The first turn after Start fresh (PRD 8.6).
    StartFresh,
}
text_enum!(FirstTurnKind {
    Plain => "plain",
    Adopted => "adopted",
    Handoff => "handoff",
    StartFresh => "start_fresh",
});

/// A compaction or a restart that waits for the member to be idle
/// (`MemberStatus.queued`, section 8.2).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[cfg_attr(test, derive(ts_rs::TS), ts(export))]
#[serde(rename_all = "snake_case")]
pub enum QueuedContext {
    Compact,
    Restart,
}
text_enum!(QueuedContext {
    Compact => "compact",
    Restart => "restart",
});

/// The context of one agent, as the meter shows it (PRD 11.4). In
/// `MemberStatus`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(test, derive(ts_rs::TS), ts(export))]
#[serde(rename_all = "camelCase")]
pub struct ContextReport {
    pub tokens: u64,
    /// `None`: the UI shows the tokens and no percent.
    pub window: Option<u64>,
    /// A compaction came after this value (PRD 8.4).
    pub stale: bool,
    pub at: UnixMillis,
}

/// A request for the context of one agent (section 8.2).
#[derive(Clone, PartialEq, Eq)]
pub enum ContextRequest {
    /// The human, with the "what to keep" text.
    Compact { keep: Option<String> },
    /// The human: restart with handoff.
    Restart,
    /// The moderator or the threshold: the policy decides.
    ByPolicy,
}

impl fmt::Debug for ContextRequest {
    /// No keep text: it is text of the human (the redaction rule of
    /// `docs/design.md`, section 4.2).
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Compact { keep } => f
                .debug_struct("Compact")
                .field("keep", &keep.as_ref().map(|text| text.len()))
                .finish(),
            Self::Restart => f.write_str("Restart"),
            Self::ByPolicy => f.write_str("ByPolicy"),
        }
    }
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    #[test]
    fn the_default_policy_depends_on_the_moderator_flag() {
        assert_eq!(ContextPolicy::default_for(true), ContextPolicy::Restart);
        assert_eq!(ContextPolicy::default_for(false), ContextPolicy::Compact);
    }

    #[test]
    fn a_context_report_has_camel_case_fields() {
        let report = ContextReport {
            tokens: 10,
            window: None,
            stale: true,
            at: 3,
        };
        assert_eq!(
            serde_json::to_value(report).unwrap(),
            json!({ "tokens": 10, "window": null, "stale": true, "at": 3 })
        );
    }

    #[test]
    fn debug_of_a_request_holds_no_keep_text() {
        let request = ContextRequest::Compact {
            keep: Some("secret plan".into()),
        };
        let text = format!("{request:?}");
        assert!(!text.contains("secret"), "{text}");
    }
}
