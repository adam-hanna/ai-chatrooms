//! The JSON form of an export (`docs/design-m4.md`, section 8.1): one object
//! with the parts of section 8.1, field names in camelCase as the bindings.
//! The transcripts are an array of agents, each with an array of turns.
//!
//! Version 2 (M5, `docs/design-m5.md`, section 12.1): `members[].prompt`
//! (`null` for the human), `routingDecisions[].noticeSeq`, and
//! `room.turnsUsed` and `room.moderatorTurns`. A gate decision has the
//! action `allow`, `redirect` or `refuse`, its targets in `to` and its
//! reason in `note` (`null`: the human gave no reason). A decision notice is
//! a message of the kind `decision`.
//!
//! The writer writes the object in parts (the head, one page of turns at a
//! time, the tail), so a large room never sits in memory as a whole. Each
//! part is valid JSON text of its place, and the file is one JSON object.

use serde::Serialize;

use super::{Cursor, FORMAT_NAME, FORMAT_VERSION, Header, Item, Names, Writer};
use crate::model::{MemberKind, RoomEventKind, RoomSettings, Seq, UnixMillis};
use crate::store::{RoomExport, TurnExport};

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct Head<'a> {
    format: &'static str,
    version: u32,
    app_version: &'a str,
    exported_at: UnixMillis,
    room: RoomJson<'a>,
    members: Vec<MemberJson<'a>>,
    messages: Vec<MessageJson<'a>>,
    routing_decisions: Vec<DecisionJson<'a>>,
    room_events: Vec<RoomEventJson<'a>>,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct RoomJson<'a> {
    name: &'a str,
    brief: &'a str,
    repo_path: Option<&'a str>,
    base_branch: Option<&'a str>,
    state: &'static str,
    settings: &'a RoomSettings,
    created_at: UnixMillis,
    /// The delivery turns since the room was made.
    turns_used: u32,
    /// M5: the delivery turns of the moderator since moderated rooms. They
    /// also count in `turns_used`.
    moderator_turns: u32,
    /// Issue #500: the room switch "Full auto for every agent".
    full_auto: bool,
}

/// No token hash, no session ID, no vendor session ID, no status (section
/// 8.1). M5: the prompt of each agent (decision P19).
#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct MemberJson<'a> {
    id: &'a str,
    name: &'a str,
    role: &'a str,
    /// The description of an agent for the other members (issue #428),
    /// empty when it has none; `None` for the human.
    about: Option<&'a str>,
    kind: &'static str,
    is_moderator: bool,
    provider: Option<&'a str>,
    model: Option<&'a str>,
    effort: Option<&'static str>,
    /// The prompt of an agent; `None` for the human.
    prompt: Option<&'a str>,
    /// The own preset of the member row; `None` for the human.
    permission_preset: Option<&'static str>,
    /// Issue #500 (`docs/design-m3.md`, section 19.2): the preset that the
    /// agent runs with: Full auto while the room switch is on, ask for the
    /// moderator; `None` for the human and for a removed member, which does
    /// not run.
    effective_preset: Option<&'static str>,
    branch: Option<&'a str>,
    worktree_path: Option<&'a str>,
    joined_seq: Seq,
    removed_at: Option<UnixMillis>,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct MessageJson<'a> {
    seq: Seq,
    from: &'a str,
    to: Vec<&'a str>,
    kind: &'static str,
    body: &'a str,
    reply_to: Option<Seq>,
    depth: u32,
    urgent: bool,
    routing_state: &'static str,
    created_at: UnixMillis,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct DecisionJson<'a> {
    seq: Seq,
    decided_by: &'a str,
    action: &'static str,
    to: Vec<&'a str>,
    /// The note of a route of M2 to M4, or the reason of a dismiss or of a
    /// gate decision.
    note: Option<&'a str>,
    decided_at: UnixMillis,
    /// M5: the `seq` of the decision notice of a redirect or a refusal.
    notice_seq: Option<Seq>,
}

/// The kind and the payload of `RoomEventView` (the member fields hold
/// member IDs, as in `members[].id`).
#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct RoomEventJson<'a> {
    at_seq: Seq,
    created_at: UnixMillis,
    kind: &'a RoomEventKind,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct AgentJson<'a> {
    member_id: &'a str,
    name: &'a str,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct TurnJson<'a> {
    trigger: &'static str,
    state: &'static str,
    started_at: UnixMillis,
    ended_at: Option<UnixMillis>,
    usage: Option<UsageJson>,
    /// The stored input, the copy with no marker (`turns.input`).
    input: &'a str,
    events: Vec<EventJson<'a>>,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct UsageJson {
    context_tokens: u64,
    context_window: Option<u64>,
    input_tokens: u64,
    output_tokens: u64,
}

#[derive(Serialize)]
#[serde(
    tag = "kind",
    rename_all = "snake_case",
    rename_all_fields = "camelCase"
)]
enum EventJson<'a> {
    Text {
        text: &'a str,
    },
    /// #459, issue 5 (c): the text of a subagent, with the ID of the tool
    /// call that started it. A kind of its own, not `text` with `parent`: a
    /// reader of version 2 that does not know the kind skips it, and does
    /// not show it as text of the agent (review P3-2 of PR #475).
    SubagentText {
        text: &'a str,
        parent: &'a str,
    },
    ToolCall {
        name: &'a str,
        input: &'a serde_json::Value,
    },
    ToolResult {
        ok: Option<bool>,
        summary: &'a str,
    },
    Error {
        message: &'a str,
    },
    Permission {
        tool: &'a str,
        decision: &'a str,
        by: &'a str,
    },
    Steered {
        text: &'a str,
    },
    /// #490: the thinking summary of the vendor, not text of the agent.
    Thinking {
        text: &'a str,
    },
    /// #459, issue 5 (b).
    Plan {
        explanation: Option<&'a str>,
        steps: Vec<PlanStepJson<'a>>,
    },
}

#[derive(Serialize)]
struct PlanStepJson<'a> {
    step: &'a str,
    status: &'a str,
}

impl<'a> From<Item<'a>> for EventJson<'a> {
    fn from(item: Item<'a>) -> Self {
        match item {
            Item::Text { text, parent: None } => Self::Text { text },
            Item::Text {
                text,
                parent: Some(parent),
            } => Self::SubagentText { text, parent },
            Item::ToolCall { name, input } => Self::ToolCall { name, input },
            Item::ToolResult { ok, summary } => Self::ToolResult { ok, summary },
            Item::Error { message } => Self::Error { message },
            Item::Permission { tool, decision, by } => Self::Permission { tool, decision, by },
            Item::Steered { text } => Self::Steered { text },
            Item::Thinking { text } => Self::Thinking { text },
            Item::Plan { explanation, steps } => Self::Plan {
                explanation,
                steps: steps
                    .into_iter()
                    .map(|step| PlanStepJson {
                        step: step.step,
                        status: step.status,
                    })
                    .collect(),
            },
        }
    }
}

/// The JSON writer. It keeps the place in the transcripts between pages.
pub(crate) struct JsonWriter {
    cursor: Cursor,
    /// An agent object is open.
    open: bool,
    /// The open agent has a turn in the file.
    has_turn: bool,
    /// The transcripts array has an entry.
    has_agent: bool,
}

/// The JSON text of a value. The values here are plain data with string
/// keys, so the serialization does not fail; `null` is the fallback.
fn text<T: Serialize>(value: &T) -> String {
    serde_json::to_string(value).unwrap_or_else(|error| {
        tracing::error!(%error, "a part of an export did not serialize");
        "null".to_owned()
    })
}

impl JsonWriter {
    pub(crate) fn new(export: &RoomExport) -> Self {
        Self {
            cursor: Cursor::new(export),
            open: false,
            has_turn: false,
            has_agent: false,
        }
    }

    fn open_agents(&mut self, out: &mut String, agents: &[usize]) {
        for index in agents {
            self.close_agent(out);
            if self.has_agent {
                out.push(',');
            }
            let (id, name) = self.cursor.agent(*index);
            let agent = text(&AgentJson {
                member_id: id.as_str(),
                name,
            });
            // The agent object without its last `}`, then the turns.
            out.push('\n');
            out.push_str(agent.strip_suffix('}').unwrap_or(&agent));
            out.push_str(",\"turns\":[");
            self.open = true;
            self.has_agent = true;
        }
    }

    fn close_agent(&mut self, out: &mut String) {
        if self.open {
            out.push_str("]}");
        }
        self.open = false;
        self.has_turn = false;
    }
}

impl Writer for JsonWriter {
    fn head(&mut self, export: &RoomExport, header: &Header) -> String {
        let names = Names::of(export);
        let room = &export.room;
        let head = Head {
            format: FORMAT_NAME,
            version: FORMAT_VERSION,
            app_version: &header.app_version,
            exported_at: header.exported_at,
            room: RoomJson {
                name: &room.name,
                brief: &room.brief,
                repo_path: room.repo_path.as_deref(),
                base_branch: room.base_branch.as_deref(),
                state: room.state.as_str(),
                settings: &room.settings,
                created_at: room.created_at,
                turns_used: room.turns_used,
                moderator_turns: room.moderator_turns,
                full_auto: room.full_auto,
            },
            members: export
                .members
                .iter()
                .map(|member| MemberJson {
                    id: member.id.as_str(),
                    name: &member.name,
                    role: &member.role,
                    about: (member.kind != MemberKind::Human).then_some(member.about.as_str()),
                    kind: member.kind.as_str(),
                    is_moderator: member.is_moderator,
                    provider: member.provider.as_ref().map(|provider| provider.as_str()),
                    model: member.model.as_deref(),
                    effort: member.effort.map(|effort| effort.as_str()),
                    prompt: (member.kind != MemberKind::Human).then_some(member.prompt.as_str()),
                    permission_preset: member.permission_preset.map(|preset| preset.as_str()),
                    effective_preset: (member.kind != MemberKind::Human
                        && member.removed_at.is_none())
                    .then(|| member.effective_preset(room.full_auto).as_str()),
                    branch: member.branch.as_deref(),
                    worktree_path: member.worktree_path.as_deref(),
                    joined_seq: member.joined_seq,
                    removed_at: member.removed_at,
                })
                .collect(),
            messages: export
                .messages
                .iter()
                .map(|message| MessageJson {
                    seq: message.seq,
                    from: names.name(&message.from),
                    to: message.to.iter().map(|id| names.name(id)).collect(),
                    kind: message.kind.as_str(),
                    body: &message.body,
                    reply_to: message.reply_to,
                    depth: message.depth,
                    urgent: message.urgent,
                    routing_state: message.routing_state.as_str(),
                    created_at: message.created_at,
                })
                .collect(),
            routing_decisions: export
                .decisions
                .iter()
                .map(|decision| DecisionJson {
                    seq: decision.seq,
                    decided_by: names.name(&decision.decided_by),
                    action: decision.action.as_str(),
                    to: decision.to.iter().map(|id| names.name(id)).collect(),
                    note: decision.note.as_deref(),
                    decided_at: decision.decided_at,
                    notice_seq: decision.notice_seq,
                })
                .collect(),
            room_events: export
                .events
                .iter()
                .map(|event| RoomEventJson {
                    at_seq: event.at_seq,
                    created_at: event.created_at,
                    kind: &event.kind,
                })
                .collect(),
        };
        let head = text(&head);
        // The head object without its last `}`, then the transcripts.
        let mut out = head.strip_suffix('}').unwrap_or(&head).to_owned();
        out.push_str(",\"transcripts\":[");
        out
    }

    fn page(&mut self, turns: &[TurnExport]) -> String {
        let mut out = String::new();
        for turn in turns {
            let Some(opened) = self.cursor.place(&turn.turn.member) else {
                tracing::debug!("a turn of a member that is not in the export is left out");
                continue;
            };
            self.open_agents(&mut out, &opened);
            if self.has_turn {
                out.push(',');
            }
            self.has_turn = true;
            let row = &turn.turn;
            let json = TurnJson {
                trigger: row.trigger.as_str(),
                state: row.state.as_str(),
                started_at: row.started_at,
                ended_at: row.ended_at,
                usage: row.usage.as_ref().map(|usage| UsageJson {
                    context_tokens: usage.context_tokens,
                    context_window: usage.context_window,
                    input_tokens: usage.input_tokens,
                    output_tokens: usage.output_tokens,
                }),
                input: &row.input,
                events: turn
                    .events
                    .iter()
                    .map(|event| EventJson::from(Item::from_row(event)))
                    .collect(),
            };
            out.push('\n');
            out.push_str(&text(&json));
        }
        out
    }

    fn tail(&mut self) -> String {
        let mut out = String::new();
        let rest = self.cursor.rest();
        self.open_agents(&mut out, &rest);
        self.close_agent(&mut out);
        out.push_str("]}\n");
        out
    }
}
