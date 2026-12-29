//! The types of the stream-json protocol of Claude Code, and the builders of
//! the lines that the driver writes to stdin (PRD 6.2, column Claude Code;
//! `docs/drivers.md`, "Summary for the drivers").
//!
//! [`parse_line`] reads one stdout line of
//! `claude -p --input-format stream-json --output-format stream-json --verbose
//! --include-partial-messages`. It keeps only the fields that the driver uses.
//! It is strict about these fields and ignores all other fields:
//!
//! - A JSON object with an unknown `type` is not an error. The CLI can add
//!   event types. The parser ignores such a line ([`Inbound::Unknown`]).
//! - A line that is not a JSON object ([`ProtocolError::NotJson`],
//!   [`ProtocolError::NotObject`]), is too long, or holds too many values is
//!   refused as a whole. The parser gives it to the driver as
//!   `Parsed::Lost`: its type is not known, so it can be the `result` of the
//!   turn (#140).
//! - The lists of MCP servers of `system/init` and of the `mcp_status` reply
//!   have one strict rule, [`read_mcp_servers`]: one entry that cannot be
//!   read makes the whole list unreadable, and each check fails closed.
//! - A line of a known `type` with a missing or wrong field that the driver
//!   needs is a [`ProtocolError::Shape`]. Such fields are the fields that
//!   judge or filter a line (for example `is_error`, `terminal_reason`,
//!   `model`, `isSynthetic`, `parent_tool_use_id`). The parser never guesses
//!   their value.
//! - Each other field degrades alone: a wrong `usage` is absent, and a
//!   content block that cannot be read is left out, but the other blocks of
//!   the line stay. [`read_line`] lists each such field.
//! - The parse keeps only the keys that a reader uses, also in the payload of
//!   a control reply. serde skips each other key and allocates nothing for
//!   it. An ID, a type or a name longer than 256 bytes is refused, not cut. A
//!   text that the parser only cuts keeps its first [`MAX_KEPT_TEXT_BYTES`].
//!   The tool inputs of a line share the budget [`MAX_KEPT_VALUE_BYTES`], and
//!   a cut gives the problem [`ProtocolError::Cut`].
//! - The lines for stdin hold no character that a line reader can take as a
//!   line end.
//!
//! No error and no log line holds the content of a line. The CLI output can
//! hold a member token, an e-mail address or a message body
//! (`docs/drivers.md`, "Never log").

use std::borrow::Cow;
use std::cell::Cell;
use std::fmt;

use serde::de;
use serde_json::{Map, Value};

pub(crate) use crate::bus_mcp::tokens::redact_token_paths;

use crate::model::{Effort, InputId};

/// The longest stdout line that [`parse_line`] reads. A longer line is
/// [`ProtocolError::TooLong`]. The reader of the process must also stop
/// buffering a line at this size.
pub const MAX_LINE_BYTES: usize = 32 * 1024 * 1024;

/// The longest error text that the driver keeps from the CLI, in bytes.
pub const MAX_ERROR_BYTES: usize = 1024;

/// The most JSON values that [`parse_line`] keeps from one line, outside the
/// tool inputs (these have the budget [`MAX_KEPT_VALUE_BYTES`]). A line with
/// more is [`ProtocolError::TooManyValues`]. The parse keeps only the keys
/// that a reader uses: a key that no reader uses (for example
/// `tool_use_result`, which holds the diff of a file edit, or `commands` and
/// `agents` of the `initialize` reply) costs no memory and counts no value. A
/// recorded line keeps at most a few dozen values.
///
/// The memory of one line is measured by `tests/claude_line_memory.rs` (a
/// counting allocator, 31 hostile shapes, each with its own bound near its
/// measured value). The doc of
/// [`StreamParser::on_line`](super::parser::StreamParser::on_line) gives the
/// numbers. In short: each string that the parse reads can take up to 3 times
/// its length while the parse runs, when it has an escape, so one line can
/// take up to 3 times the line (96 MiB above a line of 32 MiB). A shape with
/// no long string takes at most about 2.6 MiB. A control payload keeps up to
/// 8 KiB of `error` for each `mcpServers` entry.
pub const MAX_LINE_VALUES: usize = 8192;

/// The longest part of a text that the parse keeps when the parser only cuts
/// the text: the `result` text, a control error text and an MCP server error
/// text. It is longer than [`MAX_ERROR_BYTES`], so each cut still shows its
/// mark.
pub const MAX_KEPT_TEXT_BYTES: usize = 8192;

/// #459, issue 5 (`docs/design-agent-view.md`, section 12): the longest part
/// of the text of each `text` block of an `assistant` line (the parser reads
/// it only for a subagent). It is longer than `MAX_SUBAGENT_TEXT_BYTES`, so
/// each cut still shows its mark.
pub const MAX_KEPT_LONG_TEXT_BYTES: usize = 32 * 1024;

/// #490: the longest part of each tool result text that the parse keeps. It
/// is longer than `MAX_TOOL_RESULT_BYTES`: the redaction makes a text
/// shorter. The parse also keeps the count of the bytes that it leaves out
/// ([`CutText::missing`]), so the mark of the cut tells the true size.
pub const MAX_KEPT_RESULT_BYTES: usize = 288 * 1024;

/// The bytes that the tool inputs of one line can take together, counted as
/// the parsed value holds them in memory: 32 bytes for each value (also each
/// number, `true`, `false` and `null`), the bytes of each string, 640 bytes
/// for each object, and for each object entry the bytes of its key and
/// 96 bytes. A list keeps no spare room. A key that does not fit is not read
/// into memory. The parse cuts the input where the budget ends, and puts
/// [`TOOL_INPUT_CUT_MARK`] there: at the end of a cut string, as the last
/// item of a cut list, and as a key with the value `true` in a cut object.
/// The line then gives the problem [`ProtocolError::Cut`]. A control payload
/// is not in this budget: it has its own schema of the keys that a reader
/// uses.
pub const MAX_KEPT_VALUE_BYTES: usize = 1024 * 1024;

/// The mark of a cut in a tool input.
pub const TOOL_INPUT_CUT_MARK: &str = "…[cut: larger than the limit of the driver]";

/// The most problems that [`read_line`] keeps for one line. It counts the
/// others ([`read_line_counted`]).
pub const MAX_PROBLEMS_PER_LINE: usize = 8;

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
    /// The parse would keep more than [`MAX_LINE_VALUES`] values of the line.
    /// Added by #109: do not match `ProtocolError` with no `_` arm.
    #[error("the line has more than {limit} JSON values that the driver reads")]
    TooManyValues { limit: usize },
    /// The tool inputs of the line are larger than [`MAX_KEPT_VALUE_BYTES`]:
    /// the parse kept a cut part, marked with [`TOOL_INPUT_CUT_MARK`]. The
    /// other fields of the line are read. Added by #109.
    #[error("a tool input is larger than the limit of {limit} bytes; the driver keeps a cut part")]
    Cut { limit: usize },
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
    /// `rate_limit_event`: the state of the rate limit of the account (#217).
    RateLimitEvent(RateLimitInfo),
    CommandLifecycle(CommandLifecycle),
    /// `control_cancel_request`: the CLI ends a control request of its own
    /// with no answer, for example a `can_use_tool` request at an interrupt
    /// (`docs/drivers.md`, "M3 live checks (#271)", C4).
    ControlCancelRequest {
        request_id: String,
    },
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
    /// The MCP servers and their state. `None`: the list is absent, or one
    /// of its entries cannot be read ([`read_mcp_servers`]). Each check then
    /// fails closed (#140).
    pub mcp_servers: Option<Vec<McpServer>>,
    /// `capabilities` lists [`MSG_LIFECYCLE_CAPABILITY`]: a user message with
    /// a `uuid` gets `command_lifecycle` lines (`docs/drivers.md`,
    /// "`capabilities`"). An absent or unreadable list is `false`.
    pub msg_lifecycle: bool,
    /// The `uuid` of each user message that the turn of this init takes
    /// (#204 P3-1). The init of a turn that the CLI started by itself has
    /// none. An absent or unreadable list is empty.
    pub user_message_uuids: Vec<String>,
}

/// `rate_limit_info` of a `rate_limit_event` line (#217; `docs/drivers.md`,
/// "`rate_limit_event`"). The parse keeps no other field: the line holds no
/// plan value, but its other fields are not needed.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RateLimitInfo {
    /// `allowed`, `allowed_warning` or `rejected` (vendor documentation).
    /// `None`: absent or unreadable. Then the line tells nothing.
    pub status: Option<String>,
    /// `resetsAt`: the reset time in unix seconds.
    pub resets_at: Option<u64>,
    /// `errorCode`, for example `credits_required`: a refusal that a wait
    /// does not end (vendor documentation). `None` when absent or
    /// unreadable.
    pub error_code: Option<String>,
}

/// The capability of `system/init` that tells that a user message with a
/// `uuid` gets `command_lifecycle` lines (`queued`, `started`, `completed`).
pub const MSG_LIFECYCLE_CAPABILITY: &str = "msg_lifecycle_v1";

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
    /// Another value, or no readable value. The idle compaction of the CLI is
    /// not tested and can have its own value (`docs/drivers.md`, #6).
    Other,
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
    /// #490: `content_block_start` of a `thinking` block.
    ThinkingStart,
    /// #490: `content_block_delta` with `thinking_delta`: the thinking summary
    /// of the vendor. The text is empty with no `--thinking-display`.
    ThinkingDelta { text: String },
    /// Each other event, for example `message_start`.
    Other,
}

/// An `assistant` line. The CLI sends one for each content block, and the
/// blocks of one model reply have the same `message.id`.
#[derive(Debug, Clone, PartialEq)]
pub struct Assistant {
    /// The parser does not use it: the blocks of one reply share it.
    pub message_id: Option<String>,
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

/// One content block of an `assistant` line. The text of a reply of the
/// agent comes from the deltas: a `text` block holds its text only for a
/// subagent (#459, issue 5 (c)), at most [`MAX_KEPT_LONG_TEXT_BYTES`], and
/// an empty text for the agent.
#[derive(Debug, Clone, PartialEq)]
pub enum AssistantBlock {
    Text(String),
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

/// #490: a tool result text, or its first [`MAX_KEPT_RESULT_BYTES`].
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct CutText {
    pub text: String,
    /// The bytes of the text that the parse did not keep.
    pub missing: usize,
}

impl From<String> for CutText {
    fn from(text: String) -> Self {
        Self { text, missing: 0 }
    }
}

/// `content` of a `tool_result` block.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ToolResultContent {
    /// No `content`, or `null`.
    Empty,
    /// A string, for example the text of a refused call.
    Text(CutText),
    /// A list of blocks, for example the result of an MCP tool.
    Blocks(Vec<ResultBlock>),
}

/// One block of a `tool_result` list.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ResultBlock {
    Text(CutText),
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
    /// `api_error_status`: the HTTP status of the API error that ended the
    /// turn, for example 429 at a rate limit (#217). `None` when absent,
    /// `null` or unreadable.
    pub api_error_status: Option<u64>,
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
    /// The error text, with each bus URL path replaced by `/mcp/<token>`, and
    /// cut to [`MAX_ERROR_BYTES`].
    pub message: String,
    /// A short plain name, or `<other>`.
    pub code: Option<String>,
}

/// A control request from the CLI, for example `can_use_tool` (M3).
///
/// `Debug` does not print the tool input: it can hold a file content or a
/// command line (`docs/drivers.md`, "Never log").
#[derive(Clone, PartialEq)]
pub struct ControlRequest {
    pub request_id: String,
    /// A short plain name, or `<other>`.
    pub subtype: String,
    /// `request.tool_name` of `can_use_tool`. `None`: absent or unreadable.
    pub tool_name: Option<String>,
    /// `request.input` of `can_use_tool`: the exact input of the tool call.
    /// `None`: absent or not an object.
    pub input: Option<Value>,
    /// `request.tool_use_id`: the `id` of the `tool_use` block of the call.
    pub tool_use_id: Option<String>,
    /// The parse cut the input at the budget of the line
    /// ([`MAX_KEPT_VALUE_BYTES`]): `input` is not the exact input.
    pub input_cut: bool,
}

impl fmt::Debug for ControlRequest {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("ControlRequest")
            .field("request_id", &self.request_id)
            .field("subtype", &self.subtype)
            .field("tool_name", &self.tool_name)
            .field("input", &self.input.as_ref().map(|_| "<input>"))
            .field("tool_use_id", &self.tool_use_id)
            .field("input_cut", &self.input_cut)
            .finish()
    }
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
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ControlBody {
    /// The reply has `account` and `models`.
    Initialize,
    /// The reply has the state of each MCP server.
    McpStatus,
    /// Stops the running turn. `cancel_queued` also cancels each user message
    /// that waits (PRD 6.1).
    Interrupt { cancel_queued: bool },
    /// M3: `set_model`. The reply has `model` (`docs/drivers.md`, "Model and
    /// effort on a live session").
    SetModel { model: String },
    /// M3: `apply_flag_settings` with `effortLevel`. The reply has no
    /// payload; `get_settings` confirms the value.
    SetEffort { effort: Effort },
    /// M3: `get_settings`. The reply holds the settings files of the user:
    /// the parse keeps only `applied.model` and `applied.effort` ("Never
    /// log").
    GetSettings,
    /// M3: `set_permission_mode`. The reply has `mode` (#7).
    SetPermissionMode { mode: &'static str },
    /// M3: `get_context_usage`. The parse keeps only `totalTokens` and
    /// `maxTokens` of the reply: the setup lists stay out of memory (C6).
    GetContextUsage,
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
        ControlBody::Initialize => r#"{"subtype":"initialize"}"#.to_owned(),
        ControlBody::McpStatus => r#"{"subtype":"mcp_status"}"#.to_owned(),
        ControlBody::Interrupt {
            cancel_queued: true,
        } => r#"{"subtype":"interrupt","cancel_queued":true}"#.to_owned(),
        ControlBody::Interrupt {
            cancel_queued: false,
        } => r#"{"subtype":"interrupt"}"#.to_owned(),
        ControlBody::SetModel { model } => format!(
            r#"{{"subtype":"set_model","model":{}}}"#,
            json_string(&model)
        ),
        ControlBody::SetEffort { effort } => format!(
            r#"{{"subtype":"apply_flag_settings","settings":{{"effortLevel":{}}}}}"#,
            json_string(effort.as_str())
        ),
        ControlBody::GetSettings => r#"{"subtype":"get_settings"}"#.to_owned(),
        ControlBody::SetPermissionMode { mode } => format!(
            r#"{{"subtype":"set_permission_mode","mode":{}}}"#,
            json_string(mode)
        ),
        ControlBody::GetContextUsage => r#"{"subtype":"get_context_usage"}"#.to_owned(),
    };
    format!(
        r#"{{"type":"control_request","request_id":{},"request":{request}}}"#,
        json_string(request_id),
    )
}

/// The answer of the driver to a control request of the CLI, with no line
/// end: `{"type":"control_response","response":{"subtype":"success",
/// "request_id":<id>,"response":<payload>}}` (`docs/drivers.md`, "The
/// answer"; the stdin lines of the M3 live checks, #271).
pub fn control_success(request_id: &str, payload: &Value) -> String {
    format!(
        r#"{{"type":"control_response","response":{{"subtype":"success","request_id":{},"response":{}}}}}"#,
        json_string(request_id),
        json_text(payload),
    )
}

/// The JSON text of a value, with the same escapes as [`json_string`]: a
/// control character or a line separator can only be in a string of the
/// text, so a `\uXXXX` escape there gives the same value.
pub fn json_text(value: &Value) -> String {
    let text = value.to_string();
    if !text.chars().any(needs_escape) {
        return text;
    }
    let mut out = String::with_capacity(text.len() + 16);
    for c in text.chars() {
        if needs_escape(c) {
            out.push_str(&format!("\\u{:04x}", u32::from(c)));
        } else {
            out.push(c);
        }
    }
    out
}

/// A JSON string literal that holds no control character and no character
/// that a line reader can take as a line end. serde_json escapes each control
/// character below U+0020, with `\n` and `\r`. It writes U+007F, U+0085 (next
/// line) and the other C1 control characters, U+2028 (line separator) and
/// U+2029 (paragraph separator) as they are, and some line readers split a
/// line at U+0085, U+2028 and U+2029. This function writes them as `\uXXXX`:
/// the JSON value is the same. `Value::to_string` cannot fail.
fn json_string(text: &str) -> String {
    let literal = Value::from(text).to_string();
    if !literal.chars().any(needs_escape) {
        return literal;
    }
    let mut out = String::with_capacity(literal.len() + 16);
    for c in literal.chars() {
        if needs_escape(c) {
            out.push_str(&format!("\\u{:04x}", u32::from(c)));
        } else {
            out.push(c);
        }
    }
    out
}

/// A character that serde_json writes as it is, and that is a control
/// character or a line separator.
fn needs_escape(c: char) -> bool {
    c.is_control() || matches!(c, '\u{2028}' | '\u{2029}')
}

/// Reads one stdout line of the CLI. See the module documentation for the
/// rules. A field that the reader cannot read and that the driver can do
/// without is absent in the result: [`read_line`] also gives the list of these
/// fields.
pub fn parse_line(line: &str) -> Result<Inbound, ProtocolError> {
    read_line(line).map(|(inbound, _)| inbound)
}

/// [`parse_line`], and a [`ProtocolError::Shape`] for each field that the
/// reader read as absent because it has a wrong type. The line still gives
/// its other fields: for example an `assistant` line with an unreadable
/// `usage` keeps its tool calls. The list holds at most
/// [`MAX_PROBLEMS_PER_LINE`] problems: [`read_line_counted`] also counts the
/// others.
pub fn read_line(line: &str) -> Result<(Inbound, Vec<ProtocolError>), ProtocolError> {
    read_line_counted(line).map(|read| (read.inbound, read.problems))
}

/// The result of [`read_line_counted`].
#[derive(Debug, Clone, PartialEq)]
pub struct LineRead {
    pub inbound: Inbound,
    /// At most [`MAX_PROBLEMS_PER_LINE`] problems, in the order of the line.
    pub problems: Vec<ProtocolError>,
    /// The count of the problems after the first [`MAX_PROBLEMS_PER_LINE`].
    pub dropped_problems: usize,
}

/// [`read_line`], with the count of the problems that it did not keep.
pub fn read_line_counted(line: &str) -> Result<LineRead, ProtocolError> {
    let mut problems = Problems::default();
    let inbound = read_inbound(line, &mut problems)?;
    Ok(LineRead {
        inbound,
        problems: problems.kept,
        dropped_problems: problems.dropped,
    })
}

// ---------------------------------------------------------------------------
// The pruned parse (#109)
//
// A line is not parsed into a full `serde_json::Value`. The schema below
// names each key that a reader of this module, or of the payload of a control
// reply, uses. serde skips each other key with `IgnoredAny`, which allocates
// nothing, so a key that the parser never reads (for example
// `tool_use_result.structuredPatch`, `wire_tool_inputs`, or `commands` and
// `agents` of the `initialize` reply) costs no memory and counts no value.
//
// - An ID, a type or a name (`Text::Id`) longer than `MAX_KEPT_NAME_BYTES`
//   is refused: it becomes an empty list, so that its reader sees a wrong
//   type. A cut could make two IDs equal.
// - A text that the parser only cuts keeps its first `MAX_KEPT_TEXT_BYTES`.
// - A tool `input` is kept whole up to the budget `MAX_KEPT_VALUE_BYTES` of
//   the line. The budget counts the memory that each kept value takes. A cut
//   adds `TOOL_INPUT_CUT_MARK` and gives the problem `ProtocolError::Cut`.
// ---------------------------------------------------------------------------

/// The longest ID, type or name that the parse keeps. A longer one is
/// refused. Each recorded one is shorter than 100 bytes.
const MAX_KEPT_NAME_BYTES: usize = 256;

/// What the pruned parse keeps of a text.
#[derive(Clone, Copy)]
enum Text {
    /// An ID, a type or a name: kept whole up to `MAX_KEPT_NAME_BYTES`, else
    /// refused (kept as an empty list, a wrong type for each reader).
    Id,
    /// The whole text.
    Full,
    /// The first bytes, cut at a character boundary.
    Prefix(usize),
    /// #490: as `Prefix`, but a cut text is an object with the kept text at
    /// [`CUT_TEXT`] and the count of the other bytes at [`CUT_MISSING`]. No
    /// object of the line looks like it: the parse keeps an object at the
    /// place of a text empty. [`take_cut_text`] reads it.
    Counted(usize),
    /// The first bytes, with each bus URL path replaced by `/mcp/<token>`: a
    /// text that can hold the member token.
    Redacted(usize),
    /// An empty text: the type stays visible.
    Empty,
}

/// What the pruned parse keeps of the value at one place of a line.
#[derive(Clone, Copy)]
enum Keep {
    /// A string, number, `true`, `false` or `null`. A list or an object at
    /// this place is kept empty, so that its wrong type stays visible.
    Scalar(Text),
    /// An object: only the named keys, each with its own rule.
    Object(&'static [(&'static str, Keep)]),
    /// A list of items with one rule.
    List(&'static Keep),
    /// A string (with this text rule) or a list of items (with this rule).
    TextOrList(Text, &'static Keep),
    /// The whole value, within the byte budget of the line.
    Bounded,
    /// Only the presence of a value that is not `null`: kept as `true`.
    Present,
}

/// The keys of a cut text ([`Text::Counted`]).
const CUT_TEXT: &str = "text";
const CUT_MISSING: &str = "missing";

const S: Keep = Keep::Scalar(Text::Id);
const KEPT_TEXT: Keep = Keep::Scalar(Text::Prefix(MAX_KEPT_TEXT_BYTES));
const USAGE: Keep = Keep::Object(&[
    ("input_tokens", S),
    ("output_tokens", S),
    ("cache_read_input_tokens", S),
    ("cache_creation_input_tokens", S),
]);
const KEPT_LONG_TEXT: Keep = Keep::Scalar(Text::Prefix(MAX_KEPT_LONG_TEXT_BYTES));
const RESULT_PART: Keep = Keep::Object(&[
    ("type", S),
    ("text", Keep::Scalar(Text::Counted(MAX_KEPT_RESULT_BYTES))),
    ("tool_name", S),
]);
const BLOCK: Keep = Keep::Object(&[
    ("type", S),
    ("id", S),
    ("name", S),
    ("input", Keep::Bounded),
    ("tool_use_id", S),
    ("is_error", S),
    (
        "content",
        Keep::TextOrList(Text::Counted(MAX_KEPT_RESULT_BYTES), &RESULT_PART),
    ),
    // #459, issue 5 (c): the text of a `text` block of an `assistant` line.
    // The parser reads it only for a subagent: the text of the agent comes
    // from the deltas.
    ("text", KEPT_LONG_TEXT),
]);
const MESSAGE: Keep = Keep::Object(&[
    ("id", S),
    ("model", S),
    ("usage", USAGE),
    ("content", Keep::TextOrList(Text::Empty, &BLOCK)),
]);
const SERVER: Keep = Keep::Object(&[("name", S), ("status", S)]);

/// The payload of a control reply (`response.response`): the keys that
/// `route_from_account`, `models_from_initialize` and `bus_status` read, and
/// the keys of the replies that M3 reads (`interrupt`, `set_model`,
/// `set_permission_mode`, `get_settings`, `get_context_usage`). Each other
/// key, for example `commands` and `agents` of `initialize`, the e-mail
/// address and the organization of `account` and the bus URL in
/// `mcpServers[].config`, is skipped. `subscriptionType` keeps only its
/// presence. `mcpServers[].error` keeps its first 8 KiB, with each bus URL
/// path redacted at the parse, so the payload holds no member token.
const PAYLOAD: Keep = Keep::Object(&[
    (
        "account",
        Keep::Object(&[
            ("apiProvider", S),
            ("apiKeySource", S),
            ("tokenSource", S),
            ("subscriptionType", Keep::Present),
        ]),
    ),
    (
        "models",
        Keep::List(&Keep::Object(&[
            ("value", S),
            ("displayName", S),
            ("supportsEffort", S),
            ("supportedEffortLevels", Keep::List(&S)),
        ])),
    ),
    (
        "mcpServers",
        Keep::List(&Keep::Object(&[
            ("name", S),
            ("status", S),
            ("error", Keep::Scalar(Text::Redacted(MAX_KEPT_TEXT_BYTES))),
        ])),
    ),
    ("still_queued", Keep::List(&S)),
    ("cancelled", Keep::List(&S)),
    ("model", S),
    ("mode", S),
    ("applied", Keep::Object(&[("model", S), ("effort", S)])),
    ("totalTokens", S),
    ("maxTokens", S),
]);

const LINE: Keep = Keep::Object(&[
    ("type", S),
    ("subtype", S),
    ("session_id", S),
    ("apiKeySource", S),
    ("served_by_anthropic", S),
    ("mcp_servers", Keep::List(&SERVER)),
    ("capabilities", Keep::List(&S)),
    ("status", S),
    ("compact_result", S),
    (
        "compact_metadata",
        Keep::Object(&[("trigger", S), ("pre_tokens", S)]),
    ),
    (
        "event",
        Keep::Object(&[
            ("type", S),
            (
                "delta",
                Keep::Object(&[
                    ("type", S),
                    ("text", Keep::Scalar(Text::Full)),
                    // #490: the text of a `thinking_delta`.
                    ("thinking", Keep::Scalar(Text::Full)),
                ]),
            ),
            // #490: the type of the block that starts.
            ("content_block", Keep::Object(&[("type", S)])),
        ]),
    ),
    ("parent_tool_use_id", S),
    ("message", MESSAGE),
    ("isSynthetic", S),
    ("isReplay", S),
    ("is_error", S),
    ("terminal_reason", S),
    ("num_turns", S),
    ("local_command", Keep::Present),
    ("result", KEPT_TEXT),
    ("usage", USAGE),
    ("user_message_uuids", Keep::List(&S)),
    ("api_error_status", S),
    (
        "rate_limit_info",
        Keep::Object(&[("status", S), ("resetsAt", S), ("errorCode", S)]),
    ),
    (
        "response",
        Keep::Object(&[
            ("subtype", S),
            ("request_id", S),
            ("error", KEPT_TEXT),
            ("error_code", S),
            ("response", PAYLOAD),
        ]),
    ),
    ("request_id", S),
    (
        "request",
        Keep::Object(&[
            ("subtype", S),
            ("tool_name", S),
            ("input", Keep::Bounded),
            ("tool_use_id", S),
        ]),
    ),
    ("command_uuid", S),
    ("state", S),
]);

/// The memory of one kept value: the `Value` itself, 32 bytes.
const VALUE_COST: usize = std::mem::size_of::<Value>();
/// The memory of an object with keys: its first `BTreeMap` node.
const OBJECT_COST: usize = 640;
/// The memory of one object entry, besides its key text and its value: the
/// `String` of the key (24 bytes) and a share of the nodes (11 entries in a
/// node of 640 bytes, and the inner nodes).
const ENTRY_COST: usize = 96;

/// The state of the pruned parse of one line.
struct Prune {
    /// The values kept outside the budget.
    values: Cell<usize>,
    /// The bytes that the tool inputs of the line can still take.
    budget: Cell<usize>,
    too_many: Cell<bool>,
    /// A tool input was cut.
    cut: Cell<bool>,
}

impl Prune {
    fn new() -> Self {
        Self {
            values: Cell::new(0),
            budget: Cell::new(MAX_KEPT_VALUE_BYTES),
            too_many: Cell::new(false),
            cut: Cell::new(false),
        }
    }

    fn count<E: de::Error>(&self) -> Result<(), E> {
        let values = self.values.get() + 1;
        self.values.set(values);
        if values > MAX_LINE_VALUES {
            self.too_many.set(true);
            return Err(E::custom("too many values"));
        }
        Ok(())
    }

    /// Takes `bytes` of the budget. `false` when the budget is too small: the
    /// budget is then empty, and the parse records a cut.
    fn spend(&self, bytes: usize) -> bool {
        let budget = self.budget.get();
        if bytes <= budget {
            self.budget.set(budget - bytes);
            true
        } else {
            self.budget.set(0);
            self.cut.set(true);
            false
        }
    }

    fn out_of_budget(&self) -> bool {
        self.budget.get() == 0
    }
}

/// The bytes past a cut that [`Text::Redacted`] reads first: a whole token
/// path (`/mcp/`, the token and one more byte), so that a token that the cut
/// splits is still found.
pub(super) const REDACT_ROOM: usize =
    crate::bus_mcp::tokens::PATH_PREFIX.len() + crate::bus_mcp::tokens::TOKEN_TEXT_LEN + 1;

/// The first `max` bytes of `text`, cut at a character boundary.
fn prefix(text: Cow<'_, str>, max: usize) -> String {
    if text.len() <= max {
        return text.into_owned();
    }
    let mut end = max;
    while !text.is_char_boundary(end) {
        end -= 1;
    }
    text[..end].to_owned()
}

/// `head` and the cut mark, in a string of the exact size.
fn with_cut_mark(head: &str) -> String {
    let mut text = String::with_capacity(head.len() + TOOL_INPUT_CUT_MARK.len());
    text.push_str(head);
    text.push_str(TOOL_INPUT_CUT_MARK);
    text
}

#[derive(Clone, Copy)]
struct Pruned<'a> {
    keep: Keep,
    prune: &'a Prune,
}

impl<'de> de::DeserializeSeed<'de> for Pruned<'_> {
    type Value = Value;

    fn deserialize<D: de::Deserializer<'de>>(self, deserializer: D) -> Result<Value, D::Error> {
        deserializer.deserialize_any(self)
    }
}

/// Finds a key in the list of an `Object` rule with no allocation.
struct KeyIndex(&'static [(&'static str, Keep)]);

impl<'de> de::DeserializeSeed<'de> for KeyIndex {
    type Value = Option<usize>;

    fn deserialize<D: de::Deserializer<'de>>(
        self,
        deserializer: D,
    ) -> Result<Self::Value, D::Error> {
        deserializer.deserialize_str(self)
    }
}

impl de::Visitor<'_> for KeyIndex {
    type Value = Option<usize>;

    fn expecting(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("a key")
    }

    fn visit_str<E: de::Error>(self, key: &str) -> Result<Self::Value, E> {
        Ok(self.0.iter().position(|(name, _)| *name == key))
    }
}

/// Reads a key of a tool input. It allocates the key only when the key and
/// its entry fit the budget; else it gives `None`.
struct BoundedKey<'a>(&'a Prune);

impl<'de> de::DeserializeSeed<'de> for BoundedKey<'_> {
    type Value = Option<String>;

    fn deserialize<D: de::Deserializer<'de>>(
        self,
        deserializer: D,
    ) -> Result<Self::Value, D::Error> {
        deserializer.deserialize_str(self)
    }
}

impl de::Visitor<'_> for BoundedKey<'_> {
    type Value = Option<String>;

    fn expecting(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("a key")
    }

    fn visit_str<E: de::Error>(self, key: &str) -> Result<Self::Value, E> {
        Ok(self.0.spend(key.len() + ENTRY_COST).then(|| key.to_owned()))
    }
}

fn skip_seq<'de, A: de::SeqAccess<'de>>(mut seq: A) -> Result<(), A::Error> {
    while seq.next_element::<de::IgnoredAny>()?.is_some() {}
    Ok(())
}

fn skip_map<'de, A: de::MapAccess<'de>>(mut map: A) -> Result<(), A::Error> {
    while map
        .next_entry::<de::IgnoredAny, de::IgnoredAny>()?
        .is_some()
    {}
    Ok(())
}

impl Pruned<'_> {
    fn scalar<E: de::Error>(self, value: Value) -> Result<Value, E> {
        match self.keep {
            Keep::Present if value.is_null() => Ok(Value::Null),
            Keep::Present => Ok(Value::Bool(true)),
            // A scalar takes the memory of one value.
            Keep::Bounded if self.prune.spend(VALUE_COST) => Ok(value),
            Keep::Bounded => Ok(Value::from(TOOL_INPUT_CUT_MARK)),
            _ => {
                self.prune.count()?;
                Ok(value)
            }
        }
    }

    fn text<E: de::Error>(self, text: Cow<'_, str>) -> Result<Value, E> {
        let rule = match self.keep {
            Keep::Present => return Ok(Value::Bool(true)),
            Keep::Bounded => {
                // A string takes one value and its bytes (`into_owned` and
                // `prefix` allocate the exact size).
                let budget = self.prune.budget.get();
                if self.prune.spend(VALUE_COST + text.len()) {
                    return Ok(Value::String(text.into_owned()));
                }
                let room = budget.saturating_sub(VALUE_COST + TOOL_INPUT_CUT_MARK.len());
                return Ok(Value::String(with_cut_mark(&prefix(text, room))));
            }
            Keep::Scalar(rule) | Keep::TextOrList(rule, _) => rule,
            Keep::Object(_) | Keep::List(_) => Text::Empty,
        };
        self.prune.count()?;
        Ok(match rule {
            Text::Id if text.len() > MAX_KEPT_NAME_BYTES => Value::Array(Vec::new()),
            Text::Id | Text::Full => Value::String(text.into_owned()),
            Text::Prefix(max) => Value::String(prefix(text, max)),
            Text::Counted(max) if text.len() > max => {
                let bytes = text.len();
                let kept = prefix(text, max);
                let mut cut = Map::new();
                cut.insert(CUT_MISSING.to_owned(), Value::from(bytes - kept.len()));
                cut.insert(CUT_TEXT.to_owned(), Value::String(kept));
                Value::Object(cut)
            }
            Text::Counted(_) => Value::String(text.into_owned()),
            // Issue #361: the redaction before the final cut, so that a cut
            // never leaves a part of a token. The first cut keeps room for a
            // whole token path, and keeps the memory bound of the parse.
            Text::Redacted(max) => {
                let room = max.saturating_add(REDACT_ROOM);
                let redacted = redact_token_paths(&prefix(text, room));
                Value::String(prefix(Cow::Owned(redacted), max))
            }
            Text::Empty => Value::String(String::new()),
        })
    }
}

impl<'de> de::Visitor<'de> for Pruned<'_> {
    type Value = Value;

    fn expecting(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("a JSON value")
    }

    fn visit_bool<E: de::Error>(self, value: bool) -> Result<Value, E> {
        self.scalar(Value::Bool(value))
    }

    fn visit_i64<E: de::Error>(self, value: i64) -> Result<Value, E> {
        self.scalar(Value::from(value))
    }

    fn visit_u64<E: de::Error>(self, value: u64) -> Result<Value, E> {
        self.scalar(Value::from(value))
    }

    fn visit_f64<E: de::Error>(self, value: f64) -> Result<Value, E> {
        self.scalar(Value::from(value))
    }

    fn visit_unit<E: de::Error>(self) -> Result<Value, E> {
        self.scalar(Value::Null)
    }

    fn visit_none<E: de::Error>(self) -> Result<Value, E> {
        self.scalar(Value::Null)
    }

    fn visit_str<E: de::Error>(self, text: &str) -> Result<Value, E> {
        self.text(Cow::Borrowed(text))
    }

    fn visit_string<E: de::Error>(self, text: String) -> Result<Value, E> {
        self.text(Cow::Owned(text))
    }

    fn visit_seq<A: de::SeqAccess<'de>>(self, mut seq: A) -> Result<Value, A::Error> {
        match self.keep {
            Keep::List(item) | Keep::TextOrList(_, item) => {
                self.prune.count()?;
                let mut items = Vec::new();
                while let Some(value) = seq.next_element_seed(Pruned {
                    keep: *item,
                    prune: self.prune,
                })? {
                    items.push(value);
                }
                items.shrink_to_fit();
                Ok(Value::Array(items))
            }
            Keep::Bounded => {
                if !self.prune.spend(VALUE_COST) {
                    skip_seq(seq)?;
                    return Ok(Value::from(TOOL_INPUT_CUT_MARK));
                }
                let mut items = Vec::new();
                loop {
                    if self.prune.out_of_budget() {
                        // Mark the cut only when an item is left out.
                        if seq.next_element::<de::IgnoredAny>()?.is_some() {
                            self.prune.cut.set(true);
                            items.push(Value::from(TOOL_INPUT_CUT_MARK));
                            skip_seq(seq)?;
                        }
                        break;
                    }
                    match seq.next_element_seed(self)? {
                        Some(value) => items.push(value),
                        None => break,
                    }
                }
                // Each item paid for its own value: the list keeps no spare
                // room.
                items.shrink_to_fit();
                Ok(Value::Array(items))
            }
            Keep::Present => {
                skip_seq(seq)?;
                Ok(Value::Bool(true))
            }
            Keep::Scalar(_) | Keep::Object(_) => {
                self.prune.count()?;
                skip_seq(seq)?;
                Ok(Value::Array(Vec::new()))
            }
        }
    }

    fn visit_map<A: de::MapAccess<'de>>(self, mut map: A) -> Result<Value, A::Error> {
        match self.keep {
            Keep::Object(fields) => {
                self.prune.count()?;
                let mut out = Map::new();
                while let Some(index) = map.next_key_seed(KeyIndex(fields))? {
                    match index.and_then(|index| fields.get(index)) {
                        Some((name, keep)) => {
                            let value = map.next_value_seed(Pruned {
                                keep: *keep,
                                prune: self.prune,
                            })?;
                            out.insert((*name).to_owned(), value);
                        }
                        None => {
                            map.next_value::<de::IgnoredAny>()?;
                        }
                    }
                }
                Ok(Value::Object(out))
            }
            Keep::Bounded => {
                if !self.prune.spend(VALUE_COST + OBJECT_COST) {
                    skip_map(map)?;
                    return Ok(Value::from(TOOL_INPUT_CUT_MARK));
                }
                let mut out = Map::new();
                let mut cut = false;
                loop {
                    if self.prune.out_of_budget() {
                        // Mark the cut only when an entry is left out.
                        if map.next_key::<de::IgnoredAny>()?.is_some() {
                            map.next_value::<de::IgnoredAny>()?;
                            cut = true;
                        }
                        break;
                    }
                    match map.next_key_seed(BoundedKey(self.prune))? {
                        None => break,
                        Some(Some(key)) => {
                            let value = map.next_value_seed(self)?;
                            out.insert(key, value);
                        }
                        Some(None) => {
                            // The key does not fit: it is not allocated.
                            map.next_value::<de::IgnoredAny>()?;
                            cut = true;
                            break;
                        }
                    }
                }
                if cut {
                    self.prune.cut.set(true);
                    out.insert(TOOL_INPUT_CUT_MARK.to_owned(), Value::Bool(true));
                    skip_map(map)?;
                }
                Ok(Value::Object(out))
            }
            Keep::Present => {
                skip_map(map)?;
                Ok(Value::Bool(true))
            }
            Keep::Scalar(_) | Keep::List(_) | Keep::TextOrList(..) => {
                self.prune.count()?;
                skip_map(map)?;
                Ok(Value::Object(Map::new()))
            }
        }
    }
}

/// Parses `line` with the schema [`LINE`]. The flag is true when the parse
/// cut a tool input.
fn parse_pruned(line: &str) -> Result<(Value, bool), ProtocolError> {
    let prune = Prune::new();
    let mut deserializer = serde_json::Deserializer::from_str(line);
    let value = de::DeserializeSeed::deserialize(
        Pruned {
            keep: LINE,
            prune: &prune,
        },
        &mut deserializer,
    )
    .and_then(|value| deserializer.end().map(|()| value));
    match value {
        Ok(value) => Ok((value, prune.cut.get())),
        Err(_) if prune.too_many.get() => Err(ProtocolError::TooManyValues {
            limit: MAX_LINE_VALUES,
        }),
        Err(_) => Err(ProtocolError::NotJson),
    }
}

fn read_inbound(line: &str, problems: &mut Problems) -> Result<Inbound, ProtocolError> {
    if line.len() > MAX_LINE_BYTES {
        return Err(ProtocolError::TooLong {
            bytes: line.len(),
            limit: MAX_LINE_BYTES,
        });
    }
    // serde_json has a recursion limit, so a deep line is an error, not a
    // stack overflow. The pruned parse keeps only what the readers use.
    let (value, cut) = parse_pruned(line)?;
    let Value::Object(map) = value else {
        return Err(ProtocolError::NotObject);
    };
    if cut {
        problems.push(ProtocolError::Cut {
            limit: MAX_KEPT_VALUE_BYTES,
        });
    }
    let mut inbound = read_map(map, problems)?;
    // A cut input is not the exact input: the driver must not answer it
    // with `allow` (#263).
    if cut && let Inbound::ControlRequest(request) = &mut inbound {
        request.input_cut = true;
    }
    Ok(inbound)
}

/// Reads the object of one line. The tests also give it a full parse, to
/// check that the schema keeps each key that a reader uses.
fn read_map(
    mut map: Map<String, Value>,
    problems: &mut Problems,
) -> Result<Inbound, ProtocolError> {
    let Some(kind) = map.get("type").and_then(Value::as_str).map(str::to_owned) else {
        return Ok(Inbound::Unknown { kind: None });
    };
    match kind.as_str() {
        "system" => parse_system(&map, problems).map(Inbound::System),
        "stream_event" => parse_stream_event(&mut map).map(Inbound::StreamEvent),
        "assistant" => parse_assistant(&mut map, problems).map(Inbound::Assistant),
        "user" => parse_user(&mut map, problems).map(Inbound::User),
        "result" => parse_result(&map, problems).map(Inbound::Result),
        "control_response" => parse_control_response(map, problems).map(Inbound::ControlResponse),
        "control_request" => parse_control_request(&map, problems).map(Inbound::ControlRequest),
        "control_cancel_request" => {
            let line = Fields::new(&map, CONTROL_CANCEL_REQUEST);
            Ok(Inbound::ControlCancelRequest {
                request_id: non_empty(&line, "request_id")?.to_owned(),
            })
        }
        "rate_limit_event" => Ok(Inbound::RateLimitEvent(parse_rate_limit_event(
            &map, problems,
        ))),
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
const CONTROL_CANCEL_REQUEST: &str = "a `control_cancel_request` line";
const COMMAND_LIFECYCLE: &str = "a `command_lifecycle` line";

/// The fields that a reader read as absent because they had a wrong type: the
/// first [`MAX_PROBLEMS_PER_LINE`], and a count of the others.
#[derive(Default)]
struct Problems {
    kept: Vec<ProtocolError>,
    dropped: usize,
}

impl Problems {
    fn push(&mut self, problem: ProtocolError) {
        if self.kept.len() < MAX_PROBLEMS_PER_LINE {
            self.kept.push(problem);
        } else {
            self.dropped = self.dropped.saturating_add(1);
        }
    }
}

/// A string field that must not be empty, for example an ID.
fn non_empty<'a>(fields: &Fields<'a>, field: &'static str) -> Result<&'a str, ProtocolError> {
    match fields.str(field)? {
        "" => Err(fields.error(field)),
        text => Ok(text),
    }
}

/// The value of a field that the driver can do without. A wrong type gives
/// `None` and a problem.
fn soft<T>(value: Result<Option<T>, ProtocolError>, problems: &mut Problems) -> Option<T> {
    value.unwrap_or_else(|error| {
        problems.push(error);
        None
    })
}

/// Keeps each item that `read` can read. Each other item is a problem.
fn each<'a, T>(
    items: &'a [Value],
    problems: &mut Problems,
    mut read: impl FnMut(&'a Value, &mut Problems) -> Result<T, ProtocolError>,
) -> Vec<T> {
    let mut out = Vec::with_capacity(items.len());
    for item in items {
        match read(item, problems) {
            Ok(value) => out.push(value),
            Err(error) => problems.push(error),
        }
    }
    out
}

// Each reader below keeps a strict field when the parser uses it to judge
// or to filter a line: a wrong value there must not become a default. Such a
// field makes the line an error. Each other field degrades alone.

fn parse_system(
    map: &Map<String, Value>,
    problems: &mut Problems,
) -> Result<System, ProtocolError> {
    let line = Fields::new(map, SYSTEM);
    match line.str("subtype")? {
        "init" => {
            // A list that cannot be read, also in one entry, is `None`: the
            // checks of the driver then fail, which is fail closed (#140).
            let mcp_servers = match soft(line.opt_arr("mcp_servers"), problems) {
                Some(items) => match read_mcp_servers(items, SYSTEM, "mcp_servers") {
                    Ok(servers) => Some(servers),
                    Err(error) => {
                        problems.push(error);
                        None
                    }
                },
                None => None,
            };
            Ok(System::Init(SystemInit {
                session_id: line.str("session_id")?.to_owned(),
                // An unreadable route field is absent: the route signal is then
                // not good, which is fail closed.
                api_key_source: soft(line.opt_str("apiKeySource"), problems).map(str::to_owned),
                served_by_anthropic: soft(line.opt_bool("served_by_anthropic"), problems),
                mcp_servers,
                // One item that is not a string (or is too long) does not
                // hide the others.
                msg_lifecycle: soft(line.opt_arr("capabilities"), problems).is_some_and(|items| {
                    items
                        .iter()
                        .any(|item| item.as_str() == Some(MSG_LIFECYCLE_CAPABILITY))
                }),
                // A second signal for the start of a turn only (#204 P3-1):
                // an unreadable list is empty, and the `started` line stays
                // the first signal.
                user_message_uuids: soft(line.opt_str_list("user_message_uuids"), problems)
                    .unwrap_or_default(),
            }))
        }
        // `status` is strict: `null` ends a compaction, so an unreadable value
        // must not become `null`.
        "status" => Ok(System::Status {
            status: line.opt_str("status")?.map(str::to_owned),
            compact_result: soft(line.opt_str("compact_result"), problems).map(str::to_owned),
        }),
        // The line itself says that a compaction is complete, so it gives a
        // compaction also when its metadata cannot be read.
        "compact_boundary" => {
            let (trigger, pre_tokens) = match line.obj("compact_metadata") {
                Ok(metadata) => {
                    let trigger = match metadata.str("trigger") {
                        Ok("manual") => CompactTrigger::Manual,
                        Ok("auto") => CompactTrigger::Auto,
                        Ok(_) => CompactTrigger::Other,
                        Err(error) => {
                            problems.push(error);
                            CompactTrigger::Other
                        }
                    };
                    (trigger, soft(metadata.opt_u64("pre_tokens"), problems))
                }
                Err(error) => {
                    problems.push(error);
                    (CompactTrigger::Other, None)
                }
            };
            Ok(System::CompactBoundary {
                trigger,
                pre_tokens,
            })
        }
        other => Ok(System::Other {
            subtype: plain_name(other),
        }),
    }
}

fn parse_stream_event(map: &mut Map<String, Value>) -> Result<StreamEvent, ProtocolError> {
    // The member of `delta` that holds the text of a text delta or of a
    // thinking delta (#490).
    const TEXT: &str = "text";
    const THINKING: &str = "thinking";
    let (text_member, thinking_start, parent_tool_use_id) = {
        let line = Fields::new(map, STREAM_EVENT);
        let event = line.obj("event")?;
        let mut text_member = None;
        let mut thinking_start = false;
        match event.str("type")? {
            "content_block_delta" => {
                let delta = event.obj("delta")?;
                text_member = match delta.str("type")? {
                    "text_delta" => {
                        delta.str(TEXT)?;
                        Some(TEXT)
                    }
                    // A thinking delta with no text is no problem of the line.
                    "thinking_delta" if delta.str(THINKING).is_ok() => Some(THINKING),
                    _ => None,
                };
            }
            // An unreadable block is no start: it only loses a blank line.
            "content_block_start" => {
                thinking_start = event
                    .obj("content_block")
                    .and_then(|block| Ok(block.str("type")? == THINKING))
                    .unwrap_or(false);
            }
            _ => {}
        }
        (
            text_member,
            thinking_start,
            line.opt_str("parent_tool_use_id")?.map(str::to_owned),
        )
    };
    // Move the text out of the parsed line: a text can be as long as the line.
    let stream = if let Some(member) = text_member {
        let text = map
            .get_mut("event")
            .and_then(|event| event.get_mut("delta"))
            .and_then(|delta| delta.get_mut(member))
            .map(Value::take);
        match text {
            Some(Value::String(text)) if member == THINKING => Stream::ThinkingDelta { text },
            Some(Value::String(text)) => Stream::TextDelta { text },
            _ => {
                return Err(ProtocolError::Shape {
                    what: STREAM_EVENT,
                    field: member,
                });
            }
        }
    } else if thinking_start {
        Stream::ThinkingStart
    } else {
        Stream::Other
    };
    Ok(StreamEvent {
        parent_tool_use_id,
        event: stream,
    })
}

fn parse_assistant(
    map: &mut Map<String, Value>,
    problems: &mut Problems,
) -> Result<Assistant, ProtocolError> {
    // Move each tool input out of the parsed line, in the order of the
    // blocks: an input is never copied. #459, issue 5 (c): the same for the
    // text of each block of a subagent. The text of the agent comes from the
    // deltas, so its blocks give no text.
    let subagent = matches!(map.get("parent_tool_use_id"), Some(Value::String(_)));
    let mut inputs = Vec::new();
    let mut texts = Vec::new();
    if let Some(Value::Array(blocks)) = map
        .get_mut("message")
        .and_then(|message| message.get_mut("content"))
    {
        for block in blocks.iter_mut() {
            texts.push(if subagent {
                take_string(block, "text")
            } else {
                None
            });
            inputs.push(
                block
                    .as_object_mut()
                    .and_then(|block| block.remove("input")),
            );
        }
    }
    let mut inputs = inputs.into_iter();
    let mut texts = texts.into_iter();
    let line = Fields::new(map, ASSISTANT);
    let message = line.obj("message")?;
    // `model` and `parent_tool_use_id` are strict: they tell a replayed or a
    // subagent message.
    let model = message.opt_str("model")?.map(str::to_owned);
    let parent_tool_use_id = line.opt_str("parent_tool_use_id")?.map(str::to_owned);
    let content = each(message.arr("content")?, problems, |item, problems| {
        read_assistant_block(
            item,
            inputs.next().flatten(),
            texts.next().flatten(),
            problems,
        )
    });
    let usage = soft(message.opt_obj("usage"), problems).and_then(|usage| {
        let read = || -> Result<MessageUsage, ProtocolError> {
            Ok(MessageUsage {
                input_tokens: usage.u64("input_tokens")?,
                cache_read_input_tokens: usage.opt_u64("cache_read_input_tokens")?.unwrap_or(0),
                cache_creation_input_tokens: usage
                    .opt_u64("cache_creation_input_tokens")?
                    .unwrap_or(0),
            })
        };
        soft(read().map(Some), problems)
    });
    Ok(Assistant {
        message_id: soft(message.opt_str("id"), problems).map(str::to_owned),
        model,
        parent_tool_use_id,
        content,
        usage,
    })
}

/// `text`: the text that [`parse_assistant`] moved out of the block (only
/// for a subagent), or `None`.
fn read_assistant_block(
    item: &Value,
    input: Option<Value>,
    text: Option<String>,
    problems: &mut Problems,
) -> Result<AssistantBlock, ProtocolError> {
    let block = Fields::of(item, ASSISTANT, "message.content")?;
    Ok(match block.str("type")? {
        "text" => AssistantBlock::Text(text.unwrap_or_default()),
        "thinking" | "redacted_thinking" => AssistantBlock::Thinking,
        "tool_use" => AssistantBlock::ToolUse {
            id: non_empty(&block, "id")?.to_owned(),
            name: block.str("name")?.to_owned(),
            input: match input {
                Some(input) => input,
                None => {
                    problems.push(ProtocolError::Shape {
                        what: ASSISTANT,
                        field: "message.content.input",
                    });
                    Value::Null
                }
            },
        },
        _ => AssistantBlock::Other,
    })
}

fn parse_user(
    map: &mut Map<String, Value>,
    problems: &mut Problems,
) -> Result<User, ProtocolError> {
    Fields::new(map, USER).obj("message")?;
    // The readers of the blocks move each text out of the parsed line: a
    // tool result text is never copied.
    let content = match map
        .get_mut("message")
        .and_then(|message| message.get_mut("content"))
    {
        Some(Value::String(_)) => vec![UserBlock::Text],
        Some(Value::Array(items)) => each_mut(items, problems, read_user_block),
        _ => {
            return Err(ProtocolError::Shape {
                what: USER,
                field: "message.content",
            });
        }
    };
    let line = Fields::new(map, USER);
    // The three flags are strict: they tell a summary, a replay or a subagent.
    Ok(User {
        is_synthetic: line.opt_bool("isSynthetic")?.unwrap_or(false),
        is_replay: line.opt_bool("isReplay")?.unwrap_or(false),
        parent_tool_use_id: line.opt_str("parent_tool_use_id")?.map(str::to_owned),
        content,
    })
}

/// [`each`] for items that the reader can take values out of.
fn each_mut<T>(
    items: &mut [Value],
    problems: &mut Problems,
    mut read: impl FnMut(&mut Value, &mut Problems) -> Result<T, ProtocolError>,
) -> Vec<T> {
    let mut out = Vec::with_capacity(items.len());
    for item in items {
        match read(item, problems) {
            Ok(value) => out.push(value),
            Err(error) => problems.push(error),
        }
    }
    out
}

/// Takes the string at `key` out of an object, if it is a string.
fn take_string(item: &mut Value, key: &str) -> Option<String> {
    match item.as_object_mut()?.get_mut(key)? {
        Value::String(text) => Some(std::mem::take(text)),
        _ => None,
    }
}

/// #490: takes a tool result text ([`Text::Counted`]): a string, or the object
/// of a cut text. `None` for each other value.
fn take_cut_text(value: &mut Value) -> Option<CutText> {
    match value {
        Value::String(text) => Some(CutText {
            text: std::mem::take(text),
            missing: 0,
        }),
        Value::Object(cut) => {
            let missing = cut.get(CUT_MISSING)?.as_u64()?;
            let Some(Value::String(text)) = cut.get_mut(CUT_TEXT) else {
                return None;
            };
            Some(CutText {
                text: std::mem::take(text),
                missing: usize::try_from(missing).unwrap_or(usize::MAX),
            })
        }
        _ => None,
    }
}

fn read_user_block(item: &mut Value, problems: &mut Problems) -> Result<UserBlock, ProtocolError> {
    match Fields::of(item, USER, "message.content")?.str("type")? {
        "tool_result" => {}
        "text" => return Ok(UserBlock::Text),
        _ => return Ok(UserBlock::Other),
    }
    let content = match item
        .as_object_mut()
        .and_then(|block| block.get_mut("content"))
    {
        None | Some(Value::Null) => ToolResultContent::Empty,
        Some(Value::Array(parts)) => {
            ToolResultContent::Blocks(each_mut(parts, problems, |part, _| {
                let kind = Fields::of(part, USER, "tool_result.content")?.str("type")?;
                Ok(match kind {
                    "text" => {
                        let text = part
                            .as_object_mut()
                            .and_then(|part| part.get_mut("text"))
                            .and_then(take_cut_text)
                            .ok_or(ProtocolError::Shape {
                                what: USER,
                                field: "text",
                            })?;
                        ResultBlock::Text(text)
                    }
                    "tool_reference" => ResultBlock::ToolReference(
                        Fields::of(part, USER, "tool_result.content")?
                            .str("tool_name")?
                            .to_owned(),
                    ),
                    other => ResultBlock::Other(plain_name(other)),
                })
            }))
        }
        Some(value) => match take_cut_text(value) {
            Some(text) => ToolResultContent::Text(text),
            None => {
                problems.push(ProtocolError::Shape {
                    what: USER,
                    field: "tool_result.content",
                });
                ToolResultContent::Empty
            }
        },
    };
    let block = Fields::of(item, USER, "message.content")?;
    // An unreadable `is_error` is an error result: never a good result by
    // guess.
    let is_error = match block.opt_bool("is_error") {
        Ok(flag) => flag.unwrap_or(false),
        Err(error) => {
            problems.push(error);
            true
        }
    };
    Ok(UserBlock::ToolResult {
        tool_use_id: non_empty(&block, "tool_use_id")?.to_owned(),
        is_error,
        content,
    })
}

fn parse_result(
    map: &Map<String, Value>,
    problems: &mut Problems,
) -> Result<TurnResult, ProtocolError> {
    let line = Fields::new(map, RESULT_LINE);
    let usage = soft(line.opt_obj("usage"), problems).and_then(|usage| {
        let read = || -> Result<ResultUsage, ProtocolError> {
            Ok(ResultUsage {
                input_tokens: usage.u64("input_tokens")?,
                output_tokens: usage.u64("output_tokens")?,
                cache_read_input_tokens: usage.opt_u64("cache_read_input_tokens")?.unwrap_or(0),
                cache_creation_input_tokens: usage
                    .opt_u64("cache_creation_input_tokens")?
                    .unwrap_or(0),
            })
        };
        soft(read().map(Some), problems)
    });
    Ok(TurnResult {
        // `is_error` and `terminal_reason` are strict: they judge the turn.
        is_error: line.bool("is_error")?,
        terminal_reason: line.opt_str("terminal_reason")?.map(str::to_owned),
        subtype: soft(line.opt_str("subtype"), problems).map(str::to_owned),
        // `num_turns` is strict: it tells a slash command reply from a turn.
        num_turns: line.opt_u64("num_turns")?,
        local_command: line.has("local_command"),
        result: soft(line.opt_str("result"), problems).map(str::to_owned),
        usage,
        user_message_uuids: soft(line.opt_str_list("user_message_uuids"), problems),
        session_id: soft(line.opt_str("session_id"), problems).map(str::to_owned),
        api_error_status: soft(line.opt_u64("api_error_status"), problems),
    })
}

const RATE_LIMIT_EVENT: &str = "a `rate_limit_event` line";

/// The fields of a `rate_limit_event` line. Each field degrades alone: a
/// line that the parser cannot read tells nothing, and the `result` of the
/// turn still judges the turn.
fn parse_rate_limit_event(map: &Map<String, Value>, problems: &mut Problems) -> RateLimitInfo {
    let line = Fields::new(map, RATE_LIMIT_EVENT);
    let Some(info) = soft(line.opt_obj("rate_limit_info"), problems) else {
        return RateLimitInfo {
            status: None,
            resets_at: None,
            error_code: None,
        };
    };
    RateLimitInfo {
        status: soft(info.opt_str("status"), problems).map(str::to_owned),
        resets_at: soft(info.opt_u64("resetsAt"), problems),
        error_code: soft(info.opt_str("errorCode"), problems).map(str::to_owned),
    }
}

fn parse_control_response(
    mut map: Map<String, Value>,
    problems: &mut Problems,
) -> Result<ControlResponse, ProtocolError> {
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
        "error" => {
            let message = soft(fields.opt_str("error"), problems).unwrap_or_default();
            Err(ControlFailure {
                message: truncate(&redact_token_paths(message), MAX_ERROR_BYTES),
                code: soft(fields.opt_str("error_code"), problems).map(plain_name),
            })
        }
        _ => return Err(error("response.subtype")),
    };
    Ok(ControlResponse {
        request_id,
        outcome,
    })
}

/// Reads a list of MCP servers: `mcp_servers` of `system/init`, or
/// `mcpServers` of the `mcp_status` reply. The start check and the check of
/// each turn use this one rule, so that they cannot differ (#140): each entry
/// is an object with a `name` and a `status` that are strings, and the parse
/// refuses a name or a status longer than it keeps. The list is read whole or
/// not at all: one entry that cannot be read makes the list unreadable, so
/// that a server that the driver cannot see never passes a check.
pub fn read_mcp_servers(
    items: &[Value],
    what: &'static str,
    field: &'static str,
) -> Result<Vec<McpServer>, ProtocolError> {
    items
        .iter()
        .map(|item| {
            let server = Fields::of(item, what, field)?;
            Ok(McpServer {
                name: server.str("name")?.to_owned(),
                status: server.str("status")?.to_owned(),
            })
        })
        .collect()
}

/// `text`, cut at a character boundary to at most `max` bytes. A cut text ends
/// with `…`.
pub(crate) fn truncate(text: &str, max: usize) -> String {
    const MARK: &str = "…";
    if text.len() <= max {
        return text.to_owned();
    }
    let mut end = max.saturating_sub(MARK.len());
    while !text.is_char_boundary(end) {
        end -= 1;
    }
    let mut cut = String::with_capacity(end + MARK.len());
    cut.push_str(&text[..end]);
    cut.push_str(MARK);
    cut
}

/// `request_id` and `request.subtype` are strict. The fields of
/// `can_use_tool` degrade alone: the driver denies a request that it cannot
/// read whole (#263), so the CLI does not wait for an answer that never
/// comes.
fn parse_control_request(
    map: &Map<String, Value>,
    problems: &mut Problems,
) -> Result<ControlRequest, ProtocolError> {
    let line = Fields::new(map, CONTROL_REQUEST);
    let request = line.obj("request")?;
    let input = match request.get("input") {
        Some(value @ Value::Object(_)) => Some(value.clone()),
        Some(_) => {
            problems.push(request.error("request.input"));
            None
        }
        None => None,
    };
    Ok(ControlRequest {
        request_id: non_empty(&line, "request_id")?.to_owned(),
        subtype: plain_name(request.str("subtype")?),
        tool_name: soft(request.opt_str("tool_name"), problems)
            .filter(|name| !name.is_empty())
            .map(str::to_owned),
        input,
        tool_use_id: soft(request.opt_str("tool_use_id"), problems).map(str::to_owned),
        input_cut: false,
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

    /// The pruned value of a line, with no cut flag.
    fn pruned(line: &str) -> Result<Value, ProtocolError> {
        parse_pruned(line).map(|(value, _)| value)
    }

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
        let text = "line 1\nline 2\r\n\"quoted\" \\ \u{7}\u{b}\u{c}\u{1c}\u{1e}\u{7f} \
            \u{85} \u{9f} \u{2028} \u{2029} é 😀 end";
        let id = InputId::from("in-1\u{2028}x");
        let line = user_message(&id, text);
        // Each character that a line reader can take as a line end is
        // escaped: C0 controls, NEL and the other C1 controls, U+2028, U+2029.
        for c in line.chars() {
            assert!(
                !c.is_control() && c != '\u{2028}' && c != '\u{2029}',
                "U+{:04X} in {line}",
                u32::from(c)
            );
        }
        assert!(
            line.contains("\\u2028") && line.contains("\\u0085"),
            "{line}"
        );
        let value: Value = serde_json::from_str(&line).unwrap();
        assert_eq!(value["message"]["content"], text);
        assert_eq!(value["uuid"], id.as_str());
        // Text with none of them is the plain serde_json form.
        assert_eq!(json_string("é 😀"), Value::from("é 😀").to_string());
        let request = control_request("r\u{2029}", ControlBody::McpStatus);
        assert!(!request.contains('\u{2029}'), "{request}");
        let value: Value = serde_json::from_str(&request).unwrap();
        assert_eq!(value["request_id"], "r\u{2029}");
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
                json!({"type": "assistant", "message": {"id": "m"}}),
                "content",
            ),
            (
                json!({"type": "assistant", "message": {"id": "m", "model": 7, "content": []}}),
                "model",
            ),
            (
                json!({"type": "assistant", "message": {"id": "m", "content": []},
                    "parent_tool_use_id": ["SECRET"]}),
                "parent_tool_use_id",
            ),
            (json!({"type": "user", "message": {}}), "message.content"),
            (
                json!({"type": "user", "message": {"content": "x"}, "isSynthetic": "SECRET"}),
                "isSynthetic",
            ),
            (
                json!({"type": "user", "message": {"content": "x"}, "isReplay": 1}),
                "isReplay",
            ),
            (
                json!({"type": "result", "is_error": false, "terminal_reason": 3}),
                "terminal_reason",
            ),
            // #109: `num_turns` tells a slash command reply from a turn.
            (
                json!({"type": "result", "is_error": false, "num_turns": "0"}),
                "num_turns",
            ),
            (
                json!({"type": "result", "is_error": false, "num_turns": -1}),
                "num_turns",
            ),
            // #109: the `parent_tool_use_id` of a `stream_event` is strict. A
            // soft read would make subagent text main-agent text.
            (
                json!({"type": "stream_event", "event": {"type": "content_block_delta",
                    "delta": {"type": "text_delta", "text": "x"}}, "parent_tool_use_id": 7}),
                "parent_tool_use_id",
            ),
            (
                json!({"type": "system", "subtype": "status", "status": 3}),
                "status",
            ),
            (
                json!({"type": "system", "subtype": "init", "session_id": 3}),
                "session_id",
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

    /// A field that the driver can do without degrades alone. The line keeps
    /// its other fields, and `read_line` names the field.
    #[test]
    fn a_bad_optional_field_degrades_alone() {
        let read = |value: Value| read_line(&value.to_string()).unwrap();
        let fields = |problems: Vec<ProtocolError>| -> Vec<&'static str> {
            problems
                .into_iter()
                .map(|problem| match problem {
                    ProtocolError::Shape { field, .. } => field,
                    other => panic!("{other:?}"),
                })
                .collect()
        };

        // An unreadable usage keeps the tool call (review P2-3).
        let tool_use = json!({"type": "tool_use", "id": "t", "name": "Bash", "input": {}});
        for usage in [json!({}), json!({"input_tokens": null}), json!("SECRET")] {
            let (inbound, problems) = read(json!({"type": "assistant",
                "message": {"id": "m", "content": [tool_use.clone()], "usage": usage}}));
            let Inbound::Assistant(assistant) = inbound else {
                panic!("{inbound:?}");
            };
            assert_eq!(assistant.usage, None);
            assert!(matches!(
                assistant.content[..],
                [AssistantBlock::ToolUse { .. }]
            ));
            assert_eq!(problems.len(), 1, "{problems:?}");
        }

        // A bad block is left out; the good blocks stay. A tool use with no
        // input keeps the call with `null` input.
        let (inbound, problems) = read(json!({"type": "assistant", "message": {"content": [
            {"type": "tool_use", "name": "no id", "input": {}},
            "not an object",
            {"type": "tool_use", "id": "t2", "name": "Bash"},
            tool_use,
        ]}}));
        let Inbound::Assistant(assistant) = inbound else {
            panic!("{inbound:?}");
        };
        assert_eq!(assistant.message_id, None);
        assert_eq!(
            assistant.content,
            vec![
                AssistantBlock::ToolUse {
                    id: "t2".into(),
                    name: "Bash".into(),
                    input: Value::Null
                },
                AssistantBlock::ToolUse {
                    id: "t".into(),
                    name: "Bash".into(),
                    input: json!({})
                },
            ]
        );
        assert_eq!(
            fields(problems),
            ["id", "message.content", "message.content.input"]
        );

        // In a user line with two results, a bad block does not drop the
        // good one. An unreadable `is_error` is an error result.
        let (inbound, problems) = read(json!({"type": "user", "message": {"content": [
            {"type": "tool_result", "content": "no id"},
            {"type": "tool_result", "tool_use_id": "a", "is_error": "SECRET", "content": [
                {"type": "text", "text": "kept"}, {"type": "text"}]},
        ]}}));
        let Inbound::User(user) = inbound else {
            panic!("{inbound:?}");
        };
        assert_eq!(
            user.content,
            vec![UserBlock::ToolResult {
                tool_use_id: "a".into(),
                is_error: true,
                content: ToolResultContent::Blocks(vec![ResultBlock::Text(
                    "kept".to_owned().into()
                )]),
            }]
        );
        assert_eq!(fields(problems), ["tool_use_id", "text", "is_error"]);

        // A result keeps its judgement fields and loses only the bad ones.
        let (inbound, problems) = read(json!({"type": "result", "is_error": false,
            "terminal_reason": "completed", "usage": {"input_tokens": "x"},
            "result": 4, "user_message_uuids": [1], "subtype": [], "session_id": {}}));
        let Inbound::Result(result) = inbound else {
            panic!("{inbound:?}");
        };
        assert!(!result.is_error);
        assert_eq!(result.terminal_reason.as_deref(), Some("completed"));
        assert_eq!(
            (result.usage, result.result, result.user_message_uuids),
            (None, None, None)
        );
        assert_eq!(problems.len(), 5, "{problems:?}");

        // `system/init` with unreadable route fields and servers: absent, which
        // makes the route signal and the bus check fail.
        let (inbound, problems) = read(json!({"type": "system", "subtype": "init",
            "session_id": "s", "apiKeySource": 1, "served_by_anthropic": "yes",
            "mcp_servers": [{"name": "room"}, {"name": "room", "status": "connected"}]}));
        assert_eq!(
            inbound,
            Inbound::System(System::Init(SystemInit {
                session_id: "s".into(),
                api_key_source: None,
                served_by_anthropic: None,
                // One entry that cannot be read makes the whole list
                // unreadable (#140): fail closed.
                mcp_servers: None,
                msg_lifecycle: false,
                user_message_uuids: Vec::new(),
            }))
        );
        assert_eq!(problems.len(), 3, "{problems:?}");

        // `capabilities` (issue #201): one bad or too long item does not
        // hide `msg_lifecycle_v1`; a list with no such item, a list that is
        // not a list, and no list give `false`.
        let long = "c".repeat(300);
        for (capabilities, expected) in [
            (json!(["a", 5, long, {}, MSG_LIFECYCLE_CAPABILITY]), true),
            (json!(["a", "msg_lifecycle_v2"]), false),
            (json!(MSG_LIFECYCLE_CAPABILITY), false),
            (Value::Null, false),
        ] {
            let mut line = json!({"type": "system", "subtype": "init", "session_id": "s"});
            if !capabilities.is_null() {
                line["capabilities"] = capabilities.clone();
            }
            let (inbound, _) = read(line);
            let Inbound::System(System::Init(init)) = inbound else {
                panic!("not an init: {capabilities}");
            };
            assert_eq!(init.msg_lifecycle, expected, "{capabilities}");
        }

        // A compaction boundary is a compaction also with bad metadata.
        for (metadata, trigger, problem_count) in [
            (
                json!({"trigger": "idle", "pre_tokens": 5}),
                CompactTrigger::Other,
                0,
            ),
            (json!({"pre_tokens": "x"}), CompactTrigger::Other, 2),
            (json!("SECRET"), CompactTrigger::Other, 1),
        ] {
            let (inbound, problems) = read(json!({"type": "system",
                "subtype": "compact_boundary", "compact_metadata": metadata}));
            let Inbound::System(System::CompactBoundary { trigger: got, .. }) = inbound else {
                panic!("{inbound:?}");
            };
            assert_eq!(got, trigger);
            assert_eq!(problems.len(), problem_count, "{problems:?}");
        }

        // A control error keeps its request ID; its text holds no token.
        // Issue #361: a token is in the token format (64 lowercase hex).
        let token = "5ec7".repeat(16);
        let (inbound, _) = read(json!({"type": "control_response", "response": {
            "subtype": "error", "request_id": "r",
            "error": format!("no http://h/mcp/{token} here"),
            "error_code": format!("a code with {token}")}}));
        let Inbound::ControlResponse(reply) = inbound else {
            panic!("{inbound:?}");
        };
        let failure = reply.outcome.clone().unwrap_err();
        assert_eq!(failure.message, "no http://h/mcp/<token> here");
        assert_eq!(failure.code.as_deref(), Some("<other>"));
        assert!(!format!("{reply:?}").contains(&token));
    }

    #[test]
    fn redact_and_truncate_keep_the_text_safe() {
        // Issue #361: only a part in the token format changes; a normal
        // path stays.
        let token = "5ec7".repeat(16);
        assert_eq!(
            redact_token_paths(&format!(
                "a http://127.0.0.1:9/mcp/{token} (x) /mcp/{token}\"g"
            )),
            "a http://127.0.0.1:9/mcp/<token> (x) /mcp/<token>\"g"
        );
        assert_eq!(redact_token_paths("/mcp/"), "/mcp/");
        assert_eq!(redact_token_paths("src/mcp/server.rs"), "src/mcp/server.rs");
        assert_eq!(truncate("short", 10), "short");
        let cut = truncate(&"é".repeat(100), 11);
        assert!(cut.len() <= 11 && cut.ends_with('…'), "{cut}");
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
                content: ToolResultContent::Text("refused".to_owned().into())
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
                    ResultBlock::Text("a".to_owned().into()),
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
        // Content of a wrong type degrades to no content: the result stays.
        let (inbound, problems) = read_line(&line(json!(7)).to_string()).unwrap();
        assert_eq!(
            content(inbound),
            vec![UserBlock::ToolResult {
                tool_use_id: "t1".into(),
                is_error: false,
                content: ToolResultContent::Empty
            }]
        );
        assert_eq!(problems.len(), 1);
    }

    #[test]
    fn the_debug_output_of_a_control_response_holds_no_payload() {
        let line = json!({"type": "control_response", "response": {"subtype": "success",
            "request_id": "r1", "response": {"account": {"email": "SECRET-MAIL",
                "apiProvider": "SECRET"}}}});
        let Inbound::ControlResponse(reply) = parse(line).unwrap() else {
            panic!("not a control response");
        };
        assert_eq!(reply.request_id, "r1");
        let account = &reply.outcome.as_ref().unwrap()["account"];
        assert_eq!(account["apiProvider"], "SECRET");
        // #109: the payload schema keeps no e-mail address at all.
        assert_eq!(account["email"], Value::Null);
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

    /// #109: the parse keeps only the keys that the readers use. A key that
    /// no reader uses is not kept and counts no value, at any depth.
    #[test]
    fn the_pruned_parse_keeps_only_the_keys_that_the_readers_use() {
        let line = json!({"type": "assistant", "wire_tool_inputs": {"t": {"a": 1}},
            "tool_use_meta": [1, 2], "message": {"id": "m", "model": "x", "stop": "end",
            "content": [{"type": "text", "text": "the reply", "citations": []},
                {"type": "tool_use", "id": "t", "name": "B", "input": {"a": [1, {"b": "c"}]},
                    "caller": {"type": "direct"}}]}});
        let value = pruned(&line.to_string()).unwrap();
        assert_eq!(
            value,
            json!({"type": "assistant", "message": {"id": "m", "model": "x",
                "content": [{"type": "text", "text": "the reply"},
                    {"type": "tool_use", "id": "t", "name": "B",
                        "input": {"a": [1, {"b": "c"}]}}]}})
        );
        // A list or an object where the rule wants a scalar stays visible as
        // an empty one; a scalar where it wants an object stays as it is.
        let value = pruned(r#"{"type":["x"],"message":5,"status":{"a":1}}"#).unwrap();
        assert_eq!(value, json!({"type": [], "message": 5, "status": {}}));
        // `local_command` keeps only its presence.
        let value = pruned(r#"{"local_command":{"big":[1,2,3]}}"#).unwrap();
        assert_eq!(value, json!({"local_command": true}));
        let value = pruned(r#"{"local_command":null}"#).unwrap();
        assert_eq!(value, json!({"local_command": null}));
        // A text that the parser only cuts keeps its first bytes.
        let long = "é".repeat(MAX_KEPT_TEXT_BYTES);
        let value = pruned(&json!({"result": long}).to_string()).unwrap();
        let kept = value["result"].as_str().unwrap();
        assert!(kept.len() <= MAX_KEPT_TEXT_BYTES && long.starts_with(kept));
        // #459, issue 5 (c): the text of a text block keeps its first
        // `MAX_KEPT_LONG_TEXT_BYTES`.
        let long = "é".repeat(MAX_KEPT_LONG_TEXT_BYTES);
        let value =
            pruned(&json!({"message": {"content": [{"type": "text", "text": long}]}}).to_string())
                .unwrap();
        let kept = value["message"]["content"][0]["text"].as_str().unwrap();
        assert!(
            kept.len() <= MAX_KEPT_LONG_TEXT_BYTES && kept.len() + 2 > MAX_KEPT_LONG_TEXT_BYTES
        );
        assert!(long.starts_with(kept));
        // A user message text is not kept.
        let value = pruned(r#"{"message":{"content":"a long prompt text"}}"#).unwrap();
        assert_eq!(value, json!({"message": {"content": ""}}));
    }

    /// #109, review P2-1: a `user` line with a large diff in
    /// `tool_use_result` keeps its tool result.
    #[test]
    fn a_large_unread_key_does_not_drop_the_line() {
        let lines: Vec<String> = (0..70_000).map(|i| format!("+line {i}")).collect();
        let line = json!({"type": "user", "message": {"role": "user", "content": [
            {"type": "tool_result", "tool_use_id": "t", "content": "ok"}]},
            "tool_use_result": {"type": "update",
                "structuredPatch": [{"oldStart": 1, "lines": lines}]}});
        let (inbound, problems) = read_line(&line.to_string()).unwrap();
        assert!(problems.is_empty());
        let Inbound::User(user) = inbound else {
            panic!("{inbound:?}");
        };
        assert_eq!(
            user.content,
            [UserBlock::ToolResult {
                tool_use_id: "t".into(),
                is_error: false,
                content: ToolResultContent::Text("ok".to_owned().into())
            }]
        );
    }

    /// #109: a tool input and a control payload are kept within one budget
    /// for each line. A cut shows `TOOL_INPUT_CUT_MARK`.
    #[test]
    fn a_large_tool_input_is_cut_with_a_mark() {
        let small = json!({"file_path": "/x", "content": "short"});
        let big = "y".repeat(MAX_KEPT_VALUE_BYTES * 2);
        // The keys in the order of the CLI: `json!` would sort them.
        let line = format!(
            r#"{{"type":"assistant","message":{{"id":"m","content":[{{"type":"tool_use","id":"t1","name":"Write","input":{small}}},{{"type":"tool_use","id":"t2","name":"Write","input":{{"file_path":"/y","content":"{big}","after":[1,2]}}}},{{"type":"tool_use","id":"t3","name":"Write","input":{{"a":1}}}}]}}}}"#
        );
        let (inbound, _) = read_line(&line).unwrap();
        let Inbound::Assistant(assistant) = inbound else {
            panic!("{inbound:?}");
        };
        let inputs: Vec<&Value> = assistant
            .content
            .iter()
            .map(|block| match block {
                AssistantBlock::ToolUse { input, .. } => input,
                other => panic!("{other:?}"),
            })
            .collect();
        assert_eq!(*inputs[0], small);
        // The second input keeps its path and the start of the text.
        assert_eq!(inputs[1]["file_path"], "/y");
        let content = inputs[1]["content"].as_str().unwrap();
        assert!(content.ends_with(TOOL_INPUT_CUT_MARK), "{}", &content[..20]);
        assert!(content.len() < MAX_KEPT_VALUE_BYTES);
        assert_eq!(inputs[1][TOOL_INPUT_CUT_MARK], true);
        // The budget is for the line: the third input is cut also.
        assert_eq!(*inputs[2], json!(TOOL_INPUT_CUT_MARK));
        // Nested objects cost their nodes, so a deep input is cut early.
        let nested = format!("{}0{}", r#"{"a":"#.repeat(100), "}".repeat(100));
        let items = vec![nested.as_str(); 5000].join(",");
        let line = format!(
            r#"{{"type":"assistant","message":{{"id":"m","content":[{{"type":"tool_use","id":"t","name":"B","input":[{items}]}}]}}}}"#
        );
        let (inbound, _) = read_line(&line).unwrap();
        let Inbound::Assistant(assistant) = inbound else {
            panic!("{inbound:?}");
        };
        let AssistantBlock::ToolUse { input, .. } = &assistant.content[0] else {
            panic!("{assistant:?}");
        };
        let items = input.as_array().unwrap();
        assert!(items.len() < 5000, "{}", items.len());
        assert_eq!(items.last().unwrap(), TOOL_INPUT_CUT_MARK);
    }

    /// #109: a line that keeps more values than `MAX_LINE_VALUES` is
    /// refused, and a line at the limit is read.
    #[test]
    fn a_line_with_too_many_kept_values_is_refused() {
        let line = |blocks: usize| {
            format!(
                r#"{{"type":"assistant","message":{{"id":"m","content":[{}]}}}}"#,
                vec!["0"; blocks].join(",")
            )
        };
        // The line, `type`, the message, `id` and the content list keep 5
        // values. Each bad block keeps one.
        let at_limit = line(MAX_LINE_VALUES - 5);
        let read = read_line_counted(&at_limit).unwrap();
        assert_eq!(read.problems.len(), MAX_PROBLEMS_PER_LINE);
        assert_eq!(
            read.dropped_problems,
            MAX_LINE_VALUES - 5 - MAX_PROBLEMS_PER_LINE
        );
        assert_eq!(
            read_line(&line(MAX_LINE_VALUES - 4)).unwrap_err(),
            ProtocolError::TooManyValues {
                limit: MAX_LINE_VALUES
            }
        );
        // The hostile line of the review: 5 000 000 bad blocks in 10 MB.
        assert!(matches!(
            read_line(&line(5_000_000)),
            Err(ProtocolError::TooManyValues { .. })
        ));
    }

    /// #109: an empty ID is not an ID: the block is unreadable, so no event
    /// gets an empty ID.
    #[test]
    fn a_block_with_an_empty_id_is_unreadable() {
        let (inbound, problems) = read_line(
            &json!({"type": "assistant", "message": {"id": "m", "content": [
                {"type": "tool_use", "id": "", "name": "Bash", "input": {}},
                {"type": "tool_use", "id": "t", "name": "Bash", "input": {}}]}})
            .to_string(),
        )
        .unwrap();
        let Inbound::Assistant(assistant) = inbound else {
            panic!("{inbound:?}");
        };
        assert_eq!(assistant.content.len(), 1);
        assert_eq!(
            problems,
            [ProtocolError::Shape {
                what: ASSISTANT,
                field: "id"
            }]
        );
        let (inbound, problems) = read_line(
            &json!({"type": "user", "message": {"content": [
                {"type": "tool_result", "tool_use_id": "", "content": "x"}]}})
            .to_string(),
        )
        .unwrap();
        let Inbound::User(user) = inbound else {
            panic!("{inbound:?}");
        };
        assert!(user.content.is_empty());
        assert_eq!(
            problems,
            [ProtocolError::Shape {
                what: USER,
                field: "tool_use_id"
            }]
        );
    }

    /// #109: the error text of a control reply is cut to `MAX_ERROR_BYTES`,
    /// at a character boundary.
    #[test]
    fn a_control_error_text_is_cut() {
        let long = "é".repeat(MAX_ERROR_BYTES);
        let Inbound::ControlResponse(reply) = parse(json!({"type": "control_response",
            "response": {"subtype": "error", "request_id": "r", "error": long}}))
        .unwrap() else {
            panic!("not a control response");
        };
        let message = reply.outcome.unwrap_err().message;
        assert!(message.len() <= MAX_ERROR_BYTES, "{}", message.len());
        assert!(message.ends_with('…'));
        assert!(long.starts_with(message.trim_end_matches('…')));
    }

    // ---------------------------------------------------------------------
    // Round 2 of the review of PR #124
    // ---------------------------------------------------------------------

    fn fixture_dir() -> std::path::PathBuf {
        std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/claude-2.1.335")
    }

    /// The recorded `initialize` reply, with the rows of `commands` and of
    /// `agents` replaced, in the key order of the CLI (`commands` and
    /// `agents` come before `models` and `account`).
    fn initialize_reply(commands: usize, agents: usize, description: usize) -> String {
        let path = fixture_dir().join("turn-control/initialize/stdout.jsonl");
        let text = std::fs::read_to_string(path).unwrap();
        let line = text.lines().next().unwrap();
        let rows = |key: &str| {
            let start = line.find(&format!("\"{key}\":[")).unwrap() + key.len() + 4;
            let mut depth = 1;
            let mut end = start;
            for (index, byte) in line[start..].bytes().enumerate() {
                match byte {
                    b'[' => depth += 1,
                    b']' => depth -= 1,
                    _ => {}
                }
                if depth == 0 {
                    end = start + index;
                    break;
                }
            }
            (start, end)
        };
        let (command_start, command_end) = rows("commands");
        let command_rows: Vec<&str> =
            vec![&line[command_start..command_end]; commands.div_ceil(70)];
        let (agent_start, agent_end) = rows("agents");
        assert!(command_end < agent_start);
        let agent_rows: Vec<String> = (0..agents)
            .map(|index| {
                format!(
                    r#"{{"name":"agent-{index}","description":"{}"}}"#,
                    "d".repeat(description)
                )
            })
            .collect();
        let agent_rows = if agents == 0 {
            line[agent_start..agent_end].to_owned()
        } else {
            agent_rows.join(",")
        };
        let reply = format!(
            "{}{}{}{}{}",
            &line[..command_start],
            command_rows.join(","),
            &line[command_end..agent_start],
            agent_rows,
            &line[agent_end..]
        );
        let models_at = reply.find("\"models\":").unwrap();
        assert!(reply.find("\"commands\":").unwrap() < models_at);
        assert!(reply.find("\"agents\":").unwrap() < models_at);
        reply
    }

    /// Review P1-1: many commands or agents before `account` and `models` do
    /// not cut the reply. The payload keeps only the keys that a reader
    /// uses.
    #[test]
    fn a_large_initialize_reply_keeps_the_account_and_the_models() {
        use super::super::parser::{models_from_initialize, route_from_account};
        for (commands, agents, description) in
            [(70, 0, 0), (750, 0, 0), (1000, 0, 0), (70, 300, 3000)]
        {
            let line = initialize_reply(commands, agents, description);
            let (inbound, problems) = read_line(&line).unwrap();
            assert!(problems.is_empty(), "{commands}/{agents}: {problems:?}");
            let Inbound::ControlResponse(reply) = inbound else {
                panic!("{inbound:?}");
            };
            let payload = reply.outcome.unwrap();
            assert_eq!(
                route_from_account(&payload["account"], crate::model::Route::Subscription),
                Ok(crate::model::Route::Subscription),
                "{commands} commands, {agents} agents ({} bytes)",
                line.len()
            );
            assert!(!models_from_initialize(&payload).unwrap().is_empty());
            // Each other key is skipped: also the e-mail address.
            let keys: Vec<&String> = payload.as_object().unwrap().keys().collect();
            assert_eq!(keys, ["account", "models"], "{keys:?}");
            assert_eq!(payload["account"]["email"], Value::Null);
            assert_eq!(payload["account"]["subscriptionType"], true);
        }
    }

    /// Review round 3, P2-1: each row of `docs/drivers.md`, "Claude Code: the
    /// signals", in the recorded `initialize` reply. The route keys go
    /// through the payload schema, so a schema that drops one of them fails
    /// here.
    #[test]
    fn each_route_row_reads_the_same_through_the_payload_schema() {
        use super::super::parser::{RouteProblem, route_from_account};
        use crate::model::Route;
        let path = fixture_dir().join("turn-control/initialize/stdout.jsonl");
        let text = std::fs::read_to_string(path).unwrap();
        let line = text.lines().next().unwrap();
        let start = line.find("\"account\":{").unwrap() + "\"account\":".len();
        let end = start + line[start..].find('}').unwrap() + 1;
        let rows = [
            (
                json!({"apiProvider": "firstParty", "email": "a@b.c", "organization": "Org",
                    "subscriptionType": "<plan>"}),
                Ok(Route::Subscription),
            ),
            (
                json!({"apiProvider": "firstParty", "apiKeySource": "ANTHROPIC_API_KEY",
                    "tokenSource": "claude.ai"}),
                Err(RouteProblem::ApiKey("ANTHROPIC_API_KEY".into())),
            ),
            (
                json!({"apiProvider": "firstParty", "tokenSource": "ANTHROPIC_AUTH_TOKEN"}),
                Err(RouteProblem::Token("ANTHROPIC_AUTH_TOKEN".into())),
            ),
            (
                json!({"apiProvider": "firstParty", "tokenSource": "CLAUDE_CODE_OAUTH_TOKEN"}),
                Err(RouteProblem::Token("CLAUDE_CODE_OAUTH_TOKEN".into())),
            ),
            (
                json!({"apiProvider": "firstParty", "apiKeySource": "apiKeyHelper",
                    "tokenSource": "apiKeyHelper"}),
                Err(RouteProblem::ApiKey("apiKeyHelper".into())),
            ),
            (
                json!({"apiProvider": "bedrock"}),
                Err(RouteProblem::OtherProvider("bedrock".into())),
            ),
            (
                json!({"apiProvider": "vertex"}),
                Err(RouteProblem::OtherProvider("vertex".into())),
            ),
            (
                json!({"apiProvider": "firstParty", "tokenSource": "none"}),
                Err(RouteProblem::NoCredential),
            ),
            (
                json!({"apiProvider": "firstParty", "apiKeySource": "ANTHROPIC_API_KEY",
                    "tokenSource": "none"}),
                Err(RouteProblem::ApiKey("ANTHROPIC_API_KEY".into())),
            ),
        ];
        for (account, expected) in rows {
            let reply = format!("{}{account}{}", &line[..start], &line[end..]);
            let (inbound, problems) = read_line(&reply).unwrap();
            assert!(problems.is_empty(), "{account}: {problems:?}");
            let Inbound::ControlResponse(reply) = inbound else {
                panic!("{inbound:?}");
            };
            let payload = reply.outcome.unwrap();
            assert_eq!(
                route_from_account(&payload["account"], crate::model::Route::Subscription),
                expected,
                "{account}"
            );
            // The account keeps no identity: no e-mail address, no
            // organization, no plan text.
            let kept = &payload["account"];
            assert_eq!(kept["email"], Value::Null, "{account}");
            assert_eq!(kept["organization"], Value::Null, "{account}");
            assert!(!kept.to_string().contains("<plan>"), "{account}");
        }
    }

    /// Review round 3, P2-1 and P3-2: an `mcp_status` entry keeps only
    /// `name`, `status` and `error`. The error keeps at most
    /// `MAX_KEPT_TEXT_BYTES`, with each bus URL path redacted at the parse:
    /// the member token is not kept.
    #[test]
    fn an_mcp_status_entry_keeps_no_token() {
        let long = "e".repeat(3 * MAX_KEPT_TEXT_BYTES);
        // Issue #361: a token in the token format.
        let token = "5ec7".repeat(16);
        let line = json!({"type": "control_response", "response": {"subtype": "success",
            "request_id": "mcp-0", "response": {"mcpServers": [
                {"name": "room", "status": "failed",
                    "error": format!("SSE error at http://127.0.0.1:4100/mcp/{token} (ECONNREFUSED)"),
                    "config": {"type": "http", "url": format!("http://127.0.0.1:4100/mcp/{token}")},
                    "serverInfo": {"name": "room-test"}, "tools": [{"name": "send"}]},
                {"name": "other", "status": "failed", "error": long}]}}});
        let (inbound, problems) = read_line(&line.to_string()).unwrap();
        assert!(problems.is_empty(), "{problems:?}");
        let Inbound::ControlResponse(reply) = inbound else {
            panic!("{inbound:?}");
        };
        let payload = reply.outcome.unwrap();
        assert!(!payload.to_string().contains(&token), "{payload}");
        let first = payload["mcpServers"][0].as_object().unwrap();
        let keys: Vec<&String> = first.keys().collect();
        assert_eq!(keys, ["error", "name", "status"]);
        assert_eq!(
            first["error"],
            "SSE error at http://127.0.0.1:4100/mcp/<token> (ECONNREFUSED)"
        );
        let error = payload["mcpServers"][1]["error"].as_str().unwrap();
        assert!(error.len() <= MAX_KEPT_TEXT_BYTES, "{}", error.len());
        // `bus_status` redacts again with no second mark.
        let status = super::super::parser::bus_status(&payload, "room").unwrap();
        assert_eq!(
            format!("{:?}", status.state),
            "Failed { error: Some(\"SSE error at http://127.0.0.1:4100/mcp/<token> (ECONNREFUSED)\") }"
        );
    }

    /// Review P2-2: an ID that is longer than the limit is refused, not cut. A
    /// cut could make two IDs equal. An ID at the limit is kept.
    #[test]
    fn an_over_long_id_is_refused() {
        let id = |len: usize, last: char| format!("{}{last}", "a".repeat(len - 1));
        for (len, kept) in [
            (MAX_KEPT_NAME_BYTES, true),
            (MAX_KEPT_NAME_BYTES + 1, false),
            (267, false),
        ] {
            let line = json!({"type": "assistant", "message": {"id": "m", "content": [
                {"type": "tool_use", "id": id(len, 'x'), "name": "B", "input": {}}]}});
            let (inbound, problems) = read_line(&line.to_string()).unwrap();
            let Inbound::Assistant(assistant) = inbound else {
                panic!("{inbound:?}");
            };
            assert_eq!(assistant.content.len(), usize::from(kept), "{len}");
            assert_eq!(problems.len(), usize::from(!kept), "{len}");
            let line = json!({"type": "user", "message": {"content": [
                {"type": "tool_result", "tool_use_id": id(len, 'y'), "content": "ok"}]}});
            let (inbound, _) = read_line(&line.to_string()).unwrap();
            let Inbound::User(user) = inbound else {
                panic!("{inbound:?}");
            };
            assert_eq!(user.content.len(), usize::from(kept), "{len}");
        }
        let long = "s".repeat(300);
        for line in [
            json!({"type": "system", "subtype": "init", "session_id": long}),
            json!({"type": "control_response", "response": {"subtype": "success",
                "request_id": long}}),
            json!({"type": "command_lifecycle", "command_uuid": long, "state": "started"}),
        ] {
            assert!(
                matches!(parse(line.clone()), Err(ProtocolError::Shape { .. })),
                "{line}"
            );
        }
    }

    /// Review P3-1: an input that fits the budget exactly has no cut mark. One
    /// more item has the mark.
    #[test]
    fn an_input_that_fits_the_budget_has_no_cut_mark() {
        let read = |input: &str| {
            let line = format!(
                r#"{{"type":"assistant","message":{{"id":"m","content":[{{"type":"tool_use","id":"t","name":"B","input":{input}}}]}}}}"#
            );
            let (inbound, problems) = read_line(&line).unwrap();
            let Inbound::Assistant(assistant) = inbound else {
                panic!("{inbound:?}");
            };
            let AssistantBlock::ToolUse { input, .. } = assistant.content[0].clone() else {
                panic!("{assistant:?}");
            };
            (input, problems)
        };
        // A list of one string uses the budget exactly: the list and the
        // string take one value each, and the string its bytes.
        let exact = "s".repeat(MAX_KEPT_VALUE_BYTES - 2 * VALUE_COST);
        let (input, problems) = read(&format!(r#"["{exact}"]"#));
        assert_eq!(input, json!([exact]));
        assert!(problems.is_empty());
        let (input, problems) = read(&format!(r#"["{exact}",1]"#));
        assert_eq!(input, json!([exact, TOOL_INPUT_CUT_MARK]));
        assert_eq!(
            problems,
            [ProtocolError::Cut {
                limit: MAX_KEPT_VALUE_BYTES
            }]
        );
        // The same for an object: its last entry fits exactly.
        let key_room = MAX_KEPT_VALUE_BYTES - 2 * VALUE_COST - OBJECT_COST - ENTRY_COST - 1;
        let (input, problems) = read(&format!(r#"{{"k":"{}"}}"#, "v".repeat(key_room)));
        assert_eq!(input["k"].as_str().unwrap().len(), key_room);
        assert!(problems.is_empty());
        let (input, problems) = read(&format!(r#"{{"k":"{}","l":1}}"#, "v".repeat(key_room)));
        assert_eq!(input[TOOL_INPUT_CUT_MARK], true);
        assert_eq!(problems.len(), 1);
        // A key that does not fit is not kept, not even in part.
        let (input, _) = read(&format!(
            r#"{{"{}":1}}"#,
            "k".repeat(2 * MAX_KEPT_VALUE_BYTES)
        ));
        assert_eq!(input, json!({TOOL_INPUT_CUT_MARK: true}));
    }

    /// Review P3-2: a cut inside a character of 3 bytes moves back to the
    /// start of the character, at each limit.
    #[test]
    fn a_cut_inside_a_character_keeps_whole_characters() {
        // `€` has 3 bytes: no kept size here but one is a multiple of 3.
        // #490: a tool result text keeps `MAX_KEPT_RESULT_BYTES` and the count
        // of the other bytes. The `x` moves the cut into a character.
        let euros = format!("x{}", "€".repeat(MAX_KEPT_RESULT_BYTES));
        let line = json!({"type": "user", "message": {"content": [
            {"type": "tool_result", "tool_use_id": "t", "content": euros}]}});
        let (inbound, _) = read_line(&line.to_string()).unwrap();
        let Inbound::User(user) = inbound else {
            panic!("{inbound:?}");
        };
        let UserBlock::ToolResult {
            content: ToolResultContent::Text(kept),
            ..
        } = &user.content[0]
        else {
            panic!("{user:?}");
        };
        assert!(
            kept.text.len() < MAX_KEPT_RESULT_BYTES && kept.text.len() > MAX_KEPT_RESULT_BYTES - 3
        );
        assert_eq!(kept.text.len() + kept.missing, euros.len());
        assert!(euros.starts_with(kept.text.as_str()));
        let big = "€".repeat(MAX_KEPT_VALUE_BYTES);
        let line = json!({"type": "assistant", "message": {"id": "m", "content": [
            {"type": "tool_use", "id": "t", "name": "B", "input": [big]}]}});
        let (inbound, _) = read_line(&line.to_string()).unwrap();
        let Inbound::Assistant(assistant) = inbound else {
            panic!("{inbound:?}");
        };
        let AssistantBlock::ToolUse { input, .. } = &assistant.content[0] else {
            panic!("{assistant:?}");
        };
        let text = input[0].as_str().unwrap();
        let head = text.strip_suffix(TOOL_INPUT_CUT_MARK).unwrap();
        assert!(big.starts_with(head));
        assert_eq!(head.len() % 3, 0);
        assert!(prefix(Cow::Borrowed("a€"), 2) == "a");
    }

    /// Review P3-3: the schema keeps each key that a reader uses. Each recorded
    /// line gives the same result with the pruned parse and with a full
    /// parse (for a control reply: the same results of its readers).
    #[test]
    fn the_schema_keeps_each_key_that_a_reader_uses() {
        use super::super::parser::{bus_status, models_from_initialize, route_from_account};
        let mut files = Vec::new();
        let mut dirs = vec![fixture_dir()];
        while let Some(dir) = dirs.pop() {
            for entry in std::fs::read_dir(dir).unwrap() {
                let path = entry.unwrap().path();
                if path.is_dir() {
                    dirs.push(path);
                } else if path.extension().is_some_and(|ext| ext == "jsonl") {
                    files.push(path);
                }
            }
        }
        let mut lines = 0;
        for file in files {
            for line in std::fs::read_to_string(&file).unwrap().lines() {
                let Ok(Value::Object(full)) = serde_json::from_str::<Value>(line) else {
                    continue;
                };
                lines += 1;
                let mut full_problems = Problems::default();
                let full = read_map(full, &mut full_problems);
                let pruned = read_line_counted(line);
                match (full, pruned) {
                    (Ok(Inbound::ControlResponse(full)), Ok(read)) => {
                        let Inbound::ControlResponse(pruned) = read.inbound else {
                            panic!("{}", file.display());
                        };
                        assert_eq!(full.request_id, pruned.request_id);
                        match (full.outcome, pruned.outcome) {
                            (Ok(full), Ok(pruned)) => {
                                assert_eq!(
                                    route_from_account(
                                        &full["account"],
                                        crate::model::Route::Subscription
                                    ),
                                    route_from_account(
                                        &pruned["account"],
                                        crate::model::Route::Subscription
                                    )
                                );
                                assert_eq!(
                                    models_from_initialize(&full).ok(),
                                    models_from_initialize(&pruned).ok()
                                );
                                assert_eq!(
                                    bus_status(&full, "room").ok(),
                                    bus_status(&pruned, "room").ok()
                                );
                            }
                            (full, pruned) => assert_eq!(full.err(), pruned.err()),
                        }
                    }
                    (Ok(full), Ok(read)) => {
                        assert_eq!(full, read.inbound, "{}", file.display());
                        assert_eq!(full_problems.kept, read.problems, "{}", file.display());
                    }
                    (full, pruned) => {
                        assert_eq!(full.err(), pruned.err(), "{}", file.display());
                    }
                }
            }
        }
        assert!(lines > 1000, "{lines} lines");
    }
}
