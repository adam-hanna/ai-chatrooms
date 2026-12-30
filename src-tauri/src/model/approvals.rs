//! Permission requests and "Always allow" rules (`docs/design-m3.md`,
//! sections 3.3, 3.5 and 7; PRD 4 F6, 10, 11.7).
//!
//! A request of a CLI is one row of `approvals`. A rule is a row with
//! `remember = 1`, `state = allowed` and no `revoked_at`. #499
//! (`docs/design-always-allow.md`): a rule is exact (`rule_starts` `NULL`,
//! each rule of `v0.1.0`) or a prefix rule (the starts of commands). The
//! `Debug` of each type here prints no tool input, no note, no reason and no
//! word of a rule: they can hold text of the agent or of the human.

use std::fmt;
use std::str::FromStr;

use serde::{Deserialize, Serialize};

use super::enums::{ParseEnumError, text_enum};
use super::{Approval, ApprovalId, MemberId, PermissionId, RoomId, TurnId, UnixMillis};

/// The state of a request (section 7.4).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[cfg_attr(test, derive(ts_rs::TS), ts(export))]
#[serde(rename_all = "snake_case")]
pub enum ApprovalState {
    /// The request waits in the tray.
    Open,
    /// Allow once, or Always allow (`remember`).
    Allowed,
    /// Deny, with or without a reason.
    Denied,
    /// The request ended with no answer.
    Closed,
}
text_enum!(ApprovalState {
    Open => "open",
    Allowed => "allowed",
    Denied => "denied",
    Closed => "closed",
});

/// Who decided a permission request: one field of the `permission` row of
/// the transcript (section 7.5).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[cfg_attr(test, derive(ts_rs::TS), ts(export))]
#[serde(rename_all = "snake_case")]
pub enum PermissionBy {
    /// The human, in the tray.
    Human,
    /// An "Always allow" rule of the member.
    Rule,
    /// The app: a close, or a deny with no tray row (section 7.3).
    App,
}
text_enum!(PermissionBy {
    Human => "human",
    Rule => "rule",
    App => "app",
});

/// The payload of one `turn_events` row of the kind `permission` (section
/// 7.5): one for each request and one for each answer. The tool input stays
/// in the `approvals` row.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(test, derive(ts_rs::TS), ts(export))]
#[serde(rename_all = "camelCase")]
pub struct PermissionLog {
    /// `None` for a request with no tray row (a rule, or the app).
    pub approval: Option<ApprovalId>,
    /// The name of the tool. It is not the input.
    pub tool: String,
    /// `open` for the request, else the answer.
    pub decision: ApprovalState,
    pub by: PermissionBy,
}

/// The answer of the human to a request (PRD 11.7).
#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(test, derive(ts_rs::TS), ts(export))]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum ApprovalAnswer {
    AllowOnce,
    /// Allow, and keep a rule for this member. #499: `choice` is the ID of
    /// one [`RuleChoice`] of the request. The core takes only a choice that
    /// it offered for this request, and makes the rule from its own data.
    AlwaysAllow {
        choice: String,
    },
    Deny {
        reason: Option<String>,
    },
}

impl fmt::Debug for ApprovalAnswer {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::AllowOnce => f.write_str("AllowOnce"),
            // The UI sends the ID: only an ID of the core shows, else its
            // length.
            Self::AlwaysAllow { choice } => {
                let known = [
                    crate::shell_line::CHOICE_EXACT,
                    crate::shell_line::CHOICE_FIRST_WORDS,
                    crate::shell_line::CHOICE_FIRST_WORD,
                ]
                .contains(&choice.as_str());
                let mut out = f.debug_struct("AlwaysAllow");
                if known {
                    out.field("choice", choice);
                } else {
                    out.field("other_choice_bytes", &choice.len());
                }
                out.finish()
            }
            Self::Deny { reason } => f
                .debug_struct("Deny")
                .field("reason", &reason.as_ref().map(|text| text.len()))
                .finish(),
        }
    }
}

/// The kind of an "Always allow" rule (#499).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[cfg_attr(test, derive(ts_rs::TS), ts(export))]
#[serde(rename_all = "snake_case")]
pub enum RuleKind {
    /// The exact input: the key of the driver (the rule of `v0.1.0`).
    Exact,
    /// The start of each command: its first word or its first two words.
    Prefix,
}

/// One choice of "Always allow" for one request (#499;
/// `docs/design-always-allow.md`, section 6). The core makes the choices
/// from its own data (`shell_line::choices`), and the UI shows them in
/// their order with their words. The UI sends back only `id`.
#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(test, derive(ts_rs::TS), ts(export))]
#[serde(rename_all = "camelCase")]
pub struct RuleChoice {
    /// A stable ID: `first-words`, `first-word` or `exact`.
    pub id: String,
    pub kind: RuleKind,
    /// The words of a prefix rule: one start for each command of the line,
    /// with no repeat. Empty for the exact rule.
    pub starts: Vec<Vec<String>>,
    /// The choice that the app proposes: the first one.
    pub proposal: bool,
}

impl fmt::Debug for RuleChoice {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("RuleChoice")
            .field("id", &self.id)
            .field("kind", &self.kind)
            .field("starts", &self.starts.len())
            .finish()
    }
}

/// The rule that an "Always allow" answer writes (#499).
#[derive(Clone, PartialEq, Eq)]
pub enum NewRule {
    /// The exact key of the request.
    Exact,
    /// The starts of commands.
    Prefix(Vec<Vec<String>>),
}

impl NewRule {
    /// The words of a prefix rule, else `None`.
    pub fn starts(&self) -> Option<&Vec<Vec<String>>> {
        match self {
            Self::Exact => None,
            Self::Prefix(starts) => Some(starts),
        }
    }
}

impl fmt::Debug for NewRule {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Exact => f.write_str("Exact"),
            Self::Prefix(starts) => f
                .debug_struct("Prefix")
                .field("starts", &starts.len())
                .finish(),
        }
    }
}

/// What the supervisor writes for a new request (`open_approval`).
#[derive(Clone, PartialEq, Eq)]
pub struct NewApproval {
    pub member_id: MemberId,
    pub room_id: RoomId,
    pub turn_id: Option<TurnId>,
    /// The ID of the driver.
    pub permission_id: PermissionId,
    pub tool: String,
    /// The exact input, as JSON text.
    pub input_json: String,
    /// The key of the driver (`docs/design-m3.md`, section 5.1).
    pub match_key: String,
    /// A warning of the driver for the tray.
    pub note: Option<String>,
    /// #499: the shell line of a command request that a prefix rule can
    /// match, as the driver read it with certainty. `None`: only the exact
    /// rule.
    pub shell_line: Option<String>,
    /// #499: after Allow, the command runs with no sandbox.
    pub unsandboxed: bool,
}

impl fmt::Debug for NewApproval {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("NewApproval")
            .field("member_id", &self.member_id)
            .field("permission_id", &self.permission_id)
            .field("input_bytes", &self.input_json.len())
            .finish_non_exhaustive()
    }
}

/// An "Always allow" rule in the machine of a member (section 7.2): a request
/// with the same key gets `Allow` with no row in the tray. #499: a prefix
/// rule (`starts`) allows a shell line of the same tool when each command
/// of the line starts with one of its starts, or of another prefix rule.
#[derive(Clone, PartialEq, Eq)]
pub struct ApprovalRule {
    pub id: ApprovalId,
    pub tool: String,
    pub match_key: String,
    /// `None`: an exact rule.
    pub starts: Option<Vec<Vec<String>>>,
}

impl fmt::Debug for ApprovalRule {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("ApprovalRule")
            .field("id", &self.id)
            .field("key_bytes", &self.match_key.len())
            .finish_non_exhaustive()
    }
}

impl ApprovalRule {
    /// The rule of a row with `remember = 1`.
    pub fn from_approval(approval: &Approval) -> Self {
        Self {
            id: approval.id.clone(),
            tool: approval.tool.clone(),
            match_key: approval.match_key.clone(),
            starts: approval.rule_starts.clone(),
        }
    }
}

/// A request as the tray shows it (`approval://changed`, `list_approvals`).
#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(test, derive(ts_rs::TS), ts(export))]
#[serde(rename_all = "camelCase")]
pub struct ApprovalView {
    pub id: ApprovalId,
    pub room_id: RoomId,
    pub member_id: MemberId,
    /// The name of the member, read with the row (review round 1 of PR
    /// #298). `None` when the member row is missing.
    pub member_name: Option<String>,
    /// The name of the room of the member. `None` when the row is missing.
    pub room_name: Option<String>,
    pub tool: String,
    /// The exact input, as JSON text.
    pub input: String,
    /// The working directory of the member.
    pub cwd: Option<String>,
    pub note: Option<String>,
    pub state: ApprovalState,
    pub reason: Option<String>,
    pub remember: bool,
    pub created_at: UnixMillis,
    pub answered_at: Option<UnixMillis>,
    /// #499: the choices of "Always allow", in their order, the proposal
    /// first. The core made them from the row (`shell_line::choices`).
    pub choices: Vec<RuleChoice>,
    /// #499: after Allow, the command runs with no sandbox. The tray says so
    /// for a prefix rule: each command that the rule allows runs with no
    /// sandbox.
    pub unsandboxed: bool,
}

/// The facts of the member of a request that the tray shows with it:
/// its name, the name of its room and its working directory.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ApprovalOwner {
    pub member_name: String,
    pub room_name: String,
    pub cwd: Option<String>,
}

impl fmt::Debug for ApprovalView {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("ApprovalView")
            .field("id", &self.id)
            .field("member_id", &self.member_id)
            .field("state", &self.state)
            .finish_non_exhaustive()
    }
}

impl ApprovalView {
    /// The view of a row, with the facts of its member. `owner: None` (the
    /// member row is missing) gives no names and no working directory.
    pub fn from_approval(approval: &Approval, owner: Option<ApprovalOwner>) -> Self {
        let (member_name, room_name, cwd) = match owner {
            Some(owner) => (Some(owner.member_name), Some(owner.room_name), owner.cwd),
            None => (None, None, None),
        };
        Self {
            id: approval.id.clone(),
            room_id: approval.room_id.clone(),
            member_id: approval.member_id.clone(),
            member_name,
            room_name,
            tool: approval.tool.clone(),
            input: approval.input_json.clone(),
            cwd,
            note: approval.note.clone(),
            state: approval.state,
            reason: approval.reason.clone(),
            remember: approval.remember,
            created_at: approval.created_at,
            answered_at: approval.answered_at,
            choices: crate::shell_line::choices(approval.shell_line.as_deref()),
            unsandboxed: approval.unsandboxed,
        }
    }
}

/// An "Always allow" rule in the Edit dialog (section 13.5).
#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(test, derive(ts_rs::TS), ts(export))]
#[serde(rename_all = "camelCase")]
pub struct ApprovalRuleView {
    pub id: ApprovalId,
    pub member_id: MemberId,
    pub tool: String,
    /// The exact input of the request of the rule, as JSON text.
    pub input: String,
    pub created_at: UnixMillis,
    /// #499: `exact` (each rule of `v0.1.0`) or `prefix`.
    pub kind: RuleKind,
    /// #499: the starts of a prefix rule. Empty for an exact rule.
    pub starts: Vec<Vec<String>>,
    /// #499: each command that the rule allows runs with no sandbox.
    pub unsandboxed: bool,
}

impl fmt::Debug for ApprovalRuleView {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("ApprovalRuleView")
            .field("id", &self.id)
            .field("member_id", &self.member_id)
            .finish_non_exhaustive()
    }
}

impl ApprovalRuleView {
    /// The view of a rule row.
    pub fn from_approval(approval: &Approval) -> Self {
        Self {
            id: approval.id.clone(),
            member_id: approval.member_id.clone(),
            tool: approval.tool.clone(),
            input: approval.input_json.clone(),
            created_at: approval.created_at,
            kind: if approval.rule_starts.is_some() {
                RuleKind::Prefix
            } else {
                RuleKind::Exact
            },
            starts: approval.rule_starts.clone().unwrap_or_default(),
            unsandboxed: approval.unsandboxed,
        }
    }
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    #[test]
    fn an_answer_is_tagged_by_kind() {
        assert_eq!(
            serde_json::to_value(ApprovalAnswer::AllowOnce).unwrap(),
            json!({ "kind": "allow_once" })
        );
        assert_eq!(
            serde_json::to_value(ApprovalAnswer::Deny {
                reason: Some("no".into())
            })
            .unwrap(),
            json!({ "kind": "deny", "reason": "no" })
        );
        let back: ApprovalAnswer =
            serde_json::from_value(json!({ "kind": "always_allow", "choice": "exact" })).unwrap();
        assert_eq!(
            back,
            ApprovalAnswer::AlwaysAllow {
                choice: "exact".into()
            }
        );
        // #499: an answer with no choice is not valid.
        assert!(
            serde_json::from_value::<ApprovalAnswer>(json!({ "kind": "always_allow" })).is_err()
        );
    }

    #[test]
    fn debug_holds_no_input_and_no_reason() {
        let answer = ApprovalAnswer::Deny {
            reason: Some("my secret reason".into()),
        };
        assert!(!format!("{answer:?}").contains("secret"));
        let new = NewApproval {
            member_id: MemberId::from("m"),
            room_id: RoomId::from("r"),
            turn_id: None,
            permission_id: PermissionId::from("p"),
            tool: "Bash".into(),
            input_json: r#"{"command":"cat secret"}"#.into(),
            match_key: r#"{"tool":"Bash","input":{"command":"cat secret"}}"#.into(),
            note: Some("secret note".into()),
            shell_line: Some("cat secret".into()),
            unsandboxed: false,
        };
        assert!(!format!("{new:?}").contains("secret"));
        let rule = NewRule::Prefix(vec![vec!["secret".into()]]);
        assert!(!format!("{rule:?}").contains("secret"));
        // #499: a choice ID of the core shows; another text does not.
        let known = ApprovalAnswer::AlwaysAllow {
            choice: "first-words".into(),
        };
        assert!(format!("{known:?}").contains("first-words"));
        let other = ApprovalAnswer::AlwaysAllow {
            choice: "my secret".into(),
        };
        assert!(!format!("{other:?}").contains("secret"));
    }
}
