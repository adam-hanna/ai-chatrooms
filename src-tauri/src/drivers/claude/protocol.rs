//! The types of the stream-json protocol of Claude Code, and the builders of
//! the lines that the driver writes to stdin (PRD 6.2, column Claude Code;
//! `docs/drivers.md`, "Summary for the drivers").
//!
//! [`parse_line`] reads one stdout line of
//! `claude -p --input-format stream-json --output-format stream-json --verbose
//! --include-partial-messages`. It keeps only the fields that the driver uses.
//! It is strict about these fields and ignores all other fields:
//!
//! - A line that is not a JSON object, or a JSON object with an unknown
//!   `type`, is not an error. The CLI can add event types. The parser ignores
//!   such a line ([`Inbound::Unknown`], or [`ProtocolError::NotJson`] and
//!   [`ProtocolError::NotObject`] that the parser ignores).
//! - A line of a known `type` with a missing field or a field of a wrong type
//!   is a [`ProtocolError::Shape`]. The parser never guesses a value.
//!
//! No error and no log line holds the content of a line. The CLI output can
//! hold a member token, an e-mail address or a message body
//! (`docs/drivers.md`, "Never log").

use std::fmt;

use serde_json::{Map, Value};

use crate::model::InputId;

/// The longest stdout line that [`parse_line`] reads. A longer line is
/// [`ProtocolError::TooLong`]. The reader of the process must also stop
/// buffering a line at this size.
pub const MAX_LINE_BYTES: usize = 32 * 1024 * 1024;

/// The `model` of a message that the CLI made itself, for example the reply
/// to a slash command, a login error or a replayed message after a
/// compaction. It is not a model name.
pub const SYNTHETIC_MODEL: &str = "<synthetic>";

/// The name of the `result` line in [`ProtocolError::Shape`].
pub const RESULT_LINE: &str = "the `result` line";

/// Why a line or a reply cannot be read. The text holds no content of the
/// line, so a driver can log it at each level.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum ProtocolError {
    #[error("the line has {bytes} bytes, more than the limit of {limit}")]
    TooLong { bytes: usize, limit: usize },
    #[error("the line is not valid JSON")]
    NotJson,
    #[error("the line is not a JSON object")]
    NotObject,
    #[error("{what}: the field `{field}` is missing or has a wrong type or value")]
    Shape {
        what: &'static str,
        field: &'static str,
    },
}

/// One stdout line of the CLI, with the fields that the driver uses.
#[derive(Debug, Clone, PartialEq)]
pub enum Inbound {
    System(System),
    StreamEvent(StreamEvent),
    Assistant(Assistant),
    User(User),
    Result(TurnResult),
    ControlResponse(ControlResponse),
    ControlRequest(ControlRequest),
    /// `rate_limit_event`. The driver keeps no value of it in M1.
    RateLimitEvent,
    CommandLifecycle(CommandLifecycle),
    /// A JSON object with a `type` that the parser does not know, or with no
    /// `type`. `kind` is the type name when it is a short plain name.
    Unknown {
        kind: Option<String>,
    },
}

/// A `system` line.
#[derive(Debug, Clone, PartialEq)]
pub enum System {
    /// `system/init`. It comes at the start of each turn.
    Init(SystemInit),
    /// `system/status`. `"compacting"` alone is not a compaction.
    Status {
        status: Option<String>,
        compact_result: Option<String>,
    },
    /// `system/compact_boundary`: a compaction is complete.
    CompactBoundary {
        trigger: CompactTrigger,
        pre_tokens: Option<u64>,
    },
    /// Each other subtype, for example `thinking_tokens`, `task_started`,
    /// `permission_denied` or `api_retry`. The name is a short plain name, or
    /// `<other>`.
    Other { subtype: String },
}

/// The fields of `system/init` that the driver uses.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SystemInit {
    pub session_id: String,
    /// `"none"` when no API key is in use. Not a proof of the subscription
    /// login (`docs/drivers.md`, "Claude Code: the signals").
    pub api_key_source: Option<String>,
    /// `false` when the CLI sends requests to an endpoint that is not the
    /// endpoint of the vendor.
    pub served_by_anthropic: Option<bool>,
    pub mcp_servers: Vec<McpServer>,
}

/// One entry of `mcp_servers` in `system/init`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct McpServer {
    pub name: String,
    pub status: String,
}

/// `compact_metadata.trigger` of `system/compact_boundary`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CompactTrigger {
    /// The `/compact` command of the driver.
    Manual,
    /// The CLI started the compaction.
    Auto,
}

/// A `stream_event` line (`--include-partial-messages`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StreamEvent {
    /// Set for an event of a subagent.
    pub parent_tool_use_id: Option<String>,
    pub event: Stream,
}

/// The part of a `stream_event` that the driver uses.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Stream {
    /// `content_block_delta` with `text_delta`.
    TextDelta { text: String },
    /// Each other event, for example `message_start` or a `thinking_delta`.
    Other,
}

/// An `assistant` line. The CLI sends one for each content block, and the
/// blocks of one model reply have the same `message.id`.
#[derive(Debug, Clone, PartialEq)]
pub struct Assistant {
    pub message_id: String,
    pub model: Option<String>,
    /// Set for a message of a subagent.
    pub parent_tool_use_id: Option<String>,
    pub content: Vec<AssistantBlock>,
    pub usage: Option<MessageUsage>,
}

impl Assistant {
    /// True for a message that the CLI made itself ([`SYNTHETIC_MODEL`]).
    pub fn is_synthetic(&self) -> bool {
        self.model.as_deref() == Some(SYNTHETIC_MODEL)
    }
}

/// One content block of an `assistant` line. The parser keeps no text: the
/// text of a reply comes from the deltas.
#[derive(Debug, Clone, PartialEq)]
pub enum AssistantBlock {
    Text,
    Thinking,
    ToolUse {
        id: String,
        name: String,
        input: Value,
    },
    Other,
}

/// `message.usage` of an `assistant` line.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct MessageUsage {
    pub input_tokens: u64,
    pub cache_read_input_tokens: u64,
    pub cache_creation_input_tokens: u64,
}

impl MessageUsage {
    /// The size of the context of this request (`docs/drivers.md`, "Context
    /// usage after each turn").
    pub fn context_tokens(&self) -> u64 {
        self.input_tokens
            .saturating_add(self.cache_read_input_tokens)
            .saturating_add(self.cache_creation_input_tokens)
    }
}

/// A `user` line: a tool result, a replay of a user message, or a message
/// that the CLI made.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct User {
    /// `isSynthetic`: for example the summary of a compaction. Never text and
    /// never an event.
    pub is_synthetic: bool,
    /// `isReplay`: a copy of a user message or of a local command output.
    pub is_replay: bool,
    pub parent_tool_use_id: Option<String>,
    pub content: Vec<UserBlock>,
}

/// One content block of a `user` line. The parser keeps no user text.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum UserBlock {
    ToolResult {
        tool_use_id: String,
        is_error: bool,
        content: ToolResultContent,
    },
    /// A text block, or the plain string content of the message.
    Text,
    Other,
}

/// `content` of a `tool_result` block.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ToolResultContent {
    /// No `content`, or `null`.
    Empty,
    /// A string, for example the text of a refused call.
    Text(String),
    /// A list of blocks, for example the result of an MCP tool.
    Blocks(Vec<ResultBlock>),
}

/// One block of a `tool_result` list.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ResultBlock {
    Text(String),
    /// The result of `ToolSearch`: the name of the loaded tool.
    ToolReference(String),
    /// Each other block type, for example an image. The name is a short plain
    /// name, or `<other>`.
    Other(String),
}

/// A `result` line: the end of a turn, or the reply to a slash command.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TurnResult {
    pub subtype: Option<String>,
    pub is_error: bool,
    pub terminal_reason: Option<String>,
    pub num_turns: Option<u64>,
    /// The line has a `local_command` key.
    pub local_command: bool,
    /// `result`: the final text, or the error text of a failed turn.
    pub result: Option<String>,
    pub usage: Option<ResultUsage>,
    /// The `uuid` of each user message that the turn took.
    pub user_message_uuids: Option<Vec<String>>,
    pub session_id: Option<String>,
}

impl TurnResult {
    /// The reply to a slash command: `num_turns: 0` and a `local_command` key.
    /// It is not a turn (PRD 6.1).
    pub fn is_local_command(&self) -> bool {
        self.local_command && self.num_turns == Some(0)
    }
}

/// `usage` of a `result` line: the spend of the turn.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ResultUsage {
    pub input_tokens: u64,
    pub output_tokens: u64,
    pub cache_read_input_tokens: u64,
    pub cache_creation_input_tokens: u64,
}

impl ResultUsage {
    /// Each input token of the turn, also the tokens read from and written to
    /// the cache.
    pub fn all_input_tokens(&self) -> u64 {
        self.input_tokens
            .saturating_add(self.cache_read_input_tokens)
            .saturating_add(self.cache_creation_input_tokens)
    }
}

/// The reply to a control request of the driver.
///
/// `Debug` does not print the payload: the replies to `initialize` and
/// `mcp_status` hold the e-mail address and the member token
/// (`docs/drivers.md`, "Never log").
#[derive(Clone, PartialEq)]
pub struct ControlResponse {
    pub request_id: String,
    pub outcome: Result<Value, ControlFailure>,
}

impl fmt::Debug for ControlResponse {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let outcome = match &self.outcome {
            Ok(_) => "success".to_owned(),
            Err(failure) => format!("{failure:?}"),
        };
        f.debug_struct("ControlResponse")
            .field("request_id", &self.request_id)
            .field("outcome", &outcome)
            .finish()
    }
}

/// A control reply with `subtype: "error"`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ControlFailure {
    pub message: String,
    pub code: Option<String>,
}

/// A control request from the CLI, for example `can_use_tool` (M3).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ControlRequest {
    pub request_id: String,
    /// A short plain name, or `<other>`.
    pub subtype: String,
}

/// A `command_lifecycle` line: the state of a user message that has a `uuid`
/// (`msg_lifecycle_v1`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CommandLifecycle {
    pub command_uuid: String,
    pub state: LifecycleState,
}

/// `state` of a `command_lifecycle` line.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LifecycleState {
    Queued,
    Started,
    Completed,
    Cancelled,
    Other,
}

/// The control requests that the driver sends on stdin.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ControlBody {
    /// The reply has `account` and `models`.
    Initialize,
    /// The reply has the state of each MCP server.
    McpStatus,
    /// Stops the running turn. `cancel_queued` also cancels each user message
    /// that waits (PRD 6.1).
    Interrupt { cancel_queued: bool },
}

/// One user message line for stdin, with no line end. The input ID is the
/// `uuid` of the message, so `command_lifecycle` and `user_message_uuids` name
/// the input (PRD 6.2, row "Prompt").
pub fn user_message(input_id: &InputId, text: &str) -> String {
    format!(
        r#"{{"type":"user","message":{{"role":"user","content":{}}},"uuid":{}}}"#,
        json_string(text),
        json_string(input_id.as_str()),
    )
}

/// One control request line for stdin, with no line end (`docs/drivers.md`,
/// "Control requests on stdin").
pub fn control_request(request_id: &str, body: ControlBody) -> String {
    let request = match body {
        ControlBody::Initialize => r#"{"subtype":"initialize"}"#,
        ControlBody::McpStatus => r#"{"subtype":"mcp_status"}"#,
        ControlBody::Interrupt {
            cancel_queued: true,
        } => r#"{"subtype":"interrupt","cancel_queued":true}"#,
        ControlBody::Interrupt {
            cancel_queued: false,
        } => r#"{"subtype":"interrupt"}"#,
    };
    format!(
        r#"{{"type":"control_request","request_id":{},"request":{request}}}"#,
        json_string(request_id),
    )
}

/// A JSON string literal. `Value::to_string` cannot fail.
fn json_string(text: &str) -> String {
    Value::from(text).to_string()
}

/// Reads one stdout line of the CLI. See the module documentation for the
/// rules.
pub fn parse_line(line: &str) -> Result<Inbound, ProtocolError> {
    if line.len() > MAX_LINE_BYTES {
        return Err(ProtocolError::TooLong {
            bytes: line.len(),
            limit: MAX_LINE_BYTES,
        });
    }
    // serde_json has a recursion limit, so a deep line is an error, not a
    // stack overflow.
    let value: Value = serde_json::from_str(line).map_err(|_| ProtocolError::NotJson)?;
    let Value::Object(map) = value else {
        return Err(ProtocolError::NotObject);
    };
    let Some(kind) = map.get("type").and_then(Value::as_str) else {
        return Ok(Inbound::Unknown { kind: None });
    };
    match kind {
        "system" => parse_system(&map).map(Inbound::System),
        "stream_event" => parse_stream_event(&map).map(Inbound::StreamEvent),
        "assistant" => parse_assistant(&map).map(Inbound::Assistant),
        "user" => parse_user(&map).map(Inbound::User),
        "result" => parse_result(&map).map(Inbound::Result),
        "control_response" => parse_control_response(map).map(Inbound::ControlResponse),
        "control_request" => parse_control_request(&map).map(Inbound::ControlRequest),
        "rate_limit_event" => Ok(Inbound::RateLimitEvent),
        "command_lifecycle" => parse_command_lifecycle(&map).map(Inbound::CommandLifecycle),
        other => Ok(Inbound::Unknown {
            kind: Some(plain_name(other)),
        }),
    }
}

/// Returns `name` when it is a short plain name, else `<other>`. Use it for
/// each name from the CLI that can go into a log line or an error text.
pub fn plain_name(name: &str) -> String {
    let plain = !name.is_empty()
        && name.len() <= 64
        && name
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '_' | '-' | '.'));
    if plain {
        name.to_owned()
    } else {
        "<other>".to_owned()
    }
}

/// Typed access to the fields of one JSON object. Each error names the object
/// and the field, never a value.
#[derive(Clone, Copy)]
pub(crate) struct Fields<'a> {
    map: &'a Map<String, Value>,
    what: &'static str,
}

impl<'a> Fields<'a> {
    pub(crate) fn new(map: &'a Map<String, Value>, what: &'static str) -> Self {
        Self { map, what }
    }

    /// Reads `value` as an object.
    pub(crate) fn of(
        value: &'a Value,
        what: &'static str,
        field: &'static str,
    ) -> Result<Self, ProtocolError> {
        match value {
            Value::Object(map) => Ok(Self { map, what }),
            _ => Err(ProtocolError::Shape { what, field }),
        }
    }

    fn error(&self, field: &'static str) -> ProtocolError {
        ProtocolError::Shape {
            what: self.what,
            field,
        }
    }

    /// A field that is absent or `null` is `None`.
    pub(crate) fn get(&self, field: &str) -> Option<&'a Value> {
        self.map.get(field).filter(|value| !value.is_null())
    }

    pub(crate) fn has(&self, field: &str) -> bool {
        self.get(field).is_some()
    }

    pub(crate) fn str(&self, field: &'static str) -> Result<&'a str, ProtocolError> {
        self.opt_str(field)?.ok_or_else(|| self.error(field))
    }

    pub(crate) fn opt_str(&self, field: &'static str) -> Result<Option<&'a str>, ProtocolError> {
        match self.get(field) {
            None => Ok(None),
            Some(Value::String(text)) => Ok(Some(text)),
            Some(_) => Err(self.error(field)),
        }
    }

    pub(crate) fn bool(&self, field: &'static str) -> Result<bool, ProtocolError> {
        self.opt_bool(field)?.ok_or_else(|| self.error(field))
    }

    pub(crate) fn opt_bool(&self, field: &'static str) -> Result<Option<bool>, ProtocolError> {
        match self.get(field) {
            None => Ok(None),
            Some(Value::Bool(flag)) => Ok(Some(*flag)),
            Some(_) => Err(self.error(field)),
        }
    }

    pub(crate) fn u64(&self, field: &'static str) -> Result<u64, ProtocolError> {
        self.opt_u64(field)?.ok_or_else(|| self.error(field))
    }

    pub(crate) fn opt_u64(&self, field: &'static str) -> Result<Option<u64>, ProtocolError> {
        match self.get(field) {
            None => Ok(None),
            Some(value) => value.as_u64().map(Some).ok_or_else(|| self.error(field)),
        }
    }

    pub(crate) fn obj(&self, field: &'static str) -> Result<Fields<'a>, ProtocolError> {
        self.opt_obj(field)?.ok_or_else(|| self.error(field))
    }

    pub(crate) fn opt_obj(&self, field: &'static str) -> Result<Option<Fields<'a>>, ProtocolError> {
        match self.get(field) {
            None => Ok(None),
            Some(value) => Fields::of(value, self.what, field).map(Some),
        }
    }

    pub(crate) fn arr(&self, field: &'static str) -> Result<&'a [Value], ProtocolError> {
        self.opt_arr(field)?.ok_or_else(|| self.error(field))
    }

    pub(crate) fn opt_arr(
        &self,
        field: &'static str,
    ) -> Result<Option<&'a [Value]>, ProtocolError> {
        match self.get(field) {
            None => Ok(None),
            Some(Value::Array(items)) => Ok(Some(items)),
            Some(_) => Err(self.error(field)),
        }
    }

    /// A list of strings. Each item must be a string.
    pub(crate) fn opt_str_list(
        &self,
        field: &'static str,
    ) -> Result<Option<Vec<String>>, ProtocolError> {
        let Some(items) = self.opt_arr(field)? else {
            return Ok(None);
        };
        items
            .iter()
            .map(|item| {
                item.as_str()
                    .map(str::to_owned)
                    .ok_or_else(|| self.error(field))
            })
            .collect::<Result<Vec<_>, _>>()
            .map(Some)
    }
}

const SYSTEM: &str = "a `system` line";
const STREAM_EVENT: &str = "a `stream_event` line";
const ASSISTANT: &str = "an `assistant` line";
const USER: &str = "a `user` line";
const CONTROL_RESPONSE: &str = "a `control_response` line";
const CONTROL_REQUEST: &str = "a `control_request` line";
const COMMAND_LIFECYCLE: &str = "a `command_lifecycle` line";

fn parse_system(map: &Map<String, Value>) -> Result<System, ProtocolError> {
    let line = Fields::new(map, SYSTEM);
    match line.str("subtype")? {
        "init" => {
            let mut mcp_servers = Vec::new();
            for item in line.opt_arr("mcp_servers")?.unwrap_or_default() {
                let server = Fields::of(item, SYSTEM, "mcp_servers")?;
                mcp_servers.push(McpServer {
                    name: server.str("name")?.to_owned(),
                    status: server.str("status")?.to_owned(),
                });
            }
            Ok(System::Init(SystemInit {
                session_id: line.str("session_id")?.to_owned(),
                api_key_source: line.opt_str("apiKeySource")?.map(str::to_owned),
                served_by_anthropic: line.opt_bool("served_by_anthropic")?,
                mcp_servers,
            }))
        }
        "status" => Ok(System::Status {
            status: line.opt_str("status")?.map(str::to_owned),
            compact_result: line.opt_str("compact_result")?.map(str::to_owned),
        }),
        "compact_boundary" => {
            let metadata = line.obj("compact_metadata")?;
            let trigger = match metadata.str("trigger")? {
                "manual" => CompactTrigger::Manual,
                "auto" => CompactTrigger::Auto,
                _ => {
                    return Err(ProtocolError::Shape {
                        what: SYSTEM,
                        field: "compact_metadata.trigger",
                    });
                }
            };
            Ok(System::CompactBoundary {
                trigger,
                pre_tokens: metadata.opt_u64("pre_tokens")?,
            })
        }
        other => Ok(System::Other {
            subtype: plain_name(other),
        }),
    }
}

fn parse_stream_event(map: &Map<String, Value>) -> Result<StreamEvent, ProtocolError> {
    let line = Fields::new(map, STREAM_EVENT);
    let event = line.obj("event")?;
    let stream = match event.str("type")? {
        "content_block_delta" => {
            let delta = event.obj("delta")?;
            match delta.str("type")? {
                "text_delta" => Stream::TextDelta {
                    text: delta.str("text")?.to_owned(),
                },
                _ => Stream::Other,
            }
        }
        _ => Stream::Other,
    };
    Ok(StreamEvent {
        parent_tool_use_id: line.opt_str("parent_tool_use_id")?.map(str::to_owned),
        event: stream,
    })
}

fn parse_assistant(map: &Map<String, Value>) -> Result<Assistant, ProtocolError> {
    let line = Fields::new(map, ASSISTANT);
    let message = line.obj("message")?;
    let mut content = Vec::new();
    for item in message.arr("content")? {
        let block = Fields::of(item, ASSISTANT, "message.content")?;
        content.push(match block.str("type")? {
            "text" => AssistantBlock::Text,
            "thinking" | "redacted_thinking" => AssistantBlock::Thinking,
            "tool_use" => AssistantBlock::ToolUse {
                id: block.str("id")?.to_owned(),
                name: block.str("name")?.to_owned(),
                // `null` input is a valid value of a tool call, but absent
                // input is not.
                input: block
                    .map
                    .get("input")
                    .cloned()
                    .ok_or(ProtocolError::Shape {
                        what: ASSISTANT,
                        field: "message.content.input",
                    })?,
            },
            _ => AssistantBlock::Other,
        });
    }
    let usage = match message.opt_obj("usage")? {
        None => None,
        Some(usage) => Some(MessageUsage {
            input_tokens: usage.u64("input_tokens")?,
            cache_read_input_tokens: usage.opt_u64("cache_read_input_tokens")?.unwrap_or(0),
            cache_creation_input_tokens: usage.opt_u64("cache_creation_input_tokens")?.unwrap_or(0),
        }),
    };
    Ok(Assistant {
        message_id: message.str("id")?.to_owned(),
        model: message.opt_str("model")?.map(str::to_owned),
        parent_tool_use_id: line.opt_str("parent_tool_use_id")?.map(str::to_owned),
        content,
        usage,
    })
}

fn parse_user(map: &Map<String, Value>) -> Result<User, ProtocolError> {
    let line = Fields::new(map, USER);
    let message = line.obj("message")?;
    let content = match message.get("content") {
        Some(Value::String(_)) => vec![UserBlock::Text],
        Some(Value::Array(items)) => {
            let mut blocks = Vec::with_capacity(items.len());
            for item in items {
                blocks.push(parse_user_block(Fields::of(
                    item,
                    USER,
                    "message.content",
                )?)?);
            }
            blocks
        }
        _ => {
            return Err(ProtocolError::Shape {
                what: USER,
                field: "message.content",
            });
        }
    };
    Ok(User {
        is_synthetic: line.opt_bool("isSynthetic")?.unwrap_or(false),
        is_replay: line.opt_bool("isReplay")?.unwrap_or(false),
        parent_tool_use_id: line.opt_str("parent_tool_use_id")?.map(str::to_owned),
        content,
    })
}

fn parse_user_block(block: Fields<'_>) -> Result<UserBlock, ProtocolError> {
    match block.str("type")? {
        "tool_result" => {
            let content = match block.get("content") {
                None => ToolResultContent::Empty,
                Some(Value::String(text)) => ToolResultContent::Text(text.clone()),
                Some(Value::Array(items)) => {
                    let mut blocks = Vec::with_capacity(items.len());
                    for item in items {
                        let part = Fields::of(item, USER, "tool_result.content")?;
                        blocks.push(match part.str("type")? {
                            "text" => ResultBlock::Text(part.str("text")?.to_owned()),
                            "tool_reference" => {
                                ResultBlock::ToolReference(part.str("tool_name")?.to_owned())
                            }
                            other => ResultBlock::Other(plain_name(other)),
                        });
                    }
                    ToolResultContent::Blocks(blocks)
                }
                Some(_) => {
                    return Err(ProtocolError::Shape {
                        what: USER,
                        field: "tool_result.content",
                    });
                }
            };
            Ok(UserBlock::ToolResult {
                tool_use_id: block.str("tool_use_id")?.to_owned(),
                is_error: block.opt_bool("is_error")?.unwrap_or(false),
                content,
            })
        }
        "text" => Ok(UserBlock::Text),
        _ => Ok(UserBlock::Other),
    }
}

fn parse_result(map: &Map<String, Value>) -> Result<TurnResult, ProtocolError> {
    let line = Fields::new(map, RESULT_LINE);
    let usage = match line.opt_obj("usage")? {
        None => None,
        Some(usage) => Some(ResultUsage {
            input_tokens: usage.u64("input_tokens")?,
            output_tokens: usage.u64("output_tokens")?,
            cache_read_input_tokens: usage.opt_u64("cache_read_input_tokens")?.unwrap_or(0),
            cache_creation_input_tokens: usage.opt_u64("cache_creation_input_tokens")?.unwrap_or(0),
        }),
    };
    Ok(TurnResult {
        subtype: line.opt_str("subtype")?.map(str::to_owned),
        is_error: line.bool("is_error")?,
        terminal_reason: line.opt_str("terminal_reason")?.map(str::to_owned),
        num_turns: line.opt_u64("num_turns")?,
        local_command: line.has("local_command"),
        result: line.opt_str("result")?.map(str::to_owned),
        usage,
        user_message_uuids: line.opt_str_list("user_message_uuids")?,
        session_id: line.opt_str("session_id")?.map(str::to_owned),
    })
}

fn parse_control_response(mut map: Map<String, Value>) -> Result<ControlResponse, ProtocolError> {
    let error = |field| ProtocolError::Shape {
        what: CONTROL_RESPONSE,
        field,
    };
    let Some(Value::Object(mut response)) = map.remove("response") else {
        return Err(error("response"));
    };
    let fields = Fields::new(&response, CONTROL_RESPONSE);
    let request_id = fields.str("request_id")?.to_owned();
    let outcome = match fields.str("subtype")? {
        "success" => Ok(response.remove("response").unwrap_or(Value::Null)),
        "error" => Err(ControlFailure {
            message: fields.opt_str("error")?.unwrap_or_default().to_owned(),
            code: fields.opt_str("error_code")?.map(str::to_owned),
        }),
        _ => return Err(error("response.subtype")),
    };
    Ok(ControlResponse {
        request_id,
        outcome,
    })
}

fn parse_control_request(map: &Map<String, Value>) -> Result<ControlRequest, ProtocolError> {
    let line = Fields::new(map, CONTROL_REQUEST);
    Ok(ControlRequest {
        request_id: line.str("request_id")?.to_owned(),
        subtype: plain_name(line.obj("request")?.str("subtype")?),
    })
}

fn parse_command_lifecycle(map: &Map<String, Value>) -> Result<CommandLifecycle, ProtocolError> {
    let line = Fields::new(map, COMMAND_LIFECYCLE);
    let state = match line.str("state")? {
        "queued" => LifecycleState::Queued,
        "started" => LifecycleState::Started,
        "completed" => LifecycleState::Completed,
        "cancelled" => LifecycleState::Cancelled,
        _ => LifecycleState::Other,
    };
    Ok(CommandLifecycle {
        command_uuid: line.str("command_uuid")?.to_owned(),
        state,
    })
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    fn parse(value: Value) -> Result<Inbound, ProtocolError> {
        parse_line(&value.to_string())
    }

    #[test]
    fn user_message_is_the_line_of_drivers_md() {
        let line = user_message(&InputId::from("in-1"), "Reply with the word ok.");
        assert_eq!(
            line,
            r#"{"type":"user","message":{"role":"user","content":"Reply with the word ok."},"uuid":"in-1"}"#
        );
    }

    #[test]
    fn user_message_escapes_the_text_and_holds_no_line_end() {
        let text = "line 1\nline 2 \"quoted\" \\ \u{7} \u{2028} end";
        let line = user_message(&InputId::from("in-1"), text);
        assert!(!line.contains('\n'), "{line}");
        let value: Value = serde_json::from_str(&line).unwrap();
        assert_eq!(value["message"]["content"], text);
        assert_eq!(value["uuid"], "in-1");
    }

    #[test]
    fn control_requests_are_the_lines_of_drivers_md() {
        assert_eq!(
            control_request("1", ControlBody::Initialize),
            r#"{"type":"control_request","request_id":"1","request":{"subtype":"initialize"}}"#
        );
        assert_eq!(
            control_request("mcp-0", ControlBody::McpStatus),
            r#"{"type":"control_request","request_id":"mcp-0","request":{"subtype":"mcp_status"}}"#
        );
        assert_eq!(
            control_request(
                "spike5-1",
                ControlBody::Interrupt {
                    cancel_queued: true
                }
            ),
            r#"{"type":"control_request","request_id":"spike5-1","request":{"subtype":"interrupt","cancel_queued":true}}"#
        );
        assert_eq!(
            control_request(
                "spike5-1",
                ControlBody::Interrupt {
                    cancel_queued: false
                }
            ),
            r#"{"type":"control_request","request_id":"spike5-1","request":{"subtype":"interrupt"}}"#
        );
    }

    #[test]
    fn a_line_that_is_not_a_json_object_is_an_error_with_no_content() {
        assert_eq!(parse_line("not json SECRET"), Err(ProtocolError::NotJson));
        assert_eq!(parse_line(""), Err(ProtocolError::NotJson));
        assert_eq!(
            parse_line(r#"{"type":"result""#),
            Err(ProtocolError::NotJson)
        );
        assert_eq!(parse_line("[1,2]"), Err(ProtocolError::NotObject));
        assert_eq!(parse_line("\"text\""), Err(ProtocolError::NotObject));
        let deep = "[".repeat(10_000);
        assert_eq!(parse_line(&deep), Err(ProtocolError::NotJson));
        for error in [ProtocolError::NotJson, ProtocolError::NotObject] {
            assert!(!error.to_string().contains("SECRET"));
        }
    }

    #[test]
    fn an_unknown_type_is_unknown_with_a_plain_name_only() {
        assert_eq!(
            parse(json!({"type": "hook_event", "body": "x"})).unwrap(),
            Inbound::Unknown {
                kind: Some("hook_event".into())
            }
        );
        assert_eq!(
            parse(json!({"type": "a name with SECRET spaces"})).unwrap(),
            Inbound::Unknown {
                kind: Some("<other>".into())
            }
        );
        assert_eq!(
            parse(json!({"no_type": 1})).unwrap(),
            Inbound::Unknown { kind: None }
        );
        assert_eq!(
            parse(json!({"type": 7})).unwrap(),
            Inbound::Unknown { kind: None }
        );
    }

    #[test]
    fn a_known_type_with_a_bad_field_is_a_shape_error_that_names_the_field() {
        let cases = [
            (json!({"type": "result", "subtype": "success"}), "is_error"),
            (json!({"type": "result", "is_error": "SECRET"}), "is_error"),
            (
                json!({"type": "stream_event", "event": {"type": "content_block_delta", "delta": {"type": "text_delta"}}}),
                "text",
            ),
            (
                json!({"type": "assistant", "message": {"content": []}}),
                "id",
            ),
            (
                json!({"type": "assistant", "message": {"id": "m", "content": [{"type": "tool_use", "id": "t", "name": "n"}]}}),
                "message.content.input",
            ),
            (json!({"type": "user", "message": {}}), "message.content"),
            (
                json!({"type": "system", "subtype": "compact_boundary", "compact_metadata": {"trigger": "SECRET"}}),
                "compact_metadata.trigger",
            ),
            (json!({"type": "system"}), "subtype"),
            (
                json!({"type": "control_response", "response": {"subtype": "maybe", "request_id": "1"}}),
                "response.subtype",
            ),
        ];
        for (value, field) in cases {
            let error = parse(value.clone()).unwrap_err();
            let ProtocolError::Shape { field: got, .. } = error else {
                panic!("{value}: {error:?}");
            };
            assert_eq!(got, field, "{value}");
            assert!(!error.to_string().contains("SECRET"), "{error}");
        }
    }

    #[test]
    fn a_too_long_line_is_refused_before_parsing() {
        let line = " ".repeat(MAX_LINE_BYTES + 1);
        assert_eq!(
            parse_line(&line),
            Err(ProtocolError::TooLong {
                bytes: MAX_LINE_BYTES + 1,
                limit: MAX_LINE_BYTES
            })
        );
    }

    #[test]
    fn the_three_forms_of_tool_result_content_parse() {
        let line = |content: Value| {
            json!({"type": "user", "message": {"role": "user", "content": [
                {"type": "tool_result", "tool_use_id": "t1", "content": content}
            ]}})
        };
        let content = |inbound: Inbound| match inbound {
            Inbound::User(User { content, .. }) => content,
            other => panic!("{other:?}"),
        };
        assert_eq!(
            content(parse(line(json!("refused"))).unwrap()),
            vec![UserBlock::ToolResult {
                tool_use_id: "t1".into(),
                is_error: false,
                content: ToolResultContent::Text("refused".into())
            }]
        );
        assert_eq!(
            content(
                parse(line(
                    json!([{"type": "text", "text": "a"}, {"type": "image"}])
                ))
                .unwrap()
            ),
            vec![UserBlock::ToolResult {
                tool_use_id: "t1".into(),
                is_error: false,
                content: ToolResultContent::Blocks(vec![
                    ResultBlock::Text("a".into()),
                    ResultBlock::Other("image".into())
                ])
            }]
        );
        assert_eq!(
            content(
                parse(line(
                    json!([{"type": "tool_reference", "tool_name": "mcp__room__send"}])
                ))
                .unwrap()
            ),
            vec![UserBlock::ToolResult {
                tool_use_id: "t1".into(),
                is_error: false,
                content: ToolResultContent::Blocks(vec![ResultBlock::ToolReference(
                    "mcp__room__send".into()
                )])
            }]
        );
        assert!(parse(line(json!(7))).is_err());
    }

    #[test]
    fn the_debug_output_of_a_control_response_holds_no_payload() {
        let line = json!({"type": "control_response", "response": {"subtype": "success",
            "request_id": "r1", "response": {"account": {"email": "SECRET"}}}});
        let Inbound::ControlResponse(reply) = parse(line).unwrap() else {
            panic!("not a control response");
        };
        assert_eq!(reply.request_id, "r1");
        assert_eq!(
            reply.outcome.as_ref().unwrap()["account"]["email"],
            "SECRET"
        );
        let text = format!("{reply:?} {:?}", Inbound::ControlResponse(reply.clone()));
        assert!(!text.contains("SECRET"), "{text}");
    }

    #[test]
    fn plain_name_keeps_only_short_plain_names() {
        assert_eq!(plain_name("ANTHROPIC_API_KEY"), "ANTHROPIC_API_KEY");
        assert_eq!(plain_name("claude.ai"), "claude.ai");
        assert_eq!(plain_name(""), "<other>");
        assert_eq!(plain_name("a b"), "<other>");
        assert_eq!(plain_name(&"a".repeat(65)), "<other>");
        assert_eq!(plain_name("x@y.z"), "<other>");
    }
}
