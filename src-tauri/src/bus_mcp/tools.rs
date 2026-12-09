//! The bus tools `send`, `members` and `read_log`, with the input schemas and
//! results of `docs/design.md`, section 5.2, and the function behind
//! `BusServer::call`.
//!
//! This file has no HTTP in it. The caller gives the [`MemberRef`] of the
//! token. No tool accepts a sender or a room: `send` posts with
//! `PostOrigin::Member` of the token, and `members` and `read_log` read only
//! the room of the token.
//!
//! Each tool answers at once (PRD 9). A hub or a store that does not answer in
//! [`ANSWER_LIMIT`] gives a tool error, so that the agent gets an answer before
//! the 60 s tool limit of its CLI.

use std::collections::HashMap;
use std::future::Future;
use std::str::FromStr;
use std::time::Duration;

use serde::de::DeserializeOwned;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use super::{MemberRef, ToolError, ToolOutcome};
use crate::hub::{HubError, HubHandle, PostOrigin};
use crate::model::{Member, MemberId, Message, MessageDraft, MessageKind, PostReceipt, Seq};
use crate::store::{Store, StoreError};

/// The name of the tool that sends a message.
pub const SEND: &str = "send";
/// The name of the tool that lists the members.
pub const MEMBERS: &str = "members";
/// The name of the tool that reads the message log.
pub const READ_LOG: &str = "read_log";

/// The names of the tools of M1, in the order of `tools/list`.
pub const TOOL_NAMES: [&str; 3] = [SEND, MEMBERS, READ_LOG];

/// The `limit` of `read_log` when the agent gives none.
pub const DEFAULT_LOG_LIMIT: u32 = 20;
/// The largest `limit` of `read_log`.
pub const MAX_LOG_LIMIT: u32 = 100;

/// The time that a tool waits for the hub or the store. The CLIs end a silent
/// tool call after 60 s (PRD 9), so the limit is much shorter.
pub const ANSWER_LIMIT: Duration = Duration::from_secs(10);

/// The text of a `send` that the hub did not answer in [`ANSWER_LIMIT`]. The
/// hub can still commit the message, so the agent must check the log before
/// it sends again.
pub const SEND_TIMEOUT_TEXT: &str = "the room did not answer in time; call read_log to see if the message is stored before you send it again";
/// The text of a read that the store did not answer in [`ANSWER_LIMIT`].
pub const READ_TIMEOUT_TEXT: &str = "the room did not answer in time; try one more time";
/// The text of a read that the store refused.
pub const READ_FAILED_TEXT: &str = "the room cannot read the log now; try one more time";

/// The text for a caller that is removed, or that is not in the room of its
/// token.
pub const NOT_A_MEMBER_TEXT: &str =
    "you are not a member of this room now; do not use the room tools again";

/// The longest text of a reason in `invalid arguments: <reason>`. A reason can
/// repeat a part of the input.
const MAX_REASON_CHARS: usize = 200;
/// The longest member name that an error text repeats.
const MAX_ECHOED_NAME_CHARS: usize = 48;

/// The description and the input schema of one tool, as `tools/list` gives
/// them.
#[derive(Debug, Clone, PartialEq)]
pub struct ToolSpec {
    pub name: &'static str,
    pub description: &'static str,
    /// A JSON object.
    pub input_schema: Value,
}

/// The tools of M1, in the order of [`TOOL_NAMES`]. The input schemas are the
/// schemas of `docs/design.md`, section 5.2.
pub fn tool_specs() -> Vec<ToolSpec> {
    vec![
        ToolSpec {
            name: SEND,
            description: "Send a message to the room. Each agent in `to` gets a turn with it, \
                except for the kind fyi. The result gives the seq of the message. \
                `delivered_to` names the agents that get a turn. `to_human` is true when the \
                human got the message: the human reads the room and gets no turn.",
            input_schema: json!({
                "type": "object", "required": ["to", "body"], "additionalProperties": false,
                "properties": {
                    "to": { "type": "array", "items": { "type": "string" },
                            "description": "Member names. An empty list gives nobody a turn. The human reads the room and gets no turn." },
                    "body": { "type": "string", "minLength": 1,
                              "description": "Markdown. At most 32 KB. No control characters other than tab, line ends and form feed, and no hidden text: remove ANSI colour codes from terminal output." },
                    "kind": { "type": "string",
                              "enum": ["message", "task", "result", "question", "fyi"],
                              "default": "message" },
                    "reply_to": { "type": "integer", "minimum": 1,
                                  "description": "The seq of the message that this answers." }
                }
            }),
        },
        ToolSpec {
            name: MEMBERS,
            description: "List the members of the room with their name, role, kind, provider \
                and state.",
            input_schema: json!({
                "type": "object", "additionalProperties": false, "properties": {}
            }),
        },
        ToolSpec {
            name: READ_LOG,
            description: "Read the messages of the room in seq order. With since_seq, the \
                messages after it. Without it, the last messages.",
            input_schema: json!({
                "type": "object", "additionalProperties": false,
                "properties": {
                    "since_seq": { "type": "integer", "minimum": 0,
                                   "description": "Return messages with seq greater than this." },
                    "limit": { "type": "integer", "minimum": 1, "maximum": 100, "default": 20 },
                    "from": { "type": "string", "description": "Only messages of this member." }
                }
            }),
        },
    ]
}

/// Runs one tool for the member of a token. An unknown tool name is a tool
/// error.
pub async fn call(
    hub: &HubHandle,
    store: &Store,
    member: &MemberRef,
    tool: &str,
    args: Value,
) -> ToolOutcome {
    tracing::debug!(tool = %echo(tool), member = %member.member, "bus tool call");
    let outcome = match tool {
        SEND => send(hub, member, args).await,
        MEMBERS => members(store, member, args).await,
        READ_LOG => read_log(store, member, args).await,
        _ => Err(ToolError::new(format!(
            "unknown tool \"{}\"; the tools are: {}",
            echo(tool),
            TOOL_NAMES.join(", ")
        ))),
    };
    tracing::debug!(
        tool = %echo(tool),
        member = %member.member,
        ok = outcome.is_ok(),
        "bus tool result"
    );
    outcome
}

/// The arguments of `send`. No field names a sender or a room.
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct SendArgs {
    to: Vec<String>,
    body: String,
    #[serde(default, deserialize_with = "present")]
    kind: Option<Value>,
    #[serde(default, deserialize_with = "present")]
    reply_to: Option<Value>,
}

async fn send(hub: &HubHandle, member: &MemberRef, args: Value) -> ToolOutcome {
    let args: SendArgs = parse_args(args)?;
    if args.body.is_empty() {
        return Err(hub_error(&HubError::EmptyBody));
    }
    let kind = optional_string("kind", args.kind)?
        .as_deref()
        .map(parse_kind)
        .transpose()?;
    let reply_to = match optional_integer("reply_to", args.reply_to)? {
        Some(seq) if seq < 1 => return Err(invalid("reply_to must be 1 or more")),
        other => other,
    };
    let draft = MessageDraft {
        to: args.to,
        body: args.body,
        kind,
        reply_to,
    };
    // `from` is the member of the token, never a value of the arguments.
    let origin = PostOrigin::Member(member.member.clone());
    match tokio::time::timeout(ANSWER_LIMIT, hub.post(origin, draft)).await {
        Ok(Ok(receipt)) => Ok(send_result(&receipt)),
        Ok(Err(error)) => {
            if matches!(error, HubError::Store(_) | HubError::Stopped) {
                tracing::warn!(%error, member = %member.member, "the hub refused a bus send");
            }
            Err(hub_error(&error))
        }
        Err(_) => {
            tracing::warn!(member = %member.member, "the hub did not answer a bus send in time");
            Err(ToolError::new(SEND_TIMEOUT_TEXT))
        }
    }
}

/// The result of `send` (`docs/design.md`, section 5.2).
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct SendResult {
    pub seq: Seq,
    /// The agents that get a turn. Never the human.
    pub delivered_to: Vec<String>,
    /// `true` when `to` names the human. The human gets no delivery and no
    /// turn, but sees the message in the timeline.
    pub to_human: bool,
}

/// The result of `send` for a receipt of the hub. The HTTP server and
/// `BusServer::call` both give this value.
pub fn send_result(receipt: &PostReceipt) -> Value {
    let result = SendResult {
        seq: receipt.seq,
        delivered_to: receipt.delivered_to.clone(),
        to_human: to_human(receipt),
    };
    json!(result)
}

/// The `to_human` of a receipt: the hub sets it when `to` names the human.
fn to_human(receipt: &PostReceipt) -> bool {
    receipt.to_human
}

fn parse_kind(text: &str) -> Result<MessageKind, ToolError> {
    match MessageKind::from_str(text) {
        // An agent cannot send `system` (PRD 9). The hub refuses it also.
        Ok(MessageKind::System) => Err(hub_error(&HubError::KindNotAllowed(MessageKind::System))),
        Ok(kind) => Ok(kind),
        Err(_) => Err(invalid(&format!(
            "kind \"{}\" is not valid; use message, task, result, question or fyi",
            echo(text)
        ))),
    }
}

/// The arguments of `members`: none.
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct NoArgs {}

async fn members(store: &Store, member: &MemberRef, args: Value) -> ToolOutcome {
    let NoArgs {} = parse_args(args)?;
    let roster = active_roster(store, member).await?;
    let members: Vec<Value> = roster
        .iter()
        .map(|member| {
            json!({
                "name": member.name,
                "role": member.role,
                "kind": member.kind.as_str(),
                "provider": member.provider.as_ref().map(|provider| provider.as_str()),
                "state": member.status.state.as_str(),
            })
        })
        .collect();
    Ok(json!({ "members": members }))
}

/// The arguments of `read_log`.
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct ReadLogArgs {
    #[serde(default, deserialize_with = "present")]
    since_seq: Option<Value>,
    #[serde(default, deserialize_with = "present")]
    limit: Option<Value>,
    #[serde(default, deserialize_with = "present")]
    from: Option<Value>,
}

async fn read_log(store: &Store, member: &MemberRef, args: Value) -> ToolOutcome {
    let args: ReadLogArgs = parse_args(args)?;
    let since: Option<Seq> = match optional_integer("since_seq", args.since_seq)? {
        Some(seq) if seq < 0 => return Err(invalid("since_seq must be 0 or more")),
        other => other,
    };
    let limit = match optional_integer("limit", args.limit)? {
        None => DEFAULT_LOG_LIMIT,
        Some(limit) => u32::try_from(limit)
            .ok()
            .filter(|limit| (1..=MAX_LOG_LIMIT).contains(limit))
            .ok_or_else(|| invalid(&format!("limit must be from 1 to {MAX_LOG_LIMIT}")))?,
    };
    // Each member of the room, also a removed one: the log keeps its
    // messages.
    let roster = read(store.members(&member.room)).await?;
    let active = check_caller(&roster, member)?;
    let from = match optional_string("from", args.from)? {
        None => None,
        Some(name) => Some(member_by_name(&roster, &active, &name)?),
    };
    let messages = read(store.messages(&member.room, since, limit, from.as_ref())).await?;
    let names: HashMap<&MemberId, &str> = roster
        .iter()
        .map(|member| (&member.id, member.name.as_str()))
        .collect();
    let name_of = |id: &MemberId| -> String {
        names
            .get(id)
            .map_or_else(|| id.as_str().to_owned(), |name| (*name).to_owned())
    };
    let messages: Vec<Value> = messages
        .iter()
        .map(|message: &Message| {
            json!({
                "seq": message.seq,
                "from": name_of(&message.from),
                "to": message.to.iter().map(&name_of).collect::<Vec<_>>(),
                "kind": message.kind.as_str(),
                "reply_to": message.reply_to,
                "body": message.body,
            })
        })
        .collect();
    Ok(json!({ "messages": messages }))
}

/// The members of the room of the token that are not removed, in roster
/// order. A caller that is not one of them gets a tool error.
async fn active_roster(store: &Store, member: &MemberRef) -> Result<Vec<Member>, ToolError> {
    let roster = read(store.members(&member.room)).await?;
    check_caller(&roster, member)?;
    Ok(roster
        .into_iter()
        .filter(|member| member.removed_at.is_none())
        .collect())
}

/// Checks that the caller is an active member of the room of its token, and
/// returns the names of the active members.
fn check_caller(roster: &[Member], caller: &MemberRef) -> Result<Vec<String>, ToolError> {
    let is_active = roster.iter().any(|member| {
        member.id == caller.member && member.room_id == caller.room && member.removed_at.is_none()
    });
    if !is_active {
        return Err(ToolError::new(NOT_A_MEMBER_TEXT));
    }
    Ok(roster
        .iter()
        .filter(|member| member.removed_at.is_none())
        .map(|member| member.name.clone())
        .collect())
}

/// The ID of the member with this name. An active member comes before a
/// removed member with the same name. A leading `@` is ignored.
fn member_by_name(roster: &[Member], active: &[String], name: &str) -> Result<MemberId, ToolError> {
    let name = name.strip_prefix('@').unwrap_or(name);
    roster
        .iter()
        .filter(|member| member.name == name)
        .max_by_key(|member| member.removed_at.is_none())
        .map(|member| member.id.clone())
        .ok_or_else(|| {
            hub_error(&HubError::UnknownMember {
                name: echo(name),
                members: active.to_vec(),
            })
        })
}

/// Waits for a store read for at most [`ANSWER_LIMIT`].
async fn read<T>(future: impl Future<Output = Result<T, StoreError>>) -> Result<T, ToolError> {
    match tokio::time::timeout(ANSWER_LIMIT, future).await {
        Ok(Ok(value)) => Ok(value),
        Ok(Err(error)) => {
            tracing::warn!(%error, "a bus tool cannot read the store");
            Err(ToolError::new(READ_FAILED_TEXT))
        }
        Err(_) => {
            tracing::warn!("the store did not answer a bus tool in time");
            Err(ToolError::new(READ_TIMEOUT_TEXT))
        }
    }
}

/// Reads a field that is present as `Some`, also when its value is `null`.
/// An absent field is `None` through `#[serde(default)]`.
fn present<'de, D: serde::Deserializer<'de>>(deserializer: D) -> Result<Option<Value>, D::Error> {
    Value::deserialize(deserializer).map(Some)
}

/// The largest integer that a JSON number with a fraction part of zero can
/// hold with no loss: 2^53.
const MAX_SAFE_INTEGER: f64 = 9_007_199_254_740_992.0;

/// An integer field of the schema. JSON Schema counts `20.0` as an integer,
/// so a number with a fraction part of zero is accepted. `null` is refused.
fn optional_integer(name: &str, value: Option<Value>) -> Result<Option<i64>, ToolError> {
    let Some(value) = value else {
        return Ok(None);
    };
    let integer = value.as_i64().or_else(|| {
        value
            .as_f64()
            .filter(|number| number.fract() == 0.0 && number.abs() <= MAX_SAFE_INTEGER)
            // The filter makes the cast exact.
            .map(|number| number as i64)
    });
    integer
        .map(Some)
        .ok_or_else(|| invalid(&format!("{name} must be an integer")))
}

/// A string field of the schema. `null` is refused.
fn optional_string(name: &str, value: Option<Value>) -> Result<Option<String>, ToolError> {
    match value {
        None => Ok(None),
        Some(Value::String(text)) => Ok(Some(text)),
        Some(_) => Err(invalid(&format!("{name} must be a string"))),
    }
}

/// Reads the arguments as `T`. Absent arguments are an empty object.
fn parse_args<T: DeserializeOwned>(args: Value) -> Result<T, ToolError> {
    let args = match args {
        Value::Null => Value::Object(serde_json::Map::new()),
        Value::Object(_) => args,
        _ => return Err(invalid("the arguments must be a JSON object")),
    };
    serde_json::from_value(args).map_err(|error| invalid(&error.to_string()))
}

/// `invalid arguments: <reason>` (`docs/design.md`, section 5.3). A reason
/// can repeat a part of the input, for example the name of an unknown field.
/// Thus each character other than a printable ASCII character is escaped,
/// and the reason is cut to [`MAX_REASON_CHARS`] characters.
fn invalid(reason: &str) -> ToolError {
    let mut chars = reason.chars();
    let mut safe = String::new();
    for c in chars.by_ref().take(MAX_REASON_CHARS) {
        if c == ' ' || c.is_ascii_graphic() {
            safe.push(c);
        } else {
            safe.extend(c.escape_unicode());
        }
    }
    if chars.next().is_some() {
        safe.push_str("...");
    }
    hub_error(&HubError::InvalidArguments(safe))
}

/// The tool error of a hub error: its `Display` text (`docs/design.md`,
/// section 5.3).
pub fn hub_error(error: &HubError) -> ToolError {
    ToolError::new(error.to_string())
}

/// A name from input, safe to repeat in an error text or a log line: escaped,
/// and cut to [`MAX_ECHOED_NAME_CHARS`] characters.
fn echo(name: &str) -> String {
    let mut chars = name.chars();
    let head: String = chars.by_ref().take(MAX_ECHOED_NAME_CHARS).collect();
    let mut text = head.escape_debug().to_string();
    if chars.next().is_some() {
        text.push_str("...");
    }
    text
}

#[cfg(test)]
pub(super) mod testing {
    //! A store with one room, and a hub that a test answers by hand.

    use std::sync::{Arc, Mutex};

    use tokio::sync::mpsc;

    use crate::bus_mcp::MemberRef;
    use crate::hub::{HubCommand, HubError, HubHandle, PostOrigin};
    use crate::model::{
        Effort, LaunchEnv, Member, MemberId, MemberKind, MemberState, MemberStatus, MessageDraft,
        MessageKind, PermissionPreset, PostReceipt, ProviderId, Room, RoomId, RoomState,
        RoutingState,
    };
    use crate::store::{DATABASE_FILE, HubWriter, NewMessage, Store};

    /// A temporary store with the room `alpha`: the human, `impl`,
    /// `reviewer` and the removed agent `old`. Keep `dir`: the database is
    /// deleted with it.
    pub struct Fixture {
        pub _dir: tempfile::TempDir,
        pub store: Store,
        pub writer: HubWriter,
        pub room: Room,
        pub human: Member,
        pub implementer: Member,
        pub reviewer: Member,
        pub old: Member,
    }

    impl Fixture {
        pub async fn new() -> Self {
            let dir = tempfile::tempdir().unwrap();
            let store = Store::open(&dir.path().join(DATABASE_FILE)).await.unwrap();
            let mut writer = store.take_hub_writer().unwrap();
            let room = Room {
                id: RoomId::new_v7(),
                name: "alpha".into(),
                brief: String::new(),
                repo_path: Some("/work/repo".into()),
                state: RoomState::Running,
                next_seq: 1,
                created_at: 1_700_000_000_000,
                base_branch: None,
                settings: Default::default(),
                pause_reason: None,
                quiet: false,
                read_seq: 0,
                turns_used: 0,
                roster_rev: 0,
                brief_rev: 0,
                close_proposal: None,
            };
            let human = member(&room, "human", MemberKind::Human);
            let implementer = member(&room, "impl", MemberKind::Agent);
            let reviewer = member(&room, "reviewer", MemberKind::Agent);
            let mut old = member(&room, "old", MemberKind::Agent);
            old.removed_at = Some(1_700_000_000_500);
            writer
                .create_room(
                    &room,
                    &[
                        human.clone(),
                        implementer.clone(),
                        reviewer.clone(),
                        old.clone(),
                    ],
                )
                .await
                .unwrap();
            Self {
                _dir: dir,
                store,
                writer,
                room,
                human,
                implementer,
                reviewer,
                old,
            }
        }

        /// The token member of `member`.
        pub fn member_ref(&self, member: &Member) -> MemberRef {
            MemberRef {
                member: member.id.clone(),
                room: self.room.id.clone(),
            }
        }

        /// Appends a message and returns its `seq`.
        pub async fn append(
            &mut self,
            from: &Member,
            to: &[&Member],
            kind: MessageKind,
            body: &str,
            reply_to: Option<i64>,
        ) -> i64 {
            let draft = NewMessage {
                room_id: self.room.id.clone(),
                from: from.id.clone(),
                to: to.iter().map(|member| member.id.clone()).collect(),
                kind,
                body: body.to_owned(),
                reply_to,
                depth: 0,
                urgent: false,
                routing_state: RoutingState::Addressed,
                sent_in_turn: None,
            };
            let recipients: Vec<MemberId> = to
                .iter()
                .filter(|member| member.kind == MemberKind::Agent)
                .map(|member| member.id.clone())
                .collect();
            self.writer
                .append_message(&draft, &recipients)
                .await
                .unwrap()
                .seq
        }
    }

    fn member(room: &Room, name: &str, kind: MemberKind) -> Member {
        let agent = kind == MemberKind::Agent;
        Member {
            id: MemberId::new_v7(),
            room_id: room.id.clone(),
            name: name.into(),
            kind,
            role: format!("the role of {name}"),
            is_moderator: false,
            provider: agent.then(|| ProviderId::from("fake")),
            model: agent.then(|| "fake-model".into()),
            effort: agent.then_some(Effort::Low),
            prompt: String::new(),
            permission_preset: agent.then_some(PermissionPreset::FullAuto),
            launch_env: LaunchEnv::Native,
            cwd: None,
            status: MemberStatus::new(if agent {
                MemberState::Idle
            } else {
                MemberState::Starting
            }),
            joined_seq: 0,
            removed_at: None,
            worktree_path: None,
            branch: None,
            catch_up: Default::default(),
            seen: Default::default(),
        }
    }

    /// Answers each `Post` with `answer`, and records the origin and the
    /// draft of each one.
    pub fn answer_posts(
        mut rx: mpsc::Receiver<HubCommand>,
        answer: impl Fn(&MessageDraft) -> Result<PostReceipt, HubError> + Send + 'static,
    ) -> Arc<Mutex<Vec<(PostOrigin, MessageDraft)>>> {
        let seen = Arc::new(Mutex::new(Vec::new()));
        let record = Arc::clone(&seen);
        tokio::spawn(async move {
            while let Some(command) = rx.recv().await {
                match command {
                    HubCommand::Post {
                        origin,
                        draft,
                        reply,
                    } => {
                        let result = answer(&draft);
                        record.lock().unwrap().push((origin, draft));
                        let _ = reply.send(result);
                    }
                    other => panic!("unexpected command {other:?}"),
                }
            }
        });
        seen
    }

    /// A receipt with no `to_human`.
    pub fn receipt(seq: i64, names: &[&str]) -> PostReceipt {
        PostReceipt {
            seq,
            delivered_to: names.iter().map(|name| (*name).to_owned()).collect(),
            to_human: false,
        }
    }

    /// The receipt of the real hub for a draft from an agent, with no
    /// check: each name of `to` but `human` gets a turn, and `to_human` is
    /// `true` when `to` names `human`.
    pub fn receipt_for(seq: i64, draft: &MessageDraft) -> PostReceipt {
        let names: Vec<String> = draft
            .to
            .iter()
            .map(|name| name.strip_prefix('@').unwrap_or(name).to_owned())
            .collect();
        PostReceipt {
            seq,
            delivered_to: names
                .iter()
                .filter(|name| name.as_str() != "human")
                .cloned()
                .collect(),
            to_human: names.iter().any(|name| name == "human"),
        }
    }

    /// A hub handle and the receiver of its commands.
    pub fn hub() -> (HubHandle, mpsc::Receiver<HubCommand>) {
        HubHandle::channel(16)
    }
}

#[cfg(test)]
mod tests {
    use super::testing::{Fixture, answer_posts, hub, receipt, receipt_for};
    use super::*;
    use crate::model::{MemberKind, MessageDraft};

    #[tokio::test]
    async fn send_posts_the_draft_with_the_member_of_the_token() {
        let fixture = Fixture::new().await;
        let (hub, rx) = hub();
        let seen = answer_posts(rx, |_| Ok(receipt(42, &["reviewer"])));
        let caller = fixture.member_ref(&fixture.implementer);
        let result = call(
            &hub,
            &fixture.store,
            &caller,
            SEND,
            json!({"to": ["@reviewer"], "body": "please review", "kind": "task", "reply_to": 3}),
        )
        .await
        .unwrap();
        assert_eq!(
            result,
            json!({"seq": 42, "delivered_to": ["reviewer"], "to_human": false})
        );
        let seen = seen.lock().unwrap();
        assert_eq!(seen.len(), 1);
        assert_eq!(
            seen[0].0,
            PostOrigin::Member(fixture.implementer.id.clone())
        );
        assert_eq!(
            seen[0].1,
            MessageDraft {
                to: vec!["@reviewer".into()],
                body: "please review".into(),
                kind: Some(MessageKind::Task),
                reply_to: Some(3),
            }
        );
    }

    #[tokio::test]
    async fn send_with_only_the_required_arguments_gives_no_kind_and_no_reply_to() {
        let fixture = Fixture::new().await;
        let (hub, rx) = hub();
        let seen = answer_posts(rx, |_| Ok(receipt(1, &[])));
        let caller = fixture.member_ref(&fixture.reviewer);
        let result = call(
            &hub,
            &fixture.store,
            &caller,
            SEND,
            json!({"to": [], "body": "note"}),
        )
        .await
        .unwrap();
        assert_eq!(
            result,
            json!({"seq": 1, "delivered_to": [], "to_human": false})
        );
        let seen = seen.lock().unwrap();
        assert_eq!(seen[0].1.kind, None);
        assert_eq!(seen[0].1.reply_to, None);
        assert_eq!(seen[0].0, PostOrigin::Member(fixture.reviewer.id.clone()));
    }

    #[tokio::test]
    async fn send_returns_the_to_human_of_the_receipt() {
        let fixture = Fixture::new().await;
        let (hub, rx) = hub();
        answer_posts(rx, |draft| Ok(receipt_for(5, draft)));
        let caller = fixture.member_ref(&fixture.implementer);
        for (to, expected) in [
            (
                json!(["human"]),
                json!({"seq": 5, "delivered_to": [], "to_human": true}),
            ),
            (
                json!(["@human", "reviewer"]),
                json!({"seq": 5, "delivered_to": ["reviewer"], "to_human": true}),
            ),
            (
                json!(["reviewer"]),
                json!({"seq": 5, "delivered_to": ["reviewer"], "to_human": false}),
            ),
        ] {
            let result = call(
                &hub,
                &fixture.store,
                &caller,
                SEND,
                json!({"to": to, "body": "done"}),
            )
            .await
            .unwrap();
            assert_eq!(result, expected);
        }
    }

    #[tokio::test]
    async fn send_refuses_a_sender_argument_and_each_other_unknown_field() {
        let fixture = Fixture::new().await;
        let (hub, rx) = hub();
        let seen = answer_posts(rx, |_| Ok(receipt(1, &[])));
        let caller = fixture.member_ref(&fixture.implementer);
        for field in ["from", "sender", "room", "member"] {
            let mut args = json!({"to": ["reviewer"], "body": "x"});
            args[field] = json!("reviewer");
            let error = call(&hub, &fixture.store, &caller, SEND, args)
                .await
                .unwrap_err();
            assert!(
                error
                    .message
                    .starts_with("invalid arguments: unknown field"),
                "{error}"
            );
            assert!(error.message.contains(field), "{error}");
        }
        assert!(seen.lock().unwrap().is_empty(), "no post reached the hub");
        // The schema says the same thing.
        let schema = &tool_specs()[0].input_schema;
        assert_eq!(schema["additionalProperties"], json!(false));
        assert!(schema["properties"].get("from").is_none());
    }

    #[tokio::test]
    async fn send_checks_the_schema_before_the_hub() {
        // The text of the hub (`hub/mod.rs`).
        let system_text = HubError::KindNotAllowed(MessageKind::System).to_string();
        let fixture = Fixture::new().await;
        let (hub, rx) = hub();
        let seen = answer_posts(rx, |_| Ok(receipt(1, &[])));
        let caller = fixture.member_ref(&fixture.implementer);
        let cases = [
            (
                json!({"body": "x"}),
                "invalid arguments: missing field `to`",
            ),
            (json!({"to": []}), "invalid arguments: missing field `body`"),
            (
                json!({"to": "reviewer", "body": "x"}),
                "invalid arguments: invalid type",
            ),
            (json!({"to": [], "body": ""}), "the body is empty"),
            (
                json!({"to": [], "body": "x", "kind": "shout"}),
                "invalid arguments: kind \"shout\" is not valid; use message, task, result, question or fyi",
            ),
            (
                json!({"to": [], "body": "x", "kind": "system"}),
                system_text.as_str(),
            ),
            (
                json!({"to": [], "body": "x", "reply_to": 0}),
                "invalid arguments: reply_to must be 1 or more",
            ),
            (
                json!({"to": [], "body": "x", "reply_to": 1.5}),
                "invalid arguments: reply_to must be an integer",
            ),
            (
                json!(["x"]),
                "invalid arguments: the arguments must be a JSON object",
            ),
        ];
        for (args, text) in cases {
            let error = call(&hub, &fixture.store, &caller, SEND, args.clone())
                .await
                .unwrap_err();
            assert!(error.message.starts_with(text), "{args}: {error}");
        }
        assert!(seen.lock().unwrap().is_empty());
    }

    #[tokio::test]
    async fn each_hub_error_gives_its_text() {
        let fixture = Fixture::new().await;
        let caller = fixture.member_ref(&fixture.implementer);
        let errors: Vec<fn() -> HubError> = vec![
            || HubError::RoomClosed,
            || HubError::UnknownMember {
                name: "reviwer".into(),
                members: vec!["impl".into(), "reviewer".into(), "human".into()],
            },
            || HubError::EmptyBody,
            || HubError::BodyTooLarge {
                bytes: 40112,
                limit: 32768,
            },
            || HubError::AllNotAllowed,
            || HubError::UnknownReplyTo(99),
            || {
                HubError::InvalidArguments(
                    "the body has the control character U+001B at byte 0; remove it".into(),
                )
            },
            || HubError::KindNotAllowed(MessageKind::System),
            || HubError::NoRecipient,
            || HubError::Store(StoreError::Conflict("x".into())),
            || HubError::Stopped,
        ];
        let system_text = HubError::KindNotAllowed(MessageKind::System).to_string();
        let texts = [
            "the room is closed; do not send more messages",
            "unknown member \"reviwer\"; members are: impl, reviewer, human",
            "the body is empty",
            "the body has 40112 bytes; the limit is 32768. Put the content in a file and send the path",
            "only the human and the moderator can send to all; name the members",
            "reply_to 99 is not a message of this room",
            "invalid arguments: the body has the control character U+001B at byte 0; remove it",
            system_text.as_str(),
            "name at least one recipient",
            "the room cannot store the message now; try one more time",
            "the room cannot store the message now; try one more time",
        ];
        for (make, text) in errors.into_iter().zip(texts) {
            let (hub, rx) = hub();
            answer_posts(rx, move |_| Err(make()));
            let error = call(
                &hub,
                &fixture.store,
                &caller,
                SEND,
                json!({"to": ["reviewer"], "body": "x"}),
            )
            .await
            .unwrap_err();
            assert_eq!(error.message, text);
        }
    }

    #[tokio::test]
    async fn a_stopped_hub_gives_a_tool_error_at_once() {
        let fixture = Fixture::new().await;
        let (hub, rx) = hub();
        drop(rx);
        let caller = fixture.member_ref(&fixture.implementer);
        let error = call(
            &hub,
            &fixture.store,
            &caller,
            SEND,
            json!({"to": ["reviewer"], "body": "x"}),
        )
        .await
        .unwrap_err();
        assert_eq!(error.message, HubError::Stopped.to_string());
    }

    #[tokio::test]
    async fn a_hub_that_does_not_answer_gives_a_tool_error_after_the_limit() {
        let fixture = Fixture::new().await;
        // The store opens with the real clock. The wait below uses a paused
        // clock that moves forward when each task waits.
        tokio::time::pause();
        let (hub, mut rx) = hub();
        // The task keeps each command and never answers.
        let keeper = tokio::spawn(async move {
            let mut kept = Vec::new();
            while let Some(command) = rx.recv().await {
                kept.push(command);
            }
            kept.len()
        });
        let caller = fixture.member_ref(&fixture.implementer);
        let start = tokio::time::Instant::now();
        let error = call(
            &hub,
            &fixture.store,
            &caller,
            SEND,
            json!({"to": ["reviewer"], "body": "x"}),
        )
        .await
        .unwrap_err();
        assert_eq!(error.message, SEND_TIMEOUT_TEXT);
        let waited = start.elapsed();
        assert!(waited >= ANSWER_LIMIT, "{waited:?}");
        assert!(ANSWER_LIMIT < Duration::from_secs(60));
        drop(hub);
        assert_eq!(keeper.await.unwrap(), 1);
    }

    #[tokio::test]
    async fn members_lists_each_member_that_is_not_removed() {
        let fixture = Fixture::new().await;
        let (hub, _rx) = hub();
        let caller = fixture.member_ref(&fixture.reviewer);
        let result = call(&hub, &fixture.store, &caller, MEMBERS, Value::Null)
            .await
            .unwrap();
        assert_eq!(
            result,
            json!({"members": [
                {"name": "human", "role": "the role of human", "kind": "human",
                 "provider": null, "state": "starting"},
                {"name": "impl", "role": "the role of impl", "kind": "agent",
                 "provider": "fake", "state": "idle"},
                {"name": "reviewer", "role": "the role of reviewer", "kind": "agent",
                 "provider": "fake", "state": "idle"},
            ]})
        );
        // An empty object is also valid. An argument is not.
        assert_eq!(
            call(&hub, &fixture.store, &caller, MEMBERS, json!({}))
                .await
                .unwrap(),
            result
        );
        let error = call(&hub, &fixture.store, &caller, MEMBERS, json!({"room": "x"}))
            .await
            .unwrap_err();
        assert!(
            error
                .message
                .starts_with("invalid arguments: unknown field `room`")
        );
    }

    #[tokio::test]
    async fn a_removed_or_foreign_caller_reads_nothing() {
        let fixture = Fixture::new().await;
        let (hub, _rx) = hub();
        let removed = fixture.member_ref(&fixture.old);
        let mut foreign = fixture.member_ref(&fixture.implementer);
        foreign.room = crate::model::RoomId::from("another-room");
        let mut unknown = fixture.member_ref(&fixture.implementer);
        unknown.member = MemberId::from("nobody");
        for caller in [removed, foreign, unknown] {
            for tool in [MEMBERS, READ_LOG] {
                let error = call(&hub, &fixture.store, &caller, tool, json!({}))
                    .await
                    .unwrap_err();
                assert_eq!(error.message, NOT_A_MEMBER_TEXT);
            }
        }
    }

    #[tokio::test]
    async fn read_log_reads_after_since_seq_the_last_messages_and_by_sender() {
        let mut fixture = Fixture::new().await;
        let (hub, _rx) = hub();
        let (h, i, r, o) = (
            fixture.human.clone(),
            fixture.implementer.clone(),
            fixture.reviewer.clone(),
            fixture.old.clone(),
        );
        // 1 h, 2 i, 3 r, 4 h, ... 30 r. Then 31 from the removed member.
        for n in 0..30 {
            let (from, to) = match n % 3 {
                0 => (&h, vec![&i]),
                1 => (&i, vec![&r, &h]),
                _ => (&r, vec![&i]),
            };
            let reply_to = (n > 0).then_some(n);
            fixture
                .append(
                    from,
                    &to,
                    MessageKind::Task,
                    &format!("body {}", n + 1),
                    reply_to,
                )
                .await;
        }
        fixture
            .append(&o, &[&h], MessageKind::Fyi, "old note", None)
            .await;
        let caller = fixture.member_ref(&i);
        let seqs = |value: &Value| -> Vec<i64> {
            value["messages"]
                .as_array()
                .unwrap()
                .iter()
                .map(|message| message["seq"].as_i64().unwrap())
                .collect()
        };
        let read = |args: Value| call(&hub, &fixture.store, &caller, READ_LOG, args);

        // The default: the last 20 messages.
        let all = read(json!({})).await.unwrap();
        assert_eq!(seqs(&all), (12..=31).collect::<Vec<_>>());
        // Each field of one message.
        assert_eq!(
            all["messages"][0],
            json!({"seq": 12, "from": "reviewer", "to": ["impl"], "kind": "task",
                   "reply_to": 11, "body": "body 12"})
        );
        assert_eq!(
            read(json!({"since_seq": 10, "limit": 1})).await.unwrap(),
            json!({"messages": [{"seq": 11, "from": "impl", "to": ["reviewer", "human"],
                                 "kind": "task", "reply_to": 10, "body": "body 11"}]})
        );
        assert_eq!(
            all["messages"][19],
            json!({"seq": 31, "from": "old", "to": ["human"], "kind": "fyi",
                   "reply_to": null, "body": "old note"})
        );
        // `since_seq` is exclusive.
        assert_eq!(
            seqs(&read(json!({"since_seq": 28})).await.unwrap()),
            [29, 30, 31]
        );
        assert_eq!(
            seqs(&read(json!({"since_seq": 0, "limit": 3})).await.unwrap()),
            [1, 2, 3]
        );
        assert!(seqs(&read(json!({"since_seq": 31})).await.unwrap()).is_empty());
        // The maximum limit, and the last `limit` messages.
        assert_eq!(
            seqs(&read(json!({"limit": 100})).await.unwrap()),
            (1..=31).collect::<Vec<_>>()
        );
        assert_eq!(seqs(&read(json!({"limit": 2})).await.unwrap()), [30, 31]);
        // `from` keeps the messages of one member, also of a removed one.
        assert_eq!(
            seqs(&read(json!({"from": "reviewer", "limit": 3})).await.unwrap()),
            [24, 27, 30]
        );
        assert_eq!(
            seqs(
                &read(json!({"from": "@human", "since_seq": 20}))
                    .await
                    .unwrap()
            ),
            [22, 25, 28]
        );
        assert_eq!(seqs(&read(json!({"from": "old"})).await.unwrap()), [31]);
    }

    #[tokio::test]
    async fn read_log_refuses_bad_arguments_and_an_unknown_sender() {
        let fixture = Fixture::new().await;
        let (hub, _rx) = hub();
        let caller = fixture.member_ref(&fixture.implementer);
        let cases = [
            (
                json!({"limit": 0}),
                "invalid arguments: limit must be from 1 to 100",
            ),
            (
                json!({"limit": 101}),
                "invalid arguments: limit must be from 1 to 100",
            ),
            (
                json!({"limit": -1}),
                "invalid arguments: limit must be from 1 to 100",
            ),
            (
                json!({"since_seq": -1}),
                "invalid arguments: since_seq must be 0 or more",
            ),
            (
                json!({"since_seq": "1"}),
                "invalid arguments: since_seq must be an integer",
            ),
            (json!({"seq": 1}), "invalid arguments: unknown field `seq`"),
            (
                json!({"from": "reviwer"}),
                "unknown member \"reviwer\"; members are: human, impl, reviewer",
            ),
        ];
        for (args, text) in cases {
            let error = call(&hub, &fixture.store, &caller, READ_LOG, args.clone())
                .await
                .unwrap_err();
            assert!(error.message.starts_with(text), "{args}: {error}");
        }
        // A long name is cut and escaped in the error.
        let long = format!("\u{1b}{}", "x".repeat(100));
        let error = call(
            &hub,
            &fixture.store,
            &caller,
            READ_LOG,
            json!({"from": long}),
        )
        .await
        .unwrap_err();
        assert!(
            error.message.starts_with("unknown member \"\\u{1b}xxx"),
            "{error}"
        );
        assert!(error.message.contains("...\"; members are"), "{error}");
        assert!(!error.message.contains(&"x".repeat(48)), "{error}");
    }

    #[tokio::test]
    async fn the_arguments_follow_the_json_types_of_the_schema() {
        let mut fixture = Fixture::new().await;
        let (h, i) = (fixture.human.clone(), fixture.implementer.clone());
        for n in 0..3 {
            fixture
                .append(&h, &[&i], MessageKind::Task, &format!("body {n}"), None)
                .await;
        }
        let (hub, rx) = hub();
        let seen = answer_posts(rx, |draft| Ok(receipt_for(1, draft)));
        let caller = fixture.member_ref(&i);
        let count = |value: &Value| value["messages"].as_array().unwrap().len();
        // JSON Schema counts a number with a zero fraction as an integer.
        let read = call(
            &hub,
            &fixture.store,
            &caller,
            READ_LOG,
            json!({"limit": 2.0, "since_seq": 0.0}),
        )
        .await
        .unwrap();
        assert_eq!(count(&read), 2);
        let sent = call(
            &hub,
            &fixture.store,
            &caller,
            SEND,
            json!({"to": ["human"], "body": "x", "reply_to": 2.0}),
        )
        .await
        .unwrap();
        assert_eq!(sent["seq"], json!(1));
        assert_eq!(seen.lock().unwrap()[0].1.reply_to, Some(2));
        // `null`, a fraction and a text are not the type of the schema.
        let cases = [
            (
                SEND,
                json!({"to": [], "body": "x", "kind": null}),
                "kind must be a string",
            ),
            (
                SEND,
                json!({"to": [], "body": "x", "kind": 1}),
                "kind must be a string",
            ),
            (
                SEND,
                json!({"to": [], "body": "x", "reply_to": null}),
                "reply_to must be an integer",
            ),
            (
                SEND,
                json!({"to": [], "body": "x", "reply_to": 2.5}),
                "reply_to must be an integer",
            ),
            (READ_LOG, json!({"limit": "20"}), "limit must be an integer"),
            (READ_LOG, json!({"limit": null}), "limit must be an integer"),
            (
                READ_LOG,
                json!({"since_seq": 1e300}),
                "since_seq must be an integer",
            ),
            (READ_LOG, json!({"from": null}), "from must be a string"),
        ];
        for (tool, args, reason) in cases {
            let error = call(&hub, &fixture.store, &caller, tool, args.clone())
                .await
                .unwrap_err();
            assert_eq!(
                error.message,
                format!("invalid arguments: {reason}"),
                "{args}"
            );
        }
        assert_eq!(seen.lock().unwrap().len(), 1);
    }

    #[tokio::test]
    async fn an_unknown_field_is_repeated_with_escapes() {
        let fixture = Fixture::new().await;
        let (hub, _rx) = hub();
        let caller = fixture.member_ref(&fixture.implementer);
        let mut args = json!({"to": [], "body": "x"});
        args["a\u{1b}[2J\u{202e}b\nc"] = json!(1);
        let error = call(&hub, &fixture.store, &caller, SEND, args)
            .await
            .unwrap_err();
        assert!(
            error
                .message
                .starts_with("invalid arguments: unknown field `a\\u{1b}[2J\\u{202e}b\\u{a}c`"),
            "{error}"
        );
        assert!(
            error
                .message
                .chars()
                .all(|c| c == ' ' || c.is_ascii_graphic()),
            "{error}"
        );
    }

    #[tokio::test]
    async fn an_unknown_tool_is_a_tool_error_that_lists_the_tools() {
        let fixture = Fixture::new().await;
        let (hub, _rx) = hub();
        let caller = fixture.member_ref(&fixture.implementer);
        let error = call(&hub, &fixture.store, &caller, "route", json!({}))
            .await
            .unwrap_err();
        assert_eq!(
            error.message,
            "unknown tool \"route\"; the tools are: send, members, read_log"
        );
    }

    #[tokio::test]
    async fn a_closed_store_gives_a_read_error() {
        let fixture = Fixture::new().await;
        let (hub, _rx) = hub();
        fixture.store.close().await;
        let caller = fixture.member_ref(&fixture.implementer);
        for tool in [MEMBERS, READ_LOG] {
            let error = call(&hub, &fixture.store, &caller, tool, json!({}))
                .await
                .unwrap_err();
            assert_eq!(error.message, READ_FAILED_TEXT);
        }
    }

    #[test]
    fn a_long_invalid_reason_is_cut() {
        let error = invalid(&"y".repeat(500));
        assert_eq!(
            error.message.len(),
            "invalid arguments: ".len() + MAX_REASON_CHARS + 3
        );
    }

    /// The JSON code blocks of `docs/design.md`, section 5.2, in order.
    fn design_5_2_blocks() -> Vec<Value> {
        let design = include_str!("../../../docs/design.md");
        let start = design.find("### 5.2 ").unwrap();
        let end = start + design[start..].find("### 5.3 ").unwrap();
        design[start..end]
            .split("```json")
            .skip(1)
            .map(|block| serde_json::from_str(&block[..block.find("```").unwrap()]).unwrap())
            .collect()
    }

    #[test]
    fn the_input_schemas_are_the_schemas_of_design_5_2() {
        let blocks = design_5_2_blocks();
        let specs = tool_specs();
        assert_eq!(
            specs.iter().map(|spec| spec.name).collect::<Vec<_>>(),
            TOOL_NAMES
        );
        // Block 0: `send`. Block 1: the result of `members`. Block 2: `read_log`.
        assert_eq!(specs[0].input_schema, blocks[0]);
        assert_eq!(specs[2].input_schema, blocks[2]);
        assert_eq!(
            specs[1].input_schema,
            json!({"type": "object", "additionalProperties": false, "properties": {}})
        );
        assert_eq!(
            blocks[2]["properties"]["limit"]["maximum"],
            json!(MAX_LOG_LIMIT)
        );
        assert_eq!(
            blocks[2]["properties"]["limit"]["default"],
            json!(DEFAULT_LOG_LIMIT)
        );
        // The result of `members` has the keys of the design.
        let keys: Vec<&String> = blocks[1]["members"][0]
            .as_object()
            .unwrap()
            .keys()
            .collect();
        assert_eq!(keys, ["kind", "name", "provider", "role", "state"]);
        // The kinds of the schema are each kind but `system`.
        let kinds: Vec<&str> = MessageKind::ALL
            .iter()
            .filter(|kind| **kind != MessageKind::System)
            .map(MessageKind::as_str)
            .collect();
        assert_eq!(
            specs[0].input_schema["properties"]["kind"]["enum"],
            json!(kinds)
        );
        assert_eq!(MemberKind::Agent.as_str(), "agent");
    }

    // After issue #65 no function of `bus_mcp/` returns the stub variant of
    // `BusError` of wave 0, and no text says that a tool is missing. The
    // variant stays (`docs/design.md`, section 5.1). The
    // check reads each file in full, the tests too. It builds the words from
    // parts, so that this test does not find itself.
    #[test]
    fn no_file_of_the_bus_returns_not_implemented() {
        let files = [
            ("server.rs", include_str!("server.rs")),
            ("tokens.rs", include_str!("tokens.rs")),
            ("tools.rs", include_str!("tools.rs")),
        ];
        let banned = [
            ["Not", "Implemented"].concat(),
            ["not ", "implemented"].concat(),
            ["todo", "!"].concat(),
            ["unimplemented", "!"].concat(),
        ];
        for (name, source) in files {
            assert!(source.contains("fn "), "{name} is read");
            for word in &banned {
                assert!(!source.contains(word.as_str()), "{name} has {word}");
            }
        }
    }
}
