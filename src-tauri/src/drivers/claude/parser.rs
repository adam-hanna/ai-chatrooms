//! The parser of one Claude Code session: it turns the stdout lines of the CLI
//! into `DriverEvent` values and internal signals. No process and no I/O
//! (PRD 6.1, PRD 6.2; `docs/drivers.md`, "Observed events to `DriverEvent`").
//!
//! The driver (issue #66) owns one [`StreamParser`] for each process:
//!
//! 1. Before it writes a user message, it calls [`StreamParser::on_prompt`]
//!    and gets the turn ID. It writes the line of
//!    [`user_message`](super::protocol::user_message) with the input ID as
//!    the `uuid`. The turn starts later: the parser gives its `TurnStarted`
//!    at the `command_lifecycle` `started` line of that `uuid` (issue #201).
//! 2. For each stdout line, it calls [`StreamParser::on_line`] and handles
//!    each [`Parsed`] value in order.
//! 3. When the process exits, it calls [`StreamParser::on_exit`].
//!
//! The rules (PRD 6.1):
//!
//! - Text comes only from `stream_event` `content_block_delta` `text_delta`
//!   of the main agent. The process must have `--include-partial-messages`.
//!   The `assistant` event repeats the text, so the parser never takes text
//!   from it.
//! - #490: the thinking summary comes only from `thinking_delta` of the main
//!   agent, by the same rule: the `thinking` block of the `assistant` event
//!   repeats it, and the pruned parse does not keep it. An empty delta gives
//!   no event (the CLI sends it with no `--thinking-display`). The thinking
//!   of a subagent gives no event.
//! - One `ToolCall` for each `tool_use` block. The CLI sends one `assistant`
//!   event for each content block, and the blocks of one reply have the same
//!   `message.id`. Thus the parser removes duplicates by the ID of the
//!   `tool_use` block: a filter by `message.id` alone drops each block after
//!   the first.
//! - `TurnCompleted` judges the `result` in the order of PRD 6.1:
//!   `terminal_reason`, then `is_error`, then `terminal_reason: "completed"`.
//!   Never `subtype` alone. `Error` and `Usage` come before it.
//! - A `system/init` comes on each turn. The parser gives it as
//!   [`Parsed::Init`] and never sends `SessionReady`: the driver sends it after
//!   the checks of `start` and `resume`.
//! - Synthetic and replayed events (for example the summary of a compaction)
//!   never become text or an event. From `system/status` `"compacting"` to
//!   the end of the compaction, no text and no `assistant` event become an
//!   event: no recording shows if the CLI streams the summary request.
//! - A tool call and a tool result of a subagent (`parent_tool_use_id` set)
//!   are events: they are work of the agent, for example a bus call. The
//!   context size of a subagent is not. #459, issue 5 (c): the text of a
//!   `text` block of an `assistant` event of a subagent is a `SubagentText`,
//!   cut to `MAX_SUBAGENT_TEXT_BYTES`. A text delta of a subagent is never an
//!   event: the `assistant` event is the one source of that text, so a CLI
//!   that also streams the deltas of a subagent gives no text twice. The CLI
//!   forwards the lines of a subagent only with `--forward-subagent-text`
//!   (`launch.rs`); the first recording of #466 (2.1.356, no flag) had none.
//! - A steered input that waits blocks the next prompt (see
//!   [`StreamParser::on_prompt`]).
//! - An unknown line is [`Parsed::Ignore`] with a debug log line that holds no
//!   content. A known line with an unknown shape is [`Parsed::Invalid`], never
//!   a guessed value. A line that the parser refuses as a whole (not JSON, not
//!   an object, too long, too many values) is [`Parsed::Lost`]: it can be the
//!   `result` of the turn, so the driver must know of it (#140). For a line
//!   that is too long or has too many values, the parser first reads its
//!   start ([`StreamParser::on_lost_line`], #170): a known type that is not
//!   `result` is not lost, and a `result` whose start tells the stop reason
//!   ends the turn.
//!
//! No log line of this module holds a value of a line.

use std::collections::HashSet;

use serde_json::Value;
use tracing::debug;

use super::protocol::{
    Assistant, AssistantBlock, CommandLifecycle, CompactTrigger, ControlRequest, ControlResponse,
    CutText, Fields, Inbound, LifecycleState, MAX_KEPT_RESULT_BYTES, McpServer, ProtocolError,
    REDACT_ROOM, RESULT_LINE, RateLimitInfo, ResultBlock, Stream, StreamEvent, System, SystemInit,
    ToolResultContent, TurnResult, User, UserBlock, plain_name, read_line_counted,
    read_mcp_servers, redact_token_paths, truncate,
};
use crate::bus_mcp::tokens::redact_json_texts;
use crate::drivers::{
    CompactionCause, DriverError, DriverEvent, DriverResult, ErrorKind, MAX_SUBAGENT_TEXT_BYTES,
    ModelInfo, StopReason, cut_tool_result,
};
use crate::model::{Effort, InputId, Route, SessionId, TurnId, UnixMillis};

/// The longest `ToolResult.summary`, in bytes.
pub const MAX_SUMMARY_BYTES: usize = crate::drivers::MAX_TOOL_RESULT_BYTES;

/// The longest `Error.message` and bus error text, in bytes.
pub use super::protocol::MAX_ERROR_BYTES;

/// The texts of a `result` that mean "login needed" (PRD 6.1, `Error.kind`).
const LOGIN_TEXTS: &[&str] = &[
    "Not logged in",
    "Login expired",
    "Login reached its time limit",
];

/// The texts of a failed `result` that name a rate or usage limit that a
/// wait ends (#217). The parser compares them in lower case, anywhere in the
/// text, with a typographic apostrophe read as `'`. Not tested: no recording
/// has a turn at a limit. Source: the vendor page `code.claude.com/docs/en/
/// errors` ("Usage limits", and the throttles), and the old form
/// `usage limit reached|<unix seconds>` of vibe-code (`docs/drivers.md`,
/// "Claude Code: expired login and rate limits"). A text with no window name
/// (for example "limit reached") is not in the list: `Context limit reached`
/// is a context error, and a wait does not end it.
const LIMIT_TEXTS: &[&str] = &[
    "you've hit your session limit",
    "you've hit your weekly limit",
    "you've hit your opus limit",
    "you've hit your sonnet limit",
    "you've hit your limit",
    "usage limit reached",
    "server is temporarily limiting requests",
    "request rejected (429)",
    "rate limit reached",
    "rate_limit_error",
    "too many requests",
    "api error: 429",
];

/// The texts of a failed `result` that a wait does not end, also with status
/// 429 or a refused `rate_limit_event` (#217, review round 1 of PR #235):
/// spend limits, budgets and usage credits (the user must act), and the
/// context errors (`Context limit reached`, `Prompt is too long`). The same
/// vendor page. On an organization with usage-based billing, a spend-limit
/// text says `usage limit` in place of `spend limit` (#237). Such a turn is
/// `Other`, so that its delivery can fail. A text of
/// [`WINDOW_RESET_TEXTS`] wins over this list.
const NOT_LIMIT_TEXTS: &[&str] = &[
    "spend limit",
    "individual usage limit",
    "monthly usage limit",
    "budget",
    "credit",
    "context limit",
    "prompt is too long",
];

/// M4 (#371), the API-key route: the texts of a failed `result` that say that
/// the API accepted the key and its account cannot pay. Tested live (the L5
/// run of 15 December 2026, Claude Code 2.1.341): an assistant line with
/// `error: "billing_error"`, HTTP 400, and the `result` "Credit balance is
/// too low"; a direct API request with the same valid key gave HTTP 400
/// "Your credit balance is too low to access the Anthropic API". Lower case,
/// at any place in the text.
const NO_CREDIT_TEXTS: &[&str] = &["credit balance is too low"];

/// M4 (#371), the API-key route: the start of the `result` of a key that the
/// API refused. Spike #32 (a bogus `ANTHROPIC_API_KEY`): an assistant line
/// with `error: "authentication_failed"`, then `api_error_status: 401` and
/// "Invalid API key · Fix external API key". Not tested live with a key that
/// was valid and then revoked.
const KEY_REFUSED_TEXTS: &[&str] = &["Invalid API key"];

/// The HTTP status of a refused credential, in `api_error_status`.
const STATUS_UNAUTHORIZED: u64 = 401;

/// The texts that name the reset of a plan window (#237, review round 2 of
/// PR #235). The vendor page (`code.claude.com/docs/en/errors`, "You've hit
/// your monthly spend limit") says: when a plan window ran out, the
/// spend-limit text also says when that window resets, for example
/// `· your session limit resets 3:45pm`, and access returns at that time.
/// Such a text is a limit, also when it names a spend limit or a budget. The
/// windows are those of "Usage limits": session, weekly, Opus and Sonnet. A
/// bare `resets` is not in the list: the gateway text `spend limit reached ·
/// resets Dec 1` needs the operator, so it stays `Other`.
const WINDOW_RESET_TEXTS: &[&str] = &[
    "your session limit resets",
    "your weekly limit resets",
    "your opus limit resets",
    "your sonnet limit resets",
];

/// The `status` values of a `rate_limit_event` that permit requests (vendor
/// documentation). Each other value is a limit (#217).
const ALLOWED_STATUSES: &[&str] = &["allowed", "allowed_warning"];

/// The HTTP status of a rate limit, in `api_error_status`.
const STATUS_TOO_MANY_REQUESTS: u64 = 429;

/// The `terminal_reason` values of an interrupted turn (PRD 6.1).
const INTERRUPT_REASONS: &[&str] = &["aborted_tools", "aborted_streaming"];

/// The `value` of the model row that the CLI uses with no `--model` flag. It is
/// an alias of the CLI, not a model name.
const DEFAULT_MODEL_VALUE: &str = "default";

/// The bytes of the start of a lost line that the driver keeps and reads
/// (issue #170). The reader reads the rest of the line and drops it.
pub const LOST_LINE_PREFIX_BYTES: usize = 8 * 1024;

/// The line types that give events of the turn. A lost line of one of these
/// types is not the end of the turn, and it shows that the turn runs, as its
/// readable form does: [`Parsed::LostEvents`].
const EVENT_TYPES: &[&str] = &["stream_event", "assistant", "user"];

/// The other line types that `protocol::read_map` knows, but `result`. A lost
/// line of one of these types is not the end of the turn. It does not show
/// that the turn runs: a `control_response` or a `command_lifecycle` line
/// can come after the `result`.
const OTHER_TYPES: &[&str] = &[
    "system",
    "control_response",
    "control_request",
    "control_cancel_request",
    "rate_limit_event",
    "command_lifecycle",
];

/// The subtype of a permission request of the CLI (M3).
pub const PERMISSION_REQUEST: &str = "can_use_tool";

/// The top-level fields that [`scan_lost_prefix`] found in the start of a
/// lost line. A field is `None` when the start does not hold its whole value.
#[derive(Debug, Default, Clone, PartialEq, Eq)]
pub struct LostPrefix {
    /// `type`.
    pub kind: Option<String>,
    pub subtype: Option<String>,
    /// `Some(None)`: `terminal_reason` is `null`.
    pub terminal_reason: Option<Option<String>>,
    pub is_error: Option<bool>,
    /// The key `local_command` is in the start.
    pub local_command: bool,
    /// The top-level `request_id` of a control request (#263).
    pub request_id: Option<String>,
    /// `subtype` of the top-level `request` object (#263).
    pub request_subtype: Option<String>,
    /// A key that the scan reads came two times: the scan stopped, and the
    /// line is not known.
    pub conflict: bool,
}

impl LostPrefix {
    /// The stop reason of a lost `result` by the order of PRD 6.1, when the
    /// start holds each field that the order needs: `terminal_reason`, then
    /// `is_error`, then `terminal_reason: "completed"`. `None`: not known.
    fn stop(&self) -> Option<StopReason> {
        if self.conflict || self.local_command {
            return None;
        }
        // `terminal_reason` comes first in the order: with no value of it,
        // the turn can be an interrupt.
        let reason = self.terminal_reason.as_ref()?.as_deref();
        if reason.is_some_and(|reason| INTERRUPT_REASONS.contains(&reason)) {
            return Some(StopReason::Interrupted);
        }
        if self.is_error? {
            return Some(StopReason::Failed);
        }
        Some(if reason == Some("completed") {
            StopReason::Completed
        } else {
            StopReason::Failed
        })
    }
}

/// Reads the top-level `type`, `subtype`, `terminal_reason`, `is_error` and
/// the key `local_command` from the start of a lost line (issue #170). The
/// scan is bounded by the length of `prefix`: it reads the bytes in one pass
/// with no recursion, keeps no value but these, and stops at the first byte
/// that is not JSON or at the end of the start. A value that the start cuts is not read.
/// No log line holds a value of the line.
pub fn scan_lost_prefix(prefix: &[u8]) -> LostPrefix {
    let mut facts = LostPrefix::default();
    let mut scan = Scan {
        bytes: prefix,
        at: 0,
    };
    // `None`: the start ended or is not JSON. The facts so far stay.
    let _ = scan.object(&mut facts);
    facts
}

/// A bounded reader of the start of one JSON object.
struct Scan<'a> {
    bytes: &'a [u8],
    at: usize,
}

impl<'a> Scan<'a> {
    fn space(&mut self) {
        while self
            .bytes
            .get(self.at)
            .is_some_and(|byte| matches!(byte, b' ' | b'\t' | b'\r' | b'\n'))
        {
            self.at += 1;
        }
    }

    fn peek(&mut self) -> Option<u8> {
        self.space();
        self.bytes.get(self.at).copied()
    }

    fn expect(&mut self, byte: u8) -> Option<()> {
        (self.peek()? == byte).then(|| self.at += 1)
    }

    /// A whole string, with its quotes, not decoded.
    fn raw_string(&mut self) -> Option<&'a [u8]> {
        if self.peek()? != b'"' {
            return None;
        }
        let start = self.at;
        self.at += 1;
        loop {
            match *self.bytes.get(self.at)? {
                b'\\' => self.at += 2,
                b'"' => {
                    self.at += 1;
                    return self.bytes.get(start..self.at);
                }
                _ => self.at += 1,
            }
        }
    }

    fn string(&mut self) -> Option<String> {
        serde_json::from_slice(self.raw_string()?).ok()
    }

    /// A number or a literal. It must end before the end of the start.
    fn scalar(&mut self) -> Option<&'a [u8]> {
        self.space();
        let start = self.at;
        while !matches!(
            *self.bytes.get(self.at)?,
            b',' | b'}' | b']' | b' ' | b'\t' | b'\r' | b'\n'
        ) {
            self.at += 1;
        }
        (self.at > start).then(|| &self.bytes[start..self.at])
    }

    /// Skips one whole value.
    fn skip(&mut self) -> Option<()> {
        match self.peek()? {
            b'"' => {
                self.raw_string()?;
            }
            b'{' | b'[' => {
                let mut depth = 0_usize;
                loop {
                    match *self.bytes.get(self.at)? {
                        b'"' => {
                            self.raw_string()?;
                            continue;
                        }
                        b'{' | b'[' => depth += 1,
                        b'}' | b']' => {
                            depth = depth.checked_sub(1)?;
                            if depth == 0 {
                                self.at += 1;
                                return Some(());
                            }
                        }
                        _ => {}
                    }
                    self.at += 1;
                }
            }
            _ => {
                self.scalar()?;
            }
        }
        Some(())
    }

    fn object(&mut self, facts: &mut LostPrefix) -> Option<()> {
        self.expect(b'{')?;
        if self.peek()? == b'}' {
            return Some(());
        }
        loop {
            let key = self.raw_string()?;
            self.expect(b':')?;
            match key {
                b"\"type\"" => set(&mut facts.kind, self.string()?, &mut facts.conflict)?,
                b"\"subtype\"" => {
                    set(&mut facts.subtype, self.string()?, &mut facts.conflict)?;
                }
                b"\"is_error\"" => {
                    let value = match self.scalar()? {
                        b"true" => true,
                        b"false" => false,
                        _ => return None,
                    };
                    set(&mut facts.is_error, value, &mut facts.conflict)?;
                }
                b"\"terminal_reason\"" => {
                    let value = if self.peek()? == b'"' {
                        Some(self.string()?)
                    } else if self.scalar()? == b"null" {
                        None
                    } else {
                        return None;
                    };
                    set(&mut facts.terminal_reason, value, &mut facts.conflict)?;
                }
                b"\"local_command\"" => {
                    facts.local_command = true;
                    self.skip()?;
                }
                b"\"request_id\"" => {
                    set(&mut facts.request_id, self.string()?, &mut facts.conflict)?;
                }
                b"\"request\"" if self.peek()? == b'{' => self.request(facts)?,
                _ => self.skip()?,
            }
            match self.peek()? {
                b',' => self.at += 1,
                _ => return Some(()),
            }
        }
    }

    /// The `request` object of a control request: only its `subtype` (#263).
    fn request(&mut self, facts: &mut LostPrefix) -> Option<()> {
        self.expect(b'{')?;
        if self.peek()? == b'}' {
            self.at += 1;
            return Some(());
        }
        loop {
            let key = self.raw_string()?;
            self.expect(b':')?;
            match key {
                b"\"subtype\"" => {
                    set(
                        &mut facts.request_subtype,
                        self.string()?,
                        &mut facts.conflict,
                    )?;
                }
                _ => self.skip()?,
            }
            match self.peek()? {
                b',' => self.at += 1,
                b'}' => {
                    self.at += 1;
                    return Some(());
                }
                _ => return None,
            }
        }
    }
}

/// Sets a field of the scan one time. A second value is a conflict: the scan
/// stops (`None`).
fn set<T>(slot: &mut Option<T>, value: T, conflict: &mut bool) -> Option<()> {
    if slot.is_some() {
        *conflict = true;
        return None;
    }
    *slot = Some(value);
    Some(())
}

/// One result of [`StreamParser::on_line`].
#[derive(Debug, Clone, PartialEq)]
pub enum Parsed {
    /// Send this event to the supervisor.
    Event(DriverEvent),
    /// A `system/init`. The driver checks the session ID, the route signal
    /// and the bus with it.
    Init(InitInfo),
    /// The reply to a control request of the driver. Do not log its payload.
    Control(ControlResponse),
    /// A control request of the CLI, for example `can_use_tool` (M3). In a
    /// box, so that it does not make each result larger (the memory bound of
    /// one line, `tests/claude_line_memory.rs`).
    Request(Box<ControlRequest>),
    /// `control_cancel_request`: the CLI ended its control request with this
    /// ID, with no answer (M3, C4 of #271).
    CancelRequest(String),
    /// A `can_use_tool` request that was too large to read (#263): the start
    /// of the line holds its `request_id`. The driver denies it by that ID.
    OversizeRequest(String),
    /// The `result` of a slash command of the driver (M3: `/compact`).
    /// `compacted`: a `compact_result: "success"` or a
    /// `system/compact_boundary` came before it (`docs/drivers.md`, "A
    /// `/compact` that does nothing").
    CommandDone { compacted: bool },
    /// A line of a known type with an unknown shape. The text of the error
    /// holds no content, so the driver can log it.
    Invalid(ProtocolError),
    /// A line of a type that gives events (`assistant`, `user`,
    /// `stream_event`) was too large to read (#170). Its events are lost. It
    /// is not the `result`, and it shows that the turn runs, as an event
    /// does: the driver disarms its lost-line timer.
    LostEvents,
    /// The parser refused the whole line: it is not JSON, not a JSON object,
    /// longer than [`MAX_LINE_BYTES`](super::protocol::MAX_LINE_BYTES), or
    /// holds more than [`MAX_LINE_VALUES`](super::protocol::MAX_LINE_VALUES)
    /// values, and its start does not tell that it is not the `result`
    /// ([`StreamParser::on_lost_line`]). It can be the `result` of the
    /// running turn: the driver arms its lost-line timer (#140, #170). The
    /// text of the error holds no content.
    Lost(ProtocolError),
    /// The line gives nothing.
    Ignore,
}

/// The facts of one `system/init` line.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct InitInfo {
    pub session_id: SessionId,
    /// True for the first `system/init` of this parser.
    pub first: bool,
    /// Signal 2 of `docs/drivers.md`, "Claude Code: the signals":
    /// `apiKeySource` of the turn. The name of a source, never a key. M4: the
    /// driver compares it with the route of the session
    /// ([`InitInfo::route_signal`]; `docs/design-m4.md`, section 6.4).
    pub api_key_source: Option<String>,
    /// Signal 2: `served_by_anthropic` of the turn. `false` shows a changed
    /// endpoint.
    pub served_by_anthropic: Option<bool>,
    /// The MCP servers and their state. `None`: the list is absent or one of
    /// its entries cannot be read (`protocol::read_mcp_servers`); the check
    /// of the turn then fails closed (#140).
    pub mcp_servers: Option<Vec<McpServer>>,
}

/// The `apiKeySource` of `ANTHROPIC_API_KEY`, the one key variable that the
/// app keeps on the API-key route (`docs/design-m4.md`, section 6.3). A key
/// in `env` of a Claude settings file gives the same value (`docs/drivers.md`,
/// signal 1); the route procedure of `cli_env` refuses that case before a
/// driver starts.
pub const KEY_SOURCE: &str = "ANTHROPIC_API_KEY";

/// The `apiKeySource` of a turn with no API key.
const NO_KEY_SOURCE: &str = "none";

/// The most `interrupt` request IDs that the parser keeps for their replies.
/// The driver writes at most one or two for each turn.
pub const MAX_INTERRUPTS: usize = 8;

impl InitInfo {
    /// Signal 2 matches `route` (`docs/design-m4.md`, section 6.3, the table
    /// "The route of each turn"): `served_by_anthropic` is `true`, and
    /// `apiKeySource` is `"none"` on the subscription route and
    /// [`KEY_SOURCE`] on the API-key route. A missing value fails. On the
    /// subscription route the signal is necessary, not sufficient: the start
    /// check of `route_from_account` proves the route.
    pub fn route_signal(&self, route: Route) -> bool {
        let source = match route {
            Route::Subscription => NO_KEY_SOURCE,
            Route::ApiKey => KEY_SOURCE,
        };
        self.served_by_anthropic == Some(true) && self.api_key_source.as_deref() == Some(source)
    }
}

/// A prompt that the driver wrote and whose turn did not start (issue #201).
#[derive(Debug)]
struct WrittenPrompt {
    input: InputId,
    /// The turn ID that [`StreamParser::on_prompt`] returned.
    turn: TurnId,
}

/// The turn that runs.
#[derive(Debug)]
struct Turn {
    id: TurnId,
    /// The CLI started the turn by itself, with no input (#195). The driver
    /// does not steer into such a turn (`docs/design-m4.md`, section 7.2).
    by_cli: bool,
    /// The inputs that the turn took, in order.
    inputs: Vec<InputId>,
    /// The IDs of the `tool_use` blocks that gave a `ToolCall`.
    tool_uses: HashSet<String>,
    /// The context size of the last `assistant` event of the main agent.
    context_tokens: Option<u64>,
}

/// The state of one Claude Code process: the running turn, the inputs that
/// wait, and the session ID.
#[derive(Debug, Default)]
pub struct StreamParser {
    turn: Option<Turn>,
    /// Steered inputs that no turn took yet, in order.
    queued: Vec<InputId>,
    /// M4: steered inputs that the CLI cancelled before they started, while
    /// a turn runs: a `command_lifecycle` `cancelled` line with no earlier
    /// `started`, or the `cancelled` list of an interrupt reply. They end at
    /// the end of that turn: in its `inputs` when its `result` lists them in
    /// `user_message_uuids` (a lost `started` line), else in one
    /// `InputsCancelled` before its `TurnCompleted` (`docs/design-m4.md`,
    /// section 7.3; #315). Empty while no turn runs.
    dropped: Vec<InputId>,
    /// M4: the request IDs of the `interrupt` control requests that the
    /// driver wrote ([`StreamParser::on_interrupt`]). Their replies hold the
    /// `cancelled` list.
    interrupts: Vec<String>,
    session_id: Option<SessionId>,
    /// From `system/status` `"compacting"` to the end of the compaction. No
    /// recording shows if the CLI streams the summary request, and the summary
    /// holds the home directory. Thus no text and no tool call in this time.
    /// See [`StreamParser::is_compacting`] for what ends it.
    compacting: bool,
    /// #490: a `thinking` block started, and no text of it came yet.
    thinking_start: bool,
    /// The problems that `on_line` did not give as `Parsed::Invalid`.
    dropped_problems: u64,
    /// The driver wrote a slash command, and its `result` did not come yet
    /// ([`StreamParser::on_command`]). Its `system/init` starts no turn.
    command_pending: bool,
    /// The slash command of the driver compacted the session: a
    /// `compact_result: "success"` or a `system/compact_boundary` came.
    command_compacted: bool,
    /// The slash command of the driver gave a `system/compact_boundary`
    /// (and thus its `Compacted` event).
    command_boundary: bool,
    /// The prompt that the driver wrote and whose turn did not start
    /// ([`StreamParser::written_prompt`]).
    written: Option<WrittenPrompt>,
    /// The last `rate_limit_event` refused requests (#217): `Some`, with its
    /// reset time in unix milliseconds. A later event that permits requests
    /// clears it, and each `result` takes it.
    limit: Option<Option<UnixMillis>>,
    /// M4: the session runs on the API-key route (`docs/design-m4.md`,
    /// section 6.3). Then no credit and a refused key are a refusal of the
    /// key ([`key_refusal`]).
    key_route: bool,
}

impl StreamParser {
    pub fn new() -> Self {
        Self::default()
    }

    /// M4: a parser of a session on `route`.
    pub fn for_route(route: crate::model::Route) -> Self {
        Self {
            key_route: route == crate::model::Route::ApiKey,
            ..Self::default()
        }
    }

    /// The session ID of the last `system/init`.
    pub fn session_id(&self) -> Option<&SessionId> {
        self.session_id.as_ref()
    }

    /// The ID of the turn that runs.
    pub fn running_turn(&self) -> Option<&TurnId> {
        self.turn.as_ref().map(|turn| &turn.id)
    }

    /// The steered inputs that no turn took yet.
    pub fn queued_inputs(&self) -> &[InputId] {
        &self.queued
    }

    /// The inputs of the running turn, in order. Empty with no running turn.
    pub fn running_inputs(&self) -> &[InputId] {
        self.turn.as_ref().map_or(&[], |turn| &turn.inputs)
    }

    /// The input of the prompt that the driver wrote and whose turn did not
    /// start (issue #201). The CLI can start a turn of its own between the
    /// write and the start of the turn of the prompt: then this input waits
    /// while that turn runs.
    pub fn written_prompt(&self) -> Option<&InputId> {
        self.written.as_ref().map(|written| &written.input)
    }

    /// Records a prompt for `input` and makes the ID of its turn. Call it
    /// before the user message with the `uuid` `input` is written. The turn
    /// does not start here (issue #201): the CLI can start a turn of its own
    /// in the moment of the write, and only the `command_lifecycle` lines
    /// tell the two turns apart. The turn of the prompt starts, and the
    /// parser gives its `TurnStarted` with the returned ID:
    ///
    /// - at the `command_lifecycle` `started` line of `input`, with no
    ///   running turn (each recording: `queued`, `started`, then the
    ///   `system/init` of the turn);
    /// - at a `system/init` with no running turn that does not list the
    ///   capability `msg_lifecycle_v1`: such a CLI sends no `started` line.
    ///
    /// A `system/init` with no running turn before the `started` line is a
    /// turn that the CLI started by itself (recording
    /// `turn-control/prompt-race`). The prompt then waits. When the CLI takes
    /// the prompt into that turn (`started` while it runs, or the `uuid` in
    /// `user_message_uuids` of its `result`), that turn lists `input` in its
    /// `TurnCompleted`, and the turn of the returned ID never starts.
    ///
    /// Returns `TurnRunning` when a turn runs: the supervisor never causes
    /// this.
    ///
    /// `on_prompt` refuses in three states. Each one has an end that the CLI
    /// sends and an end that the driver can always make:
    ///
    /// | State | The CLI ends it with | The driver ends it with |
    /// | --- | --- | --- |
    /// | A turn runs ([`running_turn`](Self::running_turn)) | the `result` line of the turn, also an unreadable one or a slash command reply | [`on_exit`](Self::on_exit), after it stops the process (for example at the time limit of the turn) |
    /// | A steered input waits ([`queued_inputs`](Self::queued_inputs)) | `command_lifecycle` `started` or `cancelled` of the input, `user_message_uuids` of a `result`, the next `system/init` with no running turn | [`clear_queued`](Self::clear_queued), [`on_cancelled`](Self::on_cancelled), [`on_exit`](Self::on_exit) |
    /// | A written prompt waits ([`written_prompt`](Self::written_prompt)) | `command_lifecycle` `started` of the input (then a turn runs), `user_message_uuids` of a `result` | [`on_exit`](Self::on_exit) |
    ///
    /// Thus, after any lines and calls, at most two calls (`clear_queued`,
    /// then `on_exit` if a turn still runs or a prompt waits) make the next
    /// `on_prompt` succeed. A compaction
    /// ([`is_compacting`](Self::is_compacting)) does not block a prompt.
    ///
    /// Also returns `TurnRunning` while a steered input waits
    /// ([`queued_inputs`](Self::queued_inputs) is not empty): the CLI runs that
    /// input as the next turn, so a new user message would be taken into it,
    /// and the turns of the parser would not be the turns of the CLI. M1 does
    /// not steer, so this does not occur in M1. M3: before a prompt, wait for
    /// the `TurnStarted` of each waiting input, or cancel them with the
    /// `interrupt` control request (`cancel_queued: true`) and give the
    /// `cancelled` list of its reply to [`on_cancelled`](Self::on_cancelled).
    /// Give the wait a time limit. When no event names a waiting input in that
    /// time, first make the CLI drop it (the `interrupt` control request with
    /// `cancel_queued: true`, or stop the process), then call
    /// [`clear_queued`](Self::clear_queued) and return its inputs to the
    /// supervisor. Do not call `clear_queued` while the CLI can still run the
    /// input: its reply then becomes text of the next turn of the parser.
    pub fn on_prompt(&mut self, input: &InputId) -> DriverResult<TurnId> {
        if self.turn.is_some() || !self.queued.is_empty() || self.written.is_some() {
            return Err(DriverError::TurnRunning);
        }
        let turn = TurnId::new_v7();
        self.written = Some(WrittenPrompt {
            input: input.clone(),
            turn: turn.clone(),
        });
        Ok(turn)
    }

    /// A prompt whose turn starts at once: a user message with no `uuid`,
    /// which gets no `command_lifecycle` lines (the recordings of the spikes).
    /// The driver always writes a `uuid`, so only tests use it.
    #[cfg(test)]
    pub(crate) fn on_prompt_started(&mut self, input: &InputId) -> DriverResult<TurnId> {
        if self.turn.is_some() || !self.queued.is_empty() || self.written.is_some() {
            return Err(DriverError::TurnRunning);
        }
        Ok(self.start_turn(TurnId::new_v7(), input.clone()))
    }

    /// Records that the driver writes a slash command (M3: `/compact`), which
    /// is not a turn (PRD 6.1). Its `system/init` then starts no turn, and its
    /// `result` ends the command. M1 writes no slash command.
    pub fn on_command(&mut self) {
        self.command_pending = true;
        self.command_compacted = false;
        self.command_boundary = false;
    }

    /// The driver wrote a slash command, and its `result` did not come yet.
    pub fn command_pending(&self) -> bool {
        self.command_pending
    }

    /// The steered inputs that the CLI cancelled before they started, for
    /// example those of the `cancelled` list of the reply to `interrupt` with
    /// `cancel_queued: true`. An input that started, or that is not a waiting
    /// steered input, is not changed: each input ends one time.
    ///
    /// With no running turn, the result holds one `InputsCancelled` for the
    /// inputs at once. While a turn runs, they end at the end of that turn
    /// (see the field `dropped`), and the result is empty.
    ///
    /// The order is not sure in one case: when the interrupt reply (or the
    /// `cancelled` line) of a waiting steer comes after the `result` of the
    /// stopped turn, the `InputsCancelled` comes after its `TurnCompleted`.
    /// The input still ends one time. No recording shows this order
    /// (`docs/design-m4.md`, section 7.2).
    pub fn on_cancelled(&mut self, inputs: &[InputId]) -> Vec<Parsed> {
        let mut out = Vec::new();
        self.cancel_queued(inputs, &mut out);
        out
    }

    /// Records the request ID of an `interrupt` control request that the
    /// driver writes. Its reply ends each steered input of its `cancelled`
    /// list, as [`on_cancelled`](Self::on_cancelled) does. The parser keeps
    /// at most [`MAX_INTERRUPTS`] IDs.
    pub fn on_interrupt(&mut self, request_id: &str) {
        if self.interrupts.len() >= MAX_INTERRUPTS {
            self.interrupts.remove(0);
        }
        self.interrupts.push(request_id.to_owned());
    }

    /// True while the turn that runs is a turn that the CLI started by itself
    /// (#195), also when it later took the written prompt (#201).
    pub fn running_turn_by_cli(&self) -> bool {
        self.turn.as_ref().is_some_and(|turn| turn.by_cli)
    }

    /// Takes the steered inputs that the CLI cancelled in the running turn
    /// (see the field `dropped`). The driver calls it at an exit, before the
    /// `TurnCompleted { Failed }` of the turn.
    pub fn take_dropped(&mut self) -> Vec<InputId> {
        std::mem::take(&mut self.dropped)
    }

    /// Ends each waiting steered input of `inputs`: at once with no running
    /// turn, else at the end of the turn.
    fn cancel_queued(&mut self, inputs: &[InputId], out: &mut Vec<Parsed>) {
        let mut now = Vec::new();
        for input in inputs {
            let Some(position) = self.queued.iter().position(|queued| queued == input) else {
                continue;
            };
            let input = self.queued.remove(position);
            if self.turn.is_some() {
                self.dropped.push(input);
            } else {
                now.push(input);
            }
        }
        if !now.is_empty() {
            out.push(Parsed::Event(DriverEvent::InputsCancelled { inputs: now }));
        }
    }

    /// Forgets each steered input that waits, and returns them in order. The
    /// way out when the CLI names a waiting input in no event (see
    /// [`on_prompt`](Self::on_prompt)). M3 only: in M1 the list is always
    /// empty, because M1 does not steer.
    ///
    /// Call it only after the CLI dropped the inputs: send the `interrupt`
    /// control request with `cancel_queued: true`, or stop the process.
    /// Otherwise the CLI can still run a waiting input after the next prompt,
    /// and its reply becomes text of the wrong turn. The parser only forgets
    /// the inputs; it cannot make the CLI forget them.
    pub fn clear_queued(&mut self) -> Vec<InputId> {
        std::mem::take(&mut self.queued)
    }

    /// True from `system/status` `"compacting"` to the end of the compaction.
    /// While it is true, no text delta and no `assistant` event become an
    /// event. These end it: `system/status` with `status: null` (a good or a
    /// failed compaction), `system/compact_boundary`, any `result` line, the
    /// call [`end_compaction`](Self::end_compaction), and
    /// [`on_exit`](Self::on_exit). A new prompt does not end it: the summary
    /// must not become text of the new turn. If a `result` of a turn comes
    /// while it is true, the CLI did not end the compaction, and the parser
    /// sends `Error { kind: Other, recoverable: true }` before the other
    /// events of that `result`, so that the hidden text is not silent.
    pub fn is_compacting(&self) -> bool {
        self.compacting
    }

    /// Ends the compaction state of [`is_compacting`](Self::is_compacting).
    /// Call it when the end of a compaction does not come in the time limit
    /// that the driver sets. The text after it is text again.
    pub fn end_compaction(&mut self) {
        self.compacting = false;
    }

    /// The count of problems that [`on_line`](Self::on_line) did not give as
    /// [`Parsed::Invalid`], because their line had more than
    /// [`MAX_PROBLEMS_PER_LINE`](super::protocol::MAX_PROBLEMS_PER_LINE).
    pub fn dropped_problems(&self) -> u64 {
        self.dropped_problems
    }

    /// Records a steered input: a user message that is written while a turn
    /// runs. The CLI gives it to the running turn at the next tool boundary,
    /// or runs it as the next turn (`docs/drivers.md`, "Steer").
    ///
    /// M4 (`docs/design-m4.md`, section 7.3; #315). Each steered input ends
    /// one time:
    ///
    /// - It starts (`command_lifecycle` `started`, or its `uuid` in
    ///   `user_message_uuids` of a `result`): it is an input of that turn,
    ///   and its `TurnCompleted` lists it. A later `cancelled` line does not
    ///   undo the start: the CLI sends `cancelled` for each input of an
    ///   interrupted turn.
    /// - The CLI cancels it before it started (`cancelled` with no earlier
    ///   `started`, or the `cancelled` list of an interrupt reply):
    ///   `InputsCancelled`, at the end of the running turn (see the field
    ///   `dropped`), or at once when no turn runs.
    /// - The process exits first: `Exited` ends it.
    pub fn on_steer(&mut self, input: &InputId) -> DriverResult<()> {
        if self.turn.is_none() {
            return Err(DriverError::Protocol("no turn runs".to_owned()));
        }
        if !self.queued.contains(input) {
            self.queued.push(input.clone());
        }
        Ok(())
    }

    /// The process exited. Forgets the running turn, the inputs that wait and
    /// the session, and returns the `Exited` event. The turn gets no
    /// `TurnCompleted`: `Exited` ends it (`docs/design.md`, section 2.2).
    pub fn on_exit(&mut self, code: Option<i32>) -> DriverEvent {
        *self = Self::new();
        DriverEvent::Exited { code }
    }

    /// Reads one stdout line. A line end at the end is permitted. The result
    /// is never empty: a line that gives nothing is `[Parsed::Ignore]`. A
    /// field that degraded (see
    /// [`read_line`](super::protocol::read_line)) gives a [`Parsed::Invalid`]
    /// before the results of the line.
    ///
    /// A line that the parser refuses as a whole gives `[Parsed::Lost]`.
    ///
    /// The bounds of the result of one line. A line has at most
    /// [`MAX_LINE_BYTES`](super::protocol::MAX_LINE_BYTES) bytes (else it
    /// gives `Lost(TooLong)`), and the parse keeps at most
    /// [`MAX_LINE_VALUES`](super::protocol::MAX_LINE_VALUES) values of it
    /// (else it gives `Lost(TooManyValues)`). The parse keeps only the keys
    /// that a reader uses (see [`read_line`](super::protocol::read_line)).
    ///
    /// - [`Parsed::Invalid`]: at most
    ///   [`MAX_PROBLEMS_PER_LINE`](super::protocol::MAX_PROBLEMS_PER_LINE).
    ///   [`dropped_problems`](Self::dropped_problems) counts the others.
    /// - `ToolCall` and `ToolResult`: at most one for each content block. A
    ///   kept block has at least 3 values, so at most `MAX_LINE_VALUES / 3`
    ///   together (measured: 2 726 from one line of minimal `tool_result`
    ///   blocks). The CLI sends one block for each line.
    /// - The `input` of all calls of one line: together at most
    ///   [`MAX_KEPT_VALUE_BYTES`](super::protocol::MAX_KEPT_VALUE_BYTES) of
    ///   memory, cut with
    ///   [`TOOL_INPUT_CUT_MARK`](super::protocol::TOOL_INPUT_CUT_MARK), and a
    ///   cut gives `Invalid(Cut)`.
    /// - An ID, a type or a name: at most 256 bytes. A longer one is refused
    ///   (its block or its line is unreadable), never cut.
    /// - `ToolResult.summary`: at most `MAX_SUMMARY_BYTES` (256 KiB, #490)
    ///   and the mark of a cut each.
    ///   `SubagentText`: one for each `text` block of a subagent, at most
    ///   `MAX_SUBAGENT_TEXT_BYTES` (16 KiB) each.
    ///   `Error.message`: at most `MAX_ERROR_BYTES`.
    /// - `TextDelta` or `ThinkingDelta`: one for each line, at most the size
    ///   of the line.
    /// - `Control`: only the payload keys that a reader uses.
    /// - `TurnStarted`, `Usage`, `TurnCompleted`, `Compacted`,
    ///   `InputsCancelled`: at most one each. `Error`: at most two for one `result`. `TurnCompleted.inputs`
    ///   holds only inputs that the driver gave.
    ///
    /// Memory, measured by `tests/claude_line_memory.rs` (a counting
    /// allocator; 31 hostile shapes, many of `MAX_LINE_BYTES` = 32 MiB). Each
    /// shape has its own bound near its measured value, so that one more copy
    /// of a value breaks a test. Heap above the line:
    ///
    /// - The general rule: serde_json decodes each string that has an escape
    ///   into a scratch buffer that grows by doubling, and the parse copies the
    ///   text out of it. This is true for each string that the parse reads: a
    ///   kept text, an ID, a name, and each object key, also a key or a name
    ///   that the parse then skips or refuses. Only a value under a skipped key
    ///   is not decoded. So each string can take up to 3 times its length
    ///   while the parse runs, and one line can take up to 3 times the line:
    ///   96 MiB above a line of 32 MiB. This is the measured maximum, for
    ///   example for a text or a tool name of 32 MiB with one escape.
    /// - A text delta is kept whole: kept 32.0 MiB for 32 MiB of text.
    /// - A control payload keeps up to `MAX_KEPT_TEXT_BYTES` (8 KiB) of
    ///   `error` for each `mcpServers` entry: an `mcp_status` reply of 2 000
    ///   servers keeps 16.9 MiB. Its other texts are IDs and names of at most
    ///   256 bytes.
    /// - Tool results with long texts: peak 33.3 MiB and kept 32.0 MiB for
    ///   2 044 texts of 16 KiB (#459, issue 5 (a): a summary of 16 KiB, it
    ///   was 4 KiB with peak 17.5 MiB and kept 8.2 MiB); peak 22.4 MiB for
    ///   one result of 2 700 parts of 8 KB. A `result` text of 32 MiB of
    ///   escapes: peak 24.0 MiB.
    /// - #459, issue 5 (c): 2 044 `text` blocks of 16 KiB in one `assistant`
    ///   line: peak 33.4 MiB, kept 0 for the agent (the parse keeps the
    ///   first 32 KiB of each text, and the parser drops it) and 32.0 MiB for
    ///   a subagent (one `SubagentText` for each block).
    /// - Each shape with no long string (tool inputs of nested objects, of
    ///   nested lists, of many scalars, strings or keys, many tool calls,
    ///   2 040 calls with IDs of 255 bytes, unused keys, bad blocks, a control
    ///   payload of many IDs, the `initialize` reply with 1 000 commands): peak
    ///   at most 2.6 MiB, kept at most 1.4 MiB. A long string with no escape
    ///   that the parse skips or refuses (an unused key of 32 MiB, a key of
    ///   8 MiB in a tool input, a tool name of 32 MiB) costs about nothing.
    /// - Before #109, a tool input of nested objects took 141.6 MiB of peak
    ///   above a line of 32 MiB, and kept 70.8 MiB.
    pub fn on_line(&mut self, line: &str) -> Vec<Parsed> {
        let line = line.trim_end_matches(['\n', '\r']);
        let mut out = Vec::new();
        if !line.trim().is_empty() {
            match read_line_counted(line) {
                Ok(read) => {
                    for problem in read.problems {
                        debug!(%problem, "claude: a field of a line has an unknown shape");
                        out.push(Parsed::Invalid(problem));
                    }
                    if read.dropped_problems > 0 {
                        debug!(
                            count = read.dropped_problems,
                            "claude: more problems in the line, not given"
                        );
                        self.dropped_problems = self.dropped_problems.saturating_add(
                            u64::try_from(read.dropped_problems).unwrap_or(u64::MAX),
                        );
                    }
                    self.on_inbound(read.inbound, &mut out);
                }
                Err(error) => self.on_error(error, line, &mut out),
            }
        }
        if out.is_empty() {
            out.push(Parsed::Ignore);
        }
        out
    }

    fn start_turn(&mut self, id: TurnId, input: InputId) -> TurnId {
        let id = self.start_cli_turn(id);
        if let Some(turn) = self.turn.as_mut() {
            turn.by_cli = false;
            turn.inputs.push(input);
        }
        id
    }

    /// Starts the turn of the written prompt with the ID that `on_prompt`
    /// returned, and gives its `TurnStarted`.
    fn start_written_turn(&mut self, out: &mut Vec<Parsed>) {
        if let Some(written) = self.written.take() {
            let turn_id = self.start_turn(written.turn, written.input);
            out.push(Parsed::Event(DriverEvent::TurnStarted { turn_id }));
        }
    }

    /// Starts a turn with no input: a turn that the CLI started by itself.
    /// Its `TurnCompleted` lists no input, unless the CLI takes a steered
    /// input or the written prompt into it.
    fn start_cli_turn(&mut self, id: TurnId) -> TurnId {
        // A limit mark belongs to the turn that runs: an event that came
        // between two turns does not mark the next one (review round 1 of
        // PR #235, P3-2). The CLI sends its event after the request of the
        // turn, so after the start (`docs/drivers.md`, "`rate_limit_event`").
        self.limit = None;
        self.turn = Some(Turn {
            id: id.clone(),
            by_cli: true,
            inputs: Vec::new(),
            tool_uses: HashSet::new(),
            context_tokens: None,
        });
        id
    }

    fn on_error(&mut self, error: ProtocolError, line: &str, out: &mut Vec<Parsed>) {
        let bytes = line.len();
        match error {
            ProtocolError::Shape { what, .. } => {
                debug!(%error, "claude: a known line has an unknown shape");
                let result_of_turn = what == RESULT_LINE && self.turn.is_some();
                if what == RESULT_LINE {
                    // Any `result` ends a compaction, and a slash command
                    // when no turn runs.
                    self.compacting = false;
                    self.end_command(out);
                }
                out.push(Parsed::Invalid(error));
                if result_of_turn {
                    // The turn ended, but the parser cannot judge it. Fail
                    // closed: a failed turn, never a guessed stop reason.
                    out.push(Parsed::Event(DriverEvent::Error {
                        message:
                            "The CLI ended the turn with a result that the driver cannot read."
                                .to_owned(),
                        kind: ErrorKind::Other,
                        recoverable: false,
                    }));
                    self.finish_turn(StopReason::Failed, &[], out);
                }
            }
            ProtocolError::Cut { .. } => {
                debug!(%error, bytes, "claude: refused a line that is too large");
                out.push(Parsed::Invalid(error));
            }
            // The whole line is refused, but it is JSON as far as the
            // parse read it: its start can tell its type (#170).
            ProtocolError::TooManyValues { .. } | ProtocolError::TooLong { .. } => {
                debug!(%error, bytes, "claude: refused a whole line; its start is read");
                out.extend(self.on_lost_line(line.as_bytes(), error));
            }
            // The whole line is refused, and its type is not known: it can
            // be the `result` of the turn. The driver sees the loss (#140).
            ProtocolError::NotJson | ProtocolError::NotObject => {
                debug!(%error, bytes, "claude: refused a whole line");
                out.push(Parsed::Lost(error));
            }
        }
    }

    fn on_inbound(&mut self, inbound: Inbound, out: &mut Vec<Parsed>) {
        match inbound {
            Inbound::System(System::Init(init)) => self.on_init(init, out),
            Inbound::System(System::CompactBoundary {
                trigger,
                pre_tokens,
            }) => {
                self.compacting = false;
                if self.command_pending {
                    self.command_compacted = true;
                    self.command_boundary = true;
                }
                // A compaction that the driver did not request is `Provider`.
                // M1 requests none, so an unknown trigger is `Provider`.
                let cause = match trigger {
                    CompactTrigger::Manual => CompactionCause::Requested,
                    CompactTrigger::Auto | CompactTrigger::Other => CompactionCause::Provider,
                };
                out.push(Parsed::Event(DriverEvent::Compacted {
                    cause,
                    before_tokens: pre_tokens,
                }));
            }
            Inbound::System(System::Status {
                status,
                compact_result,
            }) => {
                if self.command_pending && compact_result.as_deref() == Some("success") {
                    self.command_compacted = true;
                }
                match status.as_deref() {
                    Some("compacting") => self.compacting = true,
                    // `null` ends a compaction, good or failed.
                    None => self.compacting = false,
                    Some(_) => {}
                }
            }
            Inbound::System(System::Other { .. }) => {}
            Inbound::RateLimitEvent(info) => self.on_rate_limit(&info),
            Inbound::StreamEvent(event) => self.on_stream_event(event, out),
            Inbound::Assistant(assistant) => self.on_assistant(assistant, out),
            Inbound::User(user) => on_user(user, out),
            Inbound::Result(result) => self.on_result(result, out),
            Inbound::ControlResponse(reply) => {
                self.on_interrupt_reply(&reply, out);
                out.push(Parsed::Control(reply));
            }
            Inbound::ControlRequest(request) => out.push(Parsed::Request(Box::new(request))),
            Inbound::ControlCancelRequest { request_id } => {
                out.push(Parsed::CancelRequest(request_id));
            }
            Inbound::CommandLifecycle(lifecycle) => self.on_lifecycle(lifecycle, out),
            Inbound::Unknown { kind } => {
                debug!(
                    kind = kind.as_deref().unwrap_or("<none>"),
                    "claude: ignored a line of an unknown type"
                );
            }
        }
    }

    fn on_init(&mut self, init: SystemInit, out: &mut Vec<Parsed>) {
        let first = self.session_id.is_none();
        let session_id = SessionId::from(init.session_id);
        self.session_id = Some(session_id.clone());
        // The CLI sends one init at the start of each turn. With no running
        // turn, it starts a turn that the driver did not prompt.
        if self.turn.is_none() {
            if !self.queued.is_empty() {
                // A CLI with no `command_lifecycle` events: a steered input
                // that waits starts the next turn.
                let input = self.queued.remove(0);
                let turn_id = self.start_turn(TurnId::new_v7(), input);
                out.push(Parsed::Event(DriverEvent::TurnStarted { turn_id }));
            } else if self.written.is_some() && !init.msg_lifecycle {
                // A CLI with no `command_lifecycle` lines: the written prompt
                // starts the next turn.
                self.start_written_turn(out);
            } else if self.written.as_ref().is_some_and(|written| {
                init.user_message_uuids
                    .iter()
                    .any(|uuid| written.input == InputId::from(uuid.as_str()))
            }) {
                // The init lists the `uuid` of the written prompt: this is
                // the turn of the prompt, also when its `started` line was
                // lost (#204 P3-1). The init of a turn of the CLI lists no
                // `uuid`. A late `started` line then finds no written prompt
                // and gives nothing.
                self.start_written_turn(out);
            } else if !self.command_pending {
                // A turn that the CLI started by itself, with no input (issue
                // #195): Claude Code 2.1.335 starts one when a background
                // task ends (`system/task_notification`, then this init). A
                // written prompt waits for its `started` line: the CLI wrote
                // this init before it started the prompt (issue #201,
                // recording `turn-control/prompt-race`).
                let turn_id = self.start_cli_turn(TurnId::new_v7());
                out.push(Parsed::Event(DriverEvent::TurnStarted { turn_id }));
            }
        }
        out.push(Parsed::Init(InitInfo {
            session_id,
            first,
            api_key_source: init.api_key_source,
            served_by_anthropic: init.served_by_anthropic,
            mcp_servers: init.mcp_servers,
        }));
    }

    fn on_stream_event(&mut self, event: StreamEvent, out: &mut Vec<Parsed>) {
        if event.parent_tool_use_id.is_some() {
            return;
        }
        let (text, thinking) = match event.event {
            Stream::TextDelta { text } => (text, false),
            Stream::ThinkingDelta { text } => (text, true),
            Stream::ThinkingStart => {
                self.thinking_start = true;
                return;
            }
            Stream::Other => return,
        };
        if text.is_empty() {
            return;
        }
        if self.compacting {
            debug!("claude: ignored text during a compaction");
            return;
        }
        if self.turn.is_none() {
            debug!("claude: ignored text with no running turn");
            return;
        }
        out.push(Parsed::Event(if thinking {
            DriverEvent::ThinkingDelta {
                text,
                new_part: std::mem::take(&mut self.thinking_start),
            }
        } else {
            DriverEvent::TextDelta { text }
        }));
    }

    fn on_assistant(&mut self, assistant: Assistant, out: &mut Vec<Parsed>) {
        if assistant.is_synthetic() {
            return;
        }
        if self.compacting {
            debug!("claude: ignored an assistant event during a compaction");
            return;
        }
        let Some(turn) = self.turn.as_mut() else {
            debug!("claude: ignored an assistant event with no running turn");
            return;
        };
        if assistant.parent_tool_use_id.is_none()
            && let Some(usage) = assistant.usage
        {
            turn.context_tokens = Some(usage.context_tokens());
        }
        for block in assistant.content {
            match block {
                AssistantBlock::ToolUse {
                    id,
                    name,
                    mut input,
                } if turn.tool_uses.insert(id.clone()) => {
                    // Issue #361: no member token in the transcript.
                    redact_json_texts(&mut input, &redact_token_paths);
                    out.push(Parsed::Event(DriverEvent::ToolCall { id, name, input }));
                }
                // #459, issue 5 (c): the text of a subagent. The text of the
                // agent comes from the deltas. Issue #361: no member token;
                // the redaction comes before the cut.
                AssistantBlock::Text(text) if !text.is_empty() => {
                    if let Some(parent) = &assistant.parent_tool_use_id {
                        out.push(Parsed::Event(DriverEvent::SubagentText {
                            parent: parent.clone(),
                            text: truncate(&redact_token_paths(&text), MAX_SUBAGENT_TEXT_BYTES),
                        }));
                    }
                }
                _ => {}
            }
        }
    }

    fn on_lifecycle(&mut self, lifecycle: CommandLifecycle, out: &mut Vec<Parsed>) {
        let input = InputId::from(lifecycle.command_uuid);
        match lifecycle.state {
            LifecycleState::Started
                if self
                    .written
                    .as_ref()
                    .is_some_and(|written| written.input == input) =>
            {
                match self.turn.as_mut() {
                    // The CLI started its own turn before the prompt, and
                    // takes the prompt into it at a tool boundary, as a
                    // steered input (issue #201). The turn of the returned ID
                    // never starts.
                    Some(turn) => {
                        if let Some(written) = self.written.take() {
                            turn.inputs.push(written.input);
                        }
                    }
                    // The turn of the prompt starts (issue #201).
                    None => self.start_written_turn(out),
                }
            }
            LifecycleState::Started => {
                let input = if let Some(position) =
                    self.queued.iter().position(|queued| *queued == input)
                {
                    self.queued.remove(position)
                } else if let Some(position) =
                    self.dropped.iter().position(|dropped| *dropped == input)
                {
                    // `started` after `cancelled` (no recording shows it):
                    // the model got the input, so the turn takes it.
                    self.dropped.remove(position)
                } else {
                    return;
                };
                match self.turn.as_mut() {
                    // The running turn takes the steered input at a tool
                    // boundary.
                    Some(turn) => turn.inputs.push(input),
                    // The steered input waited for the end of the last turn
                    // and now runs as a turn of its own.
                    None => {
                        let turn_id = self.start_turn(TurnId::new_v7(), input);
                        out.push(Parsed::Event(DriverEvent::TurnStarted { turn_id }));
                    }
                }
            }
            // Only a steered input that did not start is dropped: the CLI
            // sends `cancelled` also for each input of an interrupted turn
            // that started (#315). The `result` of that turn lists those.
            LifecycleState::Cancelled => self.cancel_queued(std::slice::from_ref(&input), out),
            LifecycleState::Queued | LifecycleState::Completed | LifecycleState::Other => {}
        }
    }

    /// The reply to an `interrupt` of the driver
    /// ([`on_interrupt`](Self::on_interrupt)): its `cancelled` list names the
    /// steered inputs that the CLI dropped (#5, #315). An unreadable list
    /// changes nothing: the `cancelled` lines and the `result` still end each
    /// input.
    fn on_interrupt_reply(&mut self, reply: &ControlResponse, out: &mut Vec<Parsed>) {
        let Some(position) = self
            .interrupts
            .iter()
            .position(|id| *id == reply.request_id)
        else {
            return;
        };
        self.interrupts.remove(position);
        let Ok(payload) = &reply.outcome else {
            debug!("claude: the interrupt failed");
            return;
        };
        let Some(list) = payload.get("cancelled").and_then(Value::as_array) else {
            return;
        };
        let inputs: Vec<InputId> = list
            .iter()
            .filter_map(Value::as_str)
            .map(InputId::from)
            .collect();
        self.cancel_queued(&inputs, out);
    }

    /// A `rate_limit_event` (#217). The last one tells the state: a refused
    /// request marks the limit until a `result` takes it.
    fn on_rate_limit(&mut self, info: &RateLimitInfo) {
        let Some(status) = info.status.as_deref() else {
            debug!("claude: a rate_limit_event with no readable status");
            return;
        };
        if ALLOWED_STATUSES.contains(&status) {
            self.limit = None;
        } else if info.error_code.is_some() {
            // `credits_required`: the subscription has no included usage
            // left, and a wait does not end it (vendor documentation). The
            // `result` of the turn judges it.
            debug!("claude: a rate_limit_event refused a request with an error code");
            self.limit = None;
        } else {
            debug!("claude: a rate_limit_event refused a request");
            self.limit = Some(info.resets_at.and_then(seconds_to_millis));
        }
    }

    fn on_result(&mut self, result: TurnResult, out: &mut Vec<Parsed>) {
        // Any `result` ends a compaction, and takes the limit mark.
        let compaction_open = std::mem::take(&mut self.compacting);
        let limit = self.limit.take();
        if self.turn.is_none() {
            // The reply of a slash command, or a stray result.
            self.end_command(out);
            debug!("claude: a result with no running turn");
            return;
        }
        if compaction_open {
            out.push(Parsed::Event(compaction_not_ended()));
        }
        if result.is_local_command() {
            // The reply to a slash command is not a turn (PRD 6.1). The driver
            // sends no slash command while a turn runs, so the CLI took the
            // input of the turn as a command, and the turn is over. Fail it:
            // a turn that stays open blocks the member.
            out.push(Parsed::Event(DriverEvent::Error {
                message: "The CLI ran the turn input as a slash command.".to_owned(),
                kind: ErrorKind::Other,
                recoverable: false,
            }));
            self.finish_turn(StopReason::Failed, &[], out);
            return;
        }
        let reason = result.terminal_reason.as_deref();
        let stop = if reason.is_some_and(|reason| INTERRUPT_REASONS.contains(&reason)) {
            StopReason::Interrupted
        } else if result.is_error {
            out.push(Parsed::Event(error_of_failed_turn(
                &result,
                limit,
                self.key_route,
            )));
            StopReason::Failed
        } else if reason == Some("completed") {
            StopReason::Completed
        } else {
            out.push(Parsed::Event(DriverEvent::Error {
                message: format!(
                    "The turn ended with the reason {}.",
                    plain_name(reason.unwrap_or("none"))
                ),
                kind: limit_kind(limit),
                recoverable: false,
            }));
            StopReason::Failed
        };
        if let (Some(turn), Some(usage)) = (self.turn.as_ref(), result.usage)
            && let Some(context_tokens) = turn.context_tokens
        {
            out.push(Parsed::Event(DriverEvent::Usage {
                context_tokens,
                // M1 reports no window (`docs/design.md`, section 2.2).
                context_window: None,
                input: usage.all_input_tokens(),
                output: usage.output_tokens,
            }));
        }
        let uuids = result.user_message_uuids.unwrap_or_default();
        self.finish_turn(stop, &uuids, out);
    }

    /// A line that the driver could not read whole (issue #170): longer than
    /// [`MAX_LINE_BYTES`](super::protocol::MAX_LINE_BYTES), or with more than
    /// [`MAX_LINE_VALUES`](super::protocol::MAX_LINE_VALUES) values. `prefix`
    /// is the start of the line; the parser reads at most
    /// [`LOST_LINE_PREFIX_BYTES`] of it with [`scan_lost_prefix`]. `error` is
    /// the cause of the loss.
    ///
    /// - A type that gives events: `[Parsed::LostEvents]`; its events are
    ///   lost.
    /// - Another known type that is not `result`: the line is not the end of
    ///   the turn. `[Parsed::Ignore]`.
    /// - A `result`: a top-level `type` of `result`, or no `type` in the
    ///   start and a top-level `terminal_reason`. Only a `result` line has a
    ///   top-level `terminal_reason`, and the CLI writes `type` after the
    ///   long `result` text (`docs/drivers.md`, "The order of the fields of
    ///   a `result` line").
    /// - A `result` whose start holds each field of the order of PRD 6.1:
    ///   the turn ends with that stop reason, as for a readable `result`
    ///   (with no `Usage`, and with no steered input of
    ///   `user_message_uuids`). A failed turn gets an `Error` with no text of
    ///   the line.
    /// - Each other line (no `type` in the start, an unknown type, a
    ///   `result` that the start does not decide, a key two times, the key
    ///   `local_command`): `[Parsed::Lost(error)]`.
    pub fn on_lost_line(&mut self, prefix: &[u8], error: ProtocolError) -> Vec<Parsed> {
        let prefix = &prefix[..prefix.len().min(LOST_LINE_PREFIX_BYTES)];
        let facts = scan_lost_prefix(prefix);
        let mut out = Vec::new();
        // The CLI writes `type` after the long text of a `result` (#170).
        let kind = match facts.kind.as_deref() {
            None if facts.terminal_reason.is_some() => Some("result"),
            kind => kind,
        };
        match kind {
            _ if facts.conflict => out.push(Parsed::Lost(error)),
            Some("result") => match facts.stop() {
                Some(stop) => self.on_lost_result(&facts, stop, &mut out),
                None => {
                    debug!(%error, "claude: a lost result line; its start does not tell the end");
                    out.push(Parsed::Lost(error));
                }
            },
            // A `can_use_tool` request that is too large (#263): its start
            // names the request, so the driver can deny it. With no readable
            // `request_id`, the M1 rule stays: the line is dropped.
            Some("control_request")
                if facts.request_subtype.as_deref() == Some(PERMISSION_REQUEST)
                    && facts.request_id.as_deref().is_some_and(|id| !id.is_empty()) =>
            {
                debug!(%error, "claude: a permission request is too large to read");
                if let Some(id) = facts.request_id {
                    out.push(Parsed::OversizeRequest(id));
                }
            }
            Some(kind) if EVENT_TYPES.contains(&kind) => {
                debug!(%error, kind, "claude: dropped a line that is not the end of the turn");
                out.push(Parsed::LostEvents);
            }
            Some(kind) if OTHER_TYPES.contains(&kind) => {
                debug!(%error, kind, "claude: dropped a line that is not the end of the turn");
            }
            _ => out.push(Parsed::Lost(error)),
        }
        if out.is_empty() {
            out.push(Parsed::Ignore);
        }
        out
    }

    /// A `result` that the driver could not read whole, with a stop reason
    /// from its start (issue #170).
    ///
    /// Known limit (M4, `docs/design-m4.md`, section 7.3): the parser cannot
    /// read `user_message_uuids` of such a line. A steer whose `started` line
    /// was also lost thus stays "held", although the model got it. The CLI
    /// never starts it again, so the time limit of a held steer (design-m4
    /// 7.6, row 22) returns it, and the model gets it a second time. It
    /// needs two lost lines in one turn.
    fn on_lost_result(&mut self, facts: &LostPrefix, stop: StopReason, out: &mut Vec<Parsed>) {
        // Any `result` ends a compaction, and takes the limit mark.
        let compaction_open = std::mem::take(&mut self.compacting);
        let limit = self.limit.take();
        if self.turn.is_none() {
            self.end_command(out);
            debug!("claude: a lost result with no running turn");
            return;
        }
        debug!(
            ?stop,
            "claude: a result line too large to read; its start ends the turn"
        );
        if compaction_open {
            out.push(Parsed::Event(compaction_not_ended()));
        }
        if stop == StopReason::Failed {
            let message = if facts.is_error == Some(true) {
                format!(
                    "The turn failed ({}).",
                    plain_name(facts.subtype.as_deref().unwrap_or("no subtype"))
                )
            } else {
                let reason = facts.terminal_reason.clone().flatten();
                format!(
                    "The turn ended with the reason {}.",
                    plain_name(reason.as_deref().unwrap_or("none"))
                )
            };
            out.push(Parsed::Event(DriverEvent::Error {
                message,
                kind: limit_kind(limit),
                recoverable: false,
            }));
        }
        self.finish_turn(stop, &[], out);
    }

    /// A `result` with no running turn ends the slash command of the driver.
    fn end_command(&mut self, out: &mut Vec<Parsed>) {
        if self.turn.is_none() && self.command_pending {
            self.command_pending = false;
            let compacted = std::mem::take(&mut self.command_compacted);
            // `compact_result: "success"` with no boundary (no recording
            // shows it): the step still gives its `Compacted` event, so that
            // it goes out before `compact` returns (design-m3 5.1).
            if compacted && !std::mem::take(&mut self.command_boundary) {
                out.push(Parsed::Event(DriverEvent::Compacted {
                    cause: CompactionCause::Requested,
                    before_tokens: None,
                }));
            }
            out.push(Parsed::CommandDone { compacted });
        }
    }

    /// Ends the running turn. `uuids` are the `user_message_uuids` of the
    /// `result`: a steered input, or the written prompt, that the turn took
    /// also when no `command_lifecycle` event said so. M4: a steered input
    /// that the CLI cancelled in the turn (the field `dropped`) is an input of
    /// the turn when `uuids` lists it (its `started` line was lost), else it
    /// gets one `InputsCancelled` before the `TurnCompleted`.
    fn finish_turn(&mut self, stop: StopReason, uuids: &[String], out: &mut Vec<Parsed>) {
        let Some(turn) = self.turn.take() else {
            return;
        };
        let mut inputs = turn.inputs;
        for uuid in uuids {
            let input = InputId::from(uuid.as_str());
            if inputs.contains(&input) {
                continue;
            }
            if let Some(position) = self.queued.iter().position(|queued| *queued == input) {
                inputs.push(self.queued.remove(position));
            } else if let Some(position) = self.dropped.iter().position(|dropped| *dropped == input)
            {
                inputs.push(self.dropped.remove(position));
            } else if let Some(written) = self.written.take_if(|written| written.input == input) {
                inputs.push(written.input);
            }
        }
        let dropped = std::mem::take(&mut self.dropped);
        if !dropped.is_empty() {
            out.push(Parsed::Event(DriverEvent::InputsCancelled {
                inputs: dropped,
            }));
        }
        out.push(Parsed::Event(DriverEvent::TurnCompleted {
            turn_id: turn.id,
            stop,
            inputs,
        }));
    }
}

/// The `Error` of a `result` that comes while a compaction is open.
fn compaction_not_ended() -> DriverEvent {
    DriverEvent::Error {
        message: "The CLI did not end a compaction. The driver hid the text and the tool calls \
                  of the turn after the compaction started."
            .to_owned(),
        kind: ErrorKind::Other,
        recoverable: true,
    }
}

/// `ToolResult` events of a `user` line. A synthetic or replayed line gives
/// nothing.
fn on_user(user: User, out: &mut Vec<Parsed>) {
    if user.is_synthetic || user.is_replay {
        return;
    }
    for block in user.content {
        if let UserBlock::ToolResult {
            tool_use_id,
            is_error,
            content,
        } = block
        {
            // Issue #361: no member token in the transcript (`summary`).
            out.push(Parsed::Event(DriverEvent::ToolResult {
                id: tool_use_id,
                ok: !is_error,
                summary: summary(content),
            }));
        }
    }
}

/// The text of a tool result for the transcript, at most
/// [`MAX_SUMMARY_BYTES`] and the mark of a cut (#490: the mark tells the count
/// of the missing bytes, also of those that the parse did not keep). Issue
/// #361: with no member token. The redaction comes before the cut, so that a
/// cut never leaves a part of a token.
fn summary(content: ToolResultContent) -> String {
    match content {
        ToolResultContent::Empty => String::new(),
        ToolResultContent::Text(text) => cut_summary(text),
        ToolResultContent::Blocks(blocks) => {
            // Join the parts only up to one byte past the limit, so that the
            // cut shows its mark: a list can have many parts.
            // The bytes of the other parts only count.
            let mut joined = CutText::default();
            for (index, block) in blocks.into_iter().enumerate() {
                let part = match block {
                    ResultBlock::Text(part) => part,
                    ResultBlock::ToolReference(name) => name.into(),
                    ResultBlock::Other(kind) => format!("[{kind}]").into(),
                };
                let line_end = usize::from(index > 0);
                if joined.missing > 0 || joined.text.len() > MAX_KEPT_RESULT_BYTES {
                    joined.missing += line_end + part.text.len() + part.missing;
                    continue;
                }
                if line_end > 0 {
                    joined.text.push('\n');
                }
                joined.text.push_str(&part.text);
                joined.missing = part.missing;
            }
            cut_summary(joined)
        }
    }
}

/// The redaction and the cut of a tool result text ([`summary`]). The end of
/// a text that the parse cut can hold the start of a token, which the
/// redaction does not find: it is dropped, and counts as missing.
fn cut_summary(content: CutText) -> String {
    let CutText { text, mut missing } = content;
    let mut text = redact_token_paths(&text);
    if missing > 0 {
        let mut end = text.len().saturating_sub(REDACT_ROOM);
        while !text.is_char_boundary(end) {
            end -= 1;
        }
        missing += text.len() - end;
        text.truncate(end);
    }
    cut_tool_result(text, missing)
}

/// `RateLimited` when a `rate_limit_event` of the turn refused a request,
/// else `Other`.
fn limit_kind(limit: Option<Option<UnixMillis>>) -> ErrorKind {
    match limit {
        Some(resets_at) => ErrorKind::RateLimited { resets_at },
        None => ErrorKind::Other,
    }
}

/// Unix seconds to unix milliseconds. `None` on an overflow.
fn seconds_to_millis(seconds: u64) -> Option<UnixMillis> {
    UnixMillis::try_from(seconds).ok()?.checked_mul(1000)
}

/// The reset time in a limit text of the form `...limit reached|<unix
/// seconds>`, which older versions of the CLI wrote (vibe-code). Not tested.
fn reset_in_text(text: &str) -> Option<UnixMillis> {
    let (_, after) = text.split_once('|')?;
    let digits: &str = &after[..after
        .find(|c: char| !c.is_ascii_digit())
        .unwrap_or(after.len())];
    if digits.len() != 10 {
        return None;
    }
    seconds_to_millis(digits.parse().ok()?)
}

/// The `Error` event of a `result` with `is_error: true` that is not an
/// interrupt. `limit`: the mark of a `rate_limit_event` that refused a
/// request in this turn.
///
/// The kind (#217): `LoginNeeded` for a login text at the start of `result`;
/// else `RateLimited` for a text that names a plan-window reset
/// ([`WINDOW_RESET_TEXTS`], #237); else `Other` for a text of
/// [`NOT_LIMIT_TEXTS`]; else `RateLimited` for the limit mark, for
/// `api_error_status` 429, or for a limit text ([`LIMIT_TEXTS`]); else
/// `Other`. The reset time comes from the `rate_limit_event`, else from the
/// text.
///
/// M4 (#371): on the API-key route (`key_route`), no credit and a refused
/// key are `ApiKeyRefused` with the text of the app ([`key_refusal`]). The
/// member stops, its messages wait, and the text tells the user what to do.
/// On the subscription route a "credit" text stays `Other` (#217: it is not
/// a limit).
fn error_of_failed_turn(
    result: &TurnResult,
    limit: Option<Option<UnixMillis>>,
    key_route: bool,
) -> DriverEvent {
    let text = result.result.as_deref().unwrap_or_default();
    if key_route && let Some(message) = key_refusal(result, text) {
        return DriverEvent::Error {
            message,
            kind: ErrorKind::ApiKeyRefused,
            recoverable: false,
        };
    }
    // The texts of the vendor are at the start of `result`.
    let kind = if LOGIN_TEXTS
        .iter()
        .any(|login| text.trim_start().starts_with(login))
    {
        ErrorKind::LoginNeeded
    } else if names_any(text, WINDOW_RESET_TEXTS)
        || (!names_any(text, NOT_LIMIT_TEXTS)
            && (limit.is_some()
                || result.api_error_status == Some(STATUS_TOO_MANY_REQUESTS)
                || names_any(text, LIMIT_TEXTS)))
    {
        ErrorKind::RateLimited {
            resets_at: limit.flatten().or_else(|| reset_in_text(text)),
        }
    } else {
        ErrorKind::Other
    };
    let message = if text.trim().is_empty() {
        format!(
            "The turn failed ({}).",
            plain_name(result.subtype.as_deref().unwrap_or("no subtype"))
        )
    } else {
        // #374 review (P1-1): the redaction before the cut, so that a cut
        // never leaves a part of a token.
        truncate(&redact_token_paths(text), MAX_ERROR_BYTES)
    };
    DriverEvent::Error {
        message,
        kind,
        recoverable: false,
    }
}

/// M4 (#371): the text of a refusal of the API key on the API-key route, or
/// `None` for each other failed turn ([`NO_CREDIT_TEXTS`],
/// [`KEY_REFUSED_TEXTS`]).
fn key_refusal(result: &TurnResult, text: &str) -> Option<String> {
    if names_any(text, NO_CREDIT_TEXTS) {
        return Some(format!(
            "The Anthropic API accepted your API key, but its account has no credit ({}). Add \
             credit to that account, or log in with your Claude subscription (`claude auth \
             login`), then click Retry. A wait does not help. To stop using the key, turn off \
             'Use my API key' in Settings, Providers.",
            truncate(
                &redact_token_paths(text.trim().trim_end_matches('.')),
                MAX_ERROR_BYTES
            )
        ));
    }
    let refused = result.api_error_status == Some(STATUS_UNAUTHORIZED)
        || KEY_REFUSED_TEXTS
            .iter()
            .any(|start| text.trim_start().starts_with(start));
    refused.then(|| {
        "The Anthropic API refused your API key (HTTP 401): the key is not valid, or it was \
         revoked. Export a valid ANTHROPIC_API_KEY in your login shell and restart the app, or \
         log in with your Claude subscription (`claude auth login`), then click Retry. To stop \
         using the key, turn off 'Use my API key' in Settings, Providers."
            .to_owned()
    })
}

/// True when `text` holds one of `texts` (lower case; a typographic
/// apostrophe counts as `'`).
fn names_any(text: &str, texts: &[&str]) -> bool {
    let text = text.to_lowercase().replace('\u{2019}', "'");
    texts.iter().any(|part| text.contains(part))
}

/// Why `account` does not show the route that the app chose.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum RouteProblem {
    #[error("the CLI reported no readable account")]
    Unreadable,
    #[error("the CLI uses the API provider {0}, which the app does not use")]
    OtherProvider(String),
    #[error("the CLI uses an API key from {0}, not the subscription login")]
    ApiKey(String),
    #[error("the CLI uses a token from {0}, not the subscription login")]
    Token(String),
    #[error("the CLI has no credential")]
    NoCredential,
    #[error("the account shows no subscription")]
    NoSubscription,
    /// M4, the API-key route: a key source other than [`KEY_SOURCE`], for
    /// example `apiKeyHelper`.
    #[error("the CLI uses an API key from {0}, not the API key of the app")]
    OtherKeySource(String),
    /// M4, the API-key route: a token source and no key source.
    #[error("the CLI uses a token from {0}, not the API key of the app")]
    TokenNotKey(String),
    /// M4, the API-key route: no key source and no token source.
    #[error("the CLI reports no API key")]
    NoKey,
}

/// The route of a session from `account` in the `initialize` reply (PRD 5 (d);
/// `docs/drivers.md`, "Claude Code: the signals"), checked against
/// `expected`, the route that `ProviderService::ready` chose
/// (`docs/design-m4.md`, section 6.4). Each other account fails closed.
///
/// - `Subscription`: `apiProvider` is `"firstParty"`, `apiKeySource` and
///   `tokenSource` are absent, and `subscriptionType` is present (M1).
/// - `ApiKey`: `apiProvider` is `"firstParty"` and `apiKeySource` is
///   [`KEY_SOURCE`]. A `tokenSource` next to it is allowed (the CLI showed
///   `tokenSource: "claude.ai"` with a key and a stored login). Each other
///   key source (also `apiKeyHelper`), a token source alone (also
///   `tokenSource: "none"`, no credential) and each other provider are
///   refused.
///
/// The function reads no value of `subscriptionType` and keeps none.
pub fn route_from_account(account: &Value, expected: Route) -> Result<Route, RouteProblem> {
    let Value::Object(map) = account else {
        return Err(RouteProblem::Unreadable);
    };
    let get = |field: &str| map.get(field).filter(|value| !value.is_null());
    let name = |value: &Value| {
        value
            .as_str()
            .map_or_else(|| "<other>".to_owned(), plain_name)
    };
    match get("apiProvider").and_then(Value::as_str) {
        Some("firstParty") => {}
        Some(provider) => return Err(RouteProblem::OtherProvider(plain_name(provider))),
        None => return Err(RouteProblem::Unreadable),
    }
    if expected == Route::ApiKey {
        return match (get("apiKeySource"), get("tokenSource")) {
            (Some(source), _) if source.as_str() == Some(KEY_SOURCE) => Ok(Route::ApiKey),
            (Some(source), _) => Err(RouteProblem::OtherKeySource(name(source))),
            (None, Some(source)) if source.as_str() == Some(NO_KEY_SOURCE) => {
                Err(RouteProblem::NoCredential)
            }
            (None, Some(source)) => Err(RouteProblem::TokenNotKey(name(source))),
            (None, None) => Err(RouteProblem::NoKey),
        };
    }
    if let Some(source) = get("apiKeySource") {
        return Err(RouteProblem::ApiKey(name(source)));
    }
    if let Some(source) = get("tokenSource") {
        return Err(match source.as_str() {
            Some("none") => RouteProblem::NoCredential,
            _ => RouteProblem::Token(name(source)),
        });
    }
    if get("subscriptionType").is_none() {
        return Err(RouteProblem::NoSubscription);
    }
    Ok(Route::Subscription)
}

/// The model list from the payload of the `initialize` reply
/// (`response.response`; `docs/drivers.md`, "The `initialize` control request
/// and the model list"). The effort levels of a model are the levels of
/// `supportedEffortLevels` that map to [`Effort`]. `xhigh` has no normalized
/// level (PRD 6.3). An empty list or a row with no `value` or `displayName`
/// is an error.
pub fn models_from_initialize(reply: &Value) -> Result<Vec<ModelInfo>, ProtocolError> {
    const WHAT: &str = "the `initialize` reply";
    let reply = Fields::of(reply, WHAT, "response")?;
    let rows = reply.arr("models")?;
    if rows.is_empty() {
        return Err(ProtocolError::Shape {
            what: WHAT,
            field: "models",
        });
    }
    let mut models = Vec::with_capacity(rows.len());
    for row in rows {
        let row = Fields::of(row, WHAT, "models")?;
        let id = row.str("value")?.to_owned();
        let mut effort_levels = Vec::new();
        if row.opt_bool("supportsEffort")?.unwrap_or(false) {
            for level in row
                .opt_str_list("supportedEffortLevels")?
                .unwrap_or_default()
            {
                if let Ok(effort) = level.parse::<Effort>()
                    && !effort_levels.contains(&effort)
                {
                    effort_levels.push(effort);
                }
            }
        }
        models.push(ModelInfo {
            is_default: id == DEFAULT_MODEL_VALUE,
            display_name: row.str("displayName")?.to_owned(),
            id,
            effort_levels,
        });
    }
    Ok(models)
}

/// The state of the bus MCP server in an `mcp_status` reply.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BusStatus {
    pub state: ServerState,
    /// The name of each other server. With `--strict-mcp-config` the list is
    /// empty (PRD 12). A name is cut to 64 bytes.
    pub other_servers: Vec<String>,
}

impl BusStatus {
    /// The bus is connected and no other server is present.
    pub fn is_ready(&self) -> bool {
        self.state == ServerState::Connected && self.other_servers.is_empty()
    }
}

/// `status` of the bus server.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ServerState {
    Connected,
    Pending,
    NeedsAuth,
    /// `error` holds no member token: the parser replaces each bus URL path.
    Failed {
        error: Option<String>,
    },
    /// The reply does not name the server.
    Missing,
    /// Another status. A short plain name, or `<other>`.
    Other(String),
}

/// The state of the server `server` from the payload of the `mcp_status`
/// reply (`response.response`; `docs/drivers.md`, "How the stream reports the
/// state of the server"). The reply holds the member token in `config.url`:
/// the result holds no URL.
pub fn bus_status(reply: &Value, server: &str) -> Result<BusStatus, ProtocolError> {
    const WHAT: &str = "the `mcp_status` reply";
    let reply = Fields::of(reply, WHAT, "response")?;
    let entries = reply.arr("mcpServers")?;
    // The one rule of the start check and of the check of each turn (#140).
    let servers = read_mcp_servers(entries, WHAT, "mcpServers")?;
    let (bus, others) = split_mcp_servers(&servers, server);
    let other_servers = others
        .iter()
        .map(|other| truncate(&other.name.replace(char::is_control, "?"), 64))
        .collect();
    let state = match bus {
        None => ServerState::Missing,
        Some((index, bus)) => match bus.status.as_str() {
            "connected" => ServerState::Connected,
            "pending" => ServerState::Pending,
            "needs-auth" => ServerState::NeedsAuth,
            "failed" => {
                // `read_mcp_servers` read each entry, so the entry is an object.
                let error = match entries.get(index) {
                    Some(entry) => Fields::of(entry, WHAT, "mcpServers")?.opt_str("error")?,
                    None => None,
                };
                ServerState::Failed {
                    error: error.map(|error| truncate(&redact_token_paths(error), MAX_ERROR_BYTES)),
                }
            }
            other => ServerState::Other(plain_name(other)),
        },
    };
    Ok(BusStatus {
        state,
        other_servers,
    })
}

/// The bus entry (with its index) and each other entry of a list of MCP
/// servers. The first entry named `bus` is the bus. Each other entry, also a
/// second entry named `bus`, is another server. The start check
/// ([`bus_status`]) and the check of each `system/init` of the driver use
/// this one split (#140).
pub fn split_mcp_servers<'a>(
    servers: &'a [McpServer],
    bus: &str,
) -> (Option<(usize, &'a McpServer)>, Vec<&'a McpServer>) {
    let mut found = None;
    let mut others = Vec::new();
    for (index, entry) in servers.iter().enumerate() {
        if entry.name == bus && found.is_none() {
            found = Some((index, entry));
        } else {
            others.push(entry);
        }
    }
    (found, others)
}

#[cfg(test)]
mod tests {
    use std::collections::HashMap;
    use std::fs;
    use std::path::{Path, PathBuf};
    use std::sync::LazyLock;

    use proptest::prelude::*;
    use serde_json::json;

    /// The CLI versions whose recorded output the tests replay: the
    /// `testedVersions` of the catalog entry (`docs/design-m4.md`, section
    /// 5.1). Each version has the directory
    /// `tests/fixtures/<provider>-<version>/`, and a test fails when it is
    /// missing.
    static TESTED_VERSIONS: LazyLock<Vec<String>> = LazyLock::new(|| {
        let catalog = crate::catalog::builtin().unwrap();
        let id = crate::model::ProviderId::from(super::super::factory::PROVIDER_ID);
        catalog.entry(&id).unwrap().tested_versions.clone()
    });

    use super::super::protocol::{
        ControlBody, MAX_KEPT_VALUE_BYTES, MAX_LINE_BYTES, MAX_PROBLEMS_PER_LINE, SYNTHETIC_MODEL,
        control_request, parse_line, user_message,
    };
    use super::*;
    use crate::bus_mcp::SERVER_NAME;

    /// The version of the recorded runs that the exact tests below replay.
    const VERSION: &str = "2.1.335";

    // ---------------------------------------------------------------------
    // Fixture access
    // ---------------------------------------------------------------------

    fn fixtures_root() -> PathBuf {
        Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("tests")
            .join("fixtures")
    }

    /// Each file below `dir`, sorted.
    fn files_below(dir: &Path) -> Vec<PathBuf> {
        let mut files = Vec::new();
        let mut dirs = vec![dir.to_path_buf()];
        while let Some(dir) = dirs.pop() {
            for entry in fs::read_dir(&dir).unwrap() {
                let path = entry.unwrap().path();
                if path.is_dir() {
                    dirs.push(path);
                } else {
                    files.push(path);
                }
            }
        }
        files.sort();
        files
    }

    /// The fixture directory of one CLI version below `root`. An error when
    /// the directory does not exist or holds no recorded stdout.
    fn fixture_dir_in(root: &Path, version: &str) -> Result<PathBuf, String> {
        let dir = root.join(format!("claude-{version}"));
        if !dir.is_dir() {
            return Err(format!("no fixture directory {}", dir.display()));
        }
        let recorded = files_below(&dir).into_iter().any(|file| {
            file.file_name().is_some_and(|name| name == "stdout.jsonl")
                && fs::metadata(&file).is_ok_and(|meta| meta.len() > 0)
        });
        if !recorded {
            return Err(format!("{} holds no stdout.jsonl", dir.display()));
        }
        Ok(dir)
    }

    fn fixture(path: &str) -> PathBuf {
        fixture_dir_in(&fixtures_root(), VERSION)
            .unwrap()
            .join(path)
    }

    fn read_lines(path: &Path) -> Vec<String> {
        fs::read_to_string(path)
            .unwrap_or_else(|error| panic!("{}: {error}", path.display()))
            .lines()
            .filter(|line| !line.trim().is_empty())
            .map(str::to_owned)
            .collect()
    }

    fn json_lines(path: &Path) -> Vec<Value> {
        read_lines(path)
            .iter()
            .map(|line| serde_json::from_str(line).unwrap())
            .collect()
    }

    /// Each recorded stdout line of each tested version.
    static ALL_LINES: LazyLock<Vec<String>> = LazyLock::new(|| {
        let mut lines = Vec::new();
        for version in TESTED_VERSIONS.iter() {
            let dir = fixture_dir_in(&fixtures_root(), version).unwrap();
            for file in files_below(&dir) {
                let name = file.file_name().unwrap().to_string_lossy().into_owned();
                if name == "stdout.jsonl" || name == "responses.jsonl" {
                    lines.extend(read_lines(&file));
                }
            }
        }
        lines
    });

    // ---------------------------------------------------------------------
    // Replay
    // ---------------------------------------------------------------------

    /// One line that the spike wrote to stdin.
    enum Input {
        /// A user message. A slash command starts no turn. A message with a
        /// `uuid` gets `command_lifecycle` lines: its turn starts at its
        /// `started` line (issue #201). A message with no `uuid` starts its
        /// turn at the write.
        User {
            id: InputId,
            slash: bool,
            uuid: bool,
        },
        Control {
            request_id: String,
            /// M4: an `interrupt` request. Its reply holds the `cancelled`
            /// list of the steered inputs that the CLI dropped.
            interrupt: bool,
        },
        /// M3: the answer of the driver to a control request of the CLI
        /// (`can_use_tool`). The parser keeps no state for it.
        Answer,
    }

    /// The stdin lines of a fixture. A fixture with no stdin file, or with a
    /// plain text prompt, has one user message.
    fn stdin_inputs(dir: &Path) -> Vec<Input> {
        let plain = |text: &str| {
            vec![Input::User {
                id: InputId::from("input-1"),
                slash: text.starts_with('/'),
                uuid: false,
            }]
        };
        let path = [dir.join("stdin.jsonl"), dir.join("stdin.txt")]
            .into_iter()
            .find(|path| path.exists());
        let Some(path) = path else {
            return plain("");
        };
        let lines = read_lines(&path);
        let values: Vec<Value> = lines
            .iter()
            .map_while(|line| serde_json::from_str::<Value>(line).ok())
            .filter(Value::is_object)
            .collect();
        if values.len() != lines.len() {
            return plain(&fs::read_to_string(&path).unwrap());
        }
        values
            .iter()
            .enumerate()
            .map(|(index, value)| match value["type"].as_str() {
                Some("user") => Input::User {
                    id: InputId::from(
                        value["uuid"]
                            .as_str()
                            .map_or_else(|| format!("input-{}", index + 1), str::to_owned),
                    ),
                    slash: value["message"]["content"]
                        .as_str()
                        .is_some_and(|text| text.starts_with('/')),
                    uuid: value["uuid"].is_string(),
                },
                Some("control_request") => Input::Control {
                    request_id: value["request_id"].as_str().unwrap().to_owned(),
                    interrupt: value["request"]["subtype"] == "interrupt",
                },
                Some("control_response") => Input::Answer,
                other => panic!("{}: stdin type {other:?}", path.display()),
            })
            .collect()
    }

    /// The parser together with the recorded stdout of one fixture.
    struct Replay {
        parser: StreamParser,
        stdout: Vec<String>,
        read: Vec<bool>,
        out: Vec<Parsed>,
    }

    impl Replay {
        fn new(stdout: Vec<String>) -> Self {
            Self {
                parser: StreamParser::new(),
                read: vec![false; stdout.len()],
                stdout,
                out: Vec::new(),
            }
        }

        /// What the driver does when it writes the line to stdin.
        fn write(&mut self, input: &Input) {
            if let Input::Control {
                request_id,
                interrupt: true,
            } = input
            {
                self.parser.on_interrupt(request_id);
            }
            if let Input::User { slash: true, .. } = input {
                self.parser.on_command();
            }
            if let Input::User {
                id,
                slash: false,
                uuid,
            } = input
            {
                if self.parser.running_turn().is_some() {
                    self.parser.on_steer(id).unwrap();
                } else if *uuid {
                    // The parser gives `TurnStarted` at the `started` line.
                    self.parser.on_prompt(id).unwrap();
                } else {
                    let turn_id = self.parser.on_prompt_started(id).unwrap();
                    self.out
                        .push(Parsed::Event(DriverEvent::TurnStarted { turn_id }));
                }
            }
        }

        fn read(&mut self, index: usize) {
            assert!(
                !self.read[index],
                "stdout line {} read two times",
                index + 1
            );
            self.read[index] = true;
            let parsed = self.parser.on_line(&self.stdout[index]);
            self.out.extend(parsed);
        }

        /// Reads stdout lines up to and with the first line that `stop`
        /// accepts.
        fn read_until(&mut self, stop: impl Fn(&Value) -> bool) {
            while let Some(index) = self.read.iter().position(|read| !read) {
                self.read(index);
                let value: Value = serde_json::from_str(&self.stdout[index]).unwrap();
                if stop(&value) {
                    return;
                }
            }
        }

        /// A stdout line that `stop` accepts was read already.
        fn was_read(&self, stop: impl Fn(&Value) -> bool) -> bool {
            self.stdout.iter().zip(&self.read).any(|(line, read)| {
                *read && serde_json::from_str::<Value>(line).is_ok_and(|value| stop(&value))
            })
        }

        fn finish(mut self) -> Vec<Parsed> {
            while let Some(index) = self.read.iter().position(|read| !read) {
                self.read(index);
            }
            self.out
        }
    }

    /// Replays one recorded run through the parser, in the recorded order of
    /// stdin and stdout. With no `timeline.jsonl`, each stdin line waits for
    /// its answer: a control request for its reply, a user message for a
    /// `result`.
    fn replay(path: &str) -> Vec<Parsed> {
        replay_dir(&fixture(path))
    }

    fn replay_dir(dir: &Path) -> Vec<Parsed> {
        let inputs = stdin_inputs(dir);
        let mut replay = Replay::new(read_lines(&dir.join("stdout.jsonl")));
        let timeline = dir.join("timeline.jsonl");
        if timeline.exists() {
            for entry in json_lines(&timeline) {
                let index = usize::try_from(entry["line"].as_u64().unwrap() - 1).unwrap();
                match entry["dir"].as_str().unwrap() {
                    "in" => replay.write(&inputs[index]),
                    "out" => replay.read(index),
                    other => panic!("timeline direction {other}"),
                }
            }
        } else {
            for input in &inputs {
                replay.write(input);
                match input {
                    Input::Control { request_id, .. } => {
                        let reply = |line: &Value| {
                            line["type"] == "control_response"
                                && line["response"]["request_id"] == request_id.as_str()
                        };
                        // An interrupt can end the turn before its reply
                        // line was read in order (C4 of #271).
                        if !replay.was_read(reply) {
                            replay.read_until(reply);
                        }
                    }
                    Input::User { .. } => replay.read_until(|line| line["type"] == "result"),
                    Input::Answer => {}
                }
            }
        }
        replay.finish()
    }

    fn events(parsed: &[Parsed]) -> Vec<DriverEvent> {
        parsed
            .iter()
            .filter_map(|parsed| match parsed {
                Parsed::Event(event) => Some(event.clone()),
                _ => None,
            })
            .collect()
    }

    /// A short text form of each result: turn IDs become `t1`, `t2`, ... in
    /// the order of their first use, and consecutive text deltas are joined.
    fn render(parsed: &[Parsed]) -> Vec<String> {
        let mut turns: HashMap<TurnId, usize> = HashMap::new();
        let mut turn = |id: &TurnId| {
            let next = turns.len() + 1;
            format!("t{}", turns.entry(id.clone()).or_insert(next))
        };
        let mut out = Vec::new();
        let mut text: Option<String> = None;
        for parsed in parsed {
            match parsed {
                Parsed::Ignore => continue,
                Parsed::Event(DriverEvent::TextDelta { text: delta }) => {
                    text.get_or_insert_default().push_str(delta);
                    continue;
                }
                _ => {}
            }
            if let Some(text) = text.take() {
                out.push(format!("text {text:?}"));
            }
            let line = match parsed {
                Parsed::Ignore => continue,
                Parsed::LostEvents => "lost events".to_owned(),
                Parsed::Init(init) => format!(
                    "init{}{}",
                    if init.first { " first" } else { "" },
                    if init.route_signal(Route::Subscription) {
                        ""
                    } else {
                        " route-signal-bad"
                    }
                ),
                Parsed::Control(reply) => format!(
                    "control {} {}",
                    reply.request_id,
                    if reply.outcome.is_ok() { "ok" } else { "error" }
                ),
                Parsed::Request(request) => {
                    format!("request {} {}", request.request_id, request.subtype)
                }
                Parsed::CancelRequest(id) => format!("cancel request {id}"),
                Parsed::OversizeRequest(id) => format!("oversize request {id}"),
                Parsed::CommandDone { compacted } => format!("command done compacted={compacted}"),
                Parsed::Invalid(error) => format!("invalid: {error}"),
                Parsed::Lost(error) => format!("lost: {error}"),
                Parsed::Event(event) => match event {
                    DriverEvent::TurnStarted { turn_id } => format!("start {}", turn(turn_id)),
                    DriverEvent::ToolCall { id, name, .. } => format!("call {id} {name}"),
                    DriverEvent::ToolResult { id, ok, .. } => {
                        format!("result {id} {}", if *ok { "ok" } else { "error" })
                    }
                    DriverEvent::Usage {
                        context_tokens,
                        context_window,
                        input,
                        output,
                    } => format!(
                        "usage context={context_tokens} window={context_window:?} in={input} out={output}"
                    ),
                    DriverEvent::TurnCompleted {
                        turn_id,
                        stop,
                        inputs,
                    } => format!(
                        "end {} {} [{}]",
                        turn(turn_id),
                        stop.as_str(),
                        inputs
                            .iter()
                            .map(InputId::as_str)
                            .collect::<Vec<_>>()
                            .join(", ")
                    ),
                    DriverEvent::Compacted {
                        cause,
                        before_tokens,
                    } => format!("compacted {cause:?} before={before_tokens:?}"),
                    DriverEvent::InputsCancelled { inputs } => format!(
                        "cancelled [{}]",
                        inputs
                            .iter()
                            .map(InputId::as_str)
                            .collect::<Vec<_>>()
                            .join(", ")
                    ),
                    DriverEvent::Error {
                        message,
                        kind,
                        recoverable,
                    } => format!("error {kind:?} recoverable={recoverable}: {message}"),
                    other => format!("{other:?}"),
                },
            };
            out.push(line);
        }
        if let Some(text) = text.take() {
            out.push(format!("text {text:?}"));
        }
        out
    }

    fn assert_render(path: &str, expected: &[&str]) {
        assert_eq!(render(&replay(path)), expected, "fixture {path:?}");
    }

    /// The stdout line of a fixture whose JSON value `pick` accepts.
    fn stdout_line(path: &str, pick: impl Fn(&Value) -> bool) -> Value {
        json_lines(&fixture(path).join("stdout.jsonl"))
            .into_iter()
            .find(|line| pick(line))
            .unwrap_or_else(|| panic!("{path}: no such line"))
    }

    /// The payload of the success reply to `request_id` in a fixture.
    fn reply_payload(path: &Path, request_id: &str) -> Value {
        json_lines(path)
            .into_iter()
            .find(|line| {
                line["type"] == "control_response" && line["response"]["request_id"] == request_id
            })
            .map(|line| line["response"]["response"].clone())
            .unwrap_or_else(|| panic!("{}: no reply {request_id}", path.display()))
    }

    /// A parser with one running turn for the input `in-1`.
    fn running() -> (StreamParser, TurnId) {
        let mut parser = StreamParser::new();
        let turn = parser.on_prompt_started(&InputId::from("in-1")).unwrap();
        (parser, turn)
    }

    fn feed(parser: &mut StreamParser, line: Value) -> Vec<Parsed> {
        parser.on_line(&line.to_string())
    }

    fn result_line(fields: Value) -> Value {
        let mut line = json!({"type": "result", "subtype": "success", "is_error": false,
            "terminal_reason": "completed", "num_turns": 1, "result": "ok",
            "usage": {"input_tokens": 3, "output_tokens": 4, "cache_read_input_tokens": 5,
                "cache_creation_input_tokens": 6}});
        for (key, value) in fields.as_object().unwrap() {
            line[key] = value.clone();
        }
        line
    }

    fn assistant_line(id: &str, blocks: Value, usage: Option<Value>) -> Value {
        let mut message = json!({"id": id, "model": "m", "content": blocks});
        if let Some(usage) = usage {
            message["usage"] = usage;
        }
        json!({"type": "assistant", "message": message, "parent_tool_use_id": null})
    }

    fn text_delta(text: &str) -> Value {
        json!({"type": "stream_event", "event": {"type": "content_block_delta", "index": 0,
            "delta": {"type": "text_delta", "text": text}}, "parent_tool_use_id": null})
    }

    /// M4, the L5 run of 15 December 2026 (Claude Code 2.1.341, the recorded
    /// lines of `claude-2.1.341/api-key-refused/lines.jsonl`, IDs zeroed): an
    /// API key whose account has no credit gives an assistant line with
    /// `error: "billing_error"` (HTTP 400) and the `result` "Credit balance
    /// is too low" with `terminal_reason: "api_error"`. On the API-key route
    /// it is `ApiKeyRefused` with the text of the app; on the subscription
    /// route it stays `Other` (#217: "credit" is not a limit).
    #[test]
    fn a_credit_refusal_on_the_key_route_is_a_refusal_of_the_key() {
        let path = fixtures_root().join("claude-2.1.341/api-key-refused/lines.jsonl");
        let lines: Vec<String> = fs::read_to_string(&path)
            .unwrap()
            .lines()
            .map(str::to_owned)
            .collect();
        assert_eq!(lines.len(), 2);
        for route in [
            crate::model::Route::ApiKey,
            crate::model::Route::Subscription,
        ] {
            let mut parser = StreamParser::for_route(route);
            parser.on_prompt_started(&InputId::from("in-1")).unwrap();
            let parsed: Vec<Parsed> = lines.iter().flat_map(|line| parser.on_line(line)).collect();
            assert!(
                !parsed.iter().any(|item| matches!(item, Parsed::Invalid(_))),
                "{parsed:?}"
            );
            let errors: Vec<(&ErrorKind, &String)> = parsed
                .iter()
                .filter_map(|item| match item {
                    Parsed::Event(DriverEvent::Error { kind, message, .. }) => {
                        Some((kind, message))
                    }
                    _ => None,
                })
                .collect();
            assert_eq!(errors.len(), 1, "{route:?}: {parsed:?}");
            let (kind, message) = errors[0];
            if route == crate::model::Route::ApiKey {
                assert_eq!(*kind, ErrorKind::ApiKeyRefused);
                assert_eq!(
                    message,
                    "The Anthropic API accepted your API key, but its account has no credit \
                     (Credit balance is too low). Add credit to that account, or log in with your \
                     Claude subscription (`claude auth login`), then click Retry. A wait does not \
                     help. To stop using the key, turn off 'Use my API key' in Settings, Providers."
                );
            } else {
                assert_eq!(*kind, ErrorKind::Other);
                assert_eq!(message, "Credit balance is too low");
            }
            assert!(parsed.iter().any(|item| matches!(
                item,
                Parsed::Event(DriverEvent::TurnCompleted {
                    stop: StopReason::Failed,
                    ..
                })
            )));
        }
    }

    /// M4 (#325, L5.1): a paid turn on the API-key route, recorded live on
    /// 15 December 2026 (`claude-2.1.341/api-key-turn/lines.jsonl`, IDs
    /// zeroed): signal 2 of the turn (`apiKeySource: "ANTHROPIC_API_KEY"`,
    /// `served_by_anthropic: true`) matches only the API-key route, and the
    /// turn ends `Completed` with its usage. The turn has no
    /// `rate_limit_event`: a turn on the key does not need one.
    #[test]
    fn a_paid_turn_on_the_key_route_has_the_signal_of_the_key() {
        let path = fixtures_root().join("claude-2.1.341/api-key-turn/lines.jsonl");
        let lines: Vec<String> = fs::read_to_string(&path)
            .unwrap()
            .lines()
            .map(str::to_owned)
            .collect();
        assert!(!lines.iter().any(|line| line.contains("rate_limit_event")));
        let mut parser = StreamParser::for_route(crate::model::Route::ApiKey);
        parser.on_prompt_started(&InputId::from("in-1")).unwrap();
        let parsed: Vec<Parsed> = lines.iter().flat_map(|line| parser.on_line(line)).collect();
        assert!(
            !parsed.iter().any(|item| matches!(
                item,
                Parsed::Invalid(_) | Parsed::Event(DriverEvent::Error { .. })
            )),
            "{parsed:?}"
        );
        let inits: Vec<&InitInfo> = parsed
            .iter()
            .filter_map(|item| match item {
                Parsed::Init(init) => Some(init),
                _ => None,
            })
            .collect();
        assert_eq!(inits.len(), 1);
        assert!(inits[0].route_signal(crate::model::Route::ApiKey));
        assert!(!inits[0].route_signal(crate::model::Route::Subscription));
        assert!(
            parsed
                .iter()
                .any(|item| matches!(item, Parsed::Event(DriverEvent::Usage { output: 4, .. })))
        );
        assert!(parsed.iter().any(|item| matches!(
            item,
            Parsed::Event(DriverEvent::TurnCompleted {
                stop: StopReason::Completed,
                ..
            })
        )));
    }

    /// #466 (c), the second live recording of 24 December 2026 (Claude Code
    /// 2.1.356 with `--forward-subagent-text`, the lines of
    /// `claude-2.1.356/subagent-text/lines.jsonl`, IDs zeroed, times fixed):
    /// a foreground `Agent` call. The subagent text comes as one `assistant`
    /// line with one `text` block and `parent_tool_use_id`, with no stream
    /// deltas. The `user` line of the subagent with `parent_tool_use_id`
    /// holds the prompt of the subagent as a `text` block and gives no event.
    /// The replay gives one `SubagentText` with the ID of the `Agent` call as
    /// its parent, the `ToolResult` of the call, the text of the agent and
    /// one `TurnCompleted`. The usage of the turn comes only from the lines
    /// of the agent. Each line is a known type.
    #[test]
    fn the_recorded_subagent_text_gives_one_subagent_text_event() {
        const TOOL: &str = "toolu_000000000000000000000001";
        const SEA: &str = "The sea is vast and restless, holding both the deepest trenches \
                           on Earth and the light that reaches the shore.";
        let path = fixtures_root().join("claude-2.1.356/subagent-text/lines.jsonl");
        let lines = read_lines(&path);
        for line in &lines {
            match parse_line(line) {
                Ok(Inbound::Unknown { kind }) => panic!("unknown type {kind:?}"),
                Ok(_) => {}
                Err(error) => panic!("{error}: {}", &line[..line.len().min(200)]),
            }
        }
        let subagent_users = lines
            .iter()
            .filter(|line| {
                let value: Value = serde_json::from_str(line).unwrap();
                value["type"] == "user" && value["parent_tool_use_id"] == TOOL
            })
            .count();
        assert_eq!(subagent_users, 1);
        let mut parser = StreamParser::new();
        parser.on_prompt_started(&InputId::from("in-1")).unwrap();
        let parsed: Vec<Parsed> = lines.iter().flat_map(|line| parser.on_line(line)).collect();
        assert!(
            !parsed.iter().any(|item| matches!(
                item,
                Parsed::Invalid(_) | Parsed::Event(DriverEvent::Error { .. })
            )),
            "{parsed:?}"
        );
        let events: Vec<&DriverEvent> = parsed
            .iter()
            .filter_map(|item| match item {
                Parsed::Event(event) => Some(event),
                _ => None,
            })
            .collect();
        let subagent: Vec<(&String, &String)> = events
            .iter()
            .filter_map(|event| match event {
                DriverEvent::SubagentText { parent, text } => Some((parent, text)),
                _ => None,
            })
            .collect();
        assert_eq!(subagent, [(&TOOL.to_owned(), &SEA.to_owned())]);
        let calls: Vec<(&String, &String)> = events
            .iter()
            .filter_map(|event| match event {
                DriverEvent::ToolCall { id, name, .. } => Some((id, name)),
                _ => None,
            })
            .collect();
        assert_eq!(calls, [(&TOOL.to_owned(), &"Agent".to_owned())]);
        assert!(events.iter().any(|event| matches!(
            event,
            DriverEvent::ToolResult { id, ok: true, summary }
                if id == TOOL && summary.contains(SEA)
        )));
        assert!(events.contains(&&DriverEvent::TextDelta {
            text: "done".into()
        }));
        // The context of the last `assistant` line of the agent (2 + 451 +
        // 47627), not of the line of the subagent (32 777).
        assert!(
            events.iter().any(|event| matches!(
                event,
                DriverEvent::Usage {
                    context_tokens: 48_080,
                    ..
                }
            )),
            "{events:?}"
        );
        let completed = events
            .iter()
            .filter(|event| {
                matches!(
                    event,
                    DriverEvent::TurnCompleted {
                        stop: StopReason::Completed,
                        ..
                    }
                )
            })
            .count();
        assert_eq!(completed, 1, "{events:?}");
    }

    /// M4 (#371): a key that the API refused, on the API-key route (the
    /// lines of spike #32 with a bogus `ANTHROPIC_API_KEY`): `ApiKeyRefused`
    /// with the text of the app. On the subscription route it stays `Other`.
    #[test]
    fn a_refused_key_on_the_key_route_is_a_refusal_of_the_key() {
        let refused = result_line(json!({"is_error": true, "terminal_reason": "api_error",
            "api_error_status": 401, "result": "Invalid API key · Fix external API key"}));
        let assistant = json!({"type": "assistant", "error": "authentication_failed",
            "message": {"model": "<synthetic>", "role": "assistant",
                "content": [{"type": "text", "text": "Invalid API key · Fix external API key"}]},
            "parent_tool_use_id": null});
        for route in [
            crate::model::Route::ApiKey,
            crate::model::Route::Subscription,
        ] {
            let mut parser = StreamParser::for_route(route);
            parser.on_prompt_started(&InputId::from("in-1")).unwrap();
            let mut parsed = feed(&mut parser, assistant.clone());
            parsed.extend(feed(&mut parser, refused.clone()));
            let kinds: Vec<(&ErrorKind, &String)> = parsed
                .iter()
                .filter_map(|item| match item {
                    Parsed::Event(DriverEvent::Error { kind, message, .. }) => {
                        Some((kind, message))
                    }
                    _ => None,
                })
                .collect();
            assert_eq!(kinds.len(), 1, "{route:?}: {parsed:?}");
            if route == crate::model::Route::ApiKey {
                assert_eq!(*kinds[0].0, ErrorKind::ApiKeyRefused);
                assert!(
                    kinds[0]
                        .1
                        .starts_with("The Anthropic API refused your API key (HTTP 401)"),
                    "{}",
                    kinds[0].1
                );
            } else {
                assert_eq!(*kinds[0].0, ErrorKind::Other);
            }
        }
    }

    // ---------------------------------------------------------------------
    // The fixture directory of each tested version
    // ---------------------------------------------------------------------

    #[test]
    fn each_tested_version_has_a_fixture_directory() {
        assert!(!TESTED_VERSIONS.is_empty());
        for version in TESTED_VERSIONS.iter() {
            fixture_dir_in(&fixtures_root(), version).unwrap();
        }
    }

    #[test]
    fn a_missing_or_empty_fixture_directory_fails() {
        let root = tempfile::tempdir().unwrap();
        assert!(fixture_dir_in(root.path(), "9.9.9").is_err());
        let dir = root.path().join("claude-9.9.9");
        fs::create_dir_all(dir.join("bus")).unwrap();
        assert!(fixture_dir_in(root.path(), "9.9.9").is_err());
        fs::write(dir.join("bus").join("stdout.jsonl"), "").unwrap();
        assert!(fixture_dir_in(root.path(), "9.9.9").is_err());
        fs::write(dir.join("bus").join("stdout.jsonl"), "{}\n").unwrap();
        assert_eq!(fixture_dir_in(root.path(), "9.9.9").unwrap(), dir);
    }

    #[test]
    fn each_recorded_line_is_a_known_type_with_a_known_shape() {
        assert!(ALL_LINES.len() > 500, "{} lines", ALL_LINES.len());
        for line in ALL_LINES.iter() {
            match parse_line(line) {
                Ok(Inbound::Unknown { kind }) => panic!("unknown type {kind:?}"),
                Ok(_) => {}
                Err(error) => panic!("{error}: {}", &line[..line.len().min(200)]),
            }
        }
    }

    /// Each fixture with a recorded stdout replays with no `Invalid` result,
    /// and each started turn ends one time.
    #[test]
    fn each_fixture_replays_and_each_turn_ends_one_time() {
        let mut replayed = 0;
        for version in TESTED_VERSIONS.iter() {
            let root = fixture_dir_in(&fixtures_root(), version).unwrap();
            for file in files_below(&root) {
                if file.file_name().unwrap() != "stdout.jsonl" {
                    continue;
                }
                let dir = file.parent().unwrap();
                let parsed = replay_dir(dir);
                replayed += 1;
                let mut open: Option<TurnId> = None;
                for item in &parsed {
                    match item {
                        Parsed::Invalid(error) => panic!("{}: {error}", dir.display()),
                        Parsed::Event(DriverEvent::TurnStarted { turn_id }) => {
                            assert!(open.is_none(), "{}: two open turns", dir.display());
                            open = Some(turn_id.clone());
                        }
                        Parsed::Event(DriverEvent::TurnCompleted {
                            turn_id, inputs, ..
                        }) => {
                            assert_eq!(open.take().as_ref(), Some(turn_id), "{}", dir.display());
                            // Only a turn that the CLI started by itself has
                            // no input (issues #195, #201).
                            assert!(
                                !inputs.is_empty()
                                    || dir.ends_with("turn-control/cli-turn")
                                    || dir.ends_with("turn-control/prompt-race"),
                                "{}",
                                dir.display()
                            );
                        }
                        Parsed::Event(
                            DriverEvent::TextDelta { .. } | DriverEvent::ToolCall { .. },
                        ) => {
                            assert!(open.is_some(), "{}: event outside a turn", dir.display());
                        }
                        _ => {}
                    }
                }
                assert!(open.is_none(), "{}: a turn did not end", dir.display());
            }
        }
        assert!(replayed >= 13, "{replayed} fixtures");
    }

    // ---------------------------------------------------------------------
    // Exact replays
    // ---------------------------------------------------------------------

    /// A normal turn with `--include-partial-messages`: the text comes from
    /// the delta only, and the `assistant` event does not send it again.
    #[test]
    fn a_normal_turn_gives_start_text_usage_and_completed() {
        let parsed = replay("");
        let events = events(&parsed);
        let DriverEvent::TurnStarted { turn_id } = &events[0] else {
            panic!("{events:?}");
        };
        let reply = stdout_line("", |line| line["type"] == "result")["result"]
            .as_str()
            .unwrap()
            .to_owned();
        assert_eq!(
            events,
            vec![
                DriverEvent::TurnStarted {
                    turn_id: turn_id.clone()
                },
                DriverEvent::TextDelta {
                    text: reply.clone()
                },
                DriverEvent::Usage {
                    context_tokens: 23231,
                    context_window: None,
                    input: 23231,
                    output: 4,
                },
                DriverEvent::TurnCompleted {
                    turn_id: turn_id.clone(),
                    stop: StopReason::Completed,
                    inputs: vec![InputId::from("input-1")],
                },
            ]
        );
        assert_eq!(
            render(&parsed),
            [
                "start t1",
                "init first",
                "text \"ok\"",
                "usage context=23231 window=None in=23231 out=4",
                "end t1 completed [input-1]",
            ]
        );
    }

    /// The bus fixtures have no partial messages, so no text: the parser
    /// never takes text from an `assistant` event.
    #[test]
    fn mcp_echo_gives_one_bus_tool_call_with_a_good_result() {
        let parsed = replay("bus/mcp-echo");
        assert_render(
            "bus/mcp-echo",
            &[
                "start t1",
                "init first",
                "call toolu_019ppH1vHeHwfPMqC2yVZCEW ToolSearch",
                "result toolu_019ppH1vHeHwfPMqC2yVZCEW ok",
                "call toolu_015ZSsrD25FxoDw169tznSJt mcp__room__echo",
                "result toolu_015ZSsrD25FxoDw169tznSJt ok",
                "usage context=23585 window=None in=70358 out=117",
                "end t1 completed [input-1]",
            ],
        );
        let bus_tool = format!("mcp__{SERVER_NAME}__echo");
        let calls: Vec<_> = events(&parsed)
            .into_iter()
            .filter_map(|event| match event {
                DriverEvent::ToolCall { id, name, input } if name == bus_tool => Some((id, input)),
                _ => None,
            })
            .collect();
        assert_eq!(calls.len(), 1);
        assert_eq!(calls[0].1, json!({"text": "hello-4"}));
        let results: Vec<_> = events(&parsed)
            .into_iter()
            .filter_map(|event| match event {
                DriverEvent::ToolResult { id, ok, summary } if id == calls[0].0 => {
                    Some((ok, summary))
                }
                _ => None,
            })
            .collect();
        assert_eq!(results, vec![(true, "hello-4".to_owned())]);
        // The `ToolSearch` result is a list of `tool_reference` blocks.
        assert!(events(&parsed).contains(&DriverEvent::ToolResult {
            id: "toolu_019ppH1vHeHwfPMqC2yVZCEW".into(),
            ok: true,
            summary: bus_tool.clone(),
        }));
    }

    #[test]
    fn mcp_denied_gives_a_tool_result_that_is_not_ok() {
        let parsed = replay("bus/mcp-denied");
        assert_render(
            "bus/mcp-denied",
            &[
                "start t1",
                "init first",
                "call toolu_01X1u4hSAJ7kcKwop7EuV18K ToolSearch",
                "result toolu_01X1u4hSAJ7kcKwop7EuV18K ok",
                "call toolu_01BQvdyugmC74b6gGiFQYRJE mcp__room__echo",
                "result toolu_01BQvdyugmC74b6gGiFQYRJE error",
                "usage context=23617 window=None in=70390 out=356",
                "end t1 completed [input-1]",
            ],
        );
        let denied = events(&parsed).into_iter().find_map(|event| match event {
            DriverEvent::ToolResult { id, ok, summary }
                if id == "toolu_01BQvdyugmC74b6gGiFQYRJE" =>
            {
                Some((ok, summary))
            }
            _ => None,
        });
        let (ok, summary) = denied.unwrap();
        assert!(!ok);
        assert!(summary.contains("permissions"), "{summary}");
    }

    /// The `result` has `is_error: true` and `error_during_execution`, but
    /// `terminal_reason` comes first.
    #[test]
    fn an_interrupt_control_request_gives_interrupted() {
        let result = stdout_line("turn-control/interrupt-control-request", |line| {
            line["type"] == "result"
        });
        assert_eq!(result["is_error"], true);
        assert_eq!(result["subtype"], "error_during_execution");
        assert_render(
            "turn-control/interrupt-control-request",
            &[
                "start t1",
                "init first",
                "call toolu_01EwYaakXRX37S8svGK2JtFK mcp__bus__slow",
                "control spike5-1 ok",
                "result toolu_01EwYaakXRX37S8svGK2JtFK error",
                "usage context=6417 window=None in=6417 out=55",
                "end t1 interrupted [input-1]",
                "start t2",
                "init",
                "text \"ok\"",
                "usage context=6718 window=None in=6718 out=4",
                "end t2 completed [input-3]",
            ],
        );
        assert!(
            !events(&replay("turn-control/interrupt-control-request"))
                .iter()
                .any(|event| matches!(event, DriverEvent::Error { .. }))
        );
    }

    #[test]
    fn interrupts_in_text_and_in_bash_give_interrupted() {
        assert_render(
            "turn-control/interrupt-control-request-text-bash",
            &[
                "start t1",
                "init first",
                "text \"The Keeper of the Narrow Light\\n\\nFor for\"",
                "control spike5-1 ok",
                "usage context=6402 window=None in=0 out=0",
                "end t1 interrupted [input-1]",
                "start t2",
                "init",
                "call toolu_01QfHQB68FLkWBjk13jvuWzF Bash",
                "control spike5-2 ok",
                "result toolu_01QfHQB68FLkWBjk13jvuWzF error",
                "usage context=6499 window=None in=6499 out=124",
                "end t2 interrupted [input-3]",
                "start t3",
                "init",
                "text \"**The Keeper of the Narrow Light**\\n\\nEvery ev\"",
                "control spike5-3 ok",
                "usage context=6877 window=None in=0 out=0",
                "end t3 interrupted [input-5]",
                "start t4",
                "init",
                "call toolu_01PNggTXkLwDSBNECLdX6kQ3 Bash",
                "control spike5-4 ok",
                "result toolu_01PNggTXkLwDSBNECLdX6kQ3 error",
                "usage context=7036 window=None in=7036 out=182",
                "end t4 interrupted [input-7]",
                "start t5",
                "init",
                "text \"ok\"",
                "usage context=7464 window=None in=7464 out=4",
                "end t5 completed [input-9]",
            ],
        );
    }

    #[test]
    fn sigint_gives_interrupted() {
        assert_render(
            "turn-control/interrupt-sigint",
            &[
                "start t1",
                "init first",
                "call toolu_01Nj6bHqTpNc7CHrRW2FDinX mcp__bus__slow",
                "result toolu_01Nj6bHqTpNc7CHrRW2FDinX error",
                "usage context=6413 window=None in=6413 out=55",
                "end t1 interrupted [input-1]",
            ],
        );
    }

    /// The first interrupt cancels the waiting input (`cancel_queued`): no
    /// turn takes it. The second (`send_now`) lets it run as the next turn.
    #[test]
    fn interrupt_queued_gives_the_inputs_of_each_turn() {
        assert_render(
            "turn-control/interrupt-queued",
            &[
                "start t1",
                "init first",
                "call toolu_01HhfC7RMUdEWirW1kG7BUmS mcp__bus__slow",
                "control spike5-1 ok",
                "result toolu_01HhfC7RMUdEWirW1kG7BUmS error",
                "usage context=6409 window=None in=6409 out=55",
                // M4: the steered input that waited ends before the stopped
                // turn (design-m4 7.3).
                "cancelled [8c83ccb1-9fc7-4a95-872d-7e62dde1f746]",
                "end t1 interrupted [ca35a09d-bf4d-4825-a4a1-853a49142863]",
                "start t2",
                "init",
                "call toolu_01MYbnerVMPUsirYjBs4X9G3 mcp__bus__slow",
                "control spike5-2 ok",
                "result toolu_01MYbnerVMPUsirYjBs4X9G3 error",
                "usage context=6723 window=None in=6723 out=109",
                "end t2 interrupted [397b63c9-b50a-44cb-8a97-8257054cb0d6]",
                "start t3",
                "init",
                "text \"pineapple\"",
                "usage context=7080 window=None in=7080 out=6",
                "end t3 completed [68a33ccf-7103-4652-9cc2-fa0864a6aaf4]",
            ],
        );
        // The cancelled input is in no turn: it ends one time, with
        // `InputsCancelled`.
        let cancelled = InputId::from("8c83ccb1-9fc7-4a95-872d-7e62dde1f746");
        assert!(!events(&replay("turn-control/interrupt-queued")).iter().any(
            |event| matches!(event, DriverEvent::TurnCompleted { inputs, .. } if inputs.contains(&cancelled))
        ));
    }

    /// The steered input reaches the running turn at the tool boundary: one
    /// turn answers both inputs.
    #[test]
    fn steer_at_a_tool_boundary_gives_one_turn_with_two_inputs() {
        assert_render(
            "turn-control/steer-tool",
            &[
                "start t1",
                "init first",
                "call toolu_01VMCbNT2h7fGzFmTcUt1kNQ mcp__bus__slow",
                "result toolu_01VMCbNT2h7fGzFmTcUt1kNQ ok",
                "call toolu_0133giCkX3rP5FN484ByiiyF mcp__bus__slow",
                "result toolu_0133giCkX3rP5FN484ByiiyF ok",
                "text \"done, pineapple\"",
                "usage context=6760 window=None in=19807 out=166",
                "end t1 completed [f7da87c2-295c-4dd3-bb27-83eccc7cee48, 23a85fc6-8859-42e4-825a-4d98d065e2eb]",
            ],
        );
    }

    /// The steered input waits for the end of the turn and runs as a new turn,
    /// which the parser starts.
    #[test]
    fn steer_while_text_streams_gives_a_second_turn() {
        let story =
            stdout_line("turn-control/steer-text", |line| line["type"] == "result")["result"]
                .as_str()
                .unwrap()
                .to_owned();
        let story = format!("text {story:?}");
        assert_render(
            "turn-control/steer-text",
            &[
                "start t1",
                "init first",
                &story,
                "usage context=6406 window=None in=6406 out=1167",
                "end t1 completed [ea7eda8c-9a62-40c7-b83d-e17346428c7d]",
                "start t2",
                "init",
                "text \"Understood. Pineapple is now included in my replies.\"",
                "usage context=7617 window=None in=7617 out=19",
                "end t2 completed [cff11ad8-c047-46fc-a40b-75759f413570]",
            ],
        );
    }

    /// Issue #195: when a background task ends, Claude Code 2.1.335 starts a
    /// turn by itself (`system/task_notification`, then `system/init` ...
    /// `result`). The parser starts a turn with no input at that init, with
    /// its events, and ends it with no input.
    #[test]
    fn a_turn_that_the_cli_starts_by_itself_is_a_turn_with_no_input() {
        let parsed = replay("turn-control/cli-turn");
        assert_eq!(
            render(&parsed),
            [
                "start t1",
                "init first",
                "call toolu_fixture01 Bash",
                "result toolu_fixture01 ok",
                "text \"started\"",
                "usage context=41101 window=None in=81914 out=109",
                "end t1 completed [00000000-0000-4000-8000-000000000001]",
                "start t2",
                "init",
                "text \"The background `sleep 8` finished with exit code 0.\"",
                "usage context=41507 window=None in=41507 out=20",
                "end t2 completed []",
            ]
        );
    }

    /// Issue #201, recording `turn-control/prompt-race`: the driver writes a
    /// prompt in the moment when the CLI starts a turn by itself. The CLI
    /// sends `queued` for the prompt, then the init of its own turn, its
    /// `result` with no `user_message_uuids`, then `started` of the prompt
    /// and the turn of the prompt. The parser gives the turn of the CLI with
    /// no input, and then the turn of the prompt with the ID that
    /// `on_prompt` returned.
    #[test]
    fn a_turn_of_the_cli_at_a_prompt_comes_first_and_the_prompt_waits() {
        let dir = fixture("turn-control/prompt-race");
        let inputs = stdin_inputs(&dir);
        let mut replay = Replay::new(read_lines(&dir.join("stdout.jsonl")));
        let mut returned = None;
        for entry in json_lines(&dir.join("timeline.jsonl")) {
            let index = usize::try_from(entry["line"].as_u64().unwrap() - 1).unwrap();
            match entry["dir"].as_str().unwrap() {
                "in" if index == 1 => {
                    let Input::User { id, .. } = &inputs[index] else {
                        panic!("stdin line 2 is a user message");
                    };
                    assert!(replay.parser.running_turn().is_none());
                    returned = Some(replay.parser.on_prompt(id).unwrap());
                }
                "in" => replay.write(&inputs[index]),
                _ => replay.read(index),
            }
        }
        let parsed = replay.finish();
        assert_eq!(
            render(&parsed),
            [
                "start t1",
                "init first",
                "call toolu_fixture01 Bash",
                "result toolu_fixture01 ok",
                "text \"started\"",
                "usage context=41115 window=None in=81928 out=113",
                "end t1 completed [00000000-0000-4000-8000-000000000001]",
                "start t2",
                "init",
                "text \"The background `sleep 6` finished with exit code 0.\"",
                "usage context=41537 window=None in=41537 out=20",
                "end t2 completed []",
                "start t3",
                "init",
                "text \"second\"",
                "usage context=41590 window=None in=41590 out=3",
                "end t3 completed [00000000-0000-4000-8000-000000000036]",
            ]
        );
        // The turn of the prompt has the ID that `on_prompt` returned.
        let last_start = events(&parsed)
            .into_iter()
            .rev()
            .find_map(|event| match event {
                DriverEvent::TurnStarted { turn_id } => Some(turn_id),
                _ => None,
            });
        assert_eq!(last_start, returned);
    }

    /// Issue #201: the other orders of a written prompt and a turn of the
    /// CLI, made from the lines of `turn-control/prompt-race`.
    ///
    /// - The CLI takes the prompt into its own turn at a tool boundary:
    ///   `started` comes while that turn runs, with no new init. That turn
    ///   lists the input, and the turn of the returned ID never starts.
    /// - The same with no `started` line: the `uuid` in
    ///   `user_message_uuids` of the `result` tells it.
    /// - A CLI with no `msg_lifecycle_v1` capability: the next init with no
    ///   running turn starts the turn of the prompt, as before #201.
    /// - The probe of the review round 2 of PR #199: the whole turn of the
    ///   CLI, then `started` and the turn of the prompt.
    #[test]
    fn a_written_prompt_starts_only_at_its_started_line() {
        let lines = json_lines(&fixture("turn-control/prompt-race").join("stdout.jsonl"));
        let wire = "00000000-0000-4000-8000-000000000036";
        let find = |pick: &dyn Fn(&Value) -> bool, from: usize| -> usize {
            from + lines[from..].iter().position(pick).unwrap()
        };
        let task = find(&|line| line["subtype"] == "task_updated", 0);
        let cli_init = find(&|line| line["subtype"] == "init", task);
        let cli_result = find(&|line| line["type"] == "result", cli_init);
        let started = find(&|line| line["state"] == "started", cli_result);
        let prompt_result = find(&|line| line["type"] == "result", started);
        let run = |lines: &[Value]| -> (Vec<String>, Option<TurnId>, StreamParser) {
            let mut parser = StreamParser::new();
            let returned = parser.on_prompt(&InputId::from(wire)).unwrap();
            let mut out = Vec::new();
            for line in lines {
                out.extend(parser.on_line(&line.to_string()));
            }
            let last_start = events(&out)
                .into_iter()
                .rev()
                .find_map(|event| match event {
                    DriverEvent::TurnStarted { turn_id } => Some(turn_id),
                    _ => None,
                });
            (
                render(&out),
                last_start.filter(|id| *id == returned),
                parser,
            )
        };
        let ends = |rendered: &[String]| -> Vec<String> {
            rendered
                .iter()
                .filter(|line| line.starts_with("start") || line.starts_with("end"))
                .cloned()
                .collect()
        };

        // The recorded order, from the end of the task.
        let (rendered, returned, parser) = run(&lines[task..]);
        assert_eq!(
            ends(&rendered),
            [
                "start t1",
                "end t1 completed []",
                "start t2",
                &format!("end t2 completed [{wire}]")
            ]
        );
        assert!(
            returned.is_some(),
            "the turn of the prompt has the returned ID"
        );
        assert!(parser.written_prompt().is_none());

        // Taken into the turn of the CLI: `started` before its `result`, and
        // the `result` lists the prompt.
        let mut joined: Vec<Value> = lines[task..cli_result].to_vec();
        joined.push(lines[started].clone());
        let mut result = lines[cli_result].clone();
        result["user_message_uuids"] = json!([wire]);
        joined.push(result.clone());
        let (rendered, returned, parser) = run(&joined);
        assert_eq!(
            ends(&rendered),
            ["start t1", &format!("end t1 completed [{wire}]")]
        );
        assert!(
            returned.is_none(),
            "the turn of the returned ID never starts"
        );
        assert!(parser.written_prompt().is_none());
        assert!(parser.running_turn().is_none());

        // The same with no `started` line.
        let mut joined: Vec<Value> = lines[task..cli_result].to_vec();
        joined.push(result);
        let (rendered, _, parser) = run(&joined);
        assert_eq!(
            ends(&rendered),
            ["start t1", &format!("end t1 completed [{wire}]")]
        );
        assert!(parser.written_prompt().is_none());

        // A turn of the CLI that does not take the prompt keeps it waiting,
        // and blocks the next prompt.
        let (rendered, _, mut parser) = run(&lines[task..=cli_result]);
        assert_eq!(ends(&rendered), ["start t1", "end t1 completed []"]);
        assert_eq!(parser.written_prompt(), Some(&InputId::from(wire)));
        assert!(matches!(
            parser.on_prompt(&InputId::from("other")),
            Err(DriverError::TurnRunning)
        ));
        parser.on_exit(None);
        assert!(parser.written_prompt().is_none());

        // A CLI with no `msg_lifecycle_v1`: the init starts the prompt.
        let mut old: Vec<Value> = lines[cli_init..=prompt_result]
            .iter()
            .filter(|line| line["type"] != "command_lifecycle")
            .cloned()
            .collect();
        for line in &mut old {
            if line["subtype"] == "init" {
                line.as_object_mut().unwrap().remove("capabilities");
            }
        }
        let (rendered, _, _) = run(&old);
        assert_eq!(
            ends(&rendered),
            [
                "start t1",
                &format!("end t1 completed [{wire}]"),
                "start t2",
                "end t2 completed []",
            ],
            "with no lifecycle lines the parser cannot tell the two turns apart"
        );
    }

    /// #204 P3-1: when the `started` line of a written prompt is lost, the
    /// `system/init` that lists its `uuid` in `user_message_uuids` starts the
    /// turn of the prompt, with the returned ID. The init of the turn of the
    /// CLI lists no `uuid` and still starts a turn with no input. A late
    /// `started` line then gives nothing.
    #[test]
    fn the_init_that_lists_the_prompt_starts_its_turn_when_started_is_lost() {
        let lines = json_lines(&fixture("turn-control/prompt-race").join("stdout.jsonl"));
        let wire = "00000000-0000-4000-8000-000000000036";
        let task = lines
            .iter()
            .position(|line| line["subtype"] == "task_updated")
            .unwrap();
        let started = lines
            .iter()
            .position(|line| line["state"] == "started" && line["command_uuid"] == wire)
            .unwrap();
        let run = |lines: &[Value]| {
            let mut parser = StreamParser::new();
            let returned = parser.on_prompt(&InputId::from(wire)).unwrap();
            let mut out = Vec::new();
            for line in lines {
                out.extend(parser.on_line(&line.to_string()));
            }
            (render(&out), events(&out), returned, parser)
        };
        let ends = |rendered: &[String]| -> Vec<String> {
            rendered
                .iter()
                .filter(|line| line.starts_with("start") || line.starts_with("end"))
                .cloned()
                .collect()
        };
        let expected = [
            "start t1".to_owned(),
            "end t1 completed []".to_owned(),
            "start t2".to_owned(),
            format!("end t2 completed [{wire}]"),
        ];

        // The recording with no `started` line of the prompt.
        let lost: Vec<Value> = lines[task..]
            .iter()
            .enumerate()
            .filter(|(index, _)| task + index != started)
            .map(|(_, line)| line.clone())
            .collect();
        let (rendered, got, returned, parser) = run(&lost);
        assert_eq!(ends(&rendered), expected);
        let starts: Vec<&TurnId> = got
            .iter()
            .filter_map(|event| match event {
                DriverEvent::TurnStarted { turn_id } => Some(turn_id),
                _ => None,
            })
            .collect();
        assert_eq!(starts.len(), 2);
        assert_eq!(
            *starts[1], returned,
            "the turn of the prompt has the returned ID"
        );
        assert!(parser.written_prompt().is_none());
        assert!(parser.running_turn().is_none());

        // The `started` line comes late, after the init: no second start.
        let mut late = lost.clone();
        let init = late
            .iter()
            .position(|line| {
                line["subtype"] == "init" && line["user_message_uuids"] == json!([wire])
            })
            .unwrap();
        late.insert(init + 1, lines[started].clone());
        let (rendered, _, _, _) = run(&late);
        assert_eq!(ends(&rendered), expected);

        // An init (and its `result`) that lists another `uuid` is a turn of
        // the CLI: the prompt waits.
        let mut other = lost;
        let stranger = json!(["00000000-0000-4000-8000-0000000000ff"]);
        for line in &mut other[init..] {
            if line.get("user_message_uuids").is_some() {
                line["user_message_uuids"] = stranger.clone();
            }
        }
        let (rendered, _, _, parser) = run(&other);
        assert_eq!(
            ends(&rendered),
            [
                "start t1",
                "end t1 completed []",
                "start t2",
                "end t2 completed []"
            ]
        );
        assert_eq!(parser.written_prompt(), Some(&InputId::from(wire)));
    }

    /// A slash command of the driver (M3: `/compact`) is not a turn: its init
    /// starts no turn. Its `result` ends the command, and a later init with
    /// no running turn is a turn that the CLI started by itself (#195).
    #[test]
    fn a_slash_command_starts_no_turn_and_its_result_ends_it() {
        let init = json!({"type": "system", "subtype": "init", "session_id": "s"});
        let mut parser = StreamParser::new();
        parser.on_command();
        let mut out = feed(&mut parser, init.clone());
        out.extend(feed(
            &mut parser,
            json!({"type": "result", "subtype": "success", "is_error": false,
                "num_turns": 0, "local_command": {}, "session_id": "s"}),
        ));
        assert!(parser.running_turn().is_none());
        out.extend(feed(&mut parser, init));
        assert!(parser.running_turn().is_some());
        assert_eq!(
            render(&out),
            [
                "init first route-signal-bad",
                "command done compacted=false",
                "start t1",
                "init route-signal-bad"
            ]
        );
    }

    /// `"priority":"now"` stops the turn: `aborted_tools` with
    /// `is_error: false` is also an interrupt.
    #[test]
    fn steer_with_priority_now_interrupts_and_starts_a_turn() {
        assert_render(
            "turn-control/steer-priority-now",
            &[
                "start t1",
                "init first",
                "call toolu_01UDx2d693D7mA2Kb7cviKi5 mcp__bus__slow",
                "result toolu_01UDx2d693D7mA2Kb7cviKi5 error",
                "usage context=6427 window=None in=6427 out=55",
                "end t1 interrupted [31f63666-d3e8-4e2d-a097-3057230ce8a9]",
                "start t2",
                "init",
                "text \"The first `slow` call was interrupted before it returned, so I'm retrying it.\"",
                "call toolu_01EF7Yufp4BZRFBqqmGFdtx9 mcp__bus__slow",
                "result toolu_01EF7Yufp4BZRFBqqmGFdtx9 ok",
                "call toolu_01879PKizFi322Fmmbfngxjs mcp__bus__slow",
                "result toolu_01879PKizFi322Fmmbfngxjs ok",
                "text \"Done. pineapple\"",
                "usage context=6862 window=None in=20216 out=213",
                "end t2 completed [9e641efc-1812-4e4e-a1d3-0852f0646315]",
            ],
        );
    }

    /// The text of the synthetic summary event of a compaction.
    fn summary_text(path: &str) -> String {
        let line = stdout_line(path, |line| line["isSynthetic"] == true);
        let content = &line["message"]["content"];
        let text = content
            .as_str()
            .map(str::to_owned)
            .or_else(|| content[0]["text"].as_str().map(str::to_owned))
            .unwrap();
        assert!(text.len() > 100, "{text}");
        text
    }

    fn assert_no_event_holds(parsed: &[Parsed], text: &str) {
        // A part of the summary that is long enough to be unique.
        let part: String = text.chars().take(60).collect();
        for item in parsed {
            let debug = format!("{item:?}");
            assert!(!debug.contains(&part), "{debug}");
        }
    }

    #[test]
    fn a_provider_compaction_gives_compacted_and_no_summary_text() {
        let parsed = replay("context/auto-long-lived");
        assert_eq!(
            render(&parsed),
            [
                "control ctx-1 ok",
                "start t1",
                "init first",
                "usage context=10942 window=None in=10942 out=12",
                "end t1 completed [input-2]",
                "control ctx-3 ok",
                "start t2",
                "init",
                "usage context=10993 window=None in=10993 out=60",
                "end t2 completed [input-4]",
                "control ctx-5 ok",
                "start t3",
                "init",
                "compacted Provider before=Some(11100)",
                "usage context=4872 window=None in=4872 out=35",
                "end t3 completed [input-6]",
            ]
        );
        assert_no_event_holds(&parsed, &summary_text("context/auto-long-lived"));
    }

    /// The `/compact` step is not a turn: its `result` has `num_turns: 0` and
    /// `local_command`. The replay writes it with no `on_prompt`, as the
    /// driver does.
    #[test]
    fn a_requested_compaction_gives_compacted_and_no_turn() {
        let parsed = replay("context/manual-long-lived");
        assert_eq!(
            render(&parsed),
            [
                "start t1",
                "init first",
                "usage context=10942 window=None in=10942 out=12",
                "end t1 completed [input-1]",
                "start t2",
                "init",
                "usage context=10993 window=None in=10993 out=56",
                "end t2 completed [input-2]",
                "control ctx-3 ok",
                "init",
                "compacted Requested before=Some(11049)",
                "command done compacted=true",
                "control ctx-5 ok",
                "start t3",
                "init",
                "usage context=5014 window=None in=5014 out=35",
                "end t3 completed [input-6]",
                "control ctx-7 ok",
            ]
        );
        assert_no_event_holds(&parsed, &summary_text("context/manual-long-lived"));
    }

    // ---------------------------------------------------------------------
    // initialize: route and models
    // ---------------------------------------------------------------------

    fn initialize_payload() -> Value {
        assert_render(
            "turn-control/initialize",
            &["control spike5-1 ok", "control spike5-2 ok"],
        );
        reply_payload(
            &fixture("turn-control/initialize").join("stdout.jsonl"),
            "spike5-1",
        )
    }

    #[test]
    fn initialize_gives_the_subscription_route() {
        let payload = initialize_payload();
        assert_eq!(
            route_from_account(&payload["account"], Route::Subscription),
            Ok(Route::Subscription)
        );
    }

    #[test]
    fn initialize_gives_models_with_effort_levels() {
        let payload = initialize_payload();
        let models = models_from_initialize(&payload).unwrap();
        let rows = payload["models"].as_array().unwrap();
        assert_eq!(models.len(), rows.len());
        assert!(!models.is_empty());
        for (model, row) in models.iter().zip(rows) {
            assert_eq!(model.id, row["value"].as_str().unwrap());
            assert_eq!(model.display_name, row["displayName"].as_str().unwrap());
            let levels: Vec<&str> = row["supportedEffortLevels"]
                .as_array()
                .map(|levels| levels.iter().map(|l| l.as_str().unwrap()).collect())
                .unwrap_or_default();
            let expected: Vec<Effort> = levels.iter().filter_map(|l| l.parse().ok()).collect();
            assert_eq!(model.effort_levels, expected, "{}", model.id);
            assert!(!model.effort_levels.iter().any(|e| e.as_str() == "xhigh"));
        }
        assert_eq!(models.iter().filter(|model| model.is_default).count(), 1);
        assert!(
            models
                .iter()
                .any(|model| model.effort_levels == Effort::ALL)
        );
        // One row of 2.1.335 has no effort setting.
        assert!(models.iter().any(|model| model.effort_levels.is_empty()));
    }

    #[test]
    fn a_bad_model_list_is_an_error() {
        for reply in [
            json!({}),
            json!({"models": []}),
            json!({"models": "x"}),
            json!({"models": [{"displayName": "No value"}]}),
            json!({"models": [{"value": "v"}]}),
            json!({"models": [{"value": "v", "displayName": "V", "supportsEffort": true,
                "supportedEffortLevels": [1]}]}),
            json!([]),
        ] {
            assert!(models_from_initialize(&reply).is_err(), "{reply}");
        }
        let models = models_from_initialize(&json!({"models": [
            {"value": "v", "displayName": "V", "supportsEffort": false,
                "supportedEffortLevels": ["low"]},
            {"value": "w", "displayName": "W", "supportsEffort": true,
                "supportedEffortLevels": ["low", "xhigh", "max", "low", "ultra"]},
        ]}))
        .unwrap();
        assert!(models[0].effort_levels.is_empty());
        assert_eq!(models[1].effort_levels, [Effort::Low, Effort::Max]);
        assert!(!models[0].is_default && !models[1].is_default);
    }

    /// Each row of `docs/drivers.md`, "Claude Code: the signals".
    #[test]
    fn each_account_row_gives_its_route_problem() {
        let rows = [
            (
                json!({"apiProvider": "firstParty", "email": "<email>", "organization": "<org>",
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
            // "No credential, `ANTHROPIC_API_KEY` set": the key source wins.
            (
                json!({"apiProvider": "firstParty", "apiKeySource": "ANTHROPIC_API_KEY",
                    "tokenSource": "none"}),
                Err(RouteProblem::ApiKey("ANTHROPIC_API_KEY".into())),
            ),
            // `ANTHROPIC_BASE_URL`: the same as the subscription login. This
            // signal cannot show a changed endpoint (`served_by_anthropic`
            // in `system/init` can).
            (
                json!({"apiProvider": "firstParty", "email": "<email>", "organization": "<org>",
                    "subscriptionType": "<plan>"}),
                Ok(Route::Subscription),
            ),
        ];
        for (account, expected) in rows {
            assert_eq!(
                route_from_account(&account, Route::Subscription),
                expected,
                "{account}"
            );
        }
    }

    #[test]
    fn an_account_with_no_proof_of_the_subscription_is_refused() {
        let cases = [
            (json!(null), RouteProblem::Unreadable),
            (json!("firstParty"), RouteProblem::Unreadable),
            (
                json!({"subscriptionType": "<plan>"}),
                RouteProblem::Unreadable,
            ),
            (
                json!({"apiProvider": "firstParty"}),
                RouteProblem::NoSubscription,
            ),
            (
                json!({"apiProvider": "firstParty", "subscriptionType": null}),
                RouteProblem::NoSubscription,
            ),
            (
                json!({"apiProvider": "firstParty", "subscriptionType": "<plan>",
                    "apiKeySource": "a source with SECRET spaces"}),
                RouteProblem::ApiKey("<other>".into()),
            ),
            (
                json!({"apiProvider": "firstParty", "subscriptionType": "<plan>",
                    "tokenSource": 7}),
                RouteProblem::Token("<other>".into()),
            ),
        ];
        for (account, expected) in cases {
            let problem = route_from_account(&account, Route::Subscription).unwrap_err();
            assert_eq!(problem, expected, "{account}");
            assert!(!problem.to_string().contains("SECRET"));
        }
    }

    /// M4 (`docs/design-m4.md`, section 6.4): each `account` row of
    /// `docs/drivers.md`, signal 1, against the API-key route. Only
    /// `apiProvider: "firstParty"` with `apiKeySource: "ANTHROPIC_API_KEY"`
    /// passes (a `tokenSource` next to it is allowed). `apiKeyHelper`, a
    /// token source alone (also `"none"`), another provider and the
    /// subscription login are refused.
    #[test]
    fn each_account_row_against_the_api_key_route() {
        let rows = [
            (
                json!({"apiProvider": "firstParty", "email": "<email>", "organization": "<org>",
                    "subscriptionType": "<plan>"}),
                Err(RouteProblem::NoKey),
            ),
            (
                json!({"apiProvider": "firstParty", "apiKeySource": "ANTHROPIC_API_KEY",
                    "tokenSource": "claude.ai"}),
                Ok(Route::ApiKey),
            ),
            (
                json!({"apiProvider": "firstParty", "apiKeySource": "ANTHROPIC_API_KEY"}),
                Ok(Route::ApiKey),
            ),
            (
                json!({"apiProvider": "firstParty", "tokenSource": "ANTHROPIC_AUTH_TOKEN"}),
                Err(RouteProblem::TokenNotKey("ANTHROPIC_AUTH_TOKEN".into())),
            ),
            (
                json!({"apiProvider": "firstParty", "tokenSource": "CLAUDE_CODE_OAUTH_TOKEN"}),
                Err(RouteProblem::TokenNotKey("CLAUDE_CODE_OAUTH_TOKEN".into())),
            ),
            (
                json!({"apiProvider": "firstParty", "apiKeySource": "apiKeyHelper",
                    "tokenSource": "apiKeyHelper"}),
                Err(RouteProblem::OtherKeySource("apiKeyHelper".into())),
            ),
            (
                json!({"apiProvider": "bedrock"}),
                Err(RouteProblem::OtherProvider("bedrock".into())),
            ),
            (
                json!({"apiProvider": "bedrock", "apiKeySource": "ANTHROPIC_API_KEY"}),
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
                Ok(Route::ApiKey),
            ),
            (
                json!({"apiKeySource": "ANTHROPIC_API_KEY"}),
                Err(RouteProblem::Unreadable),
            ),
            (
                json!({"apiProvider": "firstParty", "apiKeySource": "a SECRET source"}),
                Err(RouteProblem::OtherKeySource("<other>".into())),
            ),
            (
                json!({"apiProvider": "firstParty", "apiKeySource": 7}),
                Err(RouteProblem::OtherKeySource("<other>".into())),
            ),
            (json!(null), Err(RouteProblem::Unreadable)),
        ];
        for (account, expected) in rows {
            let got = route_from_account(&account, Route::ApiKey);
            assert_eq!(got, expected, "{account}");
            if let Err(problem) = got {
                assert!(!problem.to_string().contains("SECRET"));
            }
        }
    }

    /// M4: signal 2 of a turn (`docs/drivers.md`, "Claude Code: the
    /// signals", the `system/init` table) against each route
    /// (`docs/design-m4.md`, section 6.3).
    #[test]
    fn the_route_signal_of_each_turn_matches_only_its_route() {
        let info = |source: Option<&str>, served: Option<bool>| InitInfo {
            session_id: SessionId::from("s"),
            first: false,
            api_key_source: source.map(str::to_owned),
            served_by_anthropic: served,
            mcp_servers: None,
        };
        // (apiKeySource, served_by_anthropic, subscription, API key)
        let rows = [
            (Some("none"), Some(true), true, false),
            (Some("ANTHROPIC_API_KEY"), Some(true), false, true),
            (Some("apiKeyHelper"), Some(true), false, false),
            (Some("none"), Some(false), false, false),
            (Some("ANTHROPIC_API_KEY"), Some(false), false, false),
            (None, Some(true), false, false),
            (Some("ANTHROPIC_API_KEY"), None, false, false),
        ];
        for (source, served, subscription, key) in rows {
            let init = info(source, served);
            assert_eq!(
                init.route_signal(Route::Subscription),
                subscription,
                "{init:?}"
            );
            assert_eq!(init.route_signal(Route::ApiKey), key, "{init:?}");
        }
        // The parser keeps both values of the line.
        let (mut parser, _) = running();
        let parsed = feed(
            &mut parser,
            json!({"type": "system", "subtype": "init", "session_id": "s",
                "apiKeySource": "ANTHROPIC_API_KEY", "served_by_anthropic": true}),
        );
        let [Parsed::Init(init)] = parsed.as_slice() else {
            panic!("{parsed:?}");
        };
        assert!(init.route_signal(Route::ApiKey));
        assert!(!init.route_signal(Route::Subscription));
    }

    // ---------------------------------------------------------------------
    // mcp_status
    // ---------------------------------------------------------------------

    fn mcp_status_payloads() -> Vec<Value> {
        let path = fixture("bus/control-mcp-status").join("responses.jsonl");
        read_lines(&path)
            .iter()
            .map(|line| {
                let Ok(Inbound::ControlResponse(reply)) = parse_line(line) else {
                    panic!("not a control response");
                };
                assert_eq!(reply.request_id, "mcp-0");
                reply.outcome.unwrap()
            })
            .collect()
    }

    #[test]
    fn mcp_status_reports_the_bus_server() {
        let payloads = mcp_status_payloads();
        let connected = bus_status(&payloads[0], SERVER_NAME).unwrap();
        assert_eq!(
            connected,
            BusStatus {
                state: ServerState::Connected,
                other_servers: vec![],
            }
        );
        assert!(connected.is_ready());

        let not_found = bus_status(&payloads[1], SERVER_NAME).unwrap();
        let ServerState::Failed { error: Some(error) } = &not_found.state else {
            panic!("{not_found:?}");
        };
        assert!(error.starts_with("MCP endpoint not found"), "{error}");
        assert!(!not_found.is_ready());

        let refused = bus_status(&payloads[2], SERVER_NAME).unwrap();
        assert_eq!(
            refused.state,
            ServerState::Failed {
                error: Some(
                    // The recording has `REDACTED` in place of the token.
                    // Issue #361: only the token format is replaced, so the
                    // text stays.
                    "TypeError dialing http://127.0.0.1:9/mcp/REDACTED (ECONNREFUSED)".into()
                )
            }
        );

        assert_eq!(
            bus_status(&payloads[0], "other").unwrap(),
            BusStatus {
                state: ServerState::Missing,
                other_servers: vec![SERVER_NAME.to_owned()],
            }
        );
    }

    #[test]
    fn mcp_status_reports_a_second_server() {
        let mut payload = mcp_status_payloads().remove(0);
        payload["mcpServers"].as_array_mut().unwrap().push(
            json!({"name": "marker", "status": "connected", "scope": "project",
                "config": {"type": "stdio", "command": "/bin/sh"}}),
        );
        let status = bus_status(&payload, SERVER_NAME).unwrap();
        assert_eq!(status.state, ServerState::Connected);
        assert_eq!(status.other_servers, ["marker"]);
        assert!(!status.is_ready());
    }

    #[test]
    fn mcp_status_hides_each_token_and_refuses_a_bad_reply() {
        // Issue #361: tokens in the token format (64 lowercase hex).
        let (one, two) = ("5ec7".repeat(16), "c0de".repeat(16));
        let reply = json!({"mcpServers": [
            {"name": SERVER_NAME, "status": "failed",
                "error": format!("no answer from http://127.0.0.1:4100/mcp/{one}, \"http://x/mcp/{two}\"")},
            {"name": "claude.ai Gmail", "status": "needs-auth"},
        ]});
        let status = bus_status(&reply, SERVER_NAME).unwrap();
        let text = format!("{status:?}");
        assert!(!text.contains(&one) && !text.contains(&two), "{text}");
        assert_eq!(status.other_servers, ["claude.ai Gmail"]);
        for (state, expected) in [
            ("pending", ServerState::Pending),
            ("needs-auth", ServerState::NeedsAuth),
            ("odd state", ServerState::Other("<other>".into())),
        ] {
            let reply = json!({"mcpServers": [{"name": SERVER_NAME, "status": state}]});
            assert_eq!(bus_status(&reply, SERVER_NAME).unwrap().state, expected);
        }
        for reply in [
            json!({}),
            json!({"mcpServers": [{"name": SERVER_NAME}]}),
            json!({"mcpServers": [7]}),
            json!(null),
        ] {
            assert!(bus_status(&reply, SERVER_NAME).is_err(), "{reply}");
        }
    }

    // ---------------------------------------------------------------------
    // Hand-made lines
    // ---------------------------------------------------------------------

    fn rate_limit_event(status: &str, resets_at: Option<u64>) -> Value {
        let mut info = json!({"status": status, "rateLimitType": "five_hour",
            "overageStatus": "rejected", "isUsingOverage": false,
            "unifiedWindows": {"five_hour": {"utilization": 1.0, "status": status}}});
        if let Some(resets_at) = resets_at {
            info["resetsAt"] = json!(resets_at);
        }
        json!({"type": "rate_limit_event", "rate_limit_info": info, "uuid": "u",
            "session_id": "s"})
    }

    /// The `Error` of a failed turn, then its end.
    fn failed_with(parsed: &[Parsed], turn: &TurnId) -> ErrorKind {
        let got = events(parsed);
        match &got[..] {
            [
                DriverEvent::Error {
                    kind,
                    recoverable: false,
                    ..
                },
                DriverEvent::TurnCompleted {
                    turn_id,
                    stop: StopReason::Failed,
                    ..
                },
            ] if turn_id == turn => *kind,
            other => panic!("not a failed turn with one error: {other:?}"),
        }
    }

    /// #374 review (P1-1): the error text of a failed turn is redacted
    /// before its cut, so that the cut never leaves a part of a member
    /// token. The cut of `MAX_ERROR_BYTES` falls 40 characters into the
    /// token; also on the API-key route (the text of a refusal).
    #[test]
    fn the_error_of_a_failed_turn_keeps_no_part_of_a_token_at_its_cut() {
        let token = "0123456789abcdef".repeat(4);
        for path in ["/mcp/", "\\/mcp\\/"] {
            let url = format!("http://127.0.0.1:1{path}");
            for (key_route, start) in [(false, ""), (true, "Credit balance is too low ")] {
                let pad = "x".repeat(MAX_ERROR_BYTES - start.len() - url.len() - 40);
                let text = format!("{start}{pad}{url}{token}");
                let mut parser = StreamParser::for_route(if key_route {
                    crate::model::Route::ApiKey
                } else {
                    crate::model::Route::Subscription
                });
                let turn = parser.on_prompt_started(&InputId::from("in-1")).unwrap();
                let parsed = feed(
                    &mut parser,
                    result_line(json!({"is_error": true, "terminal_reason": "api_error",
                        "result": text})),
                );
                failed_with(&parsed, &turn);
                let shown = format!("{:?}", events(&parsed));
                assert!(!shown.contains(&token[..12]), "{shown}");
            }
        }
    }

    /// #217: a `rate_limit_event` that refuses requests, then a failed
    /// `result`, gives `RateLimited` with the reset time of the event. The
    /// lines are built from the vendor documentation and the recorded shape
    /// below the limit: no recording has a turn at a limit.
    #[test]
    fn a_refused_rate_limit_event_and_a_failed_result_give_rate_limited() {
        let api_error = result_line(json!({"subtype": "success", "is_error": true,
            "terminal_reason": "api_error", "api_error_status": null,
            "result": "API Error: something failed"}));
        for status in ["rejected", "a_status_of_a_later_version"] {
            let (mut parser, turn) = running();
            assert_eq!(
                events(&feed(
                    &mut parser,
                    rate_limit_event(status, Some(1_800_000_000))
                )),
                []
            );
            let parsed = feed(&mut parser, api_error.clone());
            assert_eq!(
                failed_with(&parsed, &turn),
                ErrorKind::RateLimited {
                    resets_at: Some(1_800_000_000_000)
                },
                "{status}"
            );
        }
        // No `resetsAt`: no reset time.
        let (mut parser, turn) = running();
        feed(&mut parser, rate_limit_event("rejected", None));
        let parsed = feed(&mut parser, api_error.clone());
        assert_eq!(
            failed_with(&parsed, &turn),
            ErrorKind::RateLimited { resets_at: None }
        );
        // A later event that permits requests clears the mark.
        for status in ["allowed", "allowed_warning"] {
            let (mut parser, turn) = running();
            feed(&mut parser, rate_limit_event("rejected", Some(1)));
            feed(&mut parser, rate_limit_event(status, Some(2)));
            let parsed = feed(&mut parser, api_error.clone());
            assert_eq!(failed_with(&parsed, &turn), ErrorKind::Other, "{status}");
        }
        // Review round 1 of PR #235, P3-2: an event between two turns does
        // not mark the next turn; the start of a turn clears the mark.
        let (mut parser, _) = running();
        feed(&mut parser, result_line(json!({})));
        feed(&mut parser, rate_limit_event("rejected", Some(1)));
        let turn = parser.on_prompt_started(&InputId::from("in-2")).unwrap();
        let parsed = feed(
            &mut parser,
            result_line(json!({"is_error": true, "terminal_reason": "api_error",
                "api_error_status": 500, "result": "API Error: 500"})),
        );
        assert_eq!(failed_with(&parsed, &turn), ErrorKind::Other);
        // `credits_required`: a wait does not end it, so no mark.
        let (mut parser, turn) = running();
        let mut event = rate_limit_event("rejected", Some(1));
        event["rate_limit_info"]["errorCode"] = json!("credits_required");
        feed(&mut parser, event);
        let parsed = feed(&mut parser, api_error.clone());
        assert_eq!(failed_with(&parsed, &turn), ErrorKind::Other);
        // A refused event, then a result that names a context error: `Other`.
        let (mut parser, turn) = running();
        feed(&mut parser, rate_limit_event("rejected", Some(1)));
        let parsed = feed(
            &mut parser,
            result_line(json!({"is_error": true, "terminal_reason": "api_error",
                "result": "Context limit reached · /compact or /clear to continue"})),
        );
        assert_eq!(failed_with(&parsed, &turn), ErrorKind::Other);
        // A turn that completes takes the mark: the next failed turn is not
        // a limit.
        let (mut parser, _) = running();
        feed(&mut parser, rate_limit_event("rejected", Some(1)));
        feed(&mut parser, result_line(json!({})));
        let turn = parser.on_prompt_started(&InputId::from("in-2")).unwrap();
        let parsed = feed(&mut parser, api_error.clone());
        assert_eq!(failed_with(&parsed, &turn), ErrorKind::Other);
        // An interrupted turn gets no error, also at a limit.
        let (mut parser, _) = running();
        feed(&mut parser, rate_limit_event("rejected", Some(1)));
        let parsed = feed(
            &mut parser,
            result_line(json!({"is_error": true, "terminal_reason": "aborted_streaming"})),
        );
        assert!(matches!(
            &events(&parsed)[..],
            [DriverEvent::TurnCompleted {
                stop: StopReason::Interrupted,
                ..
            }]
        ));
        // A failed turn with no `is_error` at a limit.
        let (mut parser, turn) = running();
        feed(&mut parser, rate_limit_event("rejected", Some(3)));
        let parsed = feed(
            &mut parser,
            result_line(json!({"terminal_reason": "blocking_limit"})),
        );
        assert_eq!(
            failed_with(&parsed, &turn),
            ErrorKind::RateLimited {
                resets_at: Some(3000)
            }
        );
        // An event that the parser cannot read tells nothing.
        let (mut parser, turn) = running();
        feed(
            &mut parser,
            json!({"type": "rate_limit_event", "rate_limit_info": {"status": 5, "resetsAt": "x"}}),
        );
        feed(
            &mut parser,
            json!({"type": "rate_limit_event", "rate_limit_info": "rejected"}),
        );
        let parsed = feed(&mut parser, api_error);
        assert_eq!(failed_with(&parsed, &turn), ErrorKind::Other);
        // Each recorded `rate_limit_event` permits requests.
        let mut seen = 0;
        for path in files_below(&fixtures_root()) {
            if path.file_name().is_some_and(|name| name == "stdout.jsonl") {
                for line in json_lines(&path) {
                    if line["type"] == "rate_limit_event" {
                        let mut parser = StreamParser::new();
                        feed(&mut parser, line);
                        assert_eq!(parser.limit, None);
                        seen += 1;
                    }
                }
            }
        }
        assert!(seen > 0);
    }

    /// #217: an error `result` that names the limit gives `RateLimited`, also
    /// with no `rate_limit_event`. The texts come from the vendor
    /// documentation and vibe-code; no recording has them.
    #[test]
    fn a_result_that_names_a_limit_gives_rate_limited() {
        for (fields, resets_at) in [
            (
                json!({"api_error_status": 429, "result": "API Error: Request rejected"}),
                None,
            ),
            (
                json!({"result": "Claude AI usage limit reached|1800000000"}),
                Some(1_800_000_000_000),
            ),
            (
                json!({"result": "You've hit your limit · resets 3pm"}),
                None,
            ),
            // The texts of the vendor page `code.claude.com/docs/en/errors`.
            (
                json!({"result": "You've hit your session limit · resets 3:45pm"}),
                None,
            ),
            (
                json!({"result": "You\u{2019}ve hit your weekly limit · resets Mon 9am"}),
                None,
            ),
            (
                json!({"result": "You've hit your Opus limit · resets 5pm"}),
                None,
            ),
            (
                json!({"result": "You've hit your Sonnet limit · resets 5pm"}),
                None,
            ),
            (
                json!({"result": "API Error: Request rejected (429) · try again later"}),
                None,
            ),
            (
                json!({"result": "API Error: Server is temporarily limiting requests"}),
                None,
            ),
            (json!({"result": "Usage limit reached · wrapping up"}), None),
            (
                json!({"result": "API Error: 429 {\"type\":\"rate_limit_error\"}"}),
                None,
            ),
            (json!({"result": "API Error: Rate limit reached"}), None),
        ] {
            let (mut parser, turn) = running();
            let mut line = result_line(json!({"subtype": "success", "is_error": true,
                "terminal_reason": "api_error"}));
            for (key, value) in fields.as_object().unwrap() {
                line[key] = value.clone();
            }
            let parsed = feed(&mut parser, line);
            assert_eq!(
                failed_with(&parsed, &turn),
                ErrorKind::RateLimited { resets_at },
                "{fields}"
            );
        }
        // The reset time of a `rate_limit_event` wins over the text.
        let (mut parser, turn) = running();
        feed(
            &mut parser,
            rate_limit_event("rejected", Some(1_900_000_000)),
        );
        let parsed = feed(
            &mut parser,
            result_line(json!({"is_error": true, "terminal_reason": "api_error",
                "result": "Claude AI usage limit reached|1800000000"})),
        );
        assert_eq!(
            failed_with(&parsed, &turn),
            ErrorKind::RateLimited {
                resets_at: Some(1_900_000_000_000)
            }
        );
        // A login text is `LoginNeeded`, also at a limit; another error and
        // another status are `Other`.
        for (fields, kind) in [
            (
                json!({"api_error_status": 429, "result": "Login expired"}),
                ErrorKind::LoginNeeded,
            ),
            (
                json!({"api_error_status": 401, "result": "Invalid API key · Fix external API key"}),
                ErrorKind::Other,
            ),
            (
                json!({"api_error_status": 500, "result": "API Error: 500"}),
                ErrorKind::Other,
            ),
            (json!({"result": "the model failed"}), ErrorKind::Other),
            // Review round 1 of PR #235, P1-1: errors that a wait does not
            // end are `Other`, also with status 429, so that the delivery
            // can fail. The texts of the vendor errors page.
            (
                json!({"result": "Context limit reached · /compact or /clear to continue"}),
                ErrorKind::Other,
            ),
            (
                json!({"result": "Context limit reached · /clear to continue"}),
                ErrorKind::Other,
            ),
            (json!({"result": "Prompt is too long"}), ErrorKind::Other),
            (
                json!({"result": "Prompt is too long · automatic compaction failed: x"}),
                ErrorKind::Other,
            ),
            (
                json!({"result": "Error: tool output limit reached"}),
                ErrorKind::Other,
            ),
            (
                json!({"api_error_status": 429, "result": "API Error: spend limit reached"}),
                ErrorKind::Other,
            ),
            (
                json!({"api_error_status": 429, "result": "You've hit your monthly spend limit"}),
                ErrorKind::Other,
            ),
            (
                json!({"result": "This request exceeds your group's budget"}),
                ErrorKind::Other,
            ),
            (
                json!({"result": "Credit balance is too low"}),
                ErrorKind::Other,
            ),
        ] {
            let (mut parser, turn) = running();
            let mut line = result_line(json!({"is_error": true, "terminal_reason": "api_error"}));
            for (key, value) in fields.as_object().unwrap() {
                line[key] = value.clone();
            }
            let parsed = feed(&mut parser, line);
            assert_eq!(failed_with(&parsed, &turn), kind, "{fields}");
        }
    }

    /// #237 (review round 2 of PR #235, P2-1): a spend-limit text that names
    /// a plan-window reset is a limit, because access returns at the reset.
    /// The same text with no window reset, and the gateway text with a bare
    /// `resets`, stay `Other`. Each text is tried with the text only, with
    /// status 429, and after a refused `rate_limit_event`.
    #[test]
    fn a_spend_limit_text_with_a_window_reset_is_a_limit() {
        /// The kind of a failed turn with `text`: with no other signal, with
        /// status 429, and after a refused event with a reset time.
        fn kinds(text: &str) -> [ErrorKind; 3] {
            let line = |status: Option<u64>| {
                result_line(json!({"is_error": true, "terminal_reason": "api_error",
                    "api_error_status": status, "result": text}))
            };
            let (mut parser, turn) = running();
            let text_only = failed_with(&feed(&mut parser, line(None)), &turn);
            let (mut parser, turn) = running();
            let status = failed_with(&feed(&mut parser, line(Some(429))), &turn);
            let (mut parser, turn) = running();
            feed(
                &mut parser,
                rate_limit_event("rejected", Some(1_900_000_000)),
            );
            let event = failed_with(&feed(&mut parser, line(None)), &turn);
            [text_only, status, event]
        }
        let no_time = ErrorKind::RateLimited { resets_at: None };
        let event_time = ErrorKind::RateLimited {
            resets_at: Some(1_900_000_000_000),
        };
        // The three probe texts of the review, and the other windows.
        for text in [
            "You've hit your monthly spend limit · your session limit resets 3:45pm",
            "You've hit your team's shared budget · your weekly limit resets Mon 12:00am",
            "You've hit your individual usage limit · your session limit resets 3:45pm",
            "You\u{2019}ve hit your org's monthly spend limit · your Opus limit resets 5pm",
            "You've hit your individual spend limit · your Sonnet limit resets 5pm",
        ] {
            assert_eq!(kinds(text), [no_time, no_time, event_time], "{text}");
        }
        // No plan-window reset: a wait does not end these texts.
        for text in [
            "spend limit reached · resets Dec 1",
            "spend limit reached (daily; resets 2026-08-09 00:00 UTC)",
            "This request exceeds your group's budget. Ask your organization's admins \
             to raise it, or try again after it resets on November 1 at 00:00 UTC.",
            "You've hit your monthly spend limit · raise it at https://example.invalid",
            "You've hit your team's shared budget · ask your admin to raise it",
            "You've hit your individual usage limit",
            "You've hit your org's monthly usage limit · visit https://example.invalid",
        ] {
            assert_eq!(kinds(text), [ErrorKind::Other; 3], "{text}");
        }
    }

    /// #371, review of PR #349 (P2-1): on the API-key route only the credit
    /// text, the status 401 and the text "Invalid API key" are a refused
    /// key. A 429 stays `RateLimited` (with the reset time of a refused
    /// `rate_limit_event`), and a server error (500, 529) stays `Other`.
    #[test]
    fn a_rate_limit_and_a_server_error_on_the_key_route_are_not_a_refused_key() {
        fn key_running() -> (StreamParser, TurnId) {
            let mut parser = StreamParser::for_route(crate::model::Route::ApiKey);
            let turn = parser.on_prompt_started(&InputId::from("in-1")).unwrap();
            (parser, turn)
        }
        let line = |status: u64, text: &str| {
            result_line(json!({"is_error": true, "terminal_reason": "api_error",
                "api_error_status": status, "result": text}))
        };
        let (mut parser, turn) = key_running();
        let parsed = feed(&mut parser, line(429, "API Error: Request rejected"));
        assert_eq!(
            failed_with(&parsed, &turn),
            ErrorKind::RateLimited { resets_at: None }
        );
        let (mut parser, turn) = key_running();
        feed(
            &mut parser,
            rate_limit_event("rejected", Some(1_900_000_000)),
        );
        let parsed = feed(&mut parser, line(429, "API Error: Request rejected"));
        assert_eq!(
            failed_with(&parsed, &turn),
            ErrorKind::RateLimited {
                resets_at: Some(1_900_000_000_000)
            }
        );
        for (status, text) in [
            (500, "API Error: 500 Internal server error"),
            (529, "API Error: 529 Overloaded"),
        ] {
            let (mut parser, turn) = key_running();
            let parsed = feed(&mut parser, line(status, text));
            assert_eq!(failed_with(&parsed, &turn), ErrorKind::Other, "{status}");
        }
    }

    /// #217: no log line of the parser holds a value of a limit line, at any
    /// level. The "Never log" rules: the lines can hold the session, and an
    /// error text can name the plan.
    #[test]
    fn a_limit_logs_no_value_of_its_lines() {
        let logs = crate::logging::capture(tracing::Level::TRACE);
        let (mut parser, turn) = running();
        let mut event = rate_limit_event("rejected", Some(1_800_000_000));
        event["rate_limit_info"]["rateLimitType"] = json!("PLAN-SECRET-TYPE");
        event["session_id"] = json!("SESSION-SECRET");
        feed(&mut parser, event);
        let parsed = feed(
            &mut parser,
            result_line(json!({"is_error": true, "terminal_reason": "api_error",
                "api_error_status": 429, "session_id": "SESSION-SECRET",
                "result": "usage limit of the PLAN-SECRET-TEXT plan reached"})),
        );
        assert!(matches!(
            failed_with(&parsed, &turn),
            ErrorKind::RateLimited { .. }
        ));
        let text = logs.text();
        assert!(text.contains("refused a request"), "{text}");
        for secret in ["PLAN-SECRET", "SESSION-SECRET", "1800000000"] {
            assert!(!text.contains(secret), "{secret} in the log:\n{text}");
        }
    }

    #[test]
    fn not_logged_in_gives_login_needed_and_failed() {
        for text in [
            "Not logged in · Please run /login",
            "Login expired",
            "Login reached its time limit",
        ] {
            let (mut parser, turn) = running();
            // The CLI makes a synthetic assistant message with zero usage. It
            // gives no usage: the context size is not known.
            feed(
                &mut parser,
                json!({"type": "assistant", "message": {"id": "x", "model": SYNTHETIC_MODEL,
                    "content": [{"type": "text", "text": text}],
                    "usage": {"input_tokens": 0, "output_tokens": 0}}, "error": "authentication_failed"}),
            );
            let parsed = feed(
                &mut parser,
                result_line(json!({"subtype": "success", "is_error": true,
                    "terminal_reason": "api_error", "api_error_status": null, "result": text})),
            );
            assert_eq!(
                events(&parsed),
                vec![
                    DriverEvent::Error {
                        message: text.to_owned(),
                        kind: ErrorKind::LoginNeeded,
                        recoverable: false,
                    },
                    DriverEvent::TurnCompleted {
                        turn_id: turn,
                        stop: StopReason::Failed,
                        inputs: vec![InputId::from("in-1")],
                    },
                ]
            );
        }
    }

    #[test]
    fn another_failed_turn_gives_an_other_error_and_failed() {
        let (mut parser, _) = running();
        let parsed = feed(
            &mut parser,
            result_line(json!({"is_error": true, "terminal_reason": "api_error",
                "result": "Invalid API key · Fix external API key"})),
        );
        assert_eq!(
            render(&parsed),
            [
                "error Other recoverable=false: Invalid API key · Fix external API key",
                "end t1 failed [in-1]"
            ]
        );
        // No result text: the subtype names the failure.
        let (mut parser, _) = running();
        let mut line = result_line(
            json!({"subtype": "error_during_execution", "is_error": true,
            "terminal_reason": null}),
        );
        line.as_object_mut().unwrap().remove("result");
        assert_eq!(
            render(&feed(&mut parser, line)),
            [
                "error Other recoverable=false: The turn failed (error_during_execution).",
                "end t1 failed [in-1]"
            ]
        );
    }

    /// The order of PRD 6.1: `terminal_reason`, then `is_error`, then
    /// `completed`. `subtype` alone decides nothing.
    #[test]
    fn the_stop_reason_follows_the_order_of_prd_6_1() {
        let cases = [
            (
                json!({"terminal_reason": "aborted_tools", "is_error": true,
                "subtype": "error_during_execution"}),
                "interrupted",
            ),
            (
                json!({"terminal_reason": "aborted_streaming", "is_error": true}),
                "interrupted",
            ),
            (
                json!({"terminal_reason": "aborted_tools", "is_error": false,
                "subtype": "success", "result": ""}),
                "interrupted",
            ),
            (
                json!({"terminal_reason": "completed", "is_error": true}),
                "failed",
            ),
            (
                json!({"terminal_reason": "completed", "is_error": false,
                "subtype": "error_max_turns"}),
                "completed",
            ),
            (
                json!({"terminal_reason": "completed", "is_error": false}),
                "completed",
            ),
            (
                json!({"terminal_reason": "max_turns", "is_error": false}),
                "failed",
            ),
            (
                json!({"terminal_reason": null, "is_error": false}),
                "failed",
            ),
        ];
        for (fields, stop) in cases {
            let (mut parser, _) = running();
            let parsed = feed(&mut parser, result_line(fields.clone()));
            let ended = events(&parsed).into_iter().find_map(|event| match event {
                DriverEvent::TurnCompleted { stop, .. } => Some(stop),
                _ => None,
            });
            assert_eq!(ended.map(|stop| stop.as_str()), Some(stop), "{fields}");
            assert!(parser.running_turn().is_none());
        }
    }

    #[test]
    fn an_unknown_reason_names_only_a_plain_reason() {
        let (mut parser, _) = running();
        let parsed = feed(
            &mut parser,
            result_line(json!({"terminal_reason": "a reason with SECRET text"})),
        );
        assert_eq!(
            render(&parsed),
            [
                "error Other recoverable=false: The turn ended with the reason <other>.",
                "end t1 failed [in-1]"
            ]
        );
    }

    /// A `result` that the parser cannot read ends the turn as failed. It is
    /// never read as a good turn, and the member is not left in a turn.
    #[test]
    fn an_unreadable_result_fails_the_turn() {
        let (mut parser, _) = running();
        let parsed = feed(&mut parser, json!({"type": "result", "subtype": "success"}));
        assert_eq!(
            render(&parsed),
            [
                "invalid: the `result` line: the field `is_error` is missing or has a wrong type or value",
                "error Other recoverable=false: The CLI ended the turn with a result that the driver cannot read.",
                "end t1 failed [in-1]",
            ]
        );
        // With no running turn it is only `Invalid`.
        let parsed = feed(&mut parser, json!({"type": "result", "is_error": "yes"}));
        assert!(
            matches!(parsed.as_slice(), [Parsed::Invalid(_)]),
            "{parsed:?}"
        );
    }

    #[test]
    fn a_slash_command_reply_is_not_a_turn() {
        let line = json!({"type": "result", "subtype": "success", "is_error": false,
            "num_turns": 0, "result": "", "local_command": "compact", "stop_reason": null,
            "usage": {"input_tokens": 0, "output_tokens": 0}});
        // With no running turn: nothing.
        let mut parser = StreamParser::new();
        assert_eq!(feed(&mut parser, line.clone()), [Parsed::Ignore]);
        // In a turn: the CLI took the turn input as a command. The turn
        // fails, so that the member does not wait for ever.
        let (mut parser, _) = running();
        assert_eq!(
            render(&feed(&mut parser, line)),
            [
                "error Other recoverable=false: The CLI ran the turn input as a slash command.",
                "end t1 failed [in-1]"
            ]
        );
    }

    #[test]
    fn a_line_that_is_not_a_json_object_is_lost() {
        let (mut parser, turn) = running();
        for (line, error) in [
            ("not json".to_owned(), ProtocolError::NotJson),
            (
                "{\"type\":\"result\",\"is_error\":fal".to_owned(),
                ProtocolError::NotJson,
            ),
            ("\u{0}\u{1}\u{fffd}".to_owned(), ProtocolError::NotJson),
            ("[]".to_owned(), ProtocolError::NotObject),
            // Two objects on one line are not one JSON value.
            (
                "{\"type\":\"result\"}{\"type\":\"result\"}".to_owned(),
                ProtocolError::NotJson,
            ),
        ] {
            assert_eq!(parser.on_line(&line), [Parsed::Lost(error)], "{line:?}");
        }
        assert_eq!(parser.running_turn(), Some(&turn));
    }

    #[test]
    fn a_line_of_an_unknown_type_gives_nothing() {
        let (mut parser, turn) = running();
        let lines = [
            "   ".to_owned(),
            String::new(),
            json!({"type": "hook_started", "hook": "x"}).to_string(),
            json!({"type": "system", "subtype": "new_subtype"}).to_string(),
            json!({"type": "stream_event", "event": {"type": "new_event"}}).to_string(),
            json!({"no": "type"}).to_string(),
        ];
        for line in &lines {
            assert_eq!(parser.on_line(line), [Parsed::Ignore], "{line:?}");
        }
        // The stream goes on.
        assert_eq!(parser.running_turn(), Some(&turn));
        assert_eq!(
            render(&feed(&mut parser, text_delta("still here"))),
            ["text \"still here\""]
        );
    }

    #[test]
    fn a_very_long_line_is_read_and_a_too_long_line_is_lost() {
        let (mut parser, _) = running();
        let text = "x".repeat(2 * 1024 * 1024);
        assert_eq!(
            events(&feed(&mut parser, text_delta(&text))),
            [DriverEvent::TextDelta { text: text.clone() }]
        );
        let line = format!(
            "{{\"type\":\"stream_event\",\"event\":{{\"type\":\"content_block_delta\",\"delta\":{{\"type\":\"text_delta\",\"text\":\"{}\"}}}}}}",
            "y".repeat(MAX_LINE_BYTES)
        );
        // Its start tells a type of events (#170): not lost, and the turn
        // runs.
        assert_eq!(parser.on_line(&line), [Parsed::LostEvents]);
        // The same line with `type` after the long text: the start does not
        // tell the type, so the line is lost.
        let late = format!(
            "{{\"event\":{{\"text\":\"{}\"}},\"type\":\"stream_event\"}}",
            "y".repeat(MAX_LINE_BYTES)
        );
        assert_eq!(
            parser.on_line(&late),
            [Parsed::Lost(ProtocolError::TooLong {
                bytes: late.len(),
                limit: MAX_LINE_BYTES
            })]
        );
        assert!(parser.running_turn().is_some());
    }

    /// Review round 1 of PR #180, P2-1: each recorded `result` line with a
    /// `result` text, made longer than `MAX_LINE_BYTES` by its text. In the
    /// field order of the CLI, `type` comes after the text, and
    /// `terminal_reason` and `is_error` come before it: the start decides the
    /// turn with the stop reason of the readable line. Two lines have no
    /// `terminal_reason` before the text, and are lost: the old sorted
    /// recording of #3 (`stdout.jsonl`), and a slash command reply.
    #[test]
    fn each_recorded_result_made_oversize_ends_the_turn_by_its_start() {
        let root = fixture("");
        let mut decided = 0;
        let mut lost = 0;
        for path in files_below(&root) {
            if path.extension().and_then(|ext| ext.to_str()) != Some("jsonl") {
                continue;
            }
            for raw in read_lines(&path) {
                let Ok(value) = serde_json::from_str::<Value>(&raw) else {
                    continue;
                };
                let Some(text) = value["result"]
                    .as_str()
                    .filter(|_| value["type"] == "result")
                else {
                    continue;
                };
                let old = format!("\"result\":{}", serde_json::to_string(text).unwrap());
                assert!(raw.contains(&old), "{}", path.display());
                let long = raw.replacen(
                    &old,
                    &format!("\"result\":\"{}\"", "r".repeat(MAX_LINE_BYTES)),
                    1,
                );
                // The stop reason of the readable line.
                let (mut parser, _) = running();
                let expected = parser
                    .on_line(&raw)
                    .into_iter()
                    .find_map(|parsed| match parsed {
                        Parsed::Event(DriverEvent::TurnCompleted { stop, .. }) => Some(stop),
                        _ => None,
                    });
                let start = &long.as_bytes()[..LOST_LINE_PREFIX_BYTES];
                let error = ProtocolError::TooLong {
                    bytes: long.len(),
                    limit: MAX_LINE_BYTES,
                };
                // The whole line (the parser) and its start (the reader of
                // the driver) give the same results.
                let (mut whole, _) = running();
                let (mut part, _) = running();
                let from_whole = whole.on_line(&long);
                assert_eq!(
                    render(&from_whole),
                    render(&part.on_lost_line(start, error.clone()))
                );
                let got = from_whole.iter().find_map(|parsed| match parsed {
                    Parsed::Event(DriverEvent::TurnCompleted { stop, .. }) => Some(*stop),
                    _ => None,
                });
                // A start with no `terminal_reason` (the sorted recording,
                // and a slash command reply) does not decide.
                let text_at = raw.find(&old).unwrap();
                let reason_first = raw
                    .find("\"terminal_reason\"")
                    .is_some_and(|at| at < text_at);
                if !reason_first {
                    assert_eq!(from_whole, [Parsed::Lost(error)], "{}", path.display());
                    lost += 1;
                } else {
                    let type_at = long.find("\"type\":\"result\"").unwrap();
                    assert!(type_at > LOST_LINE_PREFIX_BYTES, "{}", path.display());
                    assert_eq!(got, expected, "{}", path.display());
                    assert!(got.is_some(), "{}", path.display());
                    decided += 1;
                }
            }
        }
        assert_eq!((decided, lost), (21, 2));
    }

    /// Only a `result` line has a top-level `terminal_reason` in the
    /// recorded output, so a start with one and no `type` is a `result`.
    #[test]
    fn only_a_recorded_result_line_has_a_top_level_terminal_reason() {
        for path in files_below(&fixture("")) {
            if path.extension().and_then(|ext| ext.to_str()) != Some("jsonl") {
                continue;
            }
            for raw in read_lines(&path) {
                if let Ok(Value::Object(map)) = serde_json::from_str::<Value>(&raw)
                    && map.contains_key("terminal_reason")
                {
                    assert_eq!(map["type"], "result", "{}", path.display());
                }
            }
        }
    }

    /// Issue #170: the scan of the start of a lost line reads the top-level
    /// fields only, and only whole values.
    #[test]
    fn the_scan_of_a_lost_start_reads_only_whole_top_level_values() {
        let facts = scan_lost_prefix(
            br#" { "a": {"type": "x", "b": [1, "]}", {"c": null}]}, "type" : "result",
                "subtype":"su\u0063cess", "is_error": false, "terminal_reason": null, "n": -1.5e3,
                "result": "long"#,
        );
        assert_eq!(
            facts,
            LostPrefix {
                kind: Some("result".to_owned()),
                subtype: Some("success".to_owned()),
                terminal_reason: Some(None),
                is_error: Some(false),
                local_command: false,
                conflict: false,
                request_id: None,
                request_subtype: None,
            }
        );
        // A value that the end of the start cuts is not read.
        for cut in [
            r#"{"type":"res"#,
            r#"{"type":"result","is_error":tr"#,
            r#"{"type":"result","is_error":true"#,
            r#"{"type":"result","terminal_reason":"comp"#,
        ] {
            let facts = scan_lost_prefix(cut.as_bytes());
            assert!(
                facts.stop().is_none() && facts.kind.as_deref() != Some("res"),
                "{cut}: {facts:?}"
            );
        }
        // Not JSON, not an object, or a key two times: nothing known.
        assert_eq!(scan_lost_prefix(b"[1,2]"), LostPrefix::default());
        assert_eq!(scan_lost_prefix(b"not json"), LostPrefix::default());
        let twice = scan_lost_prefix(br#"{"type":"assistant","type":"result","#);
        assert!(twice.conflict, "{twice:?}");
        // A nested `type` is not the type of the line.
        let nested = scan_lost_prefix(br#"{"message":{"type":"result"},"x":"#);
        assert_eq!(nested.kind, None);
    }

    /// The stop reason from the start of a lost `result` follows the order
    /// of PRD 6.1. A start that does not hold a field that the order needs
    /// gives no stop reason.
    #[test]
    fn the_stop_of_a_lost_result_follows_the_order_of_prd_6_1() {
        let cases: &[(&str, Option<StopReason>)] = &[
            (
                r#""terminal_reason":"aborted_tools","x":"#,
                Some(StopReason::Interrupted),
            ),
            (
                r#""is_error":true,"terminal_reason":"aborted_streaming","x":"#,
                Some(StopReason::Interrupted),
            ),
            (
                r#""is_error":true,"terminal_reason":"completed","x":"#,
                Some(StopReason::Failed),
            ),
            (
                r#""is_error":false,"terminal_reason":"completed","x":"#,
                Some(StopReason::Completed),
            ),
            (
                r#""is_error":false,"terminal_reason":"max_turns","x":"#,
                Some(StopReason::Failed),
            ),
            (
                r#""is_error":false,"terminal_reason":null,"x":"#,
                Some(StopReason::Failed),
            ),
            // `is_error` with no `terminal_reason`: an interrupt is possible.
            (r#""is_error":true,"x":"#, None),
            (r#""is_error":false,"x":"#, None),
            (r#""terminal_reason":"completed","x":"#, None),
            // A slash command reply is never a lost line in M1: not known.
            (
                r#""is_error":false,"terminal_reason":"completed","local_command":"c","x":"#,
                None,
            ),
        ];
        for (fields, stop) in cases {
            let start = format!(r#"{{"type":"result",{fields}"#);
            assert_eq!(scan_lost_prefix(start.as_bytes()).stop(), *stop, "{start}");
        }
    }

    /// Issue #170: an oversize `result` with a readable start ends the turn
    /// with the stop reason of its start, and a failed one gets an `Error`
    /// with no text of the line. An oversize `result` that the start does
    /// not decide is lost. With no running turn a lost `result` gives
    /// nothing.
    #[test]
    fn an_oversize_result_with_a_readable_start_ends_the_turn() {
        let long = "r".repeat(MAX_LINE_BYTES);
        let too_long = |fields: &str| format!(r#"{{"type":"result",{fields},"result":"{long}"}}"#);
        let (mut parser, turn_id) = running();
        let parsed = parser.on_line(&too_long(
            r#""is_error":false,"terminal_reason":"completed""#,
        ));
        assert_eq!(
            parsed,
            [Parsed::Event(DriverEvent::TurnCompleted {
                turn_id,
                stop: StopReason::Completed,
                inputs: vec![InputId::from("in-1")],
            })]
        );
        let (mut parser, turn_id) = running();
        let parsed = parser.on_line(&too_long(
            r#""subtype":"error_during_execution","is_error":true,"terminal_reason":"api_error""#,
        ));
        assert_eq!(
            parsed,
            [
                Parsed::Event(DriverEvent::Error {
                    message: "The turn failed (error_during_execution).".to_owned(),
                    kind: ErrorKind::Other,
                    recoverable: false,
                }),
                Parsed::Event(DriverEvent::TurnCompleted {
                    turn_id,
                    stop: StopReason::Failed,
                    inputs: vec![InputId::from("in-1")],
                }),
            ]
        );
        let (mut parser, _) = running();
        let line = too_long(r#""is_error":false"#);
        assert_eq!(
            parser.on_line(&line),
            [Parsed::Lost(ProtocolError::TooLong {
                bytes: line.len(),
                limit: MAX_LINE_BYTES
            })]
        );
        assert!(parser.running_turn().is_some());
        let mut idle = StreamParser::new();
        let line = too_long(r#""is_error":false,"terminal_reason":"completed""#);
        assert_eq!(idle.on_line(&line), [Parsed::Ignore]);
        // The start that the driver gives (the reader keeps only it) reads
        // the same.
        let (mut parser, _) = running();
        let parsed = parser.on_lost_line(
            &line.as_bytes()[..LOST_LINE_PREFIX_BYTES],
            ProtocolError::TooLong {
                bytes: line.len(),
                limit: MAX_LINE_BYTES,
            },
        );
        assert!(
            matches!(
                parsed.as_slice(),
                [Parsed::Event(DriverEvent::TurnCompleted {
                    stop: StopReason::Completed,
                    ..
                })]
            ),
            "{parsed:?}"
        );
    }

    #[test]
    fn a_line_end_is_permitted() {
        let (mut parser, _) = running();
        let line = format!("{}\r\n", text_delta("a"));
        assert_eq!(render(&parser.on_line(&line)), ["text \"a\""]);
    }

    #[test]
    fn tool_calls_are_one_for_each_tool_use_block() {
        let (mut parser, _) = running();
        let thinking = json!([{"type": "thinking", "thinking": "..."}]);
        let call = |id: &str| json!([{"type": "tool_use", "id": id, "name": "Bash", "input": {"command": "ls"}}]);
        let usage = json!({"input_tokens": 1, "cache_read_input_tokens": 10,
            "cache_creation_input_tokens": 100, "output_tokens": 5});
        let mut out = Vec::new();
        // One event for each block, with the same message ID.
        out.extend(feed(
            &mut parser,
            assistant_line("msg_1", thinking, Some(usage.clone())),
        ));
        out.extend(feed(
            &mut parser,
            assistant_line("msg_1", call("toolu_a"), Some(usage.clone())),
        ));
        out.extend(feed(
            &mut parser,
            assistant_line("msg_1", call("toolu_b"), Some(usage.clone())),
        ));
        // A repeat of a block gives no second call.
        out.extend(feed(
            &mut parser,
            assistant_line("msg_1", call("toolu_a"), Some(usage)),
        ));
        out.extend(feed(&mut parser, result_line(json!({}))));
        assert_eq!(
            render(&out),
            [
                "call toolu_a Bash",
                "call toolu_b Bash",
                "usage context=111 window=None in=14 out=4",
                "end t1 completed [in-1]",
            ]
        );
    }

    /// #490: a `thinking_delta` line, or the start of a `thinking` block.
    fn thinking_line(delta: Option<&str>) -> Value {
        let event = match delta {
            Some(text) => json!({"type": "content_block_delta", "index": 0,
                "delta": {"type": "thinking_delta", "thinking": text, "estimated_tokens": null}}),
            None => json!({"type": "content_block_start", "index": 0,
                "content_block": {"type": "thinking", "thinking": "", "signature": ""}}),
        };
        json!({"type": "stream_event", "event": event, "parent_tool_use_id": null})
    }

    fn thinking(text: &str, new_part: bool) -> DriverEvent {
        DriverEvent::ThinkingDelta {
            text: text.into(),
            new_part,
        }
    }

    /// #490: the deltas of the agent are the one source of its thinking. The
    /// `thinking` block repeats them, an empty delta (no
    /// `--thinking-display`) and a subagent give nothing, and a new block is
    /// a new part.
    #[test]
    fn thinking_deltas_of_the_agent_give_thinking_events() {
        let (mut parser, _) = running();
        let one = |parser: &mut StreamParser, line: Value| {
            let parsed = feed(parser, line);
            events(&parsed)
        };
        assert_eq!(one(&mut parser, thinking_line(None)), []);
        assert_eq!(one(&mut parser, thinking_line(Some(""))), []);
        assert_eq!(
            one(&mut parser, thinking_line(Some("I start"))),
            [thinking("I start", true)]
        );
        assert_eq!(
            one(&mut parser, thinking_line(Some(" here"))),
            [thinking(" here", false)]
        );
        let block = json!([{"type": "thinking", "thinking": "I start here", "signature": "s"}]);
        assert_eq!(one(&mut parser, assistant_line("msg_1", block, None)), []);
        // A subagent: neither its start nor its delta counts.
        for line in [thinking_line(None), thinking_line(Some("private"))] {
            let mut line = line;
            line["parent_tool_use_id"] = json!("toolu_task");
            assert_eq!(one(&mut parser, line), []);
        }
        assert_eq!(
            one(&mut parser, thinking_line(Some("."))),
            [thinking(".", false)]
        );
        // The second block of the turn.
        assert_eq!(one(&mut parser, thinking_line(None)), []);
        assert_eq!(
            one(&mut parser, thinking_line(Some("Next"))),
            [thinking("Next", true)]
        );
        // A delta with no text is no problem of the line.
        let mut bad = thinking_line(Some("x"));
        bad["event"]["delta"] = json!({"type": "thinking_delta"});
        assert_eq!(feed(&mut parser, bad), [Parsed::Ignore]);
        // While a compaction runs and after the end of the turn: nothing.
        feed(
            &mut parser,
            json!({"type": "system", "subtype": "status", "status": "compacting"}),
        );
        assert_eq!(one(&mut parser, thinking_line(Some("the summary"))), []);
        let mut parser = running().0;
        feed(&mut parser, result_line(json!({})));
        assert_eq!(one(&mut parser, thinking_line(Some("late"))), []);
    }

    /// #490, the recording of 29 December 2026 (Claude Code 2.1.356 with
    /// `--thinking-display summarized`,
    /// `claude-2.1.356/thinking-summary/lines.jsonl`, IDs zeroed, times
    /// fixed). The replay gives the text of the `thinking` block one time, as
    /// one part, before the text of the agent. Each line is a known type.
    #[test]
    fn the_recorded_thinking_gives_the_text_of_its_block_once() {
        let path = fixtures_root().join("claude-2.1.356/thinking-summary/lines.jsonl");
        let lines = read_lines(&path);
        let block = lines
            .iter()
            .filter_map(|line| {
                let value: Value = serde_json::from_str(line).unwrap();
                let block = &value["message"]["content"][0];
                (value["type"] == "assistant" && block["type"] == "thinking")
                    .then(|| block["thinking"].as_str().unwrap().to_owned())
            })
            .collect::<Vec<_>>();
        assert_eq!(block.len(), 1);
        assert!(!block[0].trim().is_empty());
        let mut parser = StreamParser::new();
        parser.on_prompt_started(&InputId::from("in-1")).unwrap();
        let mut got = Vec::new();
        for line in &lines {
            assert!(!matches!(
                parse_line(line).unwrap(),
                Inbound::Unknown { .. }
            ));
            for parsed in parser.on_line(line) {
                match parsed {
                    Parsed::Invalid(error) => panic!("{error}"),
                    Parsed::Event(event) => got.push(event),
                    _ => {}
                }
            }
        }
        let parts: Vec<(&str, bool)> = got
            .iter()
            .filter_map(|event| match event {
                DriverEvent::ThinkingDelta { text, new_part } => Some((text.as_str(), *new_part)),
                _ => None,
            })
            .collect();
        assert_eq!(parts.len(), 21);
        assert_eq!(
            parts.iter().map(|(text, _)| *text).collect::<String>(),
            block[0]
        );
        assert_eq!(parts.iter().filter(|(_, new)| *new).count(), 1);
        assert!(parts[0].1);
        let first_text = got
            .iter()
            .position(|event| matches!(event, DriverEvent::TextDelta { .. }))
            .unwrap();
        let last_thinking = got
            .iter()
            .rposition(|event| matches!(event, DriverEvent::ThinkingDelta { .. }))
            .unwrap();
        assert!(last_thinking < first_text);
        assert!(matches!(
            got.last(),
            Some(DriverEvent::TurnCompleted {
                stop: StopReason::Completed,
                ..
            })
        ));
    }

    /// #459, issue 5 (c): the text of a `text` block of a subagent is a
    /// `SubagentText` with the ID of its tool call, redacted, then cut. The
    /// text block of the agent and a text delta of a subagent give nothing:
    /// the deltas of the agent are its one source of text.
    #[test]
    fn the_text_blocks_of_a_subagent_give_subagent_text() {
        let (mut parser, _) = running();
        let subagent_texts = |out: &[Parsed]| -> Vec<(String, String)> {
            out.iter()
                .filter_map(|parsed| match parsed {
                    Parsed::Event(DriverEvent::SubagentText { parent, text }) => {
                        Some((parent.clone(), text.clone()))
                    }
                    _ => None,
                })
                .collect()
        };
        // The text block of the agent: no event.
        let out = feed(
            &mut parser,
            assistant_line("msg_1", json!([{"type": "text", "text": "mine"}]), None),
        );
        assert_eq!(subagent_texts(&out), []);
        // A text delta of a subagent: no event.
        let mut delta = text_delta("streamed");
        delta["parent_tool_use_id"] = json!("toolu_task");
        let out = feed(&mut parser, delta);
        assert!(
            !out.iter().any(|parsed| matches!(parsed, Parsed::Event(_))),
            "{out:?}"
        );
        // A text block of a subagent, with a token path and an empty block.
        let mut line = assistant_line(
            "msg_2",
            json!([{"type": "text", "text": "read http://127.0.0.1:1/mcp/0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef now"},
                {"type": "text", "text": ""},
                {"type": "tool_use", "id": "toolu_sub", "name": "Read", "input": {"file_path": "a"}}]),
            None,
        );
        line["parent_tool_use_id"] = json!("toolu_task");
        let out = feed(&mut parser, line);
        let texts = subagent_texts(&out);
        assert_eq!(texts.len(), 1, "{out:?}");
        assert_eq!(texts[0].0, "toolu_task");
        assert!(
            texts[0].1.starts_with("read http://127.0.0.1:1/mcp/"),
            "{}",
            texts[0].1
        );
        assert!(!texts[0].1.contains("0123456789abcdef"), "{}", texts[0].1);
        // The text comes before the tool call of the same line.
        assert!(matches!(
            out.iter()
                .filter_map(|parsed| match parsed {
                    Parsed::Event(event) => Some(event),
                    _ => None,
                })
                .collect::<Vec<_>>()[..],
            [
                DriverEvent::SubagentText { .. },
                DriverEvent::ToolCall { .. }
            ]
        ));
        // A long text is cut to its limit, with the mark of the cut.
        let long = "é".repeat(MAX_SUBAGENT_TEXT_BYTES);
        let mut line = assistant_line("msg_3", json!([{"type": "text", "text": long}]), None);
        line["parent_tool_use_id"] = json!("toolu_task");
        let texts = subagent_texts(&feed(&mut parser, line));
        let cut = &texts[0].1;
        assert!(cut.len() <= MAX_SUBAGENT_TEXT_BYTES, "{}", cut.len());
        assert!(cut.ends_with('…'));
        assert!(long.starts_with(cut.trim_end_matches('…')));
        // A synthetic message of a subagent gives nothing.
        let synthetic = json!({"type": "assistant", "parent_tool_use_id": "toolu_task",
            "message": {"id": "s", "model": SYNTHETIC_MODEL,
            "content": [{"type": "text", "text": "old"}]}});
        assert_eq!(subagent_texts(&feed(&mut parser, synthetic)), []);
        // A thinking block of a subagent (`--forward-subagent-text` forwards
        // text and thinking) gives no event: the app stores only the thinking
        // summary of the agent (#490).
        let mut line = assistant_line(
            "msg_4",
            json!([{"type": "thinking", "thinking": "private", "signature": "s"},
                {"type": "redacted_thinking", "data": "x"}]),
            None,
        );
        line["parent_tool_use_id"] = json!("toolu_task");
        let out = feed(&mut parser, line);
        assert!(
            !out.iter().any(|parsed| matches!(parsed, Parsed::Event(_))),
            "{out:?}"
        );
        // The prompt of the subagent: a `user` line with the ID of the call
        // and a `text` block, as in the recording of 2.1.356. No event.
        let prompt = json!({"type": "user", "parent_tool_use_id": "toolu_task",
            "message": {"role": "user", "content": [{"type": "text", "text": "the task"}]}});
        let out = feed(&mut parser, prompt);
        assert!(
            !out.iter().any(|parsed| matches!(parsed, Parsed::Event(_))),
            "{out:?}"
        );
    }

    #[test]
    fn synthetic_events_give_nothing_and_subagents_give_only_tool_events() {
        let (mut parser, _) = running();
        let usage = |input: u64| json!({"input_tokens": input, "output_tokens": 1});
        let mut out = Vec::new();
        out.extend(feed(
            &mut parser,
            assistant_line(
                "msg_1",
                json!([{"type": "text", "text": "real"}]),
                Some(usage(7)),
            ),
        ));
        // A replayed message after a compaction.
        out.extend(feed(
            &mut parser,
            json!({"type": "assistant", "message": {"id": "s", "model": SYNTHETIC_MODEL,
                "content": [{"type": "tool_use", "id": "toolu_old", "name": "Bash", "input": {}},
                    {"type": "text", "text": "old reply"}],
                "usage": {"input_tokens": 0, "output_tokens": 0}}}),
        ));
        // A subagent: its text and its context are not those of the agent.
        let mut sub = text_delta("subagent text");
        sub["parent_tool_use_id"] = json!("toolu_task");
        out.extend(feed(&mut parser, sub));
        // Its tool calls and results are work of the agent: they are events.
        let mut sub = assistant_line(
            "msg_2",
            json!([{"type": "tool_use", "id": "toolu_sub", "name": "mcp__room__send",
                "input": {"to": ["impl"]}}]),
            Some(usage(999)),
        );
        sub["parent_tool_use_id"] = json!("toolu_task");
        out.extend(feed(&mut parser, sub));
        out.extend(feed(
            &mut parser,
            json!({"type": "user", "parent_tool_use_id": "toolu_task", "message": {"role": "user",
                "content": [{"type": "tool_result", "tool_use_id": "toolu_sub", "content": "sent"}]}}),
        ));
        // The summary of a compaction and a replayed user message.
        out.extend(feed(
            &mut parser,
            json!({"type": "user", "isSynthetic": true, "message": {"role": "user",
                "content": [{"type": "text", "text": "This session is being continued"}]}}),
        ));
        out.extend(feed(
            &mut parser,
            json!({"type": "user", "isReplay": true, "message": {"role": "user",
                "content": [{"type": "tool_result", "tool_use_id": "toolu_old", "content": "x"}]}}),
        ));
        out.extend(feed(&mut parser, result_line(json!({}))));
        assert_eq!(
            render(&out),
            [
                "call toolu_sub mcp__room__send",
                "result toolu_sub ok",
                "usage context=7 window=None in=14 out=4",
                "end t1 completed [in-1]"
            ]
        );
    }

    fn status(status: Option<&str>, compact_result: Option<&str>) -> Value {
        json!({"type": "system", "subtype": "status", "status": status,
            "compact_result": compact_result})
    }

    /// Review P2-1. No recording shows if the CLI streams the summary
    /// request. If it does, the summary must not become text or an event.
    #[test]
    fn nothing_of_a_compaction_becomes_text_or_a_tool_call() {
        let (mut parser, _) = running();
        let mut out = Vec::new();
        let usage = json!({"input_tokens": 1, "output_tokens": 1});
        for line in [
            json!({"type": "system", "subtype": "init", "session_id": "s"}),
            status(Some("compacting"), None),
            text_delta("SUMMARY with the home directory"),
            assistant_line(
                "sum",
                json!([{"type": "text", "text": "SUMMARY"},
                    {"type": "tool_use", "id": "toolu_sum", "name": "Bash", "input": {}}]),
                Some(json!({"input_tokens": 99999})),
            ),
            status(None, Some("success")),
            json!({"type": "system", "subtype": "compact_boundary",
                "compact_metadata": {"trigger": "auto", "pre_tokens": 11100}}),
            text_delta("reply"),
            assistant_line(
                "m",
                json!([{"type": "text", "text": "reply"}]),
                Some(usage.clone()),
            ),
            result_line(json!({})),
        ] {
            out.extend(feed(&mut parser, line));
        }
        assert_eq!(
            render(&out),
            [
                "init first route-signal-bad",
                "compacted Provider before=Some(11100)",
                "text \"reply\"",
                "usage context=1 window=None in=14 out=4",
                "end t1 completed [in-1]",
            ]
        );

        // A failed compaction ends with `status: null` and no boundary: the
        // text after it is text again.
        let (mut parser, _) = running();
        let mut out = Vec::new();
        for line in [
            status(Some("compacting"), None),
            status(None, Some("failed")),
            text_delta("after"),
        ] {
            out.extend(feed(&mut parser, line));
        }
        assert_eq!(render(&out), ["text \"after\""]);

        // A boundary alone also ends it. Another status value does not.
        let (mut parser, _) = running();
        let mut out = Vec::new();
        for line in [
            status(Some("compacting"), None),
            status(Some("requesting"), None),
            text_delta("hidden"),
            json!({"type": "system", "subtype": "compact_boundary",
                "compact_metadata": {"trigger": "idle"}}),
            text_delta("shown"),
        ] {
            out.extend(feed(&mut parser, line));
        }
        // An unknown trigger is a compaction that the driver did not request.
        assert_eq!(
            render(&out),
            ["compacted Provider before=None", "text \"shown\""]
        );

        // #109: a new prompt does not end it: a summary that streams after the
        // prompt is not text of the new turn. The end of the compaction ends
        // it, also after the prompt.
        let mut parser = StreamParser::new();
        feed(&mut parser, status(Some("compacting"), None));
        parser.on_prompt_started(&InputId::from("in-1")).unwrap();
        assert!(parser.is_compacting());
        assert_eq!(feed(&mut parser, text_delta("SUMMARY")), [Parsed::Ignore]);
        feed(&mut parser, status(None, Some("success")));
        assert_eq!(render(&feed(&mut parser, text_delta("a"))), ["text \"a\""]);

        // `end_compaction` and an exit end it, if the CLI sent no end.
        feed(&mut parser, status(Some("compacting"), None));
        parser.end_compaction();
        assert!(!parser.is_compacting());
        assert_eq!(render(&feed(&mut parser, text_delta("b"))), ["text \"b\""]);
        feed(&mut parser, status(Some("compacting"), None));
        parser.on_exit(None);
        assert!(!parser.is_compacting());
        parser.on_prompt_started(&InputId::from("in-2")).unwrap();
        assert_eq!(render(&feed(&mut parser, text_delta("c"))), ["text \"c\""]);
    }

    /// #109: when the end of a compaction is lost (here: a `status` line that
    /// cannot be read), the `result` of the turn ends the compaction and says
    /// with an `Error` that text was hidden. The next turn has text again.
    #[test]
    fn a_lost_end_of_a_compaction_is_reported_at_the_result() {
        let (mut parser, _) = running();
        let mut out = Vec::new();
        for line in [
            status(Some("compacting"), None),
            json!({"type": "system", "subtype": "status", "status": 5}),
            text_delta("hidden reply"),
            assistant_line(
                "m",
                json!([{"type": "tool_use", "id": "t", "name": "Bash", "input": {}}]),
                Some(json!({"input_tokens": 1})),
            ),
            json!({"type": "user", "message": {"role": "user", "content": [
                {"type": "tool_result", "tool_use_id": "t", "content": "ok"}]}}),
            result_line(json!({})),
        ] {
            out.extend(feed(&mut parser, line));
        }
        assert_eq!(
            render(&out),
            [
                "invalid: a `system` line: the field `status` is missing or has a wrong type or value",
                "result t ok",
                "error Other recoverable=true: The CLI did not end a compaction. The driver hid \
                 the text and the tool calls of the turn after the compaction started.",
                "end t1 completed [in-1]",
            ]
        );
        assert!(!parser.is_compacting());
        parser.on_prompt_started(&InputId::from("in-2")).unwrap();
        assert_eq!(render(&feed(&mut parser, text_delta("x"))), ["text \"x\""]);

        // A failed turn: two errors, the compaction one first.
        let (mut parser, _) = running();
        feed(&mut parser, status(Some("compacting"), None));
        let parsed = feed(
            &mut parser,
            result_line(json!({"is_error": true, "terminal_reason": "api_error",
                "result": "boom"})),
        );
        let rendered = render(&parsed);
        assert_eq!(rendered.len(), 3, "{rendered:?}");
        assert!(
            rendered[0].starts_with("error Other recoverable=true"),
            "{rendered:?}"
        );
        assert_eq!(rendered[1], "error Other recoverable=false: boom");

        // A `result` with no running turn and an unreadable `result` also end
        // it.
        let mut parser = StreamParser::new();
        feed(&mut parser, status(Some("compacting"), None));
        feed(
            &mut parser,
            json!({"type": "result", "subtype": "success", "is_error": false, "num_turns": 0,
                "local_command": "compact", "result": ""}),
        );
        assert!(!parser.is_compacting());
        feed(&mut parser, status(Some("compacting"), None));
        feed(&mut parser, json!({"type": "result"}));
        assert!(!parser.is_compacting());
    }

    /// Review P2-3. A bad `usage` does not drop the tool call.
    #[test]
    fn a_bad_usage_keeps_the_tool_call_and_gives_no_usage() {
        let (mut parser, _) = running();
        let call = json!([{"type": "tool_use", "id": "t", "name": "Bash", "input": {}}]);
        let mut out = feed(&mut parser, assistant_line("m", call, Some(json!({}))));
        out.extend(feed(&mut parser, result_line(json!({}))));
        assert_eq!(
            render(&out),
            [
                "invalid: an `assistant` line: the field `input_tokens` is missing or has a wrong type or value",
                "call t Bash",
                "end t1 completed [in-1]",
            ]
        );
    }

    /// Review P2-4. A prompt while a steered input waits is refused: the CLI
    /// runs the waiting input as the next turn.
    #[test]
    fn a_prompt_while_a_steered_input_waits_is_refused() {
        let (mut parser, _) = running();
        parser.on_steer(&InputId::from("b")).unwrap();
        feed(
            &mut parser,
            result_line(json!({"user_message_uuids": ["in-1"]})),
        );
        assert!(parser.running_turn().is_none());
        assert_eq!(parser.queued_inputs(), [InputId::from("b")]);
        assert!(matches!(
            parser.on_prompt_started(&InputId::from("c")),
            Err(DriverError::TurnRunning)
        ));
        // The waiting input starts its own turn, which ends normally.
        let mut out = feed(
            &mut parser,
            json!({"type": "command_lifecycle", "command_uuid": "b", "state": "started"}),
        );
        out.extend(feed(&mut parser, text_delta("for b")));
        out.extend(feed(
            &mut parser,
            result_line(json!({"user_message_uuids": ["b"]})),
        ));
        assert_eq!(
            render(&out),
            ["start t1", "text \"for b\"", "end t1 completed [b]"]
        );
        parser.on_prompt_started(&InputId::from("c")).unwrap();

        // `clear_queued` returns the waiting inputs in order, and empties the
        // queue (review of PR #124, P3-4).
        let (mut parser, _) = running();
        parser.on_steer(&InputId::from("q1")).unwrap();
        parser.on_steer(&InputId::from("q2")).unwrap();
        feed(
            &mut parser,
            result_line(json!({"user_message_uuids": ["in-1"]})),
        );
        assert_eq!(
            parser.clear_queued(),
            [InputId::from("q1"), InputId::from("q2")]
        );
        assert!(parser.queued_inputs().is_empty());
        assert!(parser.clear_queued().is_empty());
        parser.on_prompt_started(&InputId::from("q3")).unwrap();

        // An input that the CLI cancelled no longer blocks a prompt.
        let (mut parser, _) = running();
        parser.on_steer(&InputId::from("d")).unwrap();
        feed(
            &mut parser,
            result_line(json!({"terminal_reason": "aborted_tools"})),
        );
        parser.on_cancelled(&[InputId::from("d")]);
        assert!(parser.queued_inputs().is_empty());
        parser.on_prompt_started(&InputId::from("e")).unwrap();
    }

    #[test]
    fn login_needed_only_for_a_result_that_starts_with_a_login_text() {
        let (mut parser, _) = running();
        let parsed = feed(
            &mut parser,
            result_line(json!({"is_error": true, "terminal_reason": "api_error",
                "result": "Tool output said: Not logged in"})),
        );
        assert!(matches!(
            events(&parsed)[0],
            DriverEvent::Error {
                kind: ErrorKind::Other,
                ..
            }
        ));
    }

    #[test]
    fn a_turn_with_no_usage_gives_no_usage_event() {
        let (mut parser, _) = running();
        let mut line = result_line(json!({}));
        line.as_object_mut().unwrap().remove("usage");
        feed(
            &mut parser,
            assistant_line("m", json!([]), Some(json!({"input_tokens": 1}))),
        );
        assert_eq!(
            render(&feed(&mut parser, line)),
            ["end t1 completed [in-1]"]
        );
    }

    /// Issue #361 (PRD 12, F18 of the review): a bus URL in a tool input or
    /// a tool result (for example the agent prints its MCP configuration)
    /// leaves the driver with no member token.
    #[test]
    fn tool_inputs_and_results_hold_no_member_token() {
        let (mut parser, _) = running();
        let token = "ab".repeat(32);
        let url = format!("http://127.0.0.1:4100/mcp/{token}");
        let parsed = feed(
            &mut parser,
            assistant_line(
                "m",
                json!([{"type": "tool_use", "id": "toolu_t", "name": "Bash",
                    "input": {"command": format!("curl {url}"), "list": [url.clone()]}}]),
                None,
            ),
        );
        let got = events(&parsed);
        let [DriverEvent::ToolCall { input, .. }] = got.as_slice() else {
            panic!("{parsed:?}");
        };
        assert_eq!(
            input,
            &json!({"command": "curl http://127.0.0.1:4100/mcp/<token>",
                "list": ["http://127.0.0.1:4100/mcp/<token>"]})
        );
        let config = json!({"mcpServers": {"room": {"type": "http", "url": url}}}).to_string();
        let parsed = feed(
            &mut parser,
            json!({"type": "user", "message": {"role": "user", "content": [
                {"type": "tool_result", "tool_use_id": "toolu_t",
                 "content": [{"type": "text", "text": config}]}]}}),
        );
        let got = events(&parsed);
        let [DriverEvent::ToolResult { summary, .. }] = got.as_slice() else {
            panic!("{parsed:?}");
        };
        assert!(!summary.contains(&token), "{summary}");
        assert!(summary.contains("/mcp/<token>"), "{summary}");
    }

    #[test]
    fn tool_result_summaries_join_the_blocks_and_are_cut() {
        let (mut parser, _) = running();
        let line = |content: Value, is_error: Option<bool>| {
            let mut block = json!({"type": "tool_result", "tool_use_id": "t", "content": content});
            if let Some(flag) = is_error {
                block["is_error"] = json!(flag);
            }
            json!({"type": "user", "message": {"role": "user", "content": [block]}})
        };
        let summary = |parsed: Vec<Parsed>| match events(&parsed).as_slice() {
            [DriverEvent::ToolResult { summary, ok, .. }] => (summary.clone(), *ok),
            other => panic!("{other:?}"),
        };
        assert_eq!(
            summary(feed(&mut parser, line(json!("refused"), Some(true)))),
            ("refused".to_owned(), false)
        );
        assert_eq!(
            summary(feed(
                &mut parser,
                line(
                    json!([{"type": "text", "text": "a"}, {"type": "image", "source": {}},
                    {"type": "text", "text": "b"}]),
                    None
                )
            )),
            ("a\n[image]\nb".to_owned(), true)
        );
        assert_eq!(
            summary(feed(&mut parser, line(Value::Null, Some(false)))),
            (String::new(), true)
        );
        let long = "é".repeat(MAX_SUMMARY_BYTES);
        let (cut, _) = summary(feed(&mut parser, line(json!(long), None)));
        // #490: the mark tells the bytes that are missing, also those that the
        // parse did not keep: the text before the mark and they are the whole.
        let whole = |cut: &str, long: &str| {
            let (kept, mark) = cut.rsplit_once('\n').unwrap();
            assert!(kept.len() <= MAX_SUMMARY_BYTES, "{}", kept.len());
            assert!(kept.len() > MAX_SUMMARY_BYTES - 4, "{}", kept.len());
            assert!(long.starts_with(kept));
            let missing = long.len() - kept.len();
            assert_eq!(mark, format!("[{missing} more bytes]"));
        };
        whole(&cut, &long);
        // 200 KiB stay whole, and a text up to the limit has no mark.
        for bytes in [200 * 1024, MAX_SUMMARY_BYTES] {
            let long = "x".repeat(bytes);
            let (got, _) = summary(feed(&mut parser, line(json!(long), None)));
            assert!(got == long, "{bytes}: {}", got.len());
        }
        // Over the limit in the parts of a list, below it in each part.
        let part = "p".repeat(MAX_SUMMARY_BYTES - 10);
        let parts: Vec<Value> = (0..4)
            .map(|_| json!({"type": "text", "text": part}))
            .collect();
        let (cut, _) = summary(feed(&mut parser, line(json!(parts), None)));
        whole(&cut, &vec![part; 4].join("\n"));
        // A tool result after the end of the turn is still sent (PRD 6.1).
        feed(&mut parser, result_line(json!({})));
        assert_eq!(
            summary(feed(&mut parser, line(json!("late"), None))),
            ("late".to_owned(), true)
        );
    }

    /// #490: the parse can cut a result in the middle of a token, and the
    /// redaction does not find that part. The end of the text is dropped and
    /// counts as missing, also when the text is below the limit of a result
    /// (the redaction made it shorter).
    #[test]
    fn a_result_that_the_parse_cut_in_a_token_shows_no_part_of_it() {
        let part = format!("/mcp/{}", "ab".repeat(20));
        let text = format!("{}{part}", "x".repeat(200));
        let kept = text.len() - REDACT_ROOM;
        assert_eq!(
            cut_summary(CutText { text, missing: 10 }),
            format!("{}\n[{} more bytes]", "x".repeat(kept), 10 + REDACT_ROOM)
        );
    }

    #[test]
    fn text_and_tool_calls_with_no_running_turn_are_ignored() {
        let mut parser = StreamParser::new();
        assert_eq!(feed(&mut parser, text_delta("stray")), [Parsed::Ignore]);
        let call = json!([{"type": "tool_use", "id": "t", "name": "Bash", "input": {}}]);
        assert_eq!(
            feed(&mut parser, assistant_line("m", call, None)),
            [Parsed::Ignore]
        );
        assert_eq!(feed(&mut parser, result_line(json!({}))), [Parsed::Ignore]);
    }

    #[test]
    fn init_gives_the_session_and_the_route_signal_each_turn() {
        let init = |source: &str, served: bool| {
            json!({"type": "system", "subtype": "init", "session_id": "s-1",
                "apiKeySource": source, "served_by_anthropic": served,
                "mcp_servers": [{"name": "room", "status": "connected", "source": "dynamic"}]})
        };
        // In a running turn: an init with no running turn starts a turn that
        // the CLI started by itself (issue #195).
        let (mut parser, _) = running();
        let parsed = feed(&mut parser, init("none", true));
        assert_eq!(
            parsed,
            [Parsed::Init(InitInfo {
                session_id: SessionId::from("s-1"),
                first: true,
                api_key_source: Some("none".into()),
                served_by_anthropic: Some(true),
                mcp_servers: Some(vec![McpServer {
                    name: "room".into(),
                    status: "connected".into()
                }]),
            })]
        );
        assert_eq!(parser.session_id(), Some(&SessionId::from("s-1")));
        // The same event on the next turn is not the first.
        assert_eq!(render(&feed(&mut parser, init("none", true))), ["init"]);
        assert_eq!(
            render(&feed(&mut parser, init("ANTHROPIC_API_KEY", true))),
            ["init route-signal-bad"]
        );
        assert_eq!(
            render(&feed(&mut parser, init("none", false))),
            ["init route-signal-bad"]
        );
        // No event of `system/init` is `SessionReady`.
        assert!(events(&feed(&mut parser, init("none", true))).is_empty());
    }

    #[test]
    fn prompt_steer_and_exit_keep_the_turn_rules() {
        let mut parser = StreamParser::new();
        assert!(matches!(
            parser.on_steer(&InputId::from("s")),
            Err(DriverError::Protocol(_))
        ));
        let turn = parser.on_prompt_started(&InputId::from("a")).unwrap();
        assert_eq!(parser.running_turn(), Some(&turn));
        assert!(matches!(
            parser.on_prompt_started(&InputId::from("b")),
            Err(DriverError::TurnRunning)
        ));
        parser.on_steer(&InputId::from("b")).unwrap();
        parser.on_steer(&InputId::from("b")).unwrap();
        assert_eq!(parser.queued_inputs(), [InputId::from("b")]);
        assert_eq!(
            parser.on_exit(Some(1)),
            DriverEvent::Exited { code: Some(1) }
        );
        assert!(parser.running_turn().is_none());
        assert!(parser.queued_inputs().is_empty());
        assert!(parser.session_id().is_none());
        // Each turn gets a new ID.
        let next = parser.on_prompt_started(&InputId::from("c")).unwrap();
        assert_ne!(next, turn);
    }

    /// A CLI with no `command_lifecycle` events: `user_message_uuids` gives
    /// the steered input to the turn, and a `system/init` starts the turn of
    /// an input that waits.
    #[test]
    fn steered_inputs_work_with_no_lifecycle_events() {
        let init = json!({"type": "system", "subtype": "init", "session_id": "s"});
        let (mut parser, _) = running();
        parser.on_steer(&InputId::from("in-2")).unwrap();
        parser.on_steer(&InputId::from("in-3")).unwrap();
        let mut out = Vec::new();
        out.extend(feed(
            &mut parser,
            result_line(json!({"user_message_uuids": ["in-1", "in-2", "unknown"]})),
        ));
        out.extend(feed(&mut parser, init.clone()));
        out.extend(feed(
            &mut parser,
            result_line(json!({"user_message_uuids": ["in-3"]})),
        ));
        // No input waits: a `system/init` starts a turn that the CLI
        // started by itself, with no input (issue #195).
        out.extend(feed(&mut parser, init));
        assert_eq!(
            render(&out),
            [
                "end t1 completed [in-1, in-2]",
                "start t2",
                "init first route-signal-bad",
                "end t2 completed [in-3]",
                "start t3",
                "init route-signal-bad",
            ]
        );
        // A cancelled input is in no turn: it ends with `InputsCancelled`
        // before the end of the turn (M4).
        let (mut parser, _) = running();
        parser.on_steer(&InputId::from("in-2")).unwrap();
        feed(
            &mut parser,
            json!({"type": "command_lifecycle", "command_uuid": "in-2", "state": "cancelled"}),
        );
        assert!(parser.queued_inputs().is_empty());
        assert_eq!(
            render(&feed(&mut parser, result_line(json!({})))),
            ["cancelled [in-2]", "end t1 completed [in-1]"]
        );
    }

    // ---------------------------------------------------------------------
    // M4: steer (`docs/design-m4.md`, sections 7.2 and 7.3; #315)
    // ---------------------------------------------------------------------

    /// The fixture `turn-control/steer-l1` of 2.1.341 (live check L1, #315).
    fn steer_l1() -> PathBuf {
        fixture_dir_in(&fixtures_root(), "2.1.341")
            .unwrap()
            .join("turn-control/steer-l1")
    }

    /// The lines of `render` that start, end or cancel, and each init.
    fn turn_marks(parsed: &[Parsed]) -> Vec<String> {
        render(parsed)
            .into_iter()
            .filter(|line| {
                ["start ", "end ", "cancelled ", "init"]
                    .iter()
                    .any(|prefix| line.starts_with(prefix))
            })
            .collect()
    }

    /// The acceptance replay of L1 (2.1.341). Turn A: two steers at a tool
    /// boundary (`started` for both), a third steer that waits, and an
    /// interrupt with `cancel_queued`. `cancelled` comes for each input of
    /// turn A, also for the two started steers and the prompt; only the
    /// waiting steer is in the `cancelled` list of the reply. Thus turn A
    /// gives one `InputsCancelled` for the third steer, then its
    /// `TurnCompleted` with the prompt and the two started steers. Turn B: a
    /// steer that the CLI holds runs as a turn of its own, with a new ID and
    /// a new `system/init`.
    #[test]
    fn the_steer_l1_replay_ends_each_input_one_time() {
        let prompt_a = "01a275df-bc99-772e-84bb-1ff5359288aa";
        let steer_1 = "01a275df-c8a4-733f-b3fc-376696486660";
        let steer_2 = "01a275df-c8a5-71da-a1cd-1806a0eec995";
        let steer_3 = "01a275df-ee2d-76b4-b8da-5adc29166f20";
        let prompt_b = "01a275df-fc20-77b4-b1af-52f9016c6ef2";
        let steer_4 = "01a275df-fe5f-768c-ad94-caa0901a6c90";
        let parsed = replay_dir(&steer_l1());
        assert_eq!(
            turn_marks(&parsed),
            [
                "start t1".to_owned(),
                "init first".to_owned(),
                format!("cancelled [{steer_3}]"),
                format!("end t1 interrupted [{prompt_a}, {steer_1}, {steer_2}]"),
                "start t2".to_owned(),
                "init".to_owned(),
                format!("end t2 completed [{prompt_b}]"),
                "start t3".to_owned(),
                "init".to_owned(),
                format!("end t3 completed [{steer_4}]"),
            ]
        );
        // No error: `aborted_tools` is an interrupt (PRD 6.1).
        assert!(
            !events(&parsed)
                .iter()
                .any(|event| matches!(event, DriverEvent::Error { .. })),
            "{parsed:?}"
        );
    }

    /// A steered input that started ends in its turn also when the CLI
    /// sends `cancelled` for it later, and also when its `started` line was
    /// lost: `user_message_uuids` of the `result` wins over `cancelled`.
    #[test]
    fn a_started_steer_is_never_cancelled() {
        let lifecycle = |input: &str, state: &str| json!({"type": "command_lifecycle", "command_uuid": input, "state": state});
        let interrupted = |uuids: Value| {
            result_line(
                json!({"subtype": "error_during_execution", "is_error": true,
                "terminal_reason": "aborted_tools", "user_message_uuids": uuids}),
            )
        };
        // `started`, then `cancelled` at the end of the interrupted turn.
        let (mut parser, _) = running();
        parser.on_steer(&InputId::from("s")).unwrap();
        let mut out = feed(&mut parser, lifecycle("s", "started"));
        out.extend(feed(&mut parser, lifecycle("s", "cancelled")));
        out.extend(feed(&mut parser, interrupted(json!(["in-1", "s"]))));
        assert_eq!(render(&out), ["end t1 interrupted [in-1, s]"]);

        // The `started` line is lost: `cancelled` with no earlier `started`
        // waits for the end of the turn, and the `result` lists the input.
        let (mut parser, _) = running();
        parser.on_steer(&InputId::from("s")).unwrap();
        let mut out = feed(&mut parser, lifecycle("s", "cancelled"));
        assert!(events(&out).is_empty(), "{out:?}");
        out.extend(feed(&mut parser, interrupted(json!(["in-1", "s"]))));
        assert_eq!(render(&out), ["end t1 interrupted [in-1, s]"]);

        // `started` after `cancelled` (not recorded): the turn takes it.
        let (mut parser, _) = running();
        parser.on_steer(&InputId::from("s")).unwrap();
        let mut out = feed(&mut parser, lifecycle("s", "cancelled"));
        out.extend(feed(&mut parser, lifecycle("s", "started")));
        out.extend(feed(&mut parser, interrupted(json!(["in-1"]))));
        assert_eq!(render(&out), ["end t1 interrupted [in-1, s]"]);
    }

    /// The `cancelled` list of the interrupt reply ends a waiting steer, also
    /// with no `cancelled` line. The reply and the line together end it one
    /// time, in each order. A reply that lists a started input, or the reply
    /// of a request that is not an interrupt of the driver, changes nothing.
    #[test]
    fn the_interrupt_reply_ends_each_dropped_steer_one_time() {
        let reply = |id: &str, cancelled: Value| {
            json!({"type": "control_response", "response": {"subtype": "success",
                "request_id": id, "response": {"still_queued": [], "cancelled": cancelled}}})
        };
        let cancelled = |input: &str| json!({"type": "command_lifecycle", "command_uuid": input, "state": "cancelled"});
        let aborted = result_line(json!({"is_error": true, "terminal_reason": "aborted_tools",
            "user_message_uuids": ["in-1"]}));

        // The reply only (a lost `cancelled` line).
        let (mut parser, _) = running();
        parser.on_steer(&InputId::from("w")).unwrap();
        parser.on_interrupt("int-1");
        let mut out = feed(&mut parser, reply("int-1", json!(["w"])));
        assert_eq!(render(&out), ["control int-1 ok"]);
        out.extend(feed(&mut parser, aborted.clone()));
        assert_eq!(
            render(&out),
            [
                "control int-1 ok",
                "cancelled [w]",
                "end t1 interrupted [in-1]"
            ]
        );
        assert!(parser.queued_inputs().is_empty());

        // The line, then the reply, then a second reply of the same ID.
        let (mut parser, _) = running();
        parser.on_steer(&InputId::from("w")).unwrap();
        parser.on_interrupt("int-1");
        let mut out = feed(&mut parser, cancelled("w"));
        out.extend(feed(&mut parser, reply("int-1", json!(["w"]))));
        out.extend(feed(&mut parser, aborted.clone()));
        out.extend(feed(&mut parser, reply("int-1", json!(["w"]))));
        out.extend(feed(&mut parser, cancelled("w")));
        assert_eq!(
            render(&out),
            [
                "control int-1 ok",
                "cancelled [w]",
                "end t1 interrupted [in-1]",
                "control int-1 ok"
            ]
        );

        // A reply that lists a started steer, and a reply of another request.
        let (mut parser, _) = running();
        parser.on_steer(&InputId::from("s")).unwrap();
        parser.on_steer(&InputId::from("w")).unwrap();
        parser.on_interrupt("int-1");
        feed(
            &mut parser,
            json!({"type": "command_lifecycle", "command_uuid": "s", "state": "started"}),
        );
        let mut out = feed(&mut parser, reply("other", json!(["w"])));
        out.extend(feed(
            &mut parser,
            reply("int-1", json!(["s", 7, "unknown"])),
        ));
        out.extend(feed(&mut parser, aborted));
        assert_eq!(
            render(&out),
            [
                "control other ok",
                "control int-1 ok",
                "end t1 interrupted [in-1, s]"
            ]
        );
        // `w` waits: the CLI holds it as the next turn.
        assert_eq!(parser.queued_inputs(), [InputId::from("w")]);
    }

    /// A held steer (the CLI runs it after the turn): with no running turn,
    /// the interrupt reply or the `cancelled` line ends it at once. Its
    /// `started` line starts a turn with a new ID.
    #[test]
    fn a_held_steer_runs_as_a_new_turn_or_is_cancelled_at_once() {
        let (mut parser, first) = running();
        parser.on_steer(&InputId::from("h")).unwrap();
        let mut out = feed(
            &mut parser,
            result_line(json!({"user_message_uuids": ["in-1"]})),
        );
        out.extend(feed(
            &mut parser,
            json!({"type": "command_lifecycle", "command_uuid": "h", "state": "started"}),
        ));
        out.extend(feed(&mut parser, text_delta("for h")));
        out.extend(feed(
            &mut parser,
            result_line(json!({"user_message_uuids": ["h"]})),
        ));
        assert_eq!(
            render(&out),
            [
                "end t1 completed [in-1]",
                "start t2",
                "text \"for h\"",
                "end t2 completed [h]"
            ]
        );
        let DriverEvent::TurnStarted { turn_id } = &events(&out)[1] else {
            panic!("{out:?}");
        };
        assert_ne!(*turn_id, first);
        assert!(!parser.running_turn_by_cli());

        // An interrupt while the steer is held: `cancelled` ends it at once.
        let (mut parser, _) = running();
        parser.on_steer(&InputId::from("h")).unwrap();
        feed(
            &mut parser,
            result_line(json!({"user_message_uuids": ["in-1"]})),
        );
        parser.on_interrupt("int-9");
        let mut out = feed(
            &mut parser,
            json!({"type": "command_lifecycle", "command_uuid": "h", "state": "cancelled"}),
        );
        out.extend(feed(
            &mut parser,
            json!({"type": "control_response", "response": {"subtype": "success",
                "request_id": "int-9", "response": {"cancelled": ["h"], "still_queued": []}}}),
        ));
        assert_eq!(render(&out), ["cancelled [h]", "control int-9 ok"]);
        assert!(parser.queued_inputs().is_empty());
        parser.on_prompt_started(&InputId::from("next")).unwrap();
    }

    /// A turn that the CLI started by itself is marked (the driver does not
    /// steer into it); the turn of a prompt is not.
    #[test]
    fn a_turn_of_the_cli_is_marked() {
        let (parser, _) = running();
        assert!(!parser.running_turn_by_cli());
        let mut parser = StreamParser::new();
        feed(
            &mut parser,
            json!({"type": "system", "subtype": "init", "session_id": "s",
                "capabilities": ["msg_lifecycle_v1"]}),
        );
        assert!(parser.running_turn().is_some());
        assert!(parser.running_turn_by_cli());
        // The exit takes the dropped inputs with the rest.
        let (mut parser, _) = running();
        parser.on_steer(&InputId::from("d")).unwrap();
        feed(
            &mut parser,
            json!({"type": "command_lifecycle", "command_uuid": "d", "state": "cancelled"}),
        );
        assert_eq!(parser.take_dropped(), [InputId::from("d")]);
        assert!(parser.take_dropped().is_empty());
    }

    /// One step of the property test of the steered inputs.
    #[derive(Debug, Clone)]
    enum SteerStep {
        Prompt,
        Steer(u8),
        Started(u8),
        Cancelled(u8),
        Interrupt,
        Reply(u8),
        Result(u8),
        Aborted(u8),
        LostResult,
        Init,
        Exit,
    }

    fn steer_step() -> impl Strategy<Value = SteerStep> {
        prop_oneof![
            Just(SteerStep::Prompt),
            (0u8..4).prop_map(SteerStep::Steer),
            (0u8..4).prop_map(SteerStep::Started),
            (0u8..4).prop_map(SteerStep::Cancelled),
            Just(SteerStep::Interrupt),
            (0u8..16).prop_map(SteerStep::Reply),
            (0u8..16).prop_map(SteerStep::Result),
            (0u8..16).prop_map(SteerStep::Aborted),
            Just(SteerStep::LostResult),
            Just(SteerStep::Init),
            Just(SteerStep::Exit),
        ]
    }

    /// The steered inputs `s<k>` of the bits of `mask`.
    fn steers_of(mask: u8) -> Vec<String> {
        (0..4)
            .filter(|bit| mask & (1 << bit) != 0)
            .map(|bit| format!("s{bit}"))
            .collect()
    }

    proptest! {
        #![proptest_config(ProptestConfig::with_cases(512))]

        /// Each steered input that the parser accepted ends exactly one time,
        /// after any lines (design-m4 7.2): in the `inputs` of a
        /// `TurnCompleted`, in an `InputsCancelled`, or at the exit (the
        /// driver then ends the running turn with its inputs, the dropped
        /// inputs with `InputsCancelled`, and the waiting ones with `Exited`).
        /// An input that was never steered never ends.
        #[test]
        fn each_steered_input_ends_exactly_one_time(
            steps in proptest::collection::vec(steer_step(), 0..40)
        ) {
            let mut parser = StreamParser::new();
            let mut accepted: Vec<InputId> = Vec::new();
            let mut ends: HashMap<InputId, usize> = HashMap::new();
            let mut prompts = 0;
            let mut interrupts = 0;
            let count = |inputs: &[InputId], ends: &mut HashMap<InputId, usize>| {
                for input in inputs {
                    if input.as_str().starts_with('s') {
                        *ends.entry(input.clone()).or_default() += 1;
                    }
                }
            };
            let exit = |parser: &mut StreamParser, ends: &mut HashMap<InputId, usize>| {
                let mut gone = parser.take_dropped();
                gone.extend(parser.running_inputs().iter().cloned());
                gone.extend(parser.queued_inputs().iter().cloned());
                for input in gone {
                    if input.as_str().starts_with('s') {
                        *ends.entry(input).or_default() += 1;
                    }
                }
                parser.on_exit(None);
            };
            for step in steps.iter().chain(std::iter::once(&SteerStep::Exit)) {
                let line = match step {
                    SteerStep::Prompt => {
                        prompts += 1;
                        let id = InputId::from(format!("p{prompts}"));
                        if parser.on_prompt(&id).is_ok() {
                            Some(json!({"type": "command_lifecycle",
                                "command_uuid": id.as_str(), "state": "started"}))
                        } else {
                            None
                        }
                    }
                    SteerStep::Steer(k) => {
                        let id = InputId::from(format!("s{k}"));
                        if !accepted.contains(&id) && parser.on_steer(&id).is_ok() {
                            accepted.push(id);
                        }
                        None
                    }
                    SteerStep::Started(k) => Some(json!({"type": "command_lifecycle",
                        "command_uuid": format!("s{k}"), "state": "started"})),
                    SteerStep::Cancelled(k) => Some(json!({"type": "command_lifecycle",
                        "command_uuid": format!("s{k}"), "state": "cancelled"})),
                    SteerStep::Interrupt => {
                        interrupts += 1;
                        parser.on_interrupt(&format!("int-{interrupts}"));
                        None
                    }
                    SteerStep::Reply(mask) => Some(json!({"type": "control_response",
                        "response": {"subtype": "success",
                            "request_id": format!("int-{interrupts}"),
                            "response": {"cancelled": steers_of(*mask)}}})),
                    SteerStep::Result(mask) => {
                        Some(result_line(json!({"user_message_uuids": steers_of(*mask)})))
                    }
                    SteerStep::Aborted(mask) => Some(result_line(json!({"is_error": true,
                        "terminal_reason": "aborted_tools",
                        "user_message_uuids": steers_of(*mask)}))),
                    SteerStep::LostResult => Some(json!({"type": "result"})),
                    SteerStep::Init => Some(json!({"type": "system", "subtype": "init",
                        "session_id": "s"})),
                    SteerStep::Exit => {
                        exit(&mut parser, &mut ends);
                        None
                    }
                };
                if let Some(line) = line {
                    for parsed in feed(&mut parser, line) {
                        match parsed {
                            Parsed::Event(DriverEvent::TurnCompleted { inputs, .. })
                            | Parsed::Event(DriverEvent::InputsCancelled { inputs }) => {
                                count(&inputs, &mut ends);
                            }
                            _ => {}
                        }
                    }
                }
            }
            for input in &accepted {
                prop_assert_eq!(ends.get(input).copied(), Some(1), "{:?}", input);
            }
            for input in ends.keys() {
                prop_assert!(accepted.contains(input), "{:?} ended, never steered", input);
            }
        }
    }

    #[test]
    fn a_control_request_of_the_cli_is_given_to_the_driver() {
        let mut parser = StreamParser::new();
        let parsed = feed(
            &mut parser,
            json!({"type": "control_request", "request_id": "r-1", "request":
                {"subtype": "can_use_tool", "tool_name": "Bash", "input": {"command": "ls"}}}),
        );
        assert_eq!(render(&parsed), ["request r-1 can_use_tool"]);
        let parsed = feed(
            &mut parser,
            json!({"type": "control_response", "response": {"subtype": "error",
                "request_id": "r-2", "error": "Model 'x' not found", "error_code": "not_found"}}),
        );
        assert_eq!(render(&parsed), ["control r-2 error"]);
    }

    // ---------------------------------------------------------------------
    // stdin lines
    // ---------------------------------------------------------------------

    /// The built lines have the key order of `docs/drivers.md`. The recorded
    /// stdin lines have sorted keys, so the test compares the JSON values.
    #[test]
    fn the_stdin_lines_are_the_recorded_lines() {
        let stdin = |path: &str, file: &str| json_lines(&fixture(path).join(file));
        let as_value = |line: String| serde_json::from_str::<Value>(&line).unwrap();

        for recorded in stdin("turn-control/steer-tool", "stdin.jsonl") {
            let id = InputId::from(recorded["uuid"].as_str().unwrap());
            let text = recorded["message"]["content"].as_str().unwrap();
            assert_eq!(as_value(user_message(&id, text)), recorded);
        }
        let initialize = &stdin("turn-control/initialize", "stdin.jsonl")[0];
        assert_eq!(
            as_value(control_request("spike5-1", ControlBody::Initialize)),
            *initialize
        );
        let requests = stdin("bus/control-mcp-status", "requests.jsonl");
        assert_eq!(
            as_value(control_request("init-1", ControlBody::Initialize)),
            requests[0]
        );
        assert_eq!(
            as_value(control_request("mcp-0", ControlBody::McpStatus)),
            requests[1]
        );
        let queued = &stdin("turn-control/interrupt-queued", "stdin.jsonl")[2];
        assert_eq!(
            as_value(control_request(
                "spike5-1",
                ControlBody::Interrupt {
                    cancel_queued: true
                }
            )),
            *queued
        );
        let plain = &stdin("turn-control/interrupt-control-request", "stdin.jsonl")[1];
        assert_eq!(
            as_value(control_request(
                "spike5-1",
                ControlBody::Interrupt {
                    cancel_queued: false
                }
            )),
            *plain
        );
    }

    // ---------------------------------------------------------------------
    // Personal data and logs
    // ---------------------------------------------------------------------

    /// The repository is public. A fixture must hold no e-mail address and no
    /// home directory.
    #[test]
    fn the_fixtures_hold_no_personal_data() {
        let email =
            regex::Regex::new(r"[A-Za-z0-9._%+-]+@[A-Za-z0-9-]+(\.[A-Za-z0-9-]+)*\.[A-Za-z]{2,}")
                .unwrap();
        let home = regex::Regex::new(r"/Users/|/home/[a-z]|C:\\Users").unwrap();
        let mut checked = 0;
        for file in files_below(&fixtures_root()) {
            let text = fs::read_to_string(&file).unwrap();
            if let Some(found) = email.find(&text) {
                panic!(
                    "{}: an e-mail address at byte {}",
                    file.display(),
                    found.start()
                );
            }
            if let Some(found) = home.find(&text) {
                panic!(
                    "{}: a home directory at byte {}",
                    file.display(),
                    found.start()
                );
            }
            checked += 1;
        }
        assert!(checked > 40, "{checked} files");
    }

    #[test]
    fn the_privacy_patterns_find_what_they_must_find() {
        let email =
            regex::Regex::new(r"[A-Za-z0-9._%+-]+@[A-Za-z0-9-]+(\.[A-Za-z0-9-]+)*\.[A-Za-z]{2,}")
                .unwrap();
        assert!(email.is_match(r#"{"email":"someone@example.com"}"#));
        assert!(!email.is_match(r#"{"source":"cc-plugin@builtin"}"#));
    }

    /// The parser logs no content of a line at any level: not a token, not
    /// a reply payload, not a message body, not a summary.
    #[test]
    fn the_parser_logs_no_content() {
        const MARK: &str = "SECRET-7Q";
        let logs = crate::logging::capture(tracing::Level::TRACE);
        for version in TESTED_VERSIONS.iter() {
            let root = fixture_dir_in(&fixtures_root(), version).unwrap();
            for file in files_below(&root) {
                if file.file_name().unwrap() == "stdout.jsonl" {
                    replay_dir(file.parent().unwrap());
                }
            }
        }
        let mut parser = StreamParser::new();
        for line in mcp_status_payloads() {
            let _ = bus_status(&line, SERVER_NAME);
        }
        let lines = [
            format!("not json {MARK}"),
            json!({"type": format!("x {MARK}")}).to_string(),
            json!({"type": "new_type", "body": MARK}).to_string(),
            json!({"type": "result", "is_error": MARK}).to_string(),
            json!({"type": "system", "subtype": "compact_boundary",
                "compact_metadata": {"trigger": MARK}})
            .to_string(),
            text_delta(MARK).to_string(),
            json!({"type": "control_response", "response": {"subtype": "success",
                "request_id": "1", "response": {"account": {"email": MARK}}}})
            .to_string(),
        ];
        for line in &lines {
            parser.on_line(line);
        }
        parser.on_prompt_started(&InputId::from("in")).unwrap();
        for line in &lines {
            parser.on_line(line);
        }
        let text = logs.text();
        assert!(text.contains("claude:"), "no log line at all: {text}");
        for secret in [MARK, "TOKEN", "<email>", "continued from a previous"] {
            assert!(!text.contains(secret), "{secret} in the logs: {text}");
        }
    }

    // ---------------------------------------------------------------------
    // Bounds of one line (#109)
    // ---------------------------------------------------------------------

    // The memory of one line is measured by `tests/claude_line_memory.rs`,
    // with a counting allocator: this crate denies `unsafe`.

    #[test]
    fn on_line_gives_at_most_the_problem_limit_and_counts_the_others() {
        let (mut parser, _) = running();
        let mut blocks = vec![json!(0); 20];
        blocks.push(json!({"type": "tool_use", "id": "t", "name": "Bash", "input": {}}));
        let parsed = feed(&mut parser, assistant_line("m", json!(blocks), None));
        let rendered = render(&parsed);
        assert_eq!(rendered.len(), MAX_PROBLEMS_PER_LINE + 1, "{rendered:?}");
        assert_eq!(rendered.last().unwrap(), "call t Bash");
        assert_eq!(parser.dropped_problems(), 20 - MAX_PROBLEMS_PER_LINE as u64);
        feed(
            &mut parser,
            assistant_line("m", json!(vec![json!(0); 10]), None),
        );
        assert_eq!(parser.dropped_problems(), 14);
    }

    /// #109: `num_turns` is strict. A slash command reply with an unreadable
    /// `num_turns` is an unreadable `result`: the turn fails, never
    /// `Completed`.
    #[test]
    fn an_unreadable_num_turns_fails_the_turn() {
        for num_turns in [json!("0"), json!(-1), json!(0.0)] {
            let (mut parser, _) = running();
            let parsed = feed(
                &mut parser,
                json!({"type": "result", "subtype": "success", "is_error": false,
                    "terminal_reason": "completed", "num_turns": num_turns,
                    "local_command": "compact", "result": ""}),
            );
            let rendered = render(&parsed);
            assert_eq!(
                rendered.last().unwrap(),
                "end t1 failed [in-1]",
                "{rendered:?}"
            );
            assert!(
                rendered[0].starts_with("invalid: the `result` line"),
                "{rendered:?}"
            );
        }
    }

    /// One step of the recovery property.
    #[derive(Debug, Clone)]
    enum Step {
        Recorded(usize),
        Made(u8, u8),
        Prompt(u8),
        Steer(u8),
        Cancel(u8),
        EndCompaction,
        Exit,
    }

    fn step() -> impl Strategy<Value = Step> {
        prop_oneof![
            (0..ALL_LINES.len()).prop_map(Step::Recorded),
            (0u8..11, 0u8..4).prop_map(|(kind, input)| Step::Made(kind, input)),
            (0u8..4).prop_map(Step::Prompt),
            (0u8..4).prop_map(Step::Steer),
            (0u8..4).prop_map(Step::Cancel),
            Just(Step::EndCompaction),
            Just(Step::Exit),
        ]
    }

    /// A hand-made line of kind `kind` for the input `i<input>`.
    fn made_line(kind: u8, input: u8) -> Value {
        let id = format!("i{input}");
        match kind {
            0 => status(Some("compacting"), None),
            1 => status(None, Some("success")),
            2 => json!({"type": "system", "subtype": "status", "status": 5}),
            3 => result_line(json!({"user_message_uuids": [id]})),
            4 => json!({"type": "result"}),
            5 => json!({"type": "result", "is_error": false, "num_turns": 0,
                "local_command": "compact"}),
            6 => json!({"type": "command_lifecycle", "command_uuid": id, "state": "started"}),
            7 => json!({"type": "command_lifecycle", "command_uuid": id, "state": "cancelled"}),
            8 => json!({"type": "system", "subtype": "init", "session_id": "s"}),
            9 => text_delta("t"),
            _ => result_line(json!({"terminal_reason": "aborted_tools", "is_error": true})),
        }
    }

    fn run_steps(steps: &[Step]) -> StreamParser {
        let mut parser = StreamParser::new();
        for step in steps {
            let id = |input: &u8| InputId::from(format!("i{input}"));
            match step {
                Step::Recorded(index) => {
                    parser.on_line(&ALL_LINES[*index]);
                }
                Step::Made(kind, input) => {
                    parser.on_line(&made_line(*kind, *input).to_string());
                }
                Step::Prompt(input) => {
                    let _ = parser.on_prompt(&id(input));
                }
                Step::Steer(input) => {
                    let _ = parser.on_steer(&id(input));
                }
                Step::Cancel(input) => {
                    parser.on_cancelled(&[id(input)]);
                }
                Step::EndCompaction => parser.end_compaction(),
                Step::Exit => {
                    parser.on_exit(None);
                }
            }
        }
        parser
    }

    // ---------------------------------------------------------------------
    // Fuzz
    // ---------------------------------------------------------------------

    fn fixture_line() -> impl Strategy<Value = &'static str> {
        (0..ALL_LINES.len()).prop_map(|index| ALL_LINES[index].as_str())
    }

    /// Feeds `line` to a new parser and to a parser with a running turn.
    fn feed_both(line: &str) -> Vec<Parsed> {
        let mut parsed = StreamParser::new().on_line(line);
        let (mut parser, _) = running();
        parsed.extend(parser.on_line(line));
        assert!(!parsed.is_empty());
        parsed
    }

    proptest! {
        #![proptest_config(ProptestConfig::with_cases(512))]

        /// #109: after any lines and calls, the driver always has a way to the
        /// next prompt: at most two calls (`clear_queued`, then `on_exit` if a
        /// turn runs or a written prompt waits). A turn also ends with no
        /// call, at its `result` line, and a written prompt starts at its
        /// `started` line (#201). After the prompt, its `started` line and
        /// `end_compaction`, text is text.
        #[test]
        fn a_prompt_is_always_reachable(steps in proptest::collection::vec(step(), 0..40)) {
            let new = InputId::from("new");
            let started = |input: &InputId| {
                json!({"type": "command_lifecycle", "command_uuid": input.as_str(),
                    "state": "started"}).to_string()
            };

            // With driver calls only.
            let mut parser = run_steps(&steps);
            let mut calls = 0;
            if parser.on_prompt(&new).is_err() {
                parser.clear_queued();
                calls += 1;
                if parser.running_turn().is_some() || parser.written_prompt().is_some() {
                    parser.on_exit(None);
                    calls += 1;
                }
                prop_assert!(parser.on_prompt(&new).is_ok());
            }
            prop_assert!(calls <= 2);
            prop_assert_eq!(parser.written_prompt(), Some(&new));
            let begin = parser.on_line(&started(&new));
            prop_assert_eq!(render(&begin), ["start t1"]);
            prop_assert_eq!(parser.running_inputs(), std::slice::from_ref(&new));
            parser.end_compaction();
            let text = parser.on_line(&text_delta("visible").to_string());
            prop_assert_eq!(render(&text), ["text \"visible\""]);

            // With no exit: the `started` line of the CLI starts a written
            // prompt (or takes it into the running turn), and the `result`
            // line ends a running turn.
            let mut parser = run_steps(&steps);
            if let Some(input) = parser.written_prompt().cloned() {
                parser.on_line(&started(&input));
                prop_assert!(parser.written_prompt().is_none());
            }
            if parser.running_turn().is_some() {
                parser.on_line(&result_line(json!({})).to_string());
                prop_assert!(parser.running_turn().is_none());
            }
            parser.clear_queued();
            prop_assert!(parser.on_prompt(&new).is_ok());
        }

        #[test]
        fn arbitrary_bytes_never_panic(bytes in proptest::collection::vec(any::<u8>(), 0..4096)) {
            feed_both(&String::from_utf8_lossy(&bytes));
        }

        #[test]
        fn json_like_text_never_panics(text in "[{}\\[\\]\":,a-z_0-9 .\\-]{0,300}") {
            feed_both(&text);
        }

        /// A truncated line is not valid JSON, so it gives no event: it is
        /// lost as a whole (#140), or empty.
        #[test]
        fn a_truncated_line_gives_no_event(line in fixture_line(), cut in 0.0f64..1.0) {
            let line = line.trim_end();
            let mut end = (line.len() as f64 * cut) as usize;
            while !line.is_char_boundary(end) {
                end -= 1;
            }
            let part = &line[..end];
            for parsed in feed_both(part) {
                if part.trim().is_empty() {
                    prop_assert_eq!(parsed, Parsed::Ignore);
                } else {
                    prop_assert_eq!(parsed, Parsed::Lost(ProtocolError::NotJson));
                }
            }
        }

        #[test]
        fn a_mutated_line_never_panics(
            line in fixture_line(),
            edits in proptest::collection::vec((0.0f64..1.0, any::<u8>(), 0u8..3), 1..8),
        ) {
            let mut bytes = line.as_bytes().to_vec();
            for (at, byte, kind) in edits {
                if bytes.is_empty() {
                    break;
                }
                let index = ((bytes.len() as f64 * at) as usize).min(bytes.len() - 1);
                match kind {
                    0 => bytes[index] = byte,
                    1 => {
                        bytes.remove(index);
                    }
                    _ => bytes.insert(index, byte),
                }
            }
            feed_both(&String::from_utf8_lossy(&bytes));
        }

        /// A recorded line with an unknown `type` gives nothing: no event is
        /// read from it.
        #[test]
        fn an_unknown_type_gives_nothing(line in fixture_line(), name in "zz_[a-z]{1,12}") {
            let mut value: Value = serde_json::from_str(line).unwrap();
            value["type"] = json!(name);
            for parsed in feed_both(&value.to_string()) {
                prop_assert_eq!(parsed, Parsed::Ignore);
            }
        }

        /// A recorded line with one field removed or changed never panics, and
        /// an unreadable `result` never completes a turn as good.
        #[test]
        fn a_changed_field_never_panics(
            line in fixture_line(),
            pick in any::<prop::sample::Index>(),
            replace in prop_oneof![
                Just(None),
                Just(Some(json!(null))),
                Just(Some(json!("text"))),
                Just(Some(json!(-1))),
                Just(Some(json!([]))),
                Just(Some(json!({}))),
            ],
        ) {
            let mut value: Value = serde_json::from_str(line).unwrap();
            let object = value.as_object_mut().unwrap();
            let keys: Vec<String> = object.keys().filter(|key| *key != "type").cloned().collect();
            prop_assume!(!keys.is_empty());
            let key = pick.get(&keys).clone();
            match replace {
                None => {
                    object.remove(&key);
                }
                Some(new) => {
                    object.insert(key, new);
                }
            }
            for parsed in feed_both(&value.to_string()) {
                if let Parsed::Event(DriverEvent::TurnCompleted { stop, .. }) = parsed {
                    // A `result` whose `is_error` or `terminal_reason` changed
                    // is never read as a good turn.
                    if value["type"] == "result" {
                        let completed = value["terminal_reason"] == "completed"
                            && value["is_error"] == false;
                        prop_assert!(stop != StopReason::Completed || completed);
                    }
                }
            }
        }
    }

    // ---------------------------------------------------------------------
    // M3 (#274): the recordings of the live checks of #271 (claude 2.1.341)
    // ---------------------------------------------------------------------

    fn m3_fixture(path: &str) -> PathBuf {
        fixtures_root().join("claude-2.1.341").join(path)
    }

    /// C4: two requests open at the same time; an interrupt while a request
    /// waits gives `control_cancel_request` first and an `Interrupted` turn;
    /// a deny with `interrupt: true` gives an `Interrupted` turn. Each turn
    /// of the long-lived process has its own `system/init`, and the session
    /// stays the same.
    #[test]
    fn the_c4_recording_gives_requests_a_cancel_and_interrupted_turns() {
        let parsed = replay_dir(&m3_fixture("permissions/interrupt-and-deny-stop"));
        let lines = render(&parsed);
        let requests: Vec<&String> = lines
            .iter()
            .filter(|line| line.starts_with("request "))
            .collect();
        assert_eq!(requests.len(), 4, "{lines:#?}");
        assert!(requests.iter().all(|line| line.ends_with(" can_use_tool")));
        let ends: Vec<&String> = lines
            .iter()
            .filter(|line| line.starts_with("end "))
            .collect();
        assert_eq!(
            ends,
            [
                "end t1 completed [C4-1]",
                "end t2 interrupted [C4-2]",
                "end t3 interrupted [C4-3]"
            ],
            "{lines:#?}"
        );
        // The cancel of the waiting request comes before the end of turn 2.
        let cancel = lines
            .iter()
            .position(|line| line == "cancel request d9c27e15-aefd-4381-907b-116a0aa0fde2")
            .expect("the cancel request");
        let end = lines
            .iter()
            .position(|line| line == "end t2 interrupted [C4-2]")
            .unwrap();
        assert!(cancel < end, "{lines:#?}");
        // An interrupt is a stop, not a failure: no `Error` event.
        assert!(
            !lines.iter().any(|line| line.starts_with("error")),
            "{lines:#?}"
        );
        // One init for each turn; only the first is the first of the parser.
        let inits: Vec<&String> = lines
            .iter()
            .filter(|line| line.starts_with("init"))
            .collect();
        assert_eq!(inits, ["init first", "init", "init"], "{lines:#?}");
        // Each request has the fields of the driver.
        for parsed in &parsed {
            if let Parsed::Request(request) = parsed {
                assert!(request.tool_name.is_some() && request.input.is_some());
                assert!(request.tool_use_id.is_some() && !request.input_cut);
            }
        }
    }

    /// C3, C5, C6: `system/vcs_state_changed` gives no event; the request of
    /// `git commit` and the `get_context_usage` reply are read.
    #[test]
    fn the_c3_recording_ignores_vcs_state_changed() {
        let dir = m3_fixture("permissions/accept-edits-commit");
        let vcs = read_lines(&dir.join("stdout.jsonl"))
            .into_iter()
            .find(|line| line.contains("vcs_state_changed"))
            .unwrap();
        let (mut parser, _) = running();
        assert_eq!(parser.on_line(&vcs), [Parsed::Ignore]);
        let lines = render(&replay_dir(&dir));
        assert_eq!(
            lines
                .iter()
                .filter(|line| line.starts_with("request ") || line.starts_with("end "))
                .collect::<Vec<_>>(),
            [
                "request c448fcb5-0685-457f-9be5-1decaea1666e can_use_tool",
                "end t1 completed [C3-1]"
            ],
            "{lines:#?}"
        );
        assert!(
            lines.contains(&"control live-c6 ok".to_owned()),
            "{lines:#?}"
        );
        // The parse keeps only the two counts of the reply.
        let reply = reply_payload(&dir.join("stdout.jsonl"), "live-c6");
        let line = json!({"type": "control_response", "response": {"subtype": "success",
            "request_id": "live-c6", "response": reply}});
        let Ok(Inbound::ControlResponse(response)) = parse_line(&line.to_string()) else {
            panic!("not a control response");
        };
        assert_eq!(
            response.outcome.unwrap(),
            json!({"maxTokens": 400000, "totalTokens": 48974})
        );
    }

    /// #263: the start of a `can_use_tool` line that is too large names the
    /// request: the driver denies it by its ID. With no readable ID, or for
    /// another subtype, the M1 rule stays (the line is dropped).
    #[test]
    fn an_oversize_permission_request_is_named_by_its_start() {
        let head = r#"{"type":"control_request","request_id":"req-9","request":{"subtype":"can_use_tool","tool_name":"Write","input":{"content":"xxxxxxxx"#;
        let (mut parser, _) = running();
        let error = ProtocolError::TooLong {
            bytes: 40_000_000,
            limit: MAX_LINE_BYTES,
        };
        assert_eq!(
            parser.on_lost_line(head.as_bytes(), error.clone()),
            [Parsed::OversizeRequest("req-9".to_owned())]
        );
        assert!(parser.running_turn().is_some());
        for start in [
            r#"{"type":"control_request","request":{"subtype":"can_use_tool","input":{"a":"#,
            r#"{"type":"control_request","request_id":"req-9","request":{"subtype":"hook_callback","x":"#,
            r#"{"type":"control_request","request_id":"req-9","request":{"tool_name":"#,
            r#"{"type":"control_request","request_id":"req-"#,
        ] {
            assert_eq!(
                parser.on_lost_line(start.as_bytes(), error.clone()),
                [Parsed::Ignore],
                "{start}"
            );
        }
        let facts = scan_lost_prefix(head.as_bytes());
        assert_eq!(facts.request_id.as_deref(), Some("req-9"));
        assert_eq!(facts.request_subtype.as_deref(), Some("can_use_tool"));
    }

    /// #263: an input over the budget of the line is cut: the request is
    /// marked, so that the driver never allows a cut input.
    #[test]
    fn a_permission_request_with_a_cut_input_is_marked() {
        let big = "y".repeat(MAX_KEPT_VALUE_BYTES + 10);
        let line = json!({"type": "control_request", "request_id": "r1",
            "request": {"subtype": "can_use_tool", "tool_name": "Write",
                "input": {"file_path": "/a", "content": big}, "tool_use_id": "t1"}});
        let (mut parser, _) = running();
        let parsed = parser.on_line(&line.to_string());
        let request = parsed
            .iter()
            .find_map(|parsed| match parsed {
                Parsed::Request(request) => Some(request),
                _ => None,
            })
            .unwrap();
        assert!(request.input_cut);
        let small = json!({"type": "control_request", "request_id": "r2",
            "request": {"subtype": "can_use_tool", "tool_name": "Bash",
                "input": {"command": "ls SECRET-INPUT", "description": "List"}, "tool_use_id": "t2"}});
        let parsed = parser.on_line(&small.to_string());
        let [Parsed::Request(request)] = parsed.as_slice() else {
            panic!("{parsed:?}");
        };
        assert!(!request.input_cut);
        assert_eq!(
            request.input,
            Some(json!({"command": "ls SECRET-INPUT", "description": "List"}))
        );
        assert_eq!(request.tool_use_id.as_deref(), Some("t2"));
        // The `Debug` form holds no input.
        assert!(!format!("{request:?}").contains("SECRET-INPUT"));
    }

    /// A `/compact` that does nothing (`docs/drivers.md`): the `result`
    /// comes with no `compact_result` and no boundary.
    #[test]
    fn a_compact_that_does_nothing_ends_with_compacted_false() {
        let mut parser = StreamParser::new();
        parser.on_command();
        let mut out = feed(
            &mut parser,
            json!({"type": "system", "subtype": "init", "session_id": "s"}),
        );
        out.extend(feed(
            &mut parser,
            json!({"type": "assistant", "message": {"id": "m", "model": "<synthetic>",
                "content": [{"type": "text", "text": "Error: No messages to compact"}]},
                "parent_tool_use_id": null}),
        ));
        out.extend(feed(
            &mut parser,
            json!({"type": "result", "subtype": "success", "is_error": false, "num_turns": 0,
                "result": "", "local_command": "compact", "session_id": "s"}),
        ));
        assert_eq!(
            render(&out),
            [
                "init first route-signal-bad",
                "command done compacted=false"
            ]
        );
        assert!(!parser.command_pending());
    }
}
