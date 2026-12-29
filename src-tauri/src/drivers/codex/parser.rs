//! The parser of one Codex thread: it turns the notifications of the thread
//! into `DriverEvent` values (`docs/drivers.md`, "Observed events to
//! `DriverEvent`", column Codex). No process and no I/O.
//!
//! `server.rs` (issue #67) routes each notification to the parser of its
//! thread with [`super::protocol::thread_id_of`], and gives each `turn/start`
//! result to [`ThreadParser::on_turn_start_result`].
//!
//! The map:
//!
//! | Notification | `DriverEvent` |
//! | --- | --- |
//! | `turn/started` | `TurnStarted` |
//! | `item/agentMessage/delta` | `TextDelta` |
//! | `item/reasoning/summaryTextDelta` of the active turn (#490) | `ThinkingDelta`; `new_part` at each new item and each new `summaryIndex` |
//! | `item/completed` of a `reasoning` item with no such delta (#490) | one `ThinkingDelta` for each part of its `summary` |
//! | `item/started` of `commandExecution`, `fileChange`, `mcpToolCall` | `ToolCall` |
//! | `item/started` of a kind of [`OTHER_ITEM_KINDS`] (#374) | `ToolCall` with the kind as the name and a small input |
//! | `item/started` of an unknown kind (#374) | `ToolCall` "unknown tool item <kind>" with no input, at most [`MAX_UNKNOWN_ITEMS_PER_TURN`] in a turn |
//! | `item/completed` of the same item, also after `turn/completed` | `ToolResult` |
//! | `item/completed` of `contextCompaction` | `Compacted { cause: Provider }` |
//! | `thread/tokenUsage/updated`, not inside a compaction | `Usage` |
//! | `turn/plan/updated` of the active turn (#459, issue 5 (b)) | `Plan` |
//! | `error` | `Error` |
//! | `turn/completed` | `Error` for `turn.error` (once), then `TurnCompleted` |
//! | `item/started` or `item/completed` of `userMessage` | none (M4: the match of a steered input) |
//! | each other notification | none |
//!
//! M4 (`docs/design-m4.md`, sections 7.2 and 7.3): the driver gives each
//! steered input of the active turn to [`ThreadParser::on_steer`]. The input
//! "starts" at the first `userMessage` item of that turn whose `clientId` is
//! the input ID (#315). An item with `clientId: null` is not a steered input:
//! the input of `turn/start`, or the reason of a deny (M3). A started steered
//! input goes into the `inputs` of the `TurnCompleted` of its turn, also of an
//! interrupted or a failed turn. A steered input with no item at the end of
//! its turn, or that Codex refused ([`ThreadParser::steer_refused`]), gives
//! `InputsCancelled` before that `TurnCompleted`. Each steered input thus ends
//! one time.
//!
//! Fail closed: an unknown notification gives no event. An unknown item type
//! gives a row with no content (#374), so that a later Codex version cannot
//! hide a tool use. A known notification with an unknown shape gives a
//! [`ProtocolError`], and the turns of the parser do not change. When the
//! error leaves a turn that no later notification can end, the parser sets
//! [`ThreadParser::is_blocked`], and the driver ends the turn with
//! [`ThreadParser::fail_active_turn`]. The parser logs only method names and
//! item types, at debug level.

use std::collections::{HashMap, HashSet, VecDeque};

use serde_json::{Map, Value, json};

use super::protocol::{ProtocolError, redact_bus_url};
use crate::bus_mcp::tokens::redact_json_texts;
use crate::drivers::{
    CompactionCause, DriverEvent, ErrorKind, MAX_PLAN_STEPS, MAX_PLAN_TEXT_BYTES, PlanStatus,
    PlanStep, StopReason, cut_tool_result,
};
use crate::model::{InputId, TurnId, UnixMillis};

/// Makes the `TurnId` of each turn. The driver gives `TurnId::new_v7`, a test
/// gives a counter.
pub type TurnIdSource = Box<dyn FnMut() -> TurnId + Send>;

/// The longest `ToolResult.summary`, in bytes. A command can print megabytes.
pub const SUMMARY_MAX_BYTES: usize = crate::drivers::MAX_TOOL_RESULT_BYTES;

/// The most tool items that wait for their `item/completed`. A command of an
/// interrupted turn can stay alive (#10). Above the limit, the oldest item is
/// forgotten, and its late result gives no event.
const MAX_OPEN_TOOLS: usize = 1024;

/// #374: the item kinds of codex-cli 0.177.4 that are not a command, a file
/// change or an MCP call, and that the transcript shows as a tool call with
/// the kind as the name and a small input ([`other_item_call`]).
pub const OTHER_ITEM_KINDS: &[&str] = &[
    "collabAgentToolCall",
    "dynamicToolCall",
    "enteredReviewMode",
    "exitedReviewMode",
    "functionCallOutput",
    "hookPrompt",
    "imageGeneration",
    "imageView",
    "plan",
    "sleep",
    "subAgentActivity",
    "webSearch",
];

/// #374: the name of the tool call of an item kind that the parser does not
/// know. The row has no content.
pub const UNKNOWN_ITEM_NAME: &str = "unknown tool item";

/// #374: the most rows of unknown item kinds in one turn. Later items of
/// unknown kinds in the turn give no event, so that a flood of them does not
/// grow the transcript.
pub const MAX_UNKNOWN_ITEMS_PER_TURN: usize = 8;

/// #374 review (P3-4): the most rows of [`OTHER_ITEM_KINDS`] in one turn. A
/// turn has far fewer in normal use; the bound stops a flood.
pub const MAX_OTHER_ITEMS_PER_TURN: usize = 512;

/// The two groups of item kinds with a bound of rows in each turn (#374).
#[derive(Clone, Copy, PartialEq, Eq)]
enum RowBound {
    Other,
    Unknown,
}

/// #374 review (P3-5): the start of the ID that the parser gives a
/// `webSearch` item with the ID `""`.
pub const ANONYMOUS_SEARCH_ID: &str = "webSearch-with-no-id";

/// #374: the longest text in the input or the summary of an item of
/// [`OTHER_ITEM_KINDS`], in bytes.
const OTHER_TEXT_MAX_BYTES: usize = 1024;

/// #374: the most receiver threads in the input of a `collabAgentToolCall`.
const MAX_RECEIVERS: usize = 16;

/// The text of the `Error` event of a turn that Codex ended `failed` with no
/// error text (#206).
pub const FAILED_WITH_NO_TEXT: &str = "Codex ended the turn as failed and gave no error text";

/// The most Codex turn IDs of ended turns that the parser keeps, so that a
/// late message of an ended turn gives no event and no error.
const MAX_ENDED_TURNS: usize = 64;

/// The most stale turns that the parser keeps. Above the limit, the oldest
/// one is forgotten (it counts as ended).
const MAX_STALE_TURNS: usize = 64;

/// The most steered inputs of one turn that wait for their `userMessage`
/// item (M4). A steer over the limit gets `NotSteerable`.
pub const MAX_STEERED_INPUTS: usize = 64;

/// The most `changes` of started file change items that the parser keeps
/// for a file change request (M3, #12). Above the limit, the oldest one is
/// forgotten, and a request for it is declined.
const MAX_KEPT_CHANGES: usize = 8;

/// The most memory of the `changes` of one kept file change. Larger
/// `changes` are not kept: a request for them is declined, so that the tray
/// never shows a cut input under a match key.
pub const MAX_KEPT_CHANGE_BYTES: usize = 1024 * 1024;

/// The state of a compaction that the driver asked for with
/// `thread/compact/start` (M3, #11).
#[derive(Debug, Clone, PartialEq, Eq)]
enum Compaction {
    None,
    /// The request is sent: the next turn that starts with no `turn/start`
    /// of the driver is the compaction turn.
    Expected,
    /// The compaction turn runs. It sends no `TurnStarted` and no
    /// `TurnCompleted` (design-m3 5.1: the step is not a turn).
    Running {
        vendor: String,
        /// The `contextCompaction` item completed.
        compacted: bool,
        /// The text of the last `error` of the turn.
        error: Option<String>,
    },
}

/// The end of a compaction of the driver: `Ok` when the `contextCompaction`
/// item completed and the turn ended `completed`, else the reason.
pub type CompactionEnd = Result<(), String>;

/// A Codex turn that the parser ended by force (or that started while another
/// turn was active and then was ended by force), and that Codex has not ended
/// yet. Codex can still run it: a `turn/start` now would steer it (#10).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StaleTurn {
    /// `turn.id` of Codex.
    pub vendor: String,
    /// Codex sent `turn/started` for it. Codex refuses `turn/interrupt` before
    /// that.
    pub started: bool,
}

/// The state of one thread: the turn in progress, the inputs of that turn,
/// the tool items that wait for their result, and the stale turns.
///
/// A turn that the parser ends by force can still run in Codex. The parser
/// keeps each such Codex turn as a stale turn ([`StaleTurn`]) until Codex ends
/// it, and tells the driver what to interrupt. A `turn/started` of another
/// turn while a turn is active is kept: when the active turn ends in the
/// normal way, that turn becomes the active turn; when the driver ends the
/// active turn by force, it becomes a stale turn.
///
/// Rules for the driver (issue #106; also on #67):
///
/// 1. `prompt` guard. If [`ThreadParser::has_turn`], return `TurnRunning`.
///    Also keep a flag of your own from the send of `turn/start` until its
///    result: `has_turn` is `false` in that window. If only stale turns
///    remain ([`ThreadParser::is_busy`] and not `has_turn`), do rule 3, then
///    wait for notifications until `is_busy` is `false`, with a time limit.
///    At the limit, keep each stale turn that did not start as an orphan of
///    the process (as in rule 6), call [`ThreadParser::forget_stale_turns`]
///    and continue. A
///    `turn/start` result that names a stale or ended turn is `Err`: return
///    it as the error of `prompt`.
/// 2. Recovery after an error. An `Err` of
///    [`ThreadParser::on_notification`] keeps the state, but a
///    `turn/completed` of the active turn that the parser cannot read, or of
///    the waiting turn with no `turn/started`, or a `turn/started` of a third
///    turn while the active turn and a kept turn run, leaves a turn that no
///    later notification can end. Then [`ThreadParser::is_blocked`] is true. After
///    each `Err`, if `is_blocked`, send the events of
///    [`ThreadParser::fail_active_turn`], then do rule 3.
/// 3. Interrupts. After `fail_active_turn`, and after each
///    `on_notification`, send `turn/interrupt`
///    ([`super::protocol::turn_interrupt_params`]) for each ID of
///    [`ThreadParser::take_interrupts`]. When that request fails (for
///    example `no active turn to interrupt`), call
///    [`ThreadParser::forget_stale_turn`]. When it succeeds, Codex ends the
///    turn with `turn/completed`, and the parser forgets the turn then.
/// 4. Time limit of a turn. Call `fail_active_turn`, send its events, then
///    rule 3.
/// 5. Process exit. For each thread: `fail_active_turn`, send its events,
///    then `forget_stale_turns` (the process took its turns with it), then
///    `Exited`.
/// 6. The driver leaves (`shutdown`, or a drop of the driver) while the
///    process runs on for other threads. Call `fail_active_turn`: the active
///    turn, the waiting turn and a turn that started during the active turn
///    become stale turns. Send `turn/interrupt` for each ID of
///    `take_interrupts`. Keep each stale turn that did not start (its
///    `turn/started` comes later) as an orphan of the process: when its
///    `turn/started` comes, send `turn/interrupt` for it too.
pub struct ThreadParser {
    next_turn_id: TurnIdSource,
    /// M4: the thread runs on the API-key route (`docs/design-m4.md`,
    /// section 6.3). Then `usageLimitExceeded` is a refusal of the key, not
    /// a limit that a wait ends ([`ThreadParser::key_refusal`]).
    key_route: bool,
    /// A turn that `turn/start` returned and that has no `turn/started` yet.
    expected: Option<Turn>,
    /// The turn between `turn/started` and `turn/completed`.
    active: Option<Turn>,
    /// The tool items with a `ToolCall` and no `ToolResult`, by item ID.
    open_tools: HashMap<String, u64>,
    /// #374: the parser ID of the started `webSearch` item with no ID.
    anonymous_search: Option<String>,
    tool_seq: u64,
    /// Between `item/started` and `item/completed` of a `contextCompaction`.
    in_compaction: bool,
    /// The last `context_tokens`, for `Compacted.before_tokens`.
    last_context_tokens: Option<u64>,
    /// The Codex IDs of the last ended turns, oldest first.
    ended: VecDeque<String>,
    /// A Codex turn that started while the active turn has no end yet.
    next: Option<String>,
    /// The stale turns, oldest first, with a flag: `turn/interrupt` was taken.
    stale: Vec<(StaleTurn, bool)>,
    /// A protocol error left a turn that only `fail_active_turn` ends.
    blocked: bool,
    /// The `changes` of the started file change items, by item ID, oldest
    /// first. `None`: the changes were too large to keep.
    changes: VecDeque<(String, Option<Value>)>,
    compaction: Compaction,
    /// The end of the compaction of the driver, until the server takes it.
    compaction_end: Option<CompactionEnd>,
}

struct Turn {
    /// `turn.id` of Codex.
    vendor: String,
    id: TurnId,
    inputs: Vec<InputId>,
    /// The message of the last `error` with `willRetry: false` in this turn.
    final_error: Option<String>,
    /// M4: the steered inputs whose `userMessage` item did not come yet, in
    /// the order of the steers.
    steers: Vec<InputId>,
    /// #374: the rows of unknown item kinds in this turn.
    unknown_items: usize,
    /// #374 review (P3-4): the rows of [`OTHER_ITEM_KINDS`] in this turn.
    other_items: usize,
    /// #490: the item ID and the `summaryIndex` of the last delta of a
    /// thinking summary in this turn.
    reasoning: Option<(String, u64)>,
    /// #490: the open `reasoning` items that had a delta: the end of such an
    /// item repeats its text.
    reasoned: HashSet<String>,
}

impl Turn {
    fn new(vendor: String, id: TurnId, inputs: Vec<InputId>) -> Self {
        Self {
            vendor,
            id,
            inputs,
            final_error: None,
            steers: Vec::new(),
            unknown_items: 0,
            other_items: 0,
            reasoning: None,
            reasoned: HashSet::new(),
        }
    }

    /// `InputsCancelled` for the steered inputs with no item: before the
    /// `TurnCompleted` of the turn (`docs/design-m4.md`, section 7.3).
    fn cancel_steers(&mut self, events: &mut Vec<DriverEvent>) {
        if !self.steers.is_empty() {
            events.push(DriverEvent::InputsCancelled {
                inputs: std::mem::take(&mut self.steers),
            });
        }
    }
}

impl Default for ThreadParser {
    fn default() -> Self {
        Self::new()
    }
}

impl std::fmt::Debug for ThreadParser {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("ThreadParser")
            .field("active", &self.active.as_ref().map(|turn| &turn.id))
            .field("open_tools", &self.open_tools.len())
            .field("waiting", &self.expected.as_ref().map(|turn| &turn.id))
            .field("in_compaction", &self.in_compaction)
            .field("blocked", &self.blocked)
            .field("next", &self.next.is_some())
            .field("stale", &self.stale.len())
            .finish_non_exhaustive()
    }
}

impl ThreadParser {
    /// A parser whose turn IDs are new UUID v7 values.
    pub fn new() -> Self {
        Self::with_turn_ids(Box::new(TurnId::new_v7))
    }

    /// M4: tells the parser that its thread runs on the API-key route.
    pub fn set_key_route(&mut self, on: bool) {
        self.key_route = on;
    }

    /// M4 (#371), the API-key route: the final errors that are a refusal of
    /// the key, with the text of the event. `None` on the subscription route
    /// and for each other error.
    ///
    /// - No credit (the L5 run of 15 December 2026, codex-cli 0.177.4,
    ///   tested live): `usageLimitExceeded` with "Quota exceeded. Check your
    ///   plan and billing details.". A direct API request with the same valid
    ///   key gave HTTP 429 `insufficient_quota` (`credit_balance_exhausted`);
    ///   the CLI shows only the variant and this text. On the subscription
    ///   route the same variant is the plan limit (`RateLimited`).
    /// - A refused key: HTTP 401 in `codexErrorInfo` or the variant
    ///   `unauthorized`. With a stored key, the server refused that key. Not
    ///   tested live on `codex app-server` with a stored key; spike #32 saw
    ///   "401 Unauthorized: Incorrect API key provided: <masked key> ...
    ///   invalid_api_key" from `codex exec`. The vendor text can hold a
    ///   masked part of the key, so the event gets only the text of the app.
    fn key_refusal(
        &self,
        info: Option<&Value>,
        recoverable: bool,
        message: &str,
    ) -> Option<String> {
        if !self.key_route || recoverable {
            return None;
        }
        let info = info?;
        if is_variant(info, "usageLimitExceeded") {
            Some(no_credit_text(message))
        } else if has_status(info, 401) || is_variant(info, "unauthorized") {
            Some(KEY_REFUSED_TEXT.to_owned())
        } else {
            None
        }
    }

    /// A parser that takes each turn ID from `next_turn_id`.
    pub fn with_turn_ids(next_turn_id: TurnIdSource) -> Self {
        Self {
            next_turn_id,
            key_route: false,
            expected: None,
            active: None,
            open_tools: HashMap::new(),
            anonymous_search: None,
            tool_seq: 0,
            in_compaction: false,
            last_context_tokens: None,
            ended: VecDeque::new(),
            next: None,
            stale: Vec::new(),
            blocked: false,
            changes: VecDeque::new(),
            compaction: Compaction::None,
            compaction_end: None,
        }
    }

    /// The `changes` of the started file change item `item`, for its
    /// request (#12: the request has no input). `None`: no started item, or
    /// changes that were too large to keep.
    pub fn file_changes(&self, item: &str) -> Option<&Value> {
        self.changes
            .iter()
            .find(|(id, _)| id == item)
            .and_then(|(_, changes)| changes.as_ref())
    }

    /// The driver sent `thread/compact/start`: the next turn that Codex
    /// starts with no `turn/start` is the compaction turn (#11). It gives
    /// `Compacted { cause: Requested }` and no `TurnStarted` or
    /// `TurnCompleted`. [`Self::take_compaction_end`] gives its end.
    pub fn expect_compaction(&mut self) {
        self.compaction = Compaction::Expected;
        self.compaction_end = None;
    }

    /// The request `thread/compact/start` failed: no compaction turn comes.
    pub fn cancel_compaction(&mut self) {
        if self.compaction == Compaction::Expected {
            self.compaction = Compaction::None;
        }
    }

    /// The compaction did not end in the limit of the driver. A compaction
    /// turn that runs becomes a stale turn: `take_interrupts` gives it.
    pub fn abandon_compaction(&mut self) {
        if let Compaction::Running { vendor, .. } =
            std::mem::replace(&mut self.compaction, Compaction::None)
        {
            self.make_stale(&vendor, true);
        }
        self.compaction_end = None;
    }

    /// The end of the compaction of the driver, one time.
    pub fn take_compaction_end(&mut self) -> Option<CompactionEnd> {
        self.compaction_end.take()
    }

    /// True while a compaction of the driver is asked for or runs.
    pub fn is_compacting(&self) -> bool {
        self.compaction != Compaction::None
    }

    /// The Codex turn of the compaction of the driver, when it runs.
    fn compaction_turn(&self) -> Option<&str> {
        match &self.compaction {
            Compaction::Running { vendor, .. } => Some(vendor),
            _ => None,
        }
    }

    /// The turn between `turn/started` and `turn/completed`. It is `None`
    /// between the `turn/start` result and `turn/started`: use
    /// [`Self::has_turn`] as the `TurnRunning` guard.
    pub fn active_turn(&self) -> Option<&TurnId> {
        self.active.as_ref().map(|turn| &turn.id)
    }

    /// The turn between the `turn/start` result and `turn/started`.
    pub fn waiting_turn(&self) -> Option<&TurnId> {
        self.expected.as_ref().map(|turn| &turn.id)
    }

    /// The Codex ID of the turn between the `turn/start` result and
    /// `turn/started`.
    pub fn waiting_vendor_turn(&self) -> Option<&str> {
        self.expected.as_ref().map(|turn| turn.vendor.as_str())
    }

    /// True from the `turn/start` result until the end of the turn: an active
    /// turn, or a turn that waits for `turn/started`. This is the `TurnRunning`
    /// guard of `prompt`: a second `turn/start` steers the turn (#10). It is
    /// `false` between the send of `turn/start` and its result: the driver
    /// keeps its own flag for that window (rule 1 of [`ThreadParser`]).
    pub fn has_turn(&self) -> bool {
        self.active.is_some() || self.expected.is_some() || self.is_compacting()
    }

    /// True when the active turn has no input: Codex started it alone, with
    /// no `turn/start` of the driver (issue #200). The parser sent its
    /// `TurnStarted`, so the supervisor sees it as a turn of the CLI.
    pub fn active_turn_has_no_input(&self) -> bool {
        self.active
            .as_ref()
            .is_some_and(|turn| turn.inputs.is_empty())
    }

    /// [`Self::has_turn`], or a stale turn: Codex can still run a turn of this
    /// thread, so a `turn/start` now would steer it (#10).
    pub fn is_busy(&self) -> bool {
        self.has_turn() || !self.stale.is_empty()
    }

    /// The stale turns, oldest first.
    pub fn stale_turns(&self) -> Vec<StaleTurn> {
        self.stale.iter().map(|(turn, _)| turn.clone()).collect()
    }

    /// The Codex turn IDs to send `turn/interrupt` for now: each stale turn
    /// that started in Codex, one time each. A stale turn whose `turn/started`
    /// comes later is in a later call.
    pub fn take_interrupts(&mut self) -> Vec<String> {
        let mut ids = Vec::new();
        for (turn, taken) in &mut self.stale {
            if turn.started && !*taken {
                *taken = true;
                ids.push(turn.vendor.clone());
            }
        }
        ids
    }

    /// `turn/interrupt` of a stale turn failed: the parser forgets that turn.
    /// It counts as ended.
    pub fn forget_stale_turn(&mut self, vendor: &str) {
        if let Some(position) = self
            .stale
            .iter()
            .position(|(turn, _)| turn.vendor == vendor)
        {
            self.stale.remove(position);
            self.remember_ended(vendor);
        }
    }

    /// The time limit of rule 1, or a process exit: the parser forgets each
    /// stale turn. They count as ended.
    pub fn forget_stale_turns(&mut self) {
        for (turn, _) in std::mem::take(&mut self.stale) {
            self.remember_ended(&turn.vendor);
        }
    }

    /// True when a protocol error left a turn that only
    /// [`Self::fail_active_turn`] ends (see the recovery rule of
    /// [`ThreadParser`]).
    pub fn is_blocked(&self) -> bool {
        self.blocked
    }

    /// Ends the turn of this thread from outside: after a protocol error that
    /// blocks the thread, when the process exits, or at a time limit.
    ///
    /// - An active turn gives `TurnCompleted { stop: Failed, inputs }`, and
    ///   before it `InputsCancelled` for its steered inputs with no item (M4).
    /// - A turn that waits for `turn/started` gives `TurnStarted`, then
    ///   `TurnCompleted { stop: Failed, inputs }`, so that the turn ID that
    ///   `prompt` returned starts and ends one time.
    /// - No turn gives no event.
    ///
    /// It clears the active turn, the waiting turn, the compaction flag and
    /// the blocked flag. The Codex turns can still run: each one becomes a
    /// stale turn (also a turn that started while the active turn ran). Then
    /// send `turn/interrupt` for each ID of [`Self::take_interrupts`] (rule 3
    /// of [`ThreadParser`]).
    ///
    /// A later notification of such a turn gives no event, except the events
    /// that belong to the session: a `ToolResult` of an open tool call,
    /// `Usage`, `Compacted`, and an `Error` of kind `LoginNeeded`.
    pub fn fail_active_turn(&mut self) -> Vec<DriverEvent> {
        let mut events = Vec::with_capacity(4);
        if let Some(mut turn) = self.active.take() {
            self.make_stale(&turn.vendor, true);
            // M4: a steered input with no item may be lost: it goes again.
            turn.cancel_steers(&mut events);
            events.push(DriverEvent::TurnCompleted {
                turn_id: turn.id,
                stop: StopReason::Failed,
                inputs: turn.inputs,
            });
        }
        if let Some(turn) = self.expected.take() {
            self.make_stale(&turn.vendor, false);
            events.push(DriverEvent::TurnStarted {
                turn_id: turn.id.clone(),
            });
            events.push(DriverEvent::TurnCompleted {
                turn_id: turn.id,
                stop: StopReason::Failed,
                inputs: turn.inputs,
            });
        }
        if let Some(next) = self.next.take() {
            self.make_stale(&next, true);
        }
        match std::mem::replace(&mut self.compaction, Compaction::None) {
            Compaction::None => {}
            Compaction::Expected => {
                self.compaction_end = Some(Err("the compaction did not start".into()));
            }
            Compaction::Running { vendor, .. } => {
                self.make_stale(&vendor, true);
                self.compaction_end = Some(Err("the compaction turn did not end".into()));
            }
        }
        self.in_compaction = false;
        self.blocked = false;
        events
    }

    /// The Codex ID of the active turn, for `turn/interrupt` and the
    /// `expectedTurnId` of `turn/steer` (M3).
    pub fn active_vendor_turn(&self) -> Option<&str> {
        self.active.as_ref().map(|turn| turn.vendor.as_str())
    }

    /// M4: the driver sent `turn/steer` for `input` into the active turn. The
    /// input waits for its `userMessage` item. `false` (nothing changes) when
    /// no turn is active, the input is already in the turn, or
    /// [`MAX_STEERED_INPUTS`] inputs wait.
    pub fn on_steer(&mut self, input: &InputId) -> bool {
        let Some(active) = self.active.as_mut() else {
            return false;
        };
        if active.inputs.contains(input)
            || active.steers.contains(input)
            || active.steers.len() >= MAX_STEERED_INPUTS
        {
            return false;
        }
        active.steers.push(input.clone());
        true
    }

    /// M4: the steered input `input` waits for its item in the active turn.
    pub fn is_steer_waiting(&self, input: &InputId) -> bool {
        self.active
            .as_ref()
            .is_some_and(|turn| turn.steers.contains(input))
    }

    /// M4: Codex refused the steer of `input` (an error result of
    /// `turn/steer`), or the driver could not write it. `true` when the input
    /// still waited for its item: the caller sends `InputsCancelled` for it.
    /// `false` when it already ended (its turn ended first) or started.
    pub fn steer_refused(&mut self, input: &InputId) -> bool {
        let Some(active) = self.active.as_mut() else {
            return false;
        };
        let before = active.steers.len();
        active.steers.retain(|waiting| waiting != input);
        active.steers.len() != before
    }

    /// A `userMessage` item (M4): when it belongs to the active turn and its
    /// `clientId` is a steered input that waits, that input starts and joins
    /// the inputs of the turn. Each other item changes nothing: an item with
    /// `clientId: null` (the input of `turn/start`, or the reason of a deny),
    /// an item of another turn (a late item of an ended turn), or a repeat.
    fn user_message(&mut self, params: &Value, item: &Value) {
        let Some(client) = item.get("clientId").and_then(Value::as_str) else {
            return;
        };
        let turn = params.get("turnId").and_then(Value::as_str);
        let Some(active) = self.active.as_mut() else {
            return;
        };
        if turn != Some(active.vendor.as_str()) {
            tracing::debug!("a userMessage item of a turn that is not active");
            return;
        }
        let Some(index) = active
            .steers
            .iter()
            .position(|input| input.as_str() == client)
        else {
            return;
        };
        let input = active.steers.remove(index);
        tracing::debug!("a steered input started in the turn");
        active.inputs.push(input);
    }

    /// Reads the result of the `turn/start` that carried `input`, and returns
    /// the turn ID that the events of that turn use.
    ///
    /// When the result names the active turn, the input joins that turn: a
    /// second `turn/start` steers the active turn (#10), and the
    /// `TurnCompleted` of that turn then lists both inputs. The result can come
    /// before or after `turn/started`.
    pub fn on_turn_start_result(
        &mut self,
        input: &InputId,
        result: &Value,
    ) -> Result<TurnId, ProtocolError> {
        let vendor = result
            .get("turn")
            .and_then(|turn| turn.get("id"))
            .and_then(Value::as_str)
            .filter(|id| !id.is_empty())
            .ok_or(ProtocolError::Shape {
                what: "the turn/start result",
                reason: "no `turn.id`",
            })?;
        if self.is_ended(vendor) || self.is_stale(vendor) {
            return Err(ProtocolError::Shape {
                what: "the turn/start result",
                reason: "the turn already ended",
            });
        }
        for turn in [self.active.as_mut(), self.expected.as_mut()]
            .into_iter()
            .flatten()
        {
            if turn.vendor == vendor {
                if !turn.inputs.contains(input) {
                    turn.inputs.push(input.clone());
                }
                return Ok(turn.id.clone());
            }
        }
        if self.expected.is_some() {
            tracing::debug!("a turn/start result replaces a turn that did not start");
        }
        let id = (self.next_turn_id)();
        self.expected = Some(Turn::new(
            vendor.to_owned(),
            id.clone(),
            vec![input.clone()],
        ));
        Ok(id)
    }

    /// The events of one notification of this thread, in order.
    pub fn on_notification(
        &mut self,
        method: &str,
        params: &Value,
    ) -> Result<Vec<DriverEvent>, ProtocolError> {
        match method {
            "turn/started" => self.turn_started(params),
            "turn/completed" => self.turn_completed(params),
            "item/agentMessage/delta" => self.text_delta(params),
            "item/reasoning/summaryTextDelta" => Ok(self.reasoning_delta(params)),
            "item/started" => self.item_started(params),
            "item/completed" => self.item_completed(params),
            "thread/tokenUsage/updated" => self.usage(params),
            "turn/plan/updated" => self.plan_updated(params),
            "error" => self.error(params),
            _ if is_known_without_event(method) => Ok(Vec::new()),
            _ => {
                tracing::debug!(method = short(method), "unknown Codex notification");
                Ok(Vec::new())
            }
        }
    }

    fn turn_started(&mut self, params: &Value) -> Result<Vec<DriverEvent>, ProtocolError> {
        const WHAT: &str = "turn/started";
        let vendor = turn_id_member(params, WHAT)?;
        if let Some((turn, _)) = self
            .stale
            .iter_mut()
            .find(|(turn, _)| turn.vendor == vendor)
        {
            // `take_interrupts` gives it now.
            turn.started = true;
            return Ok(Vec::new());
        }
        if self.is_ended(vendor) || self.compaction_turn() == Some(vendor) {
            return Ok(Vec::new());
        }
        // The turn of `thread/compact/start`: no `TurnStarted` (#11).
        if self.compaction == Compaction::Expected
            && self.active.is_none()
            && self.expected.is_none()
        {
            self.compaction = Compaction::Running {
                vendor: vendor.to_owned(),
                compacted: false,
                error: None,
            };
            return Ok(Vec::new());
        }
        if let Some(active) = &self.active {
            if active.vendor == vendor {
                return Ok(Vec::new());
            }
            // Codex runs another turn while the active turn has no end yet.
            // Keep it: it becomes the active turn when the active turn ends.
            match self.next.as_deref() {
                None => {
                    tracing::debug!("turn/started of another turn while a turn is active");
                    self.next = Some(vendor.to_owned());
                    return Ok(Vec::new());
                }
                Some(next) if next == vendor => return Ok(Vec::new()),
                Some(_) => {
                    // A third turn: the parser keeps it as a stale turn, and
                    // only `fail_active_turn` ends the other two.
                    self.make_stale(vendor, true);
                    self.blocked = true;
                    return Err(ProtocolError::Shape {
                        what: WHAT,
                        reason: "a third turn started while two turns run",
                    });
                }
            }
        }
        let turn = match self.expected.take() {
            Some(expected) if expected.vendor == vendor => expected,
            other => {
                self.expected = other;
                tracing::debug!("turn/started of a turn with no turn/start result");
                Turn::new(vendor.to_owned(), (self.next_turn_id)(), Vec::new())
            }
        };
        let turn_id = turn.id.clone();
        self.active = Some(turn);
        self.in_compaction = false;
        Ok(vec![DriverEvent::TurnStarted { turn_id }])
    }

    fn turn_completed(&mut self, params: &Value) -> Result<Vec<DriverEvent>, ProtocolError> {
        const WHAT: &str = "turn/completed";
        let vendor = match turn_id_member(params, WHAT) {
            Ok(vendor) => vendor,
            Err(error) => {
                // It can be the end of the turn of this thread.
                self.blocked |= self.has_turn();
                return Err(error);
            }
        };
        if let Some(position) = self
            .stale
            .iter()
            .position(|(turn, _)| turn.vendor == vendor)
        {
            // Codex ended a stale turn: forget it.
            self.stale.remove(position);
            self.remember_ended(vendor);
            return Ok(Vec::new());
        }
        if self.next.as_deref() == Some(vendor) {
            return self.kept_turn_completed(vendor, params);
        }
        if self.compaction_turn() == Some(vendor) {
            return Ok(self.compaction_turn_completed(vendor, params));
        }
        if self.is_ended(vendor) {
            return Ok(Vec::new());
        }
        let ours = self.is_active(vendor)
            || self
                .expected
                .as_ref()
                .is_some_and(|turn| turn.vendor == vendor);
        let turn = &params["turn"];
        let stop = match turn.get("status").and_then(Value::as_str) {
            Some("completed") => StopReason::Completed,
            Some("interrupted") => StopReason::Interrupted,
            Some("failed") => StopReason::Failed,
            other => {
                self.blocked |= ours;
                let reason = if other.is_some() {
                    "unknown `turn.status`"
                } else {
                    "no `turn.status`"
                };
                return Err(ProtocolError::shape(WHAT, reason));
            }
        };
        if !self.is_active(vendor) {
            // The end of the waiting turn, with no `turn/started`.
            self.blocked |= ours;
            return Err(ProtocolError::shape(
                WHAT,
                "the turn is not the active turn",
            ));
        }
        let Some(mut active) = self.active.take() else {
            return Err(ProtocolError::shape(WHAT, "no turn is active"));
        };
        self.remember_ended(&active.vendor);
        self.in_compaction = false;
        self.blocked = false;
        let mut events = Vec::with_capacity(3);
        // M4: a steered input whose item did not come before the end of its
        // turn may be lost: `InputsCancelled` sends it again. A duplicate is
        // possible, a loss is not (`docs/design-m4.md`, section 7.3).
        active.cancel_steers(&mut events);
        // `turn.error` repeats the last `error` notification of a failed turn
        // (#8, #10). Send it only when that notification did not come.
        if let Some(error) = turn.get("error").filter(|error| !error.is_null()) {
            let message = error
                .get("message")
                .and_then(Value::as_str)
                .map_or_else(|| "the turn failed".to_owned(), redact_bus_url);
            if active.final_error.as_deref() != Some(message.as_str()) {
                let info = error.get("codexErrorInfo");
                let (kind, message) = match self.key_refusal(info, false, &message) {
                    Some(text) => (ErrorKind::ApiKeyRefused, text),
                    None => (error_kind(info, &message, false), message),
                };
                events.push(DriverEvent::Error {
                    kind,
                    message,
                    recoverable: false,
                });
            }
        } else if stop == StopReason::Failed && active.final_error.is_none() {
            // A failed turn with no error text (live test of #76, #206): the
            // UI must still show why the turn ended.
            events.push(DriverEvent::Error {
                kind: ErrorKind::Other,
                message: FAILED_WITH_NO_TEXT.into(),
                recoverable: false,
            });
        }
        events.push(DriverEvent::TurnCompleted {
            turn_id: active.id,
            stop,
            inputs: active.inputs,
        });
        // A turn that started during the active turn is the active turn now.
        if let Some(vendor) = self.next.take() {
            let turn = match self.expected.take() {
                Some(expected) if expected.vendor == vendor => expected,
                other => {
                    self.expected = other;
                    Turn::new(vendor, (self.next_turn_id)(), Vec::new())
                }
            };
            events.push(DriverEvent::TurnStarted {
                turn_id: turn.id.clone(),
            });
            self.active = Some(turn);
        }
        Ok(events)
    }

    /// `turn/completed` of the turn that started during the active turn: it
    /// ended first. When it is the waiting turn, its `TurnId` starts and ends
    /// now, with the true status and its inputs.
    fn kept_turn_completed(
        &mut self,
        vendor: &str,
        params: &Value,
    ) -> Result<Vec<DriverEvent>, ProtocolError> {
        const WHAT: &str = "turn/completed";
        let waiting = self
            .expected
            .as_ref()
            .is_some_and(|turn| turn.vendor == vendor);
        let stop = match params["turn"].get("status").and_then(Value::as_str) {
            Some("completed") => Some(StopReason::Completed),
            Some("interrupted") => Some(StopReason::Interrupted),
            Some("failed") => Some(StopReason::Failed),
            _ => None,
        };
        let (Some(stop), true) = (stop, waiting) else {
            if waiting {
                // Only `fail_active_turn` ends the waiting turn now.
                self.blocked = true;
                return Err(ProtocolError::shape(WHAT, "no known `turn.status`"));
            }
            self.next = None;
            self.remember_ended(vendor);
            return Ok(Vec::new());
        };
        self.next = None;
        self.remember_ended(vendor);
        let Some(turn) = self.expected.take() else {
            return Ok(Vec::new());
        };
        Ok(vec![
            DriverEvent::TurnStarted {
                turn_id: turn.id.clone(),
            },
            DriverEvent::TurnCompleted {
                turn_id: turn.id,
                stop,
                inputs: turn.inputs,
            },
        ])
    }

    /// `turn/completed` of the compaction turn: no event. The end goes to
    /// [`Self::take_compaction_end`].
    fn compaction_turn_completed(&mut self, vendor: &str, params: &Value) -> Vec<DriverEvent> {
        let Compaction::Running {
            compacted, error, ..
        } = std::mem::replace(&mut self.compaction, Compaction::None)
        else {
            return Vec::new();
        };
        self.remember_ended(vendor);
        self.in_compaction = false;
        let status = params["turn"].get("status").and_then(Value::as_str);
        self.compaction_end = Some(match (compacted, status) {
            (true, Some("completed")) => Ok(()),
            _ => Err(error.unwrap_or_else(|| {
                format!(
                    "the compaction turn ended {} with no compaction",
                    short_text(status.unwrap_or("with no status"))
                )
            })),
        });
        Vec::new()
    }

    fn text_delta(&mut self, params: &Value) -> Result<Vec<DriverEvent>, ProtocolError> {
        const WHAT: &str = "item/agentMessage/delta";
        let text = params
            .get("delta")
            .and_then(Value::as_str)
            .ok_or(ProtocolError::shape(WHAT, "no `delta` text"))?;
        let turn = turn_of_item(params, WHAT)?;
        if !self.is_active(turn) {
            tracing::debug!("a text delta of a turn that is not active");
            return Ok(Vec::new());
        }
        Ok(vec![DriverEvent::TextDelta {
            text: text.to_owned(),
        }])
    }

    /// #490: a part of the thinking summary. Each delta names its item and its
    /// part (`summaryIndex`), so the parser does not need
    /// `item/reasoning/summaryPartAdded`. The recording of 0.177.4 has no such
    /// notification for the first part. The summary is an extra: an unreadable
    /// delta gives no event and does not fail the turn.
    fn reasoning_delta(&mut self, params: &Value) -> Vec<DriverEvent> {
        let field = |name: &str| params.get(name).and_then(Value::as_str);
        let (Some(text), Some(item), Some(turn)) =
            (field("delta"), field("itemId"), field("turnId"))
        else {
            tracing::debug!("a reasoning delta with no text, item or turn");
            return Vec::new();
        };
        let part = params
            .get("summaryIndex")
            .and_then(Value::as_u64)
            .unwrap_or(0);
        // The thinking about a compaction summary is not work of the agent.
        let in_compaction = self.in_compaction;
        let Some(active) = self
            .active
            .as_mut()
            .filter(|active| !in_compaction && active.vendor == turn)
        else {
            tracing::debug!("a reasoning delta of a turn that is not active");
            return Vec::new();
        };
        if text.is_empty() {
            return Vec::new();
        }
        let new_part = !active
            .reasoning
            .as_ref()
            .is_some_and(|(open, index)| open == item && *index == part);
        if new_part {
            active.reasoning = Some((item.to_owned(), part));
            active.reasoned.insert(item.to_owned());
        }
        vec![DriverEvent::ThinkingDelta {
            text: text.to_owned(),
            new_part,
        }]
    }

    /// #490: the end of a `reasoning` item. Its `summary` repeats the deltas,
    /// so it gives events only when no delta of the item came. Codex 0.177.4
    /// completes a reasoning item before the next item starts. The rule also
    /// holds for an end that comes later.
    fn reasoning_completed(&mut self, params: &Value, item: &Value) -> Vec<DriverEvent> {
        let turn = params.get("turnId").and_then(Value::as_str);
        let in_compaction = self.in_compaction;
        let Some(active) = self
            .active
            .as_mut()
            .filter(|active| !in_compaction && turn == Some(active.vendor.as_str()))
        else {
            return Vec::new();
        };
        let id = item.get("id").and_then(Value::as_str);
        if id.is_some_and(|id| active.reasoned.remove(id)) {
            return Vec::new();
        }
        item.get("summary")
            .and_then(Value::as_array)
            .into_iter()
            .flatten()
            .filter_map(Value::as_str)
            .filter(|text| !text.is_empty())
            .map(|text| DriverEvent::ThinkingDelta {
                text: text.to_owned(),
                new_part: true,
            })
            .collect()
    }

    /// #459, issue 5 (b): the whole plan of the turn (the tool
    /// `update_plan`). The shape is `TurnPlanUpdatedNotification` of the
    /// source at `rust-v0.177.4` (`app-server-protocol/src/protocol/v2/
    /// turn.rs`): `turnId`, `explanation` (a string or `null`) and `plan`, a
    /// list of `{ step, status }` with the status `pending`, `inProgress` or
    /// `completed`. Each text is redacted, then cut to
    /// [`MAX_PLAN_TEXT_BYTES`]. The first [`MAX_PLAN_STEPS`] steps stay. A
    /// plan of a turn that is not active gives no event. An unknown status
    /// fails the notification: no plan with a guessed state.
    fn plan_updated(&mut self, params: &Value) -> Result<Vec<DriverEvent>, ProtocolError> {
        const WHAT: &str = "turn/plan/updated";
        let turn = turn_of_item(params, WHAT)?;
        let plan = params
            .get("plan")
            .and_then(Value::as_array)
            .ok_or(ProtocolError::shape(WHAT, "no `plan` list"))?;
        let explanation = match params.get("explanation") {
            None | Some(Value::Null) => None,
            Some(Value::String(text)) => Some(plan_text(text)),
            Some(_) => {
                return Err(ProtocolError::shape(
                    WHAT,
                    "an `explanation` that is not text",
                ));
            }
        };
        let mut steps = Vec::with_capacity(plan.len().min(MAX_PLAN_STEPS));
        for item in plan {
            let step = item
                .get("step")
                .and_then(Value::as_str)
                .ok_or(ProtocolError::shape(WHAT, "a step with no `step` text"))?;
            let status = match item.get("status").and_then(Value::as_str) {
                Some("pending") => PlanStatus::Pending,
                Some("inProgress") => PlanStatus::InProgress,
                Some("completed") => PlanStatus::Completed,
                _ => {
                    return Err(ProtocolError::shape(
                        WHAT,
                        "a step with an unknown `status`",
                    ));
                }
            };
            if steps.len() < MAX_PLAN_STEPS {
                steps.push(PlanStep {
                    step: plan_text(step),
                    status,
                });
            }
        }
        if plan.len() > MAX_PLAN_STEPS {
            tracing::debug!(steps = plan.len(), "a plan with more steps than the limit");
        }
        if !self.is_active(turn) {
            tracing::debug!("a plan of a turn that is not active");
            return Ok(Vec::new());
        }
        Ok(vec![DriverEvent::Plan { explanation, steps }])
    }

    fn item_started(&mut self, params: &Value) -> Result<Vec<DriverEvent>, ProtocolError> {
        const WHAT: &str = "item/started";
        let item = item_member(params, WHAT)?;
        let kind = item_type(item, WHAT)?;
        // #374: the bound of the rows of this item in its turn.
        let mut bound = None;
        let (name, input) = match kind {
            "commandExecution" => {
                let command =
                    item.get("command")
                        .and_then(Value::as_str)
                        .ok_or(ProtocolError::shape(
                            WHAT,
                            "a command item has no `command`",
                        ))?;
                let mut input = Map::new();
                input.insert("command".into(), json!(command));
                if let Some(cwd) = item.get("cwd").and_then(Value::as_str) {
                    input.insert("cwd".into(), json!(cwd));
                }
                ("commandExecution".to_owned(), Value::Object(input))
            }
            "fileChange" => {
                let changes = item.get("changes").cloned().unwrap_or(Value::Null);
                if let Some(id) = item.get("id").and_then(Value::as_str) {
                    self.keep_changes(id, &changes);
                }
                ("fileChange".to_owned(), json!({ "changes": changes }))
            }
            "mcpToolCall" => {
                let server = item
                    .get("server")
                    .and_then(Value::as_str)
                    .ok_or(ProtocolError::shape(WHAT, "an MCP item has no `server`"))?;
                let tool = item
                    .get("tool")
                    .and_then(Value::as_str)
                    .ok_or(ProtocolError::shape(WHAT, "an MCP item has no `tool`"))?;
                let input = item.get("arguments").cloned().unwrap_or(Value::Null);
                (format!("mcp__{server}__{tool}"), input)
            }
            "userMessage" => {
                self.user_message(params, item);
                return Ok(Vec::new());
            }
            "contextCompaction" => {
                // Only a compaction in the active turn holds back `Usage`.
                let turn = params.get("turnId").and_then(Value::as_str);
                if (self.active.is_some() && turn.is_none_or(|turn| self.is_active(turn)))
                    || (self.compaction_turn().is_some() && turn == self.compaction_turn())
                {
                    self.in_compaction = true;
                }
                return Ok(Vec::new());
            }
            other if is_item_without_event(other) => return Ok(Vec::new()),
            other => match other_item_call(other, item) {
                Some(input) => {
                    bound = Some(RowBound::Other);
                    (other.to_owned(), input)
                }
                None => {
                    // #374: a later Codex version must not hide a tool use.
                    // The row has the kind and no content.
                    bound = Some(RowBound::Unknown);
                    (unknown_item_name(other), json!({}))
                }
            },
        };
        let Some(id) = self.item_id_or_anonymous(kind, item, WHAT, true)? else {
            return Ok(Vec::new());
        };
        let turn = turn_of_item(params, WHAT)?;
        if !self.is_active(turn) {
            tracing::debug!(
                item_type = short(kind),
                "a tool item of a turn that is not active"
            );
            return Ok(Vec::new());
        }
        if self.open_tools.contains_key(&id) {
            return Ok(Vec::new());
        }
        if let (Some(bound), Some(active)) = (bound, self.active.as_mut()) {
            let (count, max) = match bound {
                RowBound::Other => (&mut active.other_items, MAX_OTHER_ITEMS_PER_TURN),
                RowBound::Unknown => (&mut active.unknown_items, MAX_UNKNOWN_ITEMS_PER_TURN),
            };
            if *count >= max {
                tracing::debug!(
                    item_type = short(kind),
                    "too many items of this kind group in the turn; no row"
                );
                return Ok(Vec::new());
            }
            *count += 1;
            if bound == RowBound::Unknown {
                tracing::debug!(item_type = short(kind), "unknown Codex item type");
            }
        }
        self.remember_tool(&id);
        // Issue #361: no member token in the transcript. The kept changes of
        // a file change (for its approval request) stay as they are.
        let mut input = input;
        redact_json_texts(&mut input, &redact_bus_url);
        Ok(vec![DriverEvent::ToolCall { id, name, input }])
    }

    /// The ID of an item. #374 review (P3-5): Codex gives a hosted web search
    /// with no ID of its own the ID `""` (`core/src/event_mapping.rs`). Such a
    /// `webSearch` gets an ID of the parser at `item/started` (`start`), and
    /// its `item/completed` takes that ID back. `None`: an ID-less completed
    /// search with no started one. Each other empty ID is an error.
    fn item_id_or_anonymous(
        &mut self,
        kind: &str,
        item: &Value,
        what: &'static str,
        start: bool,
    ) -> Result<Option<String>, ProtocolError> {
        if kind == "webSearch" && item.get("id").and_then(Value::as_str) == Some("") {
            if start {
                let id = format!("{ANONYMOUS_SEARCH_ID}-{}", self.tool_seq + 1);
                self.anonymous_search = Some(id.clone());
                return Ok(Some(id));
            }
            return Ok(self.anonymous_search.take());
        }
        item_id(item, what).map(|id| Some(id.to_owned()))
    }

    fn item_completed(&mut self, params: &Value) -> Result<Vec<DriverEvent>, ProtocolError> {
        const WHAT: &str = "item/completed";
        let item = item_member(params, WHAT)?;
        let kind = item_type(item, WHAT)?;
        let (ok, summary) = match kind {
            "commandExecution" => command_result(item),
            "fileChange" => file_change_result(item),
            "mcpToolCall" => mcp_result(item),
            "userMessage" => {
                self.user_message(params, item);
                return Ok(Vec::new());
            }
            "contextCompaction" => {
                self.in_compaction = false;
                let turn = params.get("turnId").and_then(Value::as_str);
                let cause = match &mut self.compaction {
                    Compaction::Running {
                        vendor, compacted, ..
                    } if turn.is_none_or(|turn| turn == vendor) => {
                        *compacted = true;
                        CompactionCause::Requested
                    }
                    _ => CompactionCause::Provider,
                };
                return Ok(vec![DriverEvent::Compacted {
                    cause,
                    before_tokens: self.last_context_tokens,
                }]);
            }
            "reasoning" => return Ok(self.reasoning_completed(params, item)),
            other if is_item_without_event(other) => return Ok(Vec::new()),
            // #374: the other kinds and the unknown kinds. Only an item with
            // an open `ToolCall` gives a result (below).
            other => other_item_result(other, item),
        };
        let Some(id) = self.item_id_or_anonymous(kind, item, WHAT, false)? else {
            tracing::debug!("a web search result with no ID and no tool call");
            return Ok(Vec::new());
        };
        if kind == "fileChange" {
            self.changes.retain(|(kept, _)| *kept != id);
        }
        // A result can arrive after `turn/completed` (#10). It needs only the
        // `ToolCall` of the same item.
        if self.open_tools.remove(&id).is_none() {
            tracing::debug!(item_type = short(kind), "a tool result with no tool call");
            return Ok(Vec::new());
        }
        Ok(vec![DriverEvent::ToolResult {
            id,
            ok,
            summary: cut_tool_result(redact_bus_url(&summary), 0),
        }])
    }

    fn usage(&mut self, params: &Value) -> Result<Vec<DriverEvent>, ProtocolError> {
        const WHAT: &str = "thread/tokenUsage/updated";
        let usage = params
            .get("tokenUsage")
            .filter(|usage| usage.is_object())
            .ok_or(ProtocolError::shape(WHAT, "no `tokenUsage` object"))?;
        let last = usage
            .get("last")
            .filter(|last| last.is_object())
            .ok_or(ProtocolError::shape(WHAT, "no `tokenUsage.last` object"))?;
        let count = |key: &str| last.get(key).and_then(Value::as_u64);
        let (Some(context_tokens), Some(input), Some(output)) = (
            count("totalTokens"),
            count("inputTokens"),
            count("outputTokens"),
        ) else {
            return Err(ProtocolError::shape(WHAT, "a token count is missing"));
        };
        let context_window = match usage.get("modelContextWindow") {
            None | Some(Value::Null) => None,
            Some(window) => Some(window.as_u64().ok_or(ProtocolError::shape(
                WHAT,
                "`modelContextWindow` is not a count",
            ))?),
        };
        // The count in a compaction is an estimate with no base instructions
        // (#11). The next model request gives the true size. Each count of
        // the compaction turn of the driver is such an estimate.
        let turn = params.get("turnId").and_then(Value::as_str);
        if self.in_compaction || (turn.is_some() && turn == self.compaction_turn()) {
            return Ok(Vec::new());
        }
        self.last_context_tokens = Some(context_tokens);
        Ok(vec![DriverEvent::Usage {
            context_tokens,
            context_window,
            input,
            output,
        }])
    }

    fn error(&mut self, params: &Value) -> Result<Vec<DriverEvent>, ProtocolError> {
        const WHAT: &str = "error";
        let error = params
            .get("error")
            .filter(|error| error.is_object())
            .ok_or(ProtocolError::shape(WHAT, "no `error` object"))?;
        let message = error
            .get("message")
            .and_then(Value::as_str)
            .ok_or(ProtocolError::shape(WHAT, "no `error.message`"))?;
        let recoverable = params
            .get("willRetry")
            .and_then(Value::as_bool)
            .ok_or(ProtocolError::shape(WHAT, "no `willRetry`"))?;
        let message = redact_bus_url(message);
        let info = error.get("codexErrorInfo");
        // The text that the event shows; `message` (the text of the vendor)
        // stays the mark of `final_error`, which `turn/completed` compares.
        let (kind, shown) = match self.key_refusal(info, recoverable, &message) {
            Some(text) => (ErrorKind::ApiKeyRefused, text),
            None => (error_kind(info, &message, recoverable), message.clone()),
        };
        let turn = params.get("turnId").and_then(Value::as_str);
        if !kind.is_credential()
            && let Compaction::Running { vendor, error, .. } = &mut self.compaction
            && turn.is_none_or(|turn| turn == vendor)
        {
            // An error of the compaction turn: the compaction fails with it.
            // It is not an error of a delivery turn.
            if !recoverable {
                *error = Some(message);
            }
            return Ok(Vec::new());
        }
        if !kind.is_credential()
            && turn.is_some_and(|turn| self.is_ended(turn) || self.is_stale(turn))
        {
            // An error of a turn that ended: it does not go to the next turn.
            // A `RateLimited` error marks the open turn in the supervisor
            // (`docs/design-m2.md`, section 6.2), so it must not go there
            // either. Only `LoginNeeded` belongs to the session.
            tracing::debug!("an error of a turn that ended");
            return Ok(Vec::new());
        }
        if !recoverable {
            let turn = params.get("turnId").and_then(Value::as_str);
            if let Some(active) = self.active.as_mut()
                && turn.is_none_or(|turn| turn == active.vendor)
            {
                active.final_error = Some(message.clone());
            }
        }
        Ok(vec![DriverEvent::Error {
            kind,
            message: shown,
            recoverable,
        }])
    }

    fn is_active(&self, vendor_turn: &str) -> bool {
        self.active
            .as_ref()
            .is_some_and(|turn| turn.vendor == vendor_turn)
    }

    fn is_ended(&self, vendor_turn: &str) -> bool {
        self.ended.iter().any(|ended| ended == vendor_turn)
    }

    fn is_stale(&self, vendor_turn: &str) -> bool {
        self.stale
            .iter()
            .any(|(turn, _)| turn.vendor == vendor_turn)
    }

    /// Keeps a Codex turn that the parser ended by force. A turn that is
    /// already stale keeps its flags; `started` only goes from `false` to
    /// `true`.
    fn make_stale(&mut self, vendor: &str, started: bool) {
        if let Some((turn, _)) = self
            .stale
            .iter_mut()
            .find(|(turn, _)| turn.vendor == vendor)
        {
            turn.started |= started;
            return;
        }
        if self.stale.len() >= MAX_STALE_TURNS {
            let (oldest, _) = self.stale.remove(0);
            self.remember_ended(&oldest.vendor);
        }
        self.stale.push((
            StaleTurn {
                vendor: vendor.to_owned(),
                started,
            },
            false,
        ));
    }

    fn remember_ended(&mut self, vendor_turn: &str) {
        if self.ended.len() >= MAX_ENDED_TURNS {
            self.ended.pop_front();
        }
        self.ended.push_back(vendor_turn.to_owned());
    }

    /// Keeps the `changes` of a started file change item for its request.
    fn keep_changes(&mut self, id: &str, changes: &Value) {
        if self.changes.iter().any(|(kept, _)| kept == id) {
            return;
        }
        if self.changes.len() >= MAX_KEPT_CHANGES {
            self.changes.pop_front();
        }
        let kept = (crate::drivers::codex::server::value_memory(changes) <= MAX_KEPT_CHANGE_BYTES)
            .then(|| changes.clone());
        self.changes.push_back((id.to_owned(), kept));
    }

    fn remember_tool(&mut self, id: &str) {
        if self.open_tools.len() >= MAX_OPEN_TOOLS {
            let oldest = self
                .open_tools
                .iter()
                .min_by_key(|(_, seq)| **seq)
                .map(|(id, _)| id.clone());
            if let Some(oldest) = oldest {
                self.open_tools.remove(&oldest);
            }
        }
        self.tool_seq += 1;
        self.open_tools.insert(id.to_owned(), self.tool_seq);
    }
}

/// The text of a turn error after Codex used up its retries on HTTP status
/// 429 (live test of #76, #206). Compared with no regard to case.
pub const RETRY_LIMIT_429: &str = "exceeded retry limit, last status: 429";

/// The kind of an error with the final flag `!recoverable`. An error in a
/// retry (`willRetry: true`) is always `Other`: Codex can still refresh the
/// login or wait out the limit, and the last error of the turn tells.
///
/// - `LoginNeeded`: HTTP status 401 in `codexErrorInfo`, or the variant
///   `unauthorized` (#8, #32).
/// - `RateLimited` (#211, #217; `docs/design-m2.md`, section 6.5): the
///   variant `usageLimitExceeded` or `rateLimitExceeded`, HTTP status 429 in
///   `codexErrorInfo`, or the text [`RETRY_LIMIT_429`] in `message`. Its
///   `resets_at` is `None` here: the server fills it from the last
///   `account/rateLimits/updated` ([`rate_limit_reset`], [`with_reset`]).
fn error_kind(info: Option<&Value>, message: &str, recoverable: bool) -> ErrorKind {
    if recoverable {
        return ErrorKind::Other;
    }
    if info.is_some_and(|info| has_status(info, 401) || is_variant(info, "unauthorized")) {
        ErrorKind::LoginNeeded
    } else if info.is_some_and(|info| {
        has_status(info, 429)
            || is_variant(info, "usageLimitExceeded")
            || is_variant(info, "rateLimitExceeded")
    }) || message.to_ascii_lowercase().contains(RETRY_LIMIT_429)
    {
        ErrorKind::RateLimited { resets_at: None }
    } else {
        ErrorKind::Other
    }
}

/// M4 (#371): the text of an API key that the server accepted, on an account
/// with no credit or quota ([`ThreadParser::key_refusal`]). `vendor` is the
/// text of the CLI ("Quota exceeded. Check your plan and billing details.").
/// The CLI does not show the HTTP status, so the text does not say whether a
/// wait helps (review of PR #349, P3-1): a quota that a wait ends is not
/// excluded (`docs/drivers.md`, "L5", "Not tested").
fn no_credit_text(vendor: &str) -> String {
    format!(
        "The OpenAI API accepted your API key, but its account has no credit or quota left \
         ({}). Add credit to that account or raise its quota, or log in with your ChatGPT \
         subscription (`codex login`), then click Retry. To stop using the key, turn off 'Use \
         my API key' in Settings, Providers.",
        vendor.trim().trim_end_matches('.')
    )
}

/// M4 (#371): the text of an API key that the server refused (HTTP 401).
const KEY_REFUSED_TEXT: &str = "The OpenAI API refused your API key (HTTP 401): the key is not \
    valid, or it was revoked. Store a valid key with `codex login --with-api-key`, or log in with \
    your ChatGPT subscription (`codex login`), then click Retry. To stop using the key, turn off \
    'Use my API key' in Settings, Providers.";

/// `{"httpConnectionFailed": {"httpStatusCode": 401}}` and the other variants
/// with an `httpStatusCode` member.
fn has_status(info: &Value, code: u64) -> bool {
    let status = |value: &Value| value.get("httpStatusCode").and_then(Value::as_u64) == Some(code);
    status(info)
        || info
            .as_object()
            .is_some_and(|variants| variants.values().any(status))
}

/// A variant of `codexErrorInfo` with no data, as a string or as the key of
/// an object. `unauthorized`, `usageLimitExceeded` and `rateLimitExceeded`
/// are in the schema of 0.158.0 (#8, #32). No recording has them: an expired
/// login and a limit are not tested (`docs/drivers.md`).
fn is_variant(info: &Value, name: &str) -> bool {
    info.as_str() == Some(name)
        || info
            .as_object()
            .is_some_and(|variants| variants.contains_key(name))
}

/// The reset time of the limit that the account reached, from the params of
/// `account/rateLimits/updated` (#211, #217). The value is the latest
/// `resetsAt` (unix seconds) of the windows in `rateLimits` (`primary`,
/// `secondary`) whose `usedPercent` is 100 or more, in unix milliseconds.
/// `None` when no window reached its limit: a 429 can come from a short
/// limit that the windows do not show, and the reset of a 7-day window that
/// is not full would hold the member for days.
///
/// Not tested at a limit: the recordings show only windows below the limit
/// (`docs/drivers.md`, "Codex: expired login and rate limits"). The params
/// also hold `planType`: no log line and no event holds a value of them.
pub fn rate_limit_reset(params: &Value) -> Option<UnixMillis> {
    let limits = params.get("rateLimits")?;
    ["primary", "secondary"]
        .into_iter()
        .filter_map(|name| limits.get(name))
        .filter(|window| {
            window
                .get("usedPercent")
                .and_then(Value::as_f64)
                .is_some_and(|used| used >= 100.0)
        })
        .filter_map(|window| window.get("resetsAt").and_then(Value::as_i64))
        .max()
        .and_then(|seconds| seconds.checked_mul(1000))
}

/// `event` with `resets_at` set to `reset` when it is a `RateLimited` error
/// with no reset time. Each other event is not changed.
pub fn with_reset(event: DriverEvent, reset: Option<UnixMillis>) -> DriverEvent {
    match event {
        DriverEvent::Error {
            message,
            kind: ErrorKind::RateLimited { resets_at: None },
            recoverable,
        } => DriverEvent::Error {
            message,
            kind: ErrorKind::RateLimited { resets_at: reset },
            recoverable,
        },
        other => other,
    }
}

/// `ok` and `summary` of a `commandExecution` item. `ok`: status `completed`
/// and exit code 0. A command that the sandbox blocked has no item (#12).
fn command_result(item: &Value) -> (bool, String) {
    let status = item.get("status").and_then(Value::as_str).unwrap_or("");
    let exit_code = item.get("exitCode").and_then(Value::as_i64);
    let ok = status == "completed" && exit_code == Some(0);
    let output = item
        .get("aggregatedOutput")
        .and_then(Value::as_str)
        .unwrap_or("");
    let summary = if !output.is_empty() {
        output.to_owned()
    } else if let Some(code) = exit_code {
        format!("exit code {code}")
    } else {
        status_text(status)
    };
    (ok, summary)
}

/// `ok` and `summary` of a `fileChange` item: the changed paths.
fn file_change_result(item: &Value) -> (bool, String) {
    let status = item.get("status").and_then(Value::as_str).unwrap_or("");
    let paths: Vec<&str> = item
        .get("changes")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .filter_map(|change| change.get("path").and_then(Value::as_str))
        .collect();
    let summary = if paths.is_empty() {
        status_text(status)
    } else {
        paths.join("\n")
    };
    (status == "completed", summary)
}

/// `ok` and `summary` of an `mcpToolCall` item (#9): `ok` is status
/// `completed` with no `error` and no `result.isError`. The summary is the
/// error message, or the text blocks of the result.
fn mcp_result(item: &Value) -> (bool, String) {
    let status = item.get("status").and_then(Value::as_str).unwrap_or("");
    let error = item.get("error").filter(|error| !error.is_null());
    let is_error = item
        .get("result")
        .and_then(|result| result.get("isError"))
        .and_then(Value::as_bool)
        .unwrap_or(false);
    let ok = status == "completed" && error.is_none() && !is_error;
    let summary = match error {
        Some(error) => error
            .get("message")
            .and_then(Value::as_str)
            .map_or_else(|| status_text(status), str::to_owned),
        None => item
            .get("result")
            .and_then(|result| result.get("content"))
            .and_then(Value::as_array)
            .into_iter()
            .flatten()
            .filter_map(|block| block.get("text").and_then(Value::as_str))
            .collect::<Vec<_>>()
            .join("\n"),
    };
    (ok, summary)
}

/// #374: the input of the `ToolCall` of an item of [`OTHER_ITEM_KINDS`], or
/// `None` for a kind that the parser does not know. The input is small and
/// holds no content: no prompt, no output, no result and no message of an
/// agent (`docs/drivers.md`, "Codex item kinds").
fn other_item_call(kind: &str, item: &Value) -> Option<Value> {
    let text = |key: &str| {
        item.get(key)
            .and_then(Value::as_str)
            .filter(|text| !text.is_empty())
            .map(|text| json!(small_text(text)))
    };
    let number = |key: &str| item.get(key).filter(|value| value.is_u64()).cloned();
    let fields: Vec<(&str, Option<Value>)> = match kind {
        "webSearch" => vec![("query", text("query"))],
        "imageView" => vec![("path", text("path"))],
        "collabAgentToolCall" => vec![("tool", text("tool")), ("receivers", receivers(item))],
        "subAgentActivity" => vec![
            ("kind", text("kind")),
            ("agentPath", text("agentPath")),
            ("agentThreadId", text("agentThreadId")),
        ],
        "dynamicToolCall" => vec![("namespace", text("namespace")), ("tool", text("tool"))],
        "functionCallOutput" => vec![("namespace", text("namespace")), ("name", text("name"))],
        "sleep" => vec![("durationMs", number("durationMs"))],
        "hookPrompt" => vec![(
            "fragments",
            item.get("fragments")
                .and_then(Value::as_array)
                .map(|fragments| json!(fragments.len())),
        )],
        "imageGeneration" | "plan" | "enteredReviewMode" | "exitedReviewMode" => Vec::new(),
        _ => return None,
    };
    let input: Map<String, Value> = fields
        .into_iter()
        .filter_map(|(key, value)| value.map(|value| (key.to_owned(), value)))
        .collect();
    Some(Value::Object(input))
}

/// The receiver threads of a `collabAgentToolCall`: at most
/// [`MAX_RECEIVERS`], each cut.
fn receivers(item: &Value) -> Option<Value> {
    let ids: Vec<Value> = item
        .get("receiverThreadIds")
        .and_then(Value::as_array)?
        .iter()
        .filter_map(Value::as_str)
        .take(MAX_RECEIVERS)
        .map(|id| json!(small_text(id)))
        .collect();
    (!ids.is_empty()).then_some(Value::Array(ids))
}

/// #374: `ok` and `summary` of an item of [`OTHER_ITEM_KINDS`] or of an
/// unknown kind. The summary holds no content, as [`other_item_call`].
fn other_item_result(kind: &str, item: &Value) -> (bool, String) {
    let status = item.get("status").and_then(Value::as_str);
    match kind {
        // The started item of a hosted search has no query yet (Codex makes
        // it at `output_item.added`): the completed item tells what it did.
        "webSearch" => (true, web_search_text(item)),
        "collabAgentToolCall" => {
            let mut summary = status_text(status.unwrap_or(""));
            if let Some(Value::Array(ids)) = receivers(item) {
                let ids: Vec<&str> = ids.iter().filter_map(Value::as_str).collect();
                summary = format!("{summary}\nreceivers: {}", ids.join(", "));
            }
            (status == Some("completed"), summary)
        }
        "dynamicToolCall" => {
            let success = item.get("success").and_then(Value::as_bool);
            (
                status == Some("completed") && success != Some(false),
                status_text(status.unwrap_or("")),
            )
        }
        "subAgentActivity" => (
            true,
            item.get("kind")
                .and_then(Value::as_str)
                .map_or_else(|| "completed".to_owned(), short_text),
        ),
        // A kind with no status (an image view, a sleep, a plan) completed.
        _ => match status {
            None => (true, "completed".to_owned()),
            Some(status) => (status == "completed", status_text(status)),
        },
    }
}

/// What a `webSearch` item did, from its `action` (`search`, `openPage`,
/// `findInPage`), else its `query`.
fn web_search_text(item: &Value) -> String {
    let action = item.get("action");
    let field = |key: &str| {
        action
            .and_then(|action| action.get(key))
            .and_then(Value::as_str)
            .filter(|text| !text.is_empty())
    };
    let text = match action
        .and_then(|action| action.get("type"))
        .and_then(Value::as_str)
    {
        Some("openPage") => field("url").map(|url| format!("open page: {url}")),
        Some("findInPage") => match (field("pattern"), field("url")) {
            (Some(pattern), Some(url)) => Some(format!("find in page: {pattern} in {url}")),
            (Some(pattern), None) => Some(format!("find in page: {pattern}")),
            (None, url) => url.map(|url| format!("find in page: {url}")),
        },
        Some("search") => field("query")
            .map(|query| format!("search: {query}"))
            .or_else(|| {
                let queries: Vec<&str> = action
                    .and_then(|action| action.get("queries"))
                    .and_then(Value::as_array)
                    .into_iter()
                    .flatten()
                    .filter_map(Value::as_str)
                    .collect();
                (!queries.is_empty()).then(|| format!("search: {}", queries.join(" | ")))
            }),
        _ => None,
    };
    let text = text.or_else(|| {
        item.get("query")
            .and_then(Value::as_str)
            .filter(|query| !query.is_empty())
            .map(|query| format!("search: {query}"))
    });
    text.map_or_else(|| "completed".to_owned(), |text| small_text(&text))
}

/// #374 review (P1-1): a text of the input or of the result of an item of
/// [`OTHER_ITEM_KINDS`]: the bus URL redacted first, then cut to
/// [`OTHER_TEXT_MAX_BYTES`], so that a cut never leaves a part of a token.
fn small_text(text: &str) -> String {
    cut(&redact_bus_url(text), OTHER_TEXT_MAX_BYTES)
}

/// A short text from the CLI for an event (a status, a kind): the bus URL
/// redacted first, then at most 64 bytes ([`short`]).
fn short_text(text: &str) -> String {
    short(&redact_bus_url(text)).to_owned()
}

/// #374: the name of the row of an unknown item kind. Each control
/// character of the kind becomes `?`, after the redaction and before the
/// cut.
fn unknown_item_name(kind: &str) -> String {
    let kind = redact_bus_url(kind).replace(char::is_control, "?");
    format!("{UNKNOWN_ITEM_NAME} {}", short(&kind))
}

/// #459, issue 5 (b): a text of a plan, redacted first, then cut to
/// [`MAX_PLAN_TEXT_BYTES`], so that a cut never leaves a part of a token.
fn plan_text(text: &str) -> String {
    cut(&redact_bus_url(text), MAX_PLAN_TEXT_BYTES)
}

/// Cuts `text` to at most `max` bytes at a character boundary, with `…` after
/// a cut text.
fn cut(text: &str, max: usize) -> String {
    if text.len() <= max {
        return text.to_owned();
    }
    let mut end = max;
    while !text.is_char_boundary(end) {
        end -= 1;
    }
    format!("{}…", &text[..end])
}

fn status_text(status: &str) -> String {
    if status.is_empty() {
        "no status".to_owned()
    } else {
        short_text(status)
    }
}

/// At most 64 bytes of a name from the CLI, for a log line.
fn short(text: &str) -> &str {
    let mut end = text.len().min(64);
    while !text.is_char_boundary(end) {
        end -= 1;
    }
    &text[..end]
}

fn turn_id_member<'a>(params: &'a Value, what: &'static str) -> Result<&'a str, ProtocolError> {
    params
        .get("turn")
        .and_then(|turn| turn.get("id"))
        .and_then(Value::as_str)
        .filter(|id| !id.is_empty())
        .ok_or(ProtocolError::shape(what, "no `turn.id`"))
}

fn turn_of_item<'a>(params: &'a Value, what: &'static str) -> Result<&'a str, ProtocolError> {
    params
        .get("turnId")
        .and_then(Value::as_str)
        .ok_or(ProtocolError::shape(what, "no `turnId`"))
}

fn item_member<'a>(params: &'a Value, what: &'static str) -> Result<&'a Value, ProtocolError> {
    params
        .get("item")
        .filter(|item| item.is_object())
        .ok_or(ProtocolError::shape(what, "no `item` object"))
}

fn item_type<'a>(item: &'a Value, what: &'static str) -> Result<&'a str, ProtocolError> {
    item.get("type")
        .and_then(Value::as_str)
        .ok_or(ProtocolError::shape(what, "no `item.type`"))
}

fn item_id<'a>(item: &'a Value, what: &'static str) -> Result<&'a str, ProtocolError> {
    item.get("id")
        .and_then(Value::as_str)
        .filter(|id| !id.is_empty())
        .ok_or(ProtocolError::shape(what, "no `item.id`"))
}

/// The notifications that give no event (`docs/drivers.md`, "Observed events
/// to `DriverEvent`", row "No event", and the other notifications of the
/// recordings).
fn is_known_without_event(method: &str) -> bool {
    matches!(
        method,
        "thread/started"
            | "thread/status/changed"
            | "thread/goal/cleared"
            | "thread/compacted"
            | "thread/settings/updated"
            | "mcpServer/startupStatus/updated"
            | "warning"
            | "configWarning"
            | "deprecationNotice"
            | "serverRequest/resolved"
            | "remoteControl/status/changed"
            | "model/rerouted"
            | "turn/diff/updated"
            | "item/commandExecution/outputDelta"
            | "item/mcpToolCall/progress"
    ) || method.starts_with("account/")
        || method.starts_with("item/reasoning/")
}

/// The item types that give no event of their own: the user message, the text
/// of the agent (its deltas give `TextDelta`) and the reasoning (its deltas
/// give `ThinkingDelta`, #490). Each other type gives a `ToolCall` (#374).
fn is_item_without_event(kind: &str) -> bool {
    matches!(kind, "userMessage" | "agentMessage" | "reasoning")
}

/// Fixture access and replay for the tests of this module and of
/// `protocol.rs`.
#[cfg(test)]
pub(crate) mod test_support {
    use std::collections::HashMap;
    use std::fs;
    use std::path::{Path, PathBuf};

    use serde_json::Value;

    use super::ThreadParser;
    use crate::drivers::DriverEvent;
    use crate::drivers::codex::protocol::{
        Incoming, ProtocolError, opened_thread, parse_line, thread_id_of,
    };
    use crate::model::{InputId, SessionId, TurnId};

    /// The version of the exact expectations in the tests. A new version gets
    /// its own expectations.
    pub const VERSION: &str = "0.158.0";

    pub fn fixtures_root() -> PathBuf {
        Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("tests")
            .join("fixtures")
    }

    /// The fixture directory of `version` below `root`. An error when the
    /// directory does not exist or is empty.
    pub fn version_dir_in(root: &Path, version: &str) -> Result<PathBuf, String> {
        let dir = root.join(format!("codex-{version}"));
        let entries = fs::read_dir(&dir).map_err(|error| format!("{}: {error}", dir.display()))?;
        if entries.count() == 0 {
            return Err(format!("{} is empty", dir.display()));
        }
        Ok(dir)
    }

    /// The directory of one recorded run of [`VERSION`].
    pub fn run_dir(name: &str) -> PathBuf {
        version_dir_in(&fixtures_root(), VERSION)
            .unwrap()
            .join(name)
    }

    pub fn stdout_lines(dir: &Path) -> Vec<String> {
        fs::read_to_string(dir.join("stdout.jsonl"))
            .unwrap()
            .lines()
            .map(str::to_owned)
            .collect()
    }

    /// The JSON-RPC messages that the spike wrote to stdin.
    pub fn stdin_messages(dir: &Path) -> Vec<Value> {
        fs::read_to_string(dir.join("stdin.txt"))
            .unwrap()
            .lines()
            .map(|line| serde_json::from_str(line).unwrap())
            .collect()
    }

    /// The `params` of the first recorded request with `method`.
    pub fn recorded_params(name: &str, method: &str) -> Value {
        stdin_messages(&run_dir(name))
            .into_iter()
            .find(|message| message["method"] == method && message.get("id").is_some())
            .unwrap_or_else(|| panic!("{name} has no {method} request"))["params"]
            .clone()
    }

    /// The `result` of the response to the first recorded request with
    /// `method`.
    pub fn recorded_result(name: &str, method: &str) -> Value {
        let dir = run_dir(name);
        let id = stdin_messages(&dir)
            .into_iter()
            .find(|message| message["method"] == method && message.get("id").is_some())
            .unwrap_or_else(|| panic!("{name} has no {method} request"))["id"]
            .as_u64()
            .unwrap();
        stdout_lines(&dir)
            .iter()
            .find_map(|line| match parse_line(line) {
                Ok(Incoming::Response {
                    id: response,
                    result: Ok(result),
                }) if response == id => Some(result),
                _ => None,
            })
            .unwrap_or_else(|| panic!("{name} has no result for {method}"))
    }

    /// What a replay of one run gives.
    #[derive(Debug, Default)]
    pub struct Replay {
        pub events: Vec<DriverEvent>,
        /// Each error of the parser, with its line number.
        pub errors: Vec<(usize, ProtocolError)>,
        /// The method of each request from the server.
        pub server_requests: Vec<String>,
        /// The input and the turn ID of each `turn/start` result.
        pub turn_starts: Vec<(InputId, TurnId)>,
        /// The `delta` texts of the thread, in order.
        pub deltas: Vec<String>,
        /// The text of each completed `agentMessage` item, in order.
        pub replies: Vec<String>,
        /// The end of each compaction of `thread/compact/start` (M3).
        pub compaction_ends: Vec<super::CompactionEnd>,
    }

    /// Replays the stdout of one run through `parse_line` and one
    /// `ThreadParser`, as `server.rs` does: each response to a `turn/start`
    /// of the stdin goes to `on_turn_start_result` (the input ID is
    /// `input-<request ID>`), and each notification of the thread goes to
    /// `on_notification`. The turn IDs are `turn-1`, `turn-2`, and so on.
    pub fn replay(dir: &Path) -> Replay {
        let methods: HashMap<u64, String> = stdin_messages(dir)
            .into_iter()
            .filter_map(|message| {
                Some((
                    message.get("id")?.as_u64()?,
                    message.get("method")?.as_str()?.to_owned(),
                ))
            })
            .collect();
        let mut count = 0;
        let mut parser = ThreadParser::with_turn_ids(Box::new(move || {
            count += 1;
            TurnId::from(format!("turn-{count}"))
        }));
        let mut thread: Option<SessionId> = None;
        let mut replay = Replay::default();
        for (number, line) in stdout_lines(dir).iter().enumerate() {
            let incoming = parse_line(line)
                .unwrap_or_else(|error| panic!("line {number} does not parse: {error}"));
            match incoming {
                Incoming::Response {
                    id,
                    result: Ok(result),
                } => match methods.get(&id).map(String::as_str) {
                    Some("thread/start" | "thread/resume") => {
                        thread = Some(opened_thread(&result).unwrap().id);
                    }
                    // M3: the driver marks the compaction before it sends
                    // the request; the result comes before the turn.
                    Some("thread/compact/start") => parser.expect_compaction(),
                    Some("turn/start") => {
                        let input = InputId::from(format!("input-{id}"));
                        match parser.on_turn_start_result(&input, &result) {
                            Ok(turn) => replay.turn_starts.push((input, turn)),
                            Err(error) => replay.errors.push((number, error)),
                        }
                    }
                    _ => {}
                },
                Incoming::Response { .. } => {}
                Incoming::Notification { method, params } => {
                    let of_thread = thread_id_of(&params);
                    if of_thread.is_some() && of_thread != thread {
                        continue;
                    }
                    if method == "item/agentMessage/delta" {
                        replay
                            .deltas
                            .push(params["delta"].as_str().unwrap().to_owned());
                    }
                    if method == "item/completed" && params["item"]["type"] == "agentMessage" {
                        replay
                            .replies
                            .push(params["item"]["text"].as_str().unwrap().to_owned());
                    }
                    match parser.on_notification(&method, &params) {
                        Ok(events) => replay.events.extend(events),
                        Err(error) => replay.errors.push((number, error)),
                    }
                    replay.compaction_ends.extend(parser.take_compaction_end());
                }
                Incoming::ServerRequest { method, .. } => replay.server_requests.push(method),
            }
        }
        replay
    }

    /// One short line for each event. Consecutive text deltas become one
    /// `text` line.
    pub fn summary(events: &[DriverEvent]) -> Vec<String> {
        let mut lines: Vec<String> = Vec::new();
        let mut text: Option<String> = None;
        for event in events {
            if let DriverEvent::TextDelta { text: delta } = event {
                text.get_or_insert_with(String::new).push_str(delta);
                continue;
            }
            if let Some(joined) = text.take() {
                lines.push(format!("text {joined:?}"));
            }
            lines.push(match event {
                DriverEvent::TurnStarted { turn_id } => format!("started {turn_id}"),
                DriverEvent::ToolCall { id, name, .. } => format!("call {id} {name}"),
                DriverEvent::ToolResult { id, ok, .. } => format!("result {id} ok={ok}"),
                DriverEvent::Usage {
                    context_tokens,
                    context_window,
                    input,
                    output,
                } => format!("usage {context_tokens} {context_window:?} in={input} out={output}"),
                DriverEvent::TurnCompleted {
                    turn_id,
                    stop,
                    inputs,
                } => {
                    let inputs: Vec<&str> = inputs.iter().map(InputId::as_str).collect();
                    format!("completed {turn_id} {stop:?} {inputs:?}")
                }
                DriverEvent::Compacted {
                    cause,
                    before_tokens,
                } => format!("compacted {cause:?} before={before_tokens:?}"),
                DriverEvent::Error {
                    kind, recoverable, ..
                } => format!("error {kind:?} recoverable={recoverable}"),
                other => format!("{other:?}"),
            });
        }
        if let Some(joined) = text.take() {
            lines.push(format!("text {joined:?}"));
        }
        lines
    }
}

#[cfg(test)]
mod tests {
    use std::collections::{HashMap, HashSet};
    use std::fs;
    use std::sync::LazyLock;

    use proptest::prelude::*;
    use serde_json::{Value, json};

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

    use super::test_support::{
        Replay, fixtures_root, recorded_result, replay, run_dir, stdout_lines, summary,
        version_dir_in,
    };
    use super::*;
    use crate::drivers::codex::protocol::{
        Incoming, RouteProblem, parse_line, route_from_account_read,
    };

    const TOKEN: &str = "0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef";

    fn counter_parser() -> ThreadParser {
        let mut count = 0;
        ThreadParser::with_turn_ids(Box::new(move || {
            count += 1;
            TurnId::from(format!("turn-{count}"))
        }))
    }

    fn input(id: &str) -> InputId {
        InputId::from(id)
    }

    fn turn(id: &str) -> TurnId {
        TurnId::from(id)
    }

    fn started(vendor: &str) -> Value {
        json!({ "threadId": "t", "turn": { "id": vendor, "status": "inProgress" } })
    }

    fn completed(vendor: &str, status: &str, error: Value) -> Value {
        json!({ "threadId": "t", "turn": { "id": vendor, "status": status, "error": error } })
    }

    fn delta(vendor: &str, text: &str) -> Value {
        json!({ "threadId": "t", "turnId": vendor, "itemId": "msg", "delta": text })
    }

    fn command_item(vendor: &str, id: &str, extra: Value) -> Value {
        let mut item =
            json!({ "type": "commandExecution", "id": id, "command": "echo hi", "cwd": "/w" });
        if let (Some(item), Some(extra)) = (item.as_object_mut(), extra.as_object()) {
            item.extend(extra.clone());
        }
        json!({ "threadId": "t", "turnId": vendor, "item": item })
    }

    fn usage(total: u64, window: Value) -> Value {
        json!({ "threadId": "t", "turnId": "v1", "tokenUsage": {
            "last": { "totalTokens": total, "inputTokens": total - 1, "outputTokens": 1 },
            "total": { "totalTokens": total, "inputTokens": total - 1, "outputTokens": 1 },
            "modelContextWindow": window } })
    }

    /// A parser with the active turn `v1` (`turn-1`, input `in-1`).
    fn running() -> ThreadParser {
        let mut parser = counter_parser();
        parser
            .on_turn_start_result(&input("in-1"), &json!({ "turn": { "id": "v1" } }))
            .unwrap();
        parser
            .on_notification("turn/started", &started("v1"))
            .unwrap();
        parser
    }

    fn names(dir: &std::path::Path) -> Vec<String> {
        let mut names: Vec<String> = fs::read_dir(dir)
            .unwrap()
            .map(|entry| entry.unwrap().path())
            .filter(|path| path.join("stdout.jsonl").is_file())
            .map(|path| path.file_name().unwrap().to_string_lossy().into_owned())
            .collect();
        names.sort();
        names
    }

    fn replayed(name: &str) -> Replay {
        let replay = replay(&run_dir(name));
        assert!(replay.errors.is_empty(), "{name}: {:?}", replay.errors);
        replay
    }

    fn assert_summary(name: &str, expected: &[&str]) -> Replay {
        let replay = replayed(name);
        assert_eq!(summary(&replay.events), expected, "{name}");
        replay
    }

    /// The rules of design 2.2 for the events of one replay: each started
    /// turn ends one time, a text delta and a tool call come only in a turn,
    /// and each tool result has an earlier tool call.
    fn assert_turn_rules(name: &str, events: &[DriverEvent]) {
        let mut active: Option<&TurnId> = None;
        let mut ended: HashSet<&TurnId> = HashSet::new();
        let mut calls: HashSet<&str> = HashSet::new();
        for event in events {
            match event {
                DriverEvent::TurnStarted { turn_id } => {
                    assert!(active.is_none(), "{name}: {turn_id} starts in a turn");
                    assert!(!ended.contains(turn_id), "{name}: {turn_id} starts again");
                    active = Some(turn_id);
                }
                DriverEvent::TurnCompleted { turn_id, .. } => {
                    assert_eq!(active, Some(turn_id), "{name}");
                    ended.insert(turn_id);
                    active = None;
                }
                DriverEvent::TextDelta { .. } => assert!(active.is_some(), "{name}"),
                DriverEvent::ToolCall { id, .. } => {
                    assert!(active.is_some(), "{name}");
                    assert!(calls.insert(id), "{name}: two calls {id}");
                }
                DriverEvent::ToolResult { id, .. } => {
                    assert!(
                        calls.remove(id.as_str()),
                        "{name}: result {id} with no call"
                    );
                }
                _ => {}
            }
        }
    }

    // Fixture directories.

    #[test]
    fn each_tested_version_has_a_fixture_directory_with_runs() {
        assert!(!TESTED_VERSIONS.is_empty());
        for version in TESTED_VERSIONS.iter() {
            let dir = version_dir_in(&fixtures_root(), version)
                .unwrap_or_else(|error| panic!("fixtures of codex {version}: {error}"));
            let runs = names(&dir);
            assert!(!runs.is_empty(), "codex {version} has no recorded run");
            for run in runs {
                assert!(
                    !stdout_lines(&dir.join(&run)).is_empty(),
                    "codex {version}: {run}/stdout.jsonl is empty"
                );
                assert!(dir.join(&run).join("meta.json").is_file(), "{run}");
            }
        }
    }

    #[test]
    fn a_missing_or_empty_fixture_directory_fails() {
        assert!(version_dir_in(&fixtures_root(), "0.0.0-not-recorded").is_err());
        let root = tempfile::tempdir().unwrap();
        fs::create_dir(root.path().join("codex-9.9.9")).unwrap();
        let error = version_dir_in(root.path(), "9.9.9").unwrap_err();
        assert!(error.contains("is empty"), "{error}");
    }

    #[test]
    fn each_run_of_each_tested_version_replays_with_no_error_and_keeps_the_turn_rules() {
        for version in TESTED_VERSIONS.iter() {
            let dir = version_dir_in(&fixtures_root(), version).unwrap();
            for run in names(&dir) {
                let replay = replay(&dir.join(&run));
                assert!(replay.errors.is_empty(), "{run}: {:?}", replay.errors);
                assert_turn_rules(&run, &replay.events);
            }
        }
    }

    /// The kind of personal data in a plain text, if any: an e-mail address,
    /// a home directory or a credential.
    fn personal_data_in(text: &str) -> Option<&'static str> {
        static PATTERNS: LazyLock<[(regex::Regex, &str); 3]> = LazyLock::new(|| {
            [
                (
                    regex::Regex::new(r"[A-Za-z0-9._%+-]+@[A-Za-z0-9-]+\.[A-Za-z.]{2,}").unwrap(),
                    "an e-mail address",
                ),
                (
                    regex::Regex::new(r"/(Users|home)/").unwrap(),
                    "a home directory",
                ),
                (
                    regex::Regex::new(r"(sk-[A-Za-z0-9]{8,}|eyJ[A-Za-z0-9_-]{16,}|Bearer )")
                        .unwrap(),
                    "a credential",
                ),
            ]
        });
        PATTERNS
            .iter()
            .find(|(pattern, _)| pattern.is_match(text))
            .map(|(_, kind)| *kind)
    }

    /// The `delta` texts of each streamed item of a `stdout.jsonl`, joined by
    /// `itemId`. The CLI can split a value over two deltas.
    fn joined_deltas(stdout: &str) -> Vec<(String, String)> {
        let mut items: Vec<(String, String)> = Vec::new();
        for line in stdout.lines() {
            let Ok(Incoming::Notification { method, params }) = parse_line(line) else {
                continue;
            };
            let (Some(item), Some(text)) = (
                params.get("itemId").and_then(Value::as_str),
                params.get("delta").and_then(Value::as_str),
            ) else {
                continue;
            };
            let key = format!("{method} {item}");
            match items.iter_mut().find(|(id, _)| *id == key) {
                Some((_, joined)) => joined.push_str(text),
                None => items.push((key, text.to_owned())),
            }
        }
        items
    }

    #[test]
    fn the_scan_finds_a_value_that_is_split_over_text_deltas() {
        let line = |text: &str| {
            json!({ "method": "item/agentMessage/delta",
                "params": { "itemId": "m1", "turnId": "v1", "delta": text } })
            .to_string()
        };
        let stdout = [line("see /Us"), line("ers/someone/x")].join("\n");
        assert_eq!(personal_data_in(&stdout), None);
        let joined = joined_deltas(&stdout);
        assert_eq!(joined.len(), 1);
        assert_eq!(personal_data_in(&joined[0].1), Some("a home directory"));
    }

    #[test]
    fn the_fixtures_hold_no_personal_data() {
        let plan = regex::Regex::new(r#""(planType|plan_type)":"([^"]*)""#).unwrap();
        let host = regex::Regex::new(r#""serverName":"([^"]*)""#).unwrap();
        let ids = regex::Regex::new(r#""(chatgptAccountId|accountId|installationId)":"([^"]*)""#)
            .unwrap();
        let mut files = 0;
        for version in TESTED_VERSIONS.iter() {
            let dir = version_dir_in(&fixtures_root(), version).unwrap();
            for run in names(&dir) {
                for file in ["stdout.jsonl", "stdin.txt", "meta.json"] {
                    let path = dir.join(&run).join(file);
                    let text = fs::read_to_string(&path).unwrap();
                    let at = path.display();
                    files += 1;
                    // The same patterns as for the joined deltas.
                    if let Some(kind) = personal_data_in(&text) {
                        panic!("{at}: {kind}");
                    }
                    for found in plan.captures_iter(&text) {
                        assert_eq!(&found[2], "PLAN", "{at}: a plan name");
                    }
                    for found in host.captures_iter(&text) {
                        assert!(["HOST", "bus"].contains(&&found[1]), "{at}: a host name");
                    }
                    for found in ids.captures_iter(&text) {
                        assert!(
                            found[2].chars().all(|c| c == '0' || c == '-'),
                            "{at}: an account or installation ID"
                        );
                    }
                    for (item, joined) in joined_deltas(&text) {
                        if let Some(kind) = personal_data_in(&joined) {
                            panic!("{at}: {kind} in the joined deltas of {item}");
                        }
                    }
                }
            }
        }
        assert!(files > 0);
    }

    // Exact replays of codex 0.158.0.

    #[test]
    fn app_server_gives_started_text_usage_and_completed_for_each_turn() {
        let replay = replayed("app-server");
        let text = |text: &str| DriverEvent::TextDelta { text: text.into() };
        let expected = vec![
            DriverEvent::TurnStarted {
                turn_id: turn("turn-1"),
            },
            text("ok"),
            text(" Z"),
            text("ETA"),
            DriverEvent::Usage {
                context_tokens: 16037,
                context_window: Some(258_400),
                input: 16030,
                output: 7,
            },
            DriverEvent::TurnCompleted {
                turn_id: turn("turn-1"),
                stop: StopReason::Completed,
                inputs: vec![input("input-4")],
            },
            DriverEvent::TurnStarted {
                turn_id: turn("turn-2"),
            },
            text("PL"),
            text("UM"),
            text("-"),
            text("42"),
            text(" Z"),
            text("ETA"),
            DriverEvent::Usage {
                context_tokens: 16066,
                context_window: Some(258_400),
                input: 16056,
                output: 10,
            },
            DriverEvent::TurnCompleted {
                turn_id: turn("turn-2"),
                stop: StopReason::Completed,
                inputs: vec![input("input-5")],
            },
        ];
        assert_eq!(replay.events, expected);
        // The deltas of each turn join to the text of its reply.
        assert_eq!(replay.deltas.concat(), replay.replies.concat());
        assert_eq!(
            summary(&replay.events),
            [
                "started turn-1",
                "text \"ok ZETA\"",
                "usage 16037 Some(258400) in=16030 out=7",
                "completed turn-1 Completed [\"input-4\"]",
                "started turn-2",
                "text \"PLUM-42 ZETA\"",
                "usage 16066 Some(258400) in=16056 out=10",
                "completed turn-2 Completed [\"input-5\"]"
            ]
        );
        assert_eq!(
            replay.turn_starts,
            [
                (input("input-4"), turn("turn-1")),
                (input("input-5"), turn("turn-2"))
            ]
        );
    }

    #[test]
    fn app_server_tool_gives_a_command_call_and_its_result() {
        let replay = assert_summary(
            "app-server-tool",
            &[
                "started turn-1",
                "text \"I’ll run the command once.\\n\"",
                "call exec-c9238143-0962-4aab-a9cd-1bae9b128be4 commandExecution",
                "result exec-c9238143-0962-4aab-a9cd-1bae9b128be4 ok=true",
                "usage 14242 Some(258400) in=14199 out=43",
                "text \"done\"",
                "usage 14309 Some(258400) in=14304 out=5",
                "completed turn-1 Completed [\"input-2\"]",
            ],
        );
        let at = replay
            .events
            .iter()
            .position(|event| matches!(event, DriverEvent::ToolCall { .. }))
            .unwrap();
        let (call, result) = (&replay.events[at], &replay.events[at + 1]);
        let DriverEvent::ToolCall { input, .. } = call else {
            panic!("{call:?}")
        };
        assert_eq!(input["command"], "/bin/zsh -lc 'echo spike-tool-check'");
        assert!(
            input["cwd"]
                .as_str()
                .unwrap()
                .ends_with("tool-1796326052970")
        );
        assert_eq!(input.as_object().unwrap().len(), 2);
        let DriverEvent::ToolResult { summary, .. } = result else {
            panic!("{result:?}")
        };
        assert_eq!(summary, "spike-tool-check\n");
    }

    #[test]
    fn app_server_mcp_tool_calls_have_the_name_mcp_server_tool_and_pair_with_their_result() {
        let name = regex::Regex::new(r"^mcp__[A-Za-z0-9_-]+__[A-Za-z0-9_-]+$").unwrap();
        for (run, ok, expected_summary) in [
            ("app-server-mcp-approval", true, "spike9-ping"),
            (
                "app-server-mcp-denied",
                false,
                "MCP tool call requires approval, but approval policy is never",
            ),
        ] {
            let replay = replayed(run);
            let calls: Vec<_> = replay
                .events
                .iter()
                .filter_map(|event| match event {
                    DriverEvent::ToolCall { id, name, input } => Some((id, name, input)),
                    _ => None,
                })
                .collect();
            let results: Vec<_> = replay
                .events
                .iter()
                .filter_map(|event| match event {
                    DriverEvent::ToolResult { id, ok, summary } => Some((id, *ok, summary)),
                    _ => None,
                })
                .collect();
            assert_eq!(calls.len(), 1, "{run}");
            assert_eq!(results.len(), 1, "{run}");
            let (call_id, call_name, call_input) = calls[0];
            assert!(name.is_match(call_name), "{run}: {call_name}");
            assert_eq!(call_name, "mcp__bus__echo");
            assert_eq!(*call_input, json!({ "text": "spike9-ping" }));
            assert_eq!(results[0].0, call_id, "{run}");
            assert_eq!(results[0].1, ok, "{run}");
            assert_eq!(results[0].2, expected_summary, "{run}");
            assert_turn_rules(run, &replay.events);
        }
        // The approval is a request from the server, not a notification.
        assert_eq!(
            replayed("app-server-mcp-approval").server_requests,
            ["mcpServer/elicitation/request"]
        );
        assert_summary(
            "app-server-mcp-approval",
            &[
                "started turn-1",
                "usage 15006 Some(258400) in=14964 out=42",
                "call exec-f7600bdb-4441-48fc-acb1-5854279b79b0 mcp__bus__echo",
                "result exec-f7600bdb-4441-48fc-acb1-5854279b79b0 ok=true",
                "usage 15135 Some(258400) in=15102 out=33",
                "text \"spike9-ping\"",
                "usage 15189 Some(258400) in=15180 out=9",
                "completed turn-1 Completed [\"input-5\"]",
            ],
        );
    }

    #[test]
    fn app_server_interrupt_gives_interrupted_and_a_late_tool_result() {
        let replay = assert_summary(
            "app-server-interrupt",
            &[
                "started turn-1",
                "call exec-e2822517-e8d3-4043-a9b6-bab8b725064d commandExecution",
                "usage 14705 Some(258400) in=14669 out=36",
                "completed turn-1 Interrupted [\"input-3\"]",
                "started turn-2",
                "text \"ok\"",
                "usage 14789 Some(258400) in=14784 out=5",
                "completed turn-2 Completed [\"input-5\"]",
                "result exec-e2822517-e8d3-4043-a9b6-bab8b725064d ok=false",
            ],
        );
        assert_eq!(
            replay.events.last(),
            Some(&DriverEvent::ToolResult {
                id: "exec-e2822517-e8d3-4043-a9b6-bab8b725064d".into(),
                ok: false,
                summary: "exit code 143".into(),
            })
        );
    }

    #[test]
    fn app_server_auto_compact_gives_compacted_and_no_usage_from_inside_the_compaction() {
        let replay = assert_summary(
            "app-server-auto-compact",
            &[
                "started turn-1",
                "text \"ok ZETA\"",
                "usage 14705 Some(258400) in=14698 out=7",
                "completed turn-1 Completed [\"input-3\"]",
                "started turn-2",
                "text \"I’ll run that command once as requested.\"",
                "call exec-ac1290c8-d16e-4c56-91d9-b34b4deb8bcc commandExecution",
                "result exec-ac1290c8-d16e-4c56-91d9-b34b4deb8bcc ok=true",
                "usage 14803 Some(258400) in=14749 out=54",
                "compacted Provider before=Some(14803)",
                "text \"done ZETA\"",
                "usage 14940 Some(258400) in=14933 out=7",
                "completed turn-2 Completed [\"input-4\"]",
                "started turn-3",
                "text \"PLUM-42, Heron, 7431 ZETA\"",
                "usage 14983 Some(258400) in=14966 out=17",
                "completed turn-3 Completed [\"input-5\"]",
            ],
        );
        // The stream has the estimate 8517 inside the compaction. No event
        // has it.
        let line = stdout_lines(&run_dir("app-server-auto-compact"))
            .into_iter()
            .find(|line| line.contains("\"totalTokens\":8517"));
        assert!(line.is_some(), "the fixture has the estimate");
        assert!(replay.events.iter().all(|event| !matches!(
            event,
            DriverEvent::Usage {
                context_tokens: 8517,
                ..
            }
        )));
    }

    #[test]
    fn app_server_compact_turn_has_no_usage_from_inside_the_compaction() {
        // M3: the compaction turn of `thread/compact/start` gives no
        // `TurnStarted`, no `TurnCompleted` and no `Usage`, and
        // `Compacted { Requested }` (design-m3 5.1, 5.3).
        let replay = assert_summary(
            "app-server-compact",
            &[
                "started turn-1",
                "text \"ok ZETA\"",
                "usage 14707 Some(258400) in=14700 out=7",
                "completed turn-1 Completed [\"input-3\"]",
                "started turn-2",
                "text \"I’ll run that single command as requested.\"",
                "call exec-e0638c9b-d52c-44a4-9a38-3b5ca10f5976 commandExecution",
                "result exec-e0638c9b-d52c-44a4-9a38-3b5ca10f5976 ok=true",
                "usage 14806 Some(258400) in=14751 out=55",
                "text \"done ZETA\"",
                "usage 37837 Some(258400) in=37830 out=7",
                "completed turn-2 Completed [\"input-4\"]",
                "started turn-3",
                "text \"ok ZETA\"",
                "usage 37856 Some(258400) in=37849 out=7",
                "completed turn-3 Completed [\"input-5\"]",
                "compacted Requested before=Some(37856)",
                "started turn-4",
                "text \"PLUM-42, Heron, 7431 ZETA\"",
                "usage 14934 Some(258400) in=14917 out=17",
                "completed turn-4 Completed [\"input-8\"]",
            ],
        );
        assert_eq!(replay.compaction_ends, [Ok(())]);
    }

    /// C7 of #271, turn 1: HTTP 429 in `responseTooManyFailedAttempts` with
    /// `willRetry: false` keeps the M2 rule (`RateLimited`). Turn 2: the
    /// decision `cancel` ends the turn `interrupted`.
    #[test]
    fn app_server_m3_cancel_gives_rate_limited_then_an_interrupted_turn() {
        let replay = assert_summary(
            "app-server-m3-cancel",
            &[
                "started turn-1",
                "error RateLimited { resets_at: None } recoverable=false",
                "completed turn-1 Failed [\"input-4\"]",
                "started turn-2",
                "call exec-859ca1fa-079e-450d-a7b2-4bf4aea9a1fb commandExecution",
                "result exec-859ca1fa-079e-450d-a7b2-4bf4aea9a1fb ok=false",
                "usage 14009 Some(258400) in=13939 out=70",
                "completed turn-2 Interrupted [\"input-5\"]",
            ],
        );
        assert_eq!(
            replay.server_requests,
            ["item/commandExecution/requestApproval"]
        );
    }

    /// The file change request has no input: the parser keeps `changes` of
    /// the started item until its end (#12, C1 of #271).
    #[test]
    fn the_parser_keeps_the_changes_of_a_started_file_change_until_its_end() {
        let mut parser = running();
        let changes = json!([{ "path": "/w/a.txt", "kind": { "type": "add" }, "diff": "hi\n" }]);
        let started = json!({ "threadId": "t", "turnId": "v1",
            "item": { "type": "fileChange", "id": "f1", "changes": changes, "status": "inProgress" } });
        parser.on_notification("item/started", &started).unwrap();
        assert_eq!(parser.file_changes("f1"), Some(&changes));
        assert_eq!(parser.file_changes("f2"), None);
        let completed = json!({ "threadId": "t", "turnId": "v1",
            "item": { "type": "fileChange", "id": "f1", "changes": changes, "status": "declined" } });
        parser
            .on_notification("item/completed", &completed)
            .unwrap();
        assert_eq!(parser.file_changes("f1"), None);
        // Changes over the limit are not kept; the oldest go first.
        let big = json!([{ "path": "x".repeat(MAX_KEPT_CHANGE_BYTES), "diff": "" }]);
        let started = json!({ "threadId": "t", "turnId": "v1",
            "item": { "type": "fileChange", "id": "big", "changes": big } });
        parser.on_notification("item/started", &started).unwrap();
        assert_eq!(parser.file_changes("big"), None);
        for n in 0..MAX_KEPT_CHANGES {
            let started = json!({ "threadId": "t", "turnId": "v1",
                "item": { "type": "fileChange", "id": format!("k{n}"), "changes": [] } });
            parser.on_notification("item/started", &started).unwrap();
        }
        assert!(parser.file_changes("k0").is_some());
        assert_eq!(parser.changes.len(), MAX_KEPT_CHANGES);
    }

    /// A compaction of the driver: the usage of its turn is an estimate and
    /// gives no `Usage`, an error of its turn fails it, and a prompt sees a
    /// turn (design-m3 5.3, 8.3).
    #[test]
    fn a_compaction_turn_gives_no_turn_events_and_its_error_fails_it() {
        let mut parser = counter_parser();
        parser.expect_compaction();
        assert!(parser.has_turn() && parser.is_busy());
        assert!(
            parser
                .on_notification("turn/started", &started("c1"))
                .unwrap()
                .is_empty()
        );
        let usage_of = |turn: &str| {
            json!({ "threadId": "t", "turnId": turn,
            "tokenUsage": { "last": { "totalTokens": 9, "inputTokens": 9, "outputTokens": 0 },
                "modelContextWindow": 100 } })
        };
        assert!(
            parser
                .on_notification("thread/tokenUsage/updated", &usage_of("c1"))
                .unwrap()
                .is_empty()
        );
        let error = json!({ "threadId": "t", "turnId": "c1", "willRetry": false,
            "error": { "message": "compaction failed", "codexErrorInfo": "other" } });
        assert!(parser.on_notification("error", &error).unwrap().is_empty());
        assert!(parser.take_compaction_end().is_none());
        assert!(
            parser
                .on_notification("turn/completed", &completed("c1", "failed", Value::Null))
                .unwrap()
                .is_empty()
        );
        assert_eq!(
            parser.take_compaction_end(),
            Some(Err("compaction failed".to_owned()))
        );
        assert!(!parser.has_turn());
        // A turn that ends with no compaction item fails too.
        parser.expect_compaction();
        parser
            .on_notification("turn/started", &started("c2"))
            .unwrap();
        parser
            .on_notification("turn/completed", &completed("c2", "completed", Value::Null))
            .unwrap();
        assert!(matches!(parser.take_compaction_end(), Some(Err(_))));
        // A failed request: no compaction turn comes, and a turn of the CLI
        // is a normal turn again.
        parser.expect_compaction();
        parser.cancel_compaction();
        assert!(!parser.has_turn());
        let events = parser
            .on_notification("turn/started", &started("v9"))
            .unwrap();
        assert!(matches!(
            events.as_slice(),
            [DriverEvent::TurnStarted { .. }]
        ));
    }

    /// A compaction that does not end in the limit: its turn becomes a stale
    /// turn and gets `turn/interrupt`. A process exit fails it.
    #[test]
    fn an_abandoned_or_failed_compaction_turn_is_stale_and_ends() {
        let mut parser = counter_parser();
        parser.expect_compaction();
        parser
            .on_notification("turn/started", &started("c1"))
            .unwrap();
        parser.abandon_compaction();
        assert_eq!(parser.take_interrupts(), ["c1"]);
        assert!(parser.take_compaction_end().is_none());
        parser.expect_compaction();
        parser
            .on_notification("turn/started", &started("c2"))
            .unwrap();
        assert!(parser.fail_active_turn().is_empty());
        assert!(matches!(parser.take_compaction_end(), Some(Err(_))));
        assert!(parser.take_interrupts().contains(&"c2".to_owned()));
    }

    /// Review of PR #349 (P2-3): a refused API key belongs to the session,
    /// as a login error does (`ErrorKind::is_credential`). On the key route
    /// it reaches the member also during a compaction and after the end of
    /// its turn; another error there does not.
    #[test]
    fn a_refused_key_in_a_compaction_or_after_its_turn_still_reaches_the_member() {
        let error_of = |turn: &str, info: &str| {
            json!({ "threadId": "t", "turnId": turn, "willRetry": false,
                "error": { "message": "Quota exceeded.", "codexErrorInfo": info } })
        };
        let kinds = |events: Vec<DriverEvent>| -> Vec<ErrorKind> {
            events
                .into_iter()
                .filter_map(|event| match event {
                    DriverEvent::Error { kind, .. } => Some(kind),
                    _ => None,
                })
                .collect()
        };
        // During a compaction.
        let mut parser = counter_parser();
        parser.set_key_route(true);
        parser.expect_compaction();
        parser
            .on_notification("turn/started", &started("c1"))
            .unwrap();
        let events = parser
            .on_notification("error", &error_of("c1", "usageLimitExceeded"))
            .unwrap();
        assert_eq!(kinds(events), [ErrorKind::ApiKeyRefused]);
        let events = parser
            .on_notification("error", &error_of("c1", "other"))
            .unwrap();
        assert!(kinds(events).is_empty());
        // After the end of its turn.
        let mut parser = counter_parser();
        parser.set_key_route(true);
        parser
            .on_turn_start_result(&input("in-1"), &json!({ "turn": { "id": "v1" } }))
            .unwrap();
        parser
            .on_notification("turn/started", &started("v1"))
            .unwrap();
        parser
            .on_notification("turn/completed", &completed("v1", "completed", Value::Null))
            .unwrap();
        let events = parser
            .on_notification("error", &error_of("v1", "usageLimitExceeded"))
            .unwrap();
        assert_eq!(kinds(events), [ErrorKind::ApiKeyRefused]);
        let events = parser
            .on_notification("error", &error_of("v1", "other"))
            .unwrap();
        assert!(kinds(events).is_empty());
    }

    #[test]
    fn app_server_logged_out_gives_the_route_problem_and_login_needed() {
        assert_eq!(
            route_from_account_read(&recorded_result("app-server-logged-out", "account/read")),
            Err(RouteProblem::LoginNeeded)
        );
        let mut expected = vec!["started turn-1"];
        expected.extend(["error Other recoverable=true"; 9]);
        expected.extend([
            "error LoginNeeded recoverable=false",
            "completed turn-1 Failed [\"input-6\"]",
        ]);
        let replay = assert_summary("app-server-logged-out", &expected);
        let DriverEvent::Error { message, .. } = &replay.events[10] else {
            panic!("{:?}", replay.events[10])
        };
        assert!(
            message.starts_with("unexpected status 401 Unauthorized"),
            "{message}"
        );
    }

    #[test]
    fn app_server_resume_gives_the_usage_of_the_thread_then_one_turn() {
        assert_summary(
            "app-server-resume",
            &[
                "usage 16655 Some(258400) in=16645 out=10",
                "started turn-1",
                "text \"PLUM-42 ZETA\"",
                "usage 18921 Some(258400) in=18911 out=10",
                "completed turn-1 Completed [\"input-2\"]",
            ],
        );
    }

    #[test]
    fn app_server_steer_joins_the_input_of_a_second_turn_start_to_the_active_turn() {
        let replay = assert_summary(
            "app-server-steer",
            &[
                "started turn-1",
                "call exec-bde0a09b-9ce3-4aff-9b9e-f5ccf129ec81 commandExecution",
                "result exec-bde0a09b-9ce3-4aff-9b9e-f5ccf129ec81 ok=true",
                "usage 14714 Some(258400) in=14670 out=44",
                "text \"ALPHA\"",
                "usage 14774 Some(258400) in=14768 out=6",
                "completed turn-1 Completed [\"input-3\"]",
                "started turn-2",
                "text \"I can’t provide that many lines verbatim here.\"",
                "usage 14820 Some(258400) in=14805 out=15",
                "text \"BRAVO-8\"",
                "usage 14850 Some(258400) in=14841 out=9",
                "completed turn-2 Completed [\"input-6\"]",
                "started turn-3",
                "text \"I’ll run `sleep 8` once, then reply with the requested word.\"",
                "call exec-078e2bb6-b038-488f-b600-0b9303f32d6c commandExecution",
                "result exec-078e2bb6-b038-488f-b600-0b9303f32d6c ok=true",
                "usage 14944 Some(258400) in=14876 out=68",
                "text \"CHARLIE-9\"",
                "usage 14994 Some(258400) in=14985 out=9",
                "completed turn-3 Completed [\"input-8\", \"input-9\"]",
            ],
        );
        assert_eq!(
            replay.turn_starts[2..],
            [
                (input("input-8"), turn("turn-3")),
                (input("input-9"), turn("turn-3"))
            ]
        );
    }

    #[test]
    fn app_server_model_list_gives_no_event() {
        assert!(replayed("app-server-model-list").events.is_empty());
    }

    #[test]
    fn the_parser_logs_no_message_body_and_no_tool_input() {
        // The interest cache of `tracing` is global. A capture of another test
        // that ends at the same time can hide a line from this capture, so try
        // again until the capture sees the line of the unknown method.
        let text = (0..20)
            .map(|_| logs_of_replays())
            .find(|text| text.contains("new/method"))
            .expect("the capture sees the debug lines of the parser");
        for body in ["PLUM", "ZETA", "spike-tool-check", "spike9-ping", "echo"] {
            assert!(!text.contains(body), "{body} in the log: {text}");
        }
        for line in text.lines() {
            assert!(
                line.contains(" DEBUG ") || line.contains(" TRACE "),
                "{line}"
            );
        }
    }

    fn logs_of_replays() -> String {
        let logs = crate::logging::capture(tracing::Level::TRACE);
        for run in ["app-server", "app-server-tool", "app-server-mcp-approval"] {
            replayed(run);
        }
        let mut parser = running();
        parser
            .on_notification(
                "item/started",
                &json!({ "threadId": "t", "turnId": "v1",
                "item": { "type": "newType", "id": "i", "text": "PLUM-42" } }),
            )
            .unwrap();
        parser
            .on_notification("new/method", &json!({ "delta": "PLUM-42" }))
            .unwrap();
        parser
            .on_notification(
                "item/completed",
                &command_item(
                    "v1",
                    "c7",
                    json!({
                "aggregatedOutput": "PLUM-42" }),
                ),
            )
            .unwrap();
        logs.text()
    }

    // Hand-made messages.

    /// #459, issue 5 (b): `turn/plan/updated` of the active turn gives the
    /// whole plan, with each text redacted, then cut, and at most
    /// `MAX_PLAN_STEPS` steps. The shape is the one of the source of
    /// codex-cli 0.177.4 (`TurnPlanUpdatedNotification`), not a recording.
    #[test]
    fn a_plan_update_of_the_active_turn_gives_the_whole_plan() {
        let mut parser = running();
        let url = "http://127.0.0.1:4100/mcp/0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef";
        let events = parser
            .on_notification(
                "turn/plan/updated",
                &json!({ "threadId": "t", "turnId": "v1", "explanation": format!("see {url}"),
                    "plan": [
                        { "step": "read the code", "status": "completed" },
                        { "step": "write the test", "status": "inProgress" },
                        { "step": "é".repeat(MAX_PLAN_TEXT_BYTES), "status": "pending" } ] }),
            )
            .unwrap();
        let [DriverEvent::Plan { explanation, steps }] = &events[..] else {
            panic!("{events:?}");
        };
        let explanation = explanation.as_deref().unwrap();
        assert!(
            explanation.starts_with("see http://127.0.0.1:4100/mcp/"),
            "{explanation}"
        );
        assert!(!explanation.contains("0123456789abcdef"), "{explanation}");
        assert_eq!(
            steps.iter().map(|step| step.status).collect::<Vec<_>>(),
            [
                PlanStatus::Completed,
                PlanStatus::InProgress,
                PlanStatus::Pending
            ]
        );
        assert_eq!(steps[0].step, "read the code");
        assert!(steps[2].step.len() <= MAX_PLAN_TEXT_BYTES + "…".len());
        assert!(steps[2].step.ends_with('…'));
        // No explanation, and more steps than the limit.
        let many: Vec<_> = (0..MAX_PLAN_STEPS + 3)
            .map(|index| json!({ "step": format!("s{index}"), "status": "pending" }))
            .collect();
        let events = parser
            .on_notification(
                "turn/plan/updated",
                &json!({ "threadId": "t", "turnId": "v1", "explanation": null, "plan": many }),
            )
            .unwrap();
        let [DriverEvent::Plan { explanation, steps }] = &events[..] else {
            panic!("{events:?}");
        };
        assert_eq!(*explanation, None);
        assert_eq!(steps.len(), MAX_PLAN_STEPS);
        assert_eq!(
            steps[MAX_PLAN_STEPS - 1].step,
            format!("s{}", MAX_PLAN_STEPS - 1)
        );
        // A plan of another turn gives no event.
        assert_eq!(
            parser.on_notification(
                "turn/plan/updated",
                &json!({ "threadId": "t", "turnId": "v9", "plan": [] }),
            ),
            Ok(vec![])
        );
        assert_eq!(parser.active_turn(), Some(&turn("turn-1")));
    }

    /// #459, issue 5 (b): a plan with an unknown shape is an error, never a
    /// plan with a guessed state, and the turn goes on.
    #[test]
    fn a_plan_update_with_an_unknown_shape_is_an_error() {
        let mut parser = running();
        for params in [
            json!({ "threadId": "t", "turnId": "v1" }),
            json!({ "threadId": "t", "plan": [] }),
            json!({ "threadId": "t", "turnId": "v1", "explanation": 3, "plan": [] }),
            json!({ "threadId": "t", "turnId": "v1", "plan": [{ "status": "pending" }] }),
            json!({ "threadId": "t", "turnId": "v1", "plan": [{ "step": "x", "status": "skipped" }] }),
            json!({ "threadId": "t", "turnId": "v1", "plan": [{ "step": "x" }] }),
        ] {
            assert!(
                matches!(
                    parser.on_notification("turn/plan/updated", &params),
                    Err(ProtocolError::Shape { .. })
                ),
                "{params}"
            );
        }
        assert_eq!(parser.active_turn(), Some(&turn("turn-1")));
        assert!(!parser.is_blocked());
    }

    #[test]
    fn unknown_notifications_and_items_with_no_event_give_no_event() {
        let mut parser = running();
        for (method, params) in [
            ("thread/new/thing", json!({ "threadId": "t" })),
            (
                "thread/status/changed",
                json!({ "threadId": "t", "status": { "type": "idle" } }),
            ),
            (
                "account/updated",
                json!({ "authMode": "chatgpt", "planType": "PLAN" }),
            ),
            // #490: with no item and no turn, or of another turn, or empty.
            ("item/reasoning/summaryTextDelta", json!({ "delta": "x" })),
            (
                "item/reasoning/summaryTextDelta",
                json!({ "threadId": "t", "turnId": "v0", "itemId": "r1", "delta": "x",
                    "summaryIndex": 0 }),
            ),
            (
                "item/reasoning/summaryTextDelta",
                json!({ "threadId": "t", "turnId": "v1", "itemId": "r1", "delta": "",
                    "summaryIndex": 0 }),
            ),
            // The raw thinking is never read.
            (
                "item/reasoning/textDelta",
                json!({ "threadId": "t", "turnId": "v1", "itemId": "r1", "delta": "raw",
                    "contentIndex": 0 }),
            ),
            ("warning", json!({ "message": "x" })),
            (
                "turn/diff/updated",
                json!({ "threadId": "t", "turnId": "v1", "diff": "x" }),
            ),
            (
                "item/started",
                json!({ "threadId": "t", "turnId": "v1",
                "item": { "type": "reasoning", "id": "r1", "summary": [], "content": [] } }),
            ),
            (
                "item/completed",
                json!({ "threadId": "t", "turnId": "v1",
                "item": { "type": "reasoning", "id": "r1", "summary": [], "content": [] } }),
            ),
            (
                "item/started",
                json!({ "threadId": "t", "turnId": "v1",
                "item": { "type": "agentMessage", "id": "m1", "text": "" } }),
            ),
            (
                "item/completed",
                json!({ "threadId": "t", "turnId": "v1",
                "item": { "type": "userMessage", "id": "u1" } }),
            ),
        ] {
            assert_eq!(
                parser.on_notification(method, &params),
                Ok(vec![]),
                "{method}"
            );
        }
        assert_eq!(parser.active_turn(), Some(&turn("turn-1")));
    }

    /// #374: one line of `item/started` or `item/completed` through the
    /// pruned parse of `protocol.rs`, as the server reads it.
    fn item_line(
        parser: &mut ThreadParser,
        method: &str,
        turn: &str,
        item: Value,
    ) -> Vec<DriverEvent> {
        let line = json!({ "method": method,
            "params": { "threadId": "t", "turnId": turn, "item": item } })
        .to_string();
        let Ok(Incoming::Notification { method, params }) = parse_line(&line) else {
            panic!("not a notification: {line}");
        };
        parser.on_notification(&method, &params).unwrap()
    }

    /// The items of codex-cli 0.177.4 by the schema of `rust-v0.177.4`
    /// (`app-server-protocol/src/protocol/v2/item.rs`, `ThreadItemPayload`,
    /// and `ext/items/src/`): the started item and the completed item of
    /// each kind of `OTHER_ITEM_KINDS`. Each text that the transcript must
    /// not show holds `SECRET`.
    fn other_items() -> Vec<(Value, Value)> {
        let collab = |id: &str, tool: &str, status: &str, receivers: Value, states: Value| {
            json!({ "type": "collabAgentToolCall", "id": id, "tool": tool, "status": status,
                "senderThreadId": "t", "receiverThreadIds": receivers,
                "prompt": "SECRET prompt of the child", "model": "SECRET-model",
                "reasoningEffort": "low", "agentsStates": states })
        };
        let dynamic = |status: &str, success: Value, content: Value| {
            json!({ "type": "dynamicToolCall", "id": "call_d", "namespace": "ns",
                "tool": "lookup", "arguments": { "q": "SECRET argument" }, "status": status,
                "contentItems": content, "success": success, "durationMs": null })
        };
        let image = |status: &str| {
            json!({ "type": "imageGeneration", "id": "ig_1", "status": status,
                "revisedPrompt": "SECRET revised prompt", "result": "SECRET-base64",
                "savedPath": "/w/SECRET.png" })
        };
        let sub = json!({ "type": "subAgentActivity", "model": "SECRET-model",
            "reasoningEffort": null, "id": "subagent-1", "kind": "started",
            "agentThreadId": "t-child", "agentPath": "/root/explorer" });
        let hook = json!({ "type": "hookPrompt", "id": "h1",
            "fragments": [{ "text": "SECRET hook text", "hookRunId": "r1" },
                { "text": "SECRET 2", "hookRunId": "r2" }] });
        let output = json!({ "type": "functionCallOutput", "id": "fo1", "name": "context",
            "namespace": "agent", "output": "SECRET function output" });
        let review = |kind: &str| json!({ "type": kind, "id": format!("{kind}-1"), "review": "SECRET review" });
        vec![
            (
                json!({ "type": "webSearch", "id": "ws_1", "query": "", "action": null }),
                json!({ "type": "webSearch", "id": "ws_1", "query": "rust serde flatten",
                    "action": { "type": "search", "query": "rust serde flatten", "queries": null },
                    "results": [{ "title": "SECRET result" }] }),
            ),
            (
                json!({ "type": "imageView", "id": "call_iv", "path": "/w/shot.png" }),
                json!({ "type": "imageView", "id": "call_iv", "path": "/w/shot.png" }),
            ),
            (
                collab("call_s", "spawnAgent", "inProgress", json!([]), json!({})),
                collab(
                    "call_s",
                    "spawnAgent",
                    "completed",
                    json!(["t-child"]),
                    json!({ "t-child": { "status": "running", "message": null } }),
                ),
            ),
            (
                collab(
                    "call_w",
                    "wait",
                    "inProgress",
                    json!(["t-child"]),
                    json!({}),
                ),
                collab(
                    "call_w",
                    "wait",
                    "failed",
                    json!(["t-child"]),
                    json!({ "t-child": { "status": "completed", "message": "SECRET child reply" } }),
                ),
            ),
            (sub.clone(), sub),
            (
                dynamic("inProgress", Value::Null, Value::Null),
                dynamic(
                    "completed",
                    json!(false),
                    json!([{ "type": "inputText", "text": "SECRET tool output" }]),
                ),
            ),
            (image("generating"), image("completed")),
            (
                json!({ "type": "sleep", "id": "call_sl", "durationMs": 5000 }),
                json!({ "type": "sleep", "id": "call_sl", "durationMs": 5000 }),
            ),
            (
                json!({ "type": "plan", "id": "p1", "text": "" }),
                json!({ "type": "plan", "id": "p1", "text": "SECRET plan" }),
            ),
            (hook.clone(), hook),
            (output.clone(), output),
            (review("enteredReviewMode"), review("enteredReviewMode")),
            (review("exitedReviewMode"), review("exitedReviewMode")),
        ]
    }

    #[test]
    fn each_other_item_kind_gives_a_tool_call_with_a_small_input_and_its_result() {
        let mut parser = running();
        let mut events = Vec::new();
        for (start, end) in other_items() {
            events.extend(item_line(&mut parser, "item/started", "v1", start));
            events.extend(item_line(&mut parser, "item/completed", "v1", end));
        }
        let call = |id: &str, name: &str, input: Value| DriverEvent::ToolCall {
            id: id.into(),
            name: name.into(),
            input,
        };
        let result = |id: &str, ok: bool, summary: &str| DriverEvent::ToolResult {
            id: id.into(),
            ok,
            summary: summary.into(),
        };
        assert_eq!(
            events,
            vec![
                call("ws_1", "webSearch", json!({})),
                result("ws_1", true, "search: rust serde flatten"),
                call("call_iv", "imageView", json!({ "path": "/w/shot.png" })),
                result("call_iv", true, "completed"),
                call(
                    "call_s",
                    "collabAgentToolCall",
                    json!({ "tool": "spawnAgent" })
                ),
                result("call_s", true, "completed\nreceivers: t-child"),
                call(
                    "call_w",
                    "collabAgentToolCall",
                    json!({ "tool": "wait", "receivers": ["t-child"] })
                ),
                result("call_w", false, "failed\nreceivers: t-child"),
                call(
                    "subagent-1",
                    "subAgentActivity",
                    json!({ "kind": "started",
                    "agentPath": "/root/explorer", "agentThreadId": "t-child" })
                ),
                result("subagent-1", true, "started"),
                call(
                    "call_d",
                    "dynamicToolCall",
                    json!({ "namespace": "ns", "tool": "lookup" })
                ),
                result("call_d", false, "completed"),
                call("ig_1", "imageGeneration", json!({})),
                result("ig_1", true, "completed"),
                call("call_sl", "sleep", json!({ "durationMs": 5000 })),
                result("call_sl", true, "completed"),
                call("p1", "plan", json!({})),
                result("p1", true, "completed"),
                call("h1", "hookPrompt", json!({ "fragments": 2 })),
                result("h1", true, "completed"),
                call(
                    "fo1",
                    "functionCallOutput",
                    json!({ "namespace": "agent", "name": "context" })
                ),
                result("fo1", true, "completed"),
                call("enteredReviewMode-1", "enteredReviewMode", json!({})),
                result("enteredReviewMode-1", true, "completed"),
                call("exitedReviewMode-1", "exitedReviewMode", json!({})),
                result("exitedReviewMode-1", true, "completed"),
            ]
        );
        // Each kind of the list has a case, and no content reaches an event.
        let kinds: HashSet<String> = other_items()
            .iter()
            .map(|(item, _)| item["type"].as_str().unwrap().to_owned())
            .collect();
        let listed: HashSet<String> = OTHER_ITEM_KINDS
            .iter()
            .map(|kind| (*kind).to_owned())
            .collect();
        assert_eq!(kinds, listed);
        assert!(!format!("{events:?}").contains("SECRET"), "{events:?}");
        assert!(parser.open_tools.is_empty());
    }

    #[test]
    fn the_text_of_a_web_search_comes_from_its_action_and_is_cut() {
        let search = |action: Value, query: &str| {
            web_search_text(
                &json!({ "type": "webSearch", "id": "w", "query": query, "action": action }),
            )
        };
        assert_eq!(
            search(
                json!({ "type": "openPage", "url": "https://example.com/a" }),
                "x"
            ),
            "open page: https://example.com/a"
        );
        assert_eq!(
            search(
                json!({ "type": "findInPage", "url": "https://example.com/a", "pattern": "p" }),
                ""
            ),
            "find in page: p in https://example.com/a"
        );
        assert_eq!(
            search(
                json!({ "type": "search", "query": null, "queries": ["a", "b"] }),
                ""
            ),
            "search: a | b"
        );
        assert_eq!(search(json!({ "type": "other" }), "q"), "search: q");
        assert_eq!(search(Value::Null, ""), "completed");
        let long = search(
            json!({ "type": "search", "query": "é".repeat(OTHER_TEXT_MAX_BYTES) }),
            "",
        );
        assert!(
            long.len() <= OTHER_TEXT_MAX_BYTES + "…".len(),
            "{}",
            long.len()
        );
        assert!(long.ends_with('…'));
        // A started search with a query, and the member token of the bus.
        let mut parser = running();
        let query = format!("http://127.0.0.1:1/mcp/{TOKEN}");
        let events = item_line(
            &mut parser,
            "item/started",
            "v1",
            json!({ "type": "webSearch", "id": "w2", "query": query, "action": null }),
        );
        assert_eq!(events.len(), 1);
        assert!(!format!("{events:?}").contains(TOKEN), "{events:?}");
    }

    #[test]
    fn an_unknown_item_kind_gives_a_row_with_no_content_and_the_rows_of_a_turn_are_bounded() {
        let mut parser = running();
        let unknown = |id: usize, kind: &str| {
            json!({ "type": kind, "id": format!("u{id}"), "text": "SECRET text",
                "arguments": { "a": "SECRET" }, "status": "completed" })
        };
        let mut calls = 0;
        let mut results = 0;
        for id in 0..MAX_UNKNOWN_ITEMS_PER_TURN + 4 {
            for event in item_line(&mut parser, "item/started", "v1", unknown(id, "futureTool")) {
                let DriverEvent::ToolCall { name, input, .. } = event else {
                    panic!("{event:?}");
                };
                assert_eq!(name, format!("{UNKNOWN_ITEM_NAME} futureTool"));
                assert_eq!(input, json!({}));
                calls += 1;
            }
            for event in item_line(
                &mut parser,
                "item/completed",
                "v1",
                unknown(id, "futureTool"),
            ) {
                assert_eq!(
                    event,
                    DriverEvent::ToolResult {
                        id: format!("u{id}"),
                        ok: true,
                        summary: "completed".into(),
                    }
                );
                results += 1;
            }
        }
        assert_eq!(
            (calls, results),
            (MAX_UNKNOWN_ITEMS_PER_TURN, MAX_UNKNOWN_ITEMS_PER_TURN)
        );
        // The other kinds have their own bound.
        let more = item_line(
            &mut parser,
            "item/started",
            "v1",
            json!({ "type": "sleep", "id": "s", "durationMs": 1 }),
        );
        assert_eq!(more.len(), 1);
        // The next turn has its own bound. A long kind is cut in the name.
        parser
            .on_notification("turn/completed", &completed("v1", "completed", Value::Null))
            .unwrap();
        parser
            .on_turn_start_result(&input("in-2"), &json!({ "turn": { "id": "v2" } }))
            .unwrap();
        parser
            .on_notification("turn/started", &started("v2"))
            .unwrap();
        let long = "k".repeat(500);
        let events = item_line(&mut parser, "item/started", "v2", unknown(99, &long));
        let [DriverEvent::ToolCall { name, .. }] = events.as_slice() else {
            panic!("{events:?}");
        };
        assert_eq!(name, &format!("{UNKNOWN_ITEM_NAME} {}", "k".repeat(64)));
        // An item of a turn that is not active gives no row.
        assert_eq!(
            item_line(&mut parser, "item/started", "v1", unknown(100, "x")),
            vec![]
        );
        assert!(!format!("{:?}", parser.open_tools).contains("SECRET"));
        // #374 review (P3-1): a control character of a kind becomes `?`.
        let events = item_line(
            &mut parser,
            "item/started",
            "v2",
            unknown(101, "evil\u{1b}[31m\nkind\u{7}"),
        );
        let [DriverEvent::ToolCall { name, .. }] = events.as_slice() else {
            panic!("{events:?}");
        };
        assert_eq!(name, &format!("{UNKNOWN_ITEM_NAME} evil?[31m?kind?"));
    }

    /// #374 review (P3-4): a flood of items of the other kinds in one turn
    /// gives at most `MAX_OTHER_ITEMS_PER_TURN` rows; the next turn has its
    /// own bound.
    #[test]
    fn the_rows_of_the_other_kinds_in_a_turn_are_bounded() {
        let mut parser = running();
        let sleep = |id: usize| json!({ "type": "sleep", "id": format!("s{id}"), "durationMs": 1 });
        let mut rows = 0;
        for id in 0..MAX_OTHER_ITEMS_PER_TURN + 5 {
            rows += item_line(&mut parser, "item/started", "v1", sleep(id)).len();
            item_line(&mut parser, "item/completed", "v1", sleep(id));
        }
        assert_eq!(rows, MAX_OTHER_ITEMS_PER_TURN);
        parser
            .on_notification("turn/completed", &completed("v1", "completed", Value::Null))
            .unwrap();
        parser
            .on_turn_start_result(&input("in-2"), &json!({ "turn": { "id": "v2" } }))
            .unwrap();
        parser
            .on_notification("turn/started", &started("v2"))
            .unwrap();
        assert_eq!(
            item_line(&mut parser, "item/started", "v2", sleep(0)).len(),
            1
        );
    }

    /// #374 review (P1-1, P2-1): each text of the input and of the result is
    /// redacted before its cut, so that a cut never leaves a part of a member
    /// token; each text is cut at a character boundary; the receivers are
    /// bounded.
    #[test]
    fn the_texts_of_the_other_kinds_are_redacted_then_cut() {
        // The cut of `OTHER_TEXT_MAX_BYTES` falls 40 characters into the
        // token, in the two forms of the token path.
        for path in ["/mcp/", "\\/mcp\\/"] {
            let url = format!("http://127.0.0.1:1{path}");
            let pad = "x".repeat(OTHER_TEXT_MAX_BYTES - url.len() - 40);
            let long = format!("{pad}{url}{TOKEN}");
            let mut parser = running();
            let mut events = item_line(
                &mut parser,
                "item/started",
                "v1",
                json!({ "type": "webSearch", "id": "w", "query": long, "action": null }),
            );
            events.extend(item_line(
                &mut parser,
                "item/completed",
                "v1",
                json!({ "type": "webSearch", "id": "w", "query": "",
                    "action": { "type": "openPage", "url": long } }),
            ));
            // A status in a summary (64 bytes) and an unknown kind in a name.
            let status = format!("{}{url}{TOKEN}", "s".repeat(64 - url.len() - 20));
            for (id, kind) in [("c", "collabAgentToolCall"), ("u", long.as_str())] {
                let item = json!({ "type": kind, "id": id, "tool": "wait", "status": status });
                events.extend(item_line(&mut parser, "item/started", "v1", item.clone()));
                events.extend(item_line(&mut parser, "item/completed", "v1", item));
            }
            assert_eq!(events.len(), 6, "{events:?}");
            let shown = format!("{events:?}");
            assert!(!shown.contains(&TOKEN[..12]), "{shown}");
            assert!(
                shown.contains(crate::bus_mcp::tokens::TOKEN_MARK),
                "{shown}"
            );
        }

        // A long text is cut: the input of each kind and the result.
        let mut parser = running();
        let long = "p".repeat(3 * OTHER_TEXT_MAX_BYTES);
        let cut_text = format!("{}…", "p".repeat(OTHER_TEXT_MAX_BYTES));
        let events = item_line(
            &mut parser,
            "item/started",
            "v1",
            json!({ "type": "subAgentActivity", "id": "a", "kind": long,
                "agentPath": long, "agentThreadId": long }),
        );
        let [DriverEvent::ToolCall { input, .. }] = events.as_slice() else {
            panic!("{events:?}");
        };
        for key in ["kind", "agentPath", "agentThreadId"] {
            assert_eq!(input[key], json!(cut_text), "{key}");
        }
        for (kind, key) in [
            ("imageView", "path"),
            ("dynamicToolCall", "namespace"),
            ("functionCallOutput", "name"),
            ("webSearch", "query"),
        ] {
            let events = item_line(
                &mut parser,
                "item/started",
                "v1",
                json!({ "type": kind, "id": format!("{kind}-1"), key: long }),
            );
            let [DriverEvent::ToolCall { input, .. }] = events.as_slice() else {
                panic!("{events:?}");
            };
            assert_eq!(input[key], json!(cut_text), "{kind}");
        }

        // The cut falls inside a character of two bytes: it moves back to
        // the start of that character.
        let odd = format!("a{}", "é".repeat(OTHER_TEXT_MAX_BYTES));
        let events = item_line(
            &mut parser,
            "item/started",
            "v1",
            json!({ "type": "imageView", "id": "odd", "path": odd }),
        );
        let [DriverEvent::ToolCall { input, .. }] = events.as_slice() else {
            panic!("{events:?}");
        };
        let path = input["path"].as_str().unwrap();
        assert_eq!(
            path,
            format!("a{}…", "é".repeat(OTHER_TEXT_MAX_BYTES / 2 - 1))
        );

        // At most `MAX_RECEIVERS` receivers, in the input and in the result.
        let ids: Vec<String> = (0..MAX_RECEIVERS + 10).map(|n| format!("t-{n}")).collect();
        let collab = |status: &str| {
            json!({ "type": "collabAgentToolCall", "id": "many", "tool": "wait",
                "status": status, "receiverThreadIds": ids })
        };
        let mut events = item_line(&mut parser, "item/started", "v1", collab("inProgress"));
        events.extend(item_line(
            &mut parser,
            "item/completed",
            "v1",
            collab("completed"),
        ));
        let [
            DriverEvent::ToolCall { input, .. },
            DriverEvent::ToolResult { summary, .. },
        ] = events.as_slice()
        else {
            panic!("{events:?}");
        };
        assert_eq!(input["receivers"].as_array().unwrap().len(), MAX_RECEIVERS);
        assert_eq!(
            summary,
            &format!("completed\nreceivers: {}", ids[..MAX_RECEIVERS].join(", "))
        );
    }

    /// #374 review (P3-5): a hosted web search with the ID `""` still gives
    /// a row, with an ID of the parser that its result takes back.
    #[test]
    fn a_web_search_with_no_id_still_gives_a_row() {
        let mut parser = running();
        let search = |query: &str, action: Value| json!({ "type": "webSearch", "id": "", "query": query, "action": action });
        let mut events = item_line(&mut parser, "item/started", "v1", search("", Value::Null));
        events.extend(item_line(
            &mut parser,
            "item/completed",
            "v1",
            search("q", json!({ "type": "search", "query": "q" })),
        ));
        let [
            DriverEvent::ToolCall { id: call, name, .. },
            DriverEvent::ToolResult {
                id: result,
                summary,
                ..
            },
        ] = events.as_slice()
        else {
            panic!("{events:?}");
        };
        assert_eq!(name, "webSearch");
        assert!(call.starts_with(ANONYMOUS_SEARCH_ID), "{call}");
        assert_eq!(call, result);
        assert_eq!(summary, "search: q");
        assert!(parser.open_tools.is_empty());
        // A completed search with no ID and no started one gives nothing.
        assert_eq!(
            item_line(
                &mut parser,
                "item/completed",
                "v1",
                search("q", Value::Null)
            ),
            vec![]
        );
        // An empty ID of another kind is still an error.
        let line = json!({ "method": "item/started", "params": { "threadId": "t",
            "turnId": "v1", "item": { "type": "imageView", "id": "", "path": "/p" } } })
        .to_string();
        let Ok(Incoming::Notification { method, params }) = parse_line(&line) else {
            panic!("not a notification");
        };
        assert!(parser.on_notification(&method, &params).is_err());
    }

    #[test]
    fn a_known_notification_with_an_unknown_shape_is_an_error_and_keeps_the_state() {
        let mut parser = running();
        for (method, params) in [
            ("turn/started", json!({ "threadId": "t" })),
            ("turn/completed", json!({ "turn": { "id": "v1" } })),
            (
                "turn/completed",
                json!({ "turn": { "id": "v1", "status": "paused" } }),
            ),
            (
                "item/agentMessage/delta",
                json!({ "turnId": "v1", "delta": 7 }),
            ),
            ("item/agentMessage/delta", json!({ "delta": "x" })),
            ("item/started", json!({ "turnId": "v1", "item": "x" })),
            (
                "item/started",
                json!({ "turnId": "v1", "item": { "id": "x" } }),
            ),
            (
                "item/started",
                json!({ "turnId": "v1",
                "item": { "type": "commandExecution", "id": "c" } }),
            ),
            (
                "item/started",
                json!({ "turnId": "v1",
                "item": { "type": "mcpToolCall", "id": "c", "server": "room" } }),
            ),
            (
                "item/started",
                json!({ "turnId": "v1",
                "item": { "type": "fileChange", "changes": [] } }),
            ),
            (
                "item/completed",
                json!({ "item": { "type": "commandExecution" } }),
            ),
            (
                "thread/tokenUsage/updated",
                json!({ "tokenUsage": { "last": {} } }),
            ),
            ("thread/tokenUsage/updated", json!({ "tokenUsage": 3 })),
            (
                "thread/tokenUsage/updated",
                json!({ "tokenUsage": { "last": {
                "totalTokens": 1, "inputTokens": 1, "outputTokens": 0 },
                "modelContextWindow": "big" } }),
            ),
            ("error", json!({ "error": { "message": "x" } })),
            ("error", json!({ "willRetry": false })),
            (
                "error",
                json!({ "error": { "message": 1 }, "willRetry": false }),
            ),
        ] {
            let result = parser.on_notification(method, &params);
            assert!(
                matches!(result, Err(ProtocolError::Shape { .. })),
                "{method} {params}: {result:?}"
            );
        }
        assert_eq!(parser.active_turn(), Some(&turn("turn-1")));
        assert_eq!(
            parser.on_notification("turn/completed", &completed("v1", "completed", Value::Null)),
            Ok(vec![DriverEvent::TurnCompleted {
                turn_id: turn("turn-1"),
                stop: StopReason::Completed,
                inputs: vec![input("in-1")],
            }])
        );
    }

    #[test]
    fn a_turn_start_result_with_no_turn_id_is_an_error() {
        let mut parser = counter_parser();
        for result in [
            json!({}),
            json!({ "turn": {} }),
            json!({ "turn": { "id": "" } }),
            json!(3),
        ] {
            assert!(
                parser.on_turn_start_result(&input("i"), &result).is_err(),
                "{result}"
            );
        }
    }

    #[test]
    fn turn_started_before_the_turn_start_result_keeps_the_input() {
        let mut parser = counter_parser();
        assert_eq!(
            parser.on_notification("turn/started", &started("v1")),
            Ok(vec![DriverEvent::TurnStarted {
                turn_id: turn("turn-1")
            }])
        );
        assert_eq!(
            parser.on_turn_start_result(&input("in-1"), &json!({ "turn": { "id": "v1" } })),
            Ok(turn("turn-1"))
        );
        assert_eq!(parser.active_vendor_turn(), Some("v1"));
        assert_eq!(
            parser.on_notification("turn/completed", &completed("v1", "completed", Value::Null)),
            Ok(vec![DriverEvent::TurnCompleted {
                turn_id: turn("turn-1"),
                stop: StopReason::Completed,
                inputs: vec![input("in-1")],
            }])
        );
        assert_eq!(parser.active_turn(), None);
    }

    #[test]
    fn a_repeated_turn_started_gives_one_event_and_another_turn_waits_for_the_active_turn() {
        let mut parser = running();
        assert_eq!(
            parser.on_notification("turn/started", &started("v1")),
            Ok(vec![])
        );
        // Kept, with no event and no block (#106, P2-1).
        assert_eq!(
            parser.on_notification("turn/started", &started("v2")),
            Ok(vec![])
        );
        assert!(!parser.is_blocked());
        assert_eq!(parser.active_vendor_turn(), Some("v1"));
        // Its delta has no turn yet.
        assert_eq!(
            parser.on_notification("item/agentMessage/delta", &delta("v2", "early")),
            Ok(vec![])
        );
        // The end of the active turn starts it.
        assert_eq!(
            parser.on_notification("turn/completed", &completed("v1", "completed", Value::Null)),
            Ok(vec![
                DriverEvent::TurnCompleted {
                    turn_id: turn("turn-1"),
                    stop: StopReason::Completed,
                    inputs: vec![input("in-1")],
                },
                DriverEvent::TurnStarted {
                    turn_id: turn("turn-2")
                },
            ])
        );
        assert_eq!(parser.active_vendor_turn(), Some("v2"));
        assert_eq!(
            parser.on_notification("item/agentMessage/delta", &delta("v2", "x")),
            Ok(vec![DriverEvent::TextDelta { text: "x".into() }])
        );
        assert_eq!(
            parser.on_notification("turn/completed", &completed("v2", "completed", Value::Null)),
            Ok(vec![DriverEvent::TurnCompleted {
                turn_id: turn("turn-2"),
                stop: StopReason::Completed,
                inputs: vec![],
            }])
        );
        assert!(!parser.is_busy());
    }

    #[test]
    fn turn_completed_of_a_turn_that_is_not_active_is_an_error() {
        let mut parser = counter_parser();
        assert!(
            parser
                .on_notification("turn/completed", &completed("v9", "completed", Value::Null))
                .is_err()
        );
        let mut parser = running();
        assert!(
            parser
                .on_notification("turn/completed", &completed("v9", "completed", Value::Null))
                .is_err()
        );
        assert_eq!(parser.active_vendor_turn(), Some("v1"));
    }

    /// #206: a turn that Codex ends `failed` with `error: null` and no
    /// `error` notification gets an `Error` with a text, so that the UI
    /// shows why it ended. A failed turn with an error text gets no second
    /// error.
    #[test]
    fn a_failed_turn_with_no_error_text_gets_an_error_event() {
        let mut parser = running();
        let events = parser
            .on_notification("turn/completed", &completed("v1", "failed", Value::Null))
            .unwrap();
        assert!(
            matches!(
                &events[..],
                [
                    DriverEvent::Error { kind: ErrorKind::Other, message, recoverable: false },
                    DriverEvent::TurnCompleted { stop: StopReason::Failed, .. },
                ] if message == FAILED_WITH_NO_TEXT
            ),
            "{events:?}"
        );
        // After an `error` notification, the end adds no error.
        let mut parser = running();
        let note = json!({ "threadId": "t", "turnId": "v1", "willRetry": false,
            "error": { "message": "the model failed", "codexErrorInfo": "other" } });
        assert_eq!(parser.on_notification("error", &note).unwrap().len(), 1);
        let events = parser
            .on_notification("turn/completed", &completed("v1", "failed", Value::Null))
            .unwrap();
        assert!(
            matches!(&events[..], [DriverEvent::TurnCompleted { .. }]),
            "{events:?}"
        );
        // A completed or interrupted turn with no error gets no error.
        for status in ["completed", "interrupted"] {
            let mut parser = running();
            let events = parser
                .on_notification("turn/completed", &completed("v1", status, Value::Null))
                .unwrap();
            assert!(
                matches!(&events[..], [DriverEvent::TurnCompleted { .. }]),
                "{events:?}"
            );
        }
    }

    #[test]
    fn a_retried_401_is_other_and_the_last_401_is_login_needed() {
        let mut parser = running();
        let info = json!({ "responseStreamDisconnected": { "httpStatusCode": 401 } });
        let retry = json!({ "threadId": "t", "turnId": "v1", "willRetry": true,
            "error": { "message": "Reconnecting... 1/5", "codexErrorInfo": info } });
        assert_eq!(
            parser.on_notification("error", &retry),
            Ok(vec![DriverEvent::Error {
                message: "Reconnecting... 1/5".into(),
                kind: ErrorKind::Other,
                recoverable: true,
            }])
        );
        // A failed turn with no `error` notification: `turn.error` gives the
        // event.
        let error = json!({ "message": "unexpected status 401",
            "codexErrorInfo": { "httpConnectionFailed": { "httpStatusCode": 401 } } });
        assert_eq!(
            parser.on_notification("turn/completed", &completed("v1", "failed", error)),
            Ok(vec![
                DriverEvent::Error {
                    message: "unexpected status 401".into(),
                    kind: ErrorKind::LoginNeeded,
                    recoverable: false,
                },
                DriverEvent::TurnCompleted {
                    turn_id: turn("turn-1"),
                    stop: StopReason::Failed,
                    inputs: vec![input("in-1")],
                },
            ])
        );
    }

    /// #217: each form of a rate or usage limit gives `RateLimited` before
    /// the `TurnCompleted { Failed }`. The lines are built from the schema of
    /// 0.158.0 and the text of #206: no recording has a limit.
    #[test]
    fn each_limit_form_gives_rate_limited_before_the_failed_end() {
        let limited = ErrorKind::RateLimited { resets_at: None };
        let text_429 = "exceeded retry limit, last status: 429 Too Many Requests";
        for (message, info) in [
            ("usage limit", json!("usageLimitExceeded")),
            ("usage limit", json!({ "usageLimitExceeded": {} })),
            ("rate limit", json!("rateLimitExceeded")),
            ("rate limit", json!({ "rateLimitExceeded": null })),
            (
                "m",
                json!({ "responseTooManyFailedAttempts": { "httpStatusCode": 429 } }),
            ),
            // The text of #206 alone, with no known `codexErrorInfo`.
            (text_429, json!("other")),
            (text_429, Value::Null),
            ("EXCEEDED RETRY LIMIT, LAST STATUS: 429", json!("other")),
        ] {
            // The final `error` notification, then the end with the same
            // `turn.error`: one error, then the end.
            let mut parser = running();
            let error = json!({ "message": message, "codexErrorInfo": info });
            let note = json!({ "threadId": "t", "turnId": "v1", "willRetry": false,
                "error": error });
            let mut events = parser.on_notification("error", &note).unwrap();
            events.extend(
                parser
                    .on_notification("turn/completed", &completed("v1", "failed", error.clone()))
                    .unwrap(),
            );
            assert_eq!(
                events,
                [
                    DriverEvent::Error {
                        message: message.into(),
                        kind: limited,
                        recoverable: false,
                    },
                    DriverEvent::TurnCompleted {
                        turn_id: turn("turn-1"),
                        stop: StopReason::Failed,
                        inputs: vec![input("in-1")],
                    },
                ],
                "{info}"
            );
            // Only `turn.error`, with no `error` notification.
            let mut parser = running();
            let events = parser
                .on_notification("turn/completed", &completed("v1", "failed", error))
                .unwrap();
            assert!(
                matches!(
                    &events[..],
                    [
                        DriverEvent::Error { kind, recoverable: false, .. },
                        DriverEvent::TurnCompleted { stop: StopReason::Failed, .. },
                    ] if *kind == limited
                ),
                "{info}: {events:?}"
            );
        }
    }

    /// #466 (b), the second live recording of 24 December 2026 (codex-cli
    /// 0.177.4, the lines of `codex-0.177.4/app-server-plan/lines.jsonl`, IDs
    /// zeroed, times 0): with `tools.update_plan.enabled`, the agent calls
    /// `update_plan`. The CLI sends one `turn/plan/updated` and no item for the
    /// call. The replay goes through `parse_line` (the pruned parse of
    /// `PARAMS`) and gives one `Plan` with the three steps, no explanation,
    /// then the text and one `TurnCompleted`. Each method of the lines is a
    /// known method.
    #[test]
    fn the_recorded_plan_update_gives_one_plan_event() {
        let path = fixtures_root().join("codex-0.177.4/app-server-plan/lines.jsonl");
        let text = fs::read_to_string(&path).unwrap();
        assert_eq!(personal_data_in(&text), None);
        for (item, joined) in joined_deltas(&text) {
            assert_eq!(personal_data_in(&joined), None, "{item}");
        }
        let mut parser = counter_parser();
        let mut events = Vec::new();
        for line in text.lines() {
            match parse_line(line).unwrap() {
                Incoming::Response {
                    result: Ok(result), ..
                } => {
                    parser
                        .on_turn_start_result(&input("in-1"), &result)
                        .unwrap();
                }
                Incoming::Notification { method, params } => {
                    assert!(
                        matches!(
                            method.as_str(),
                            "turn/started"
                                | "turn/completed"
                                | "item/agentMessage/delta"
                                | "item/started"
                                | "item/completed"
                                | "thread/tokenUsage/updated"
                                | "turn/plan/updated"
                        ) || is_known_without_event(&method),
                        "{method}"
                    );
                    events.extend(parser.on_notification(&method, &params).unwrap());
                }
                other => panic!("{other:?}"),
            }
        }
        let plans: Vec<&DriverEvent> = events
            .iter()
            .filter(|event| matches!(event, DriverEvent::Plan { .. }))
            .collect();
        let [DriverEvent::Plan { explanation, steps }] = &plans[..] else {
            panic!("{events:?}");
        };
        assert_eq!(*explanation, None);
        assert_eq!(
            steps
                .iter()
                .map(|step| (step.step.as_str(), step.status))
                .collect::<Vec<_>>(),
            [
                ("Choose a haiku theme", PlanStatus::Completed),
                ("Draft three lines", PlanStatus::InProgress),
                ("Check the syllables", PlanStatus::Pending),
            ]
        );
        assert!(
            !events
                .iter()
                .any(|event| matches!(event, DriverEvent::ToolCall { .. })),
            "{events:?}"
        );
        assert!(events.contains(&DriverEvent::TextDelta {
            text: "done".into()
        }));
        let completed: Vec<&DriverEvent> = events
            .iter()
            .filter(|event| matches!(event, DriverEvent::TurnCompleted { .. }))
            .collect();
        assert!(
            matches!(
                completed[..],
                [DriverEvent::TurnCompleted {
                    stop: StopReason::Completed,
                    ..
                }]
            ),
            "{events:?}"
        );
    }

    /// M4, the L5 run of 15 December 2026 (codex-cli 0.177.4, the recorded
    /// lines of `codex-0.177.4/api-key-refused/lines.jsonl`, IDs zeroed): an
    /// API key whose account has no quota gives `usageLimitExceeded` with
    /// "Quota exceeded. Check your plan and billing details.". On the
    /// API-key route it is `LoginNeeded` with the text of the key, one time
    /// (the `turn/completed` error repeats it). On the subscription route it
    /// stays `RateLimited`.
    #[test]
    fn a_quota_refusal_on_the_key_route_is_a_refusal_of_the_key() {
        const ZERO: &str = "00000000-0000-0000-0000-000000000000";
        let path = fixtures_root().join("codex-0.177.4/api-key-refused/lines.jsonl");
        let lines: Vec<Value> = fs::read_to_string(&path)
            .unwrap()
            .lines()
            .map(|line| serde_json::from_str(line).unwrap())
            .collect();
        assert_eq!(lines.len(), 2);
        for key_route in [true, false] {
            let mut parser = counter_parser();
            parser.set_key_route(key_route);
            parser
                .on_turn_start_result(&input("in-1"), &json!({ "turn": { "id": ZERO } }))
                .unwrap();
            parser
                .on_notification("turn/started", &started(ZERO))
                .unwrap();
            let mut events = Vec::new();
            for line in &lines {
                events.extend(
                    parser
                        .on_notification(line["method"].as_str().unwrap(), &line["params"])
                        .unwrap(),
                );
            }
            let errors: Vec<&DriverEvent> = events
                .iter()
                .filter(|event| matches!(event, DriverEvent::Error { .. }))
                .collect();
            assert_eq!(errors.len(), 1, "{key_route}: {events:?}");
            let DriverEvent::Error {
                kind,
                message,
                recoverable,
            } = errors[0]
            else {
                unreachable!()
            };
            assert!(!recoverable);
            if key_route {
                assert_eq!(*kind, ErrorKind::ApiKeyRefused);
                assert_eq!(
                    message,
                    "The OpenAI API accepted your API key, but its account has no credit or quota \
                     left (Quota exceeded. Check your plan and billing details). Add credit to \
                     that account or raise its quota, or log in with your ChatGPT subscription \
                     (`codex login`), then click Retry. To stop using the key, turn off 'Use my \
                     API key' in Settings, Providers."
                );
            } else {
                assert_eq!(*kind, ErrorKind::RateLimited { resets_at: None });
            }
            assert!(matches!(
                events.last(),
                Some(DriverEvent::TurnCompleted {
                    stop: StopReason::Failed,
                    ..
                })
            ));
        }
        // A limit in a retry stays `Other` also on the key route.
        let mut parser = running();
        parser.set_key_route(true);
        let retry = json!({ "threadId": "t", "turnId": "v1", "willRetry": true,
            "error": { "message": "m", "codexErrorInfo": "usageLimitExceeded" } });
        assert!(matches!(
            &parser.on_notification("error", &retry).unwrap()[..],
            [DriverEvent::Error {
                kind: ErrorKind::Other,
                recoverable: true,
                ..
            }]
        ));
        // A refused key (HTTP 401; the spike #32 text of `codex exec`, with a
        // fake masked key): on the key route the text of the app only, never
        // the vendor text with its masked key; on the subscription route the
        // login error of M1.
        let refused = |key_route: bool| {
            let mut parser = running();
            parser.set_key_route(key_route);
            let error = json!({ "threadId": "t", "turnId": "v1", "willRetry": false,
                "error": { "message": "unexpected status 401 Unauthorized: Incorrect API key \
                    provided: sk-INVAL*******e-32. auth error code: invalid_api_key",
                    "codexErrorInfo": { "httpConnectionFailed": { "httpStatusCode": 401 } } } });
            parser.on_notification("error", &error).unwrap()
        };
        let events = refused(true);
        let [
            DriverEvent::Error {
                kind,
                message,
                recoverable: false,
            },
        ] = &events[..]
        else {
            panic!("{events:?}")
        };
        assert_eq!(*kind, ErrorKind::ApiKeyRefused);
        assert!(
            message.starts_with("The OpenAI API refused your API key (HTTP 401)"),
            "{message}"
        );
        assert!(
            !message.contains("sk-") && !message.contains("***"),
            "{message}"
        );
        assert!(matches!(
            &refused(false)[..],
            [DriverEvent::Error {
                kind: ErrorKind::LoginNeeded,
                ..
            }]
        ));
        // A rate limit (not a quota) stays `RateLimited` on the key route.
        let mut parser = running();
        parser.set_key_route(true);
        let limit = json!({ "threadId": "t", "turnId": "v1", "willRetry": false,
            "error": { "message": "m", "codexErrorInfo": "rateLimitExceeded" } });
        assert!(matches!(
            &parser.on_notification("error", &limit).unwrap()[..],
            [DriverEvent::Error {
                kind: ErrorKind::RateLimited { .. },
                ..
            }]
        ));
    }

    /// #217: a limit in a retry is not final, and a limit error of a turn
    /// that ended does not go to the next turn.
    #[test]
    fn a_retried_limit_is_other_and_a_late_limit_gives_nothing() {
        let mut parser = running();
        let retry = json!({ "threadId": "t", "turnId": "v1", "willRetry": true,
            "error": { "message": "Reconnecting... 1/5",
                "codexErrorInfo": { "responseStreamDisconnected": { "httpStatusCode": 429 } } } });
        assert_eq!(
            parser.on_notification("error", &retry),
            Ok(vec![DriverEvent::Error {
                message: "Reconnecting... 1/5".into(),
                kind: ErrorKind::Other,
                recoverable: true,
            }])
        );
        parser
            .on_notification("turn/completed", &completed("v1", "completed", Value::Null))
            .unwrap();
        let late = json!({ "threadId": "t", "turnId": "v1", "willRetry": false,
            "error": { "message": "m", "codexErrorInfo": "usageLimitExceeded" } });
        assert_eq!(parser.on_notification("error", &late), Ok(Vec::new()));
    }

    /// #217: the reset time is the latest `resetsAt` of the full windows of
    /// `account/rateLimits/updated`, in milliseconds. The params are built
    /// from the recorded shape below the limit (fixture `app-server`).
    #[test]
    fn the_reset_time_comes_only_from_a_full_window() {
        let limits = |primary: Value, secondary: Value| {
            json!({ "rateLimits": { "limitId": "codex", "primary": primary,
                "secondary": secondary, "planType": "PLAN", "rateLimitReachedType": null } })
        };
        let window = |used: f64, resets: i64| json!({ "usedPercent": used, "windowDurationMins": 300, "resetsAt": resets });
        // The recorded notification: no window is full.
        let recorded: Value = stdout_lines(&run_dir("app-server"))
            .iter()
            .map(|line| serde_json::from_str::<Value>(line).unwrap())
            .find(|line| line["method"] == "account/rateLimits/updated")
            .unwrap();
        assert_eq!(rate_limit_reset(&recorded["params"]), None);
        for (params, expected) in [
            (
                limits(window(100.0, 1_800_000_000), Value::Null),
                Some(1_800_000_000_000),
            ),
            (
                limits(window(100.0, 1_800_000_000), window(100.0, 1_800_500_000)),
                Some(1_800_500_000_000),
            ),
            (
                limits(window(40.0, 1_800_000_000), window(100.0, 1_800_500_000)),
                Some(1_800_500_000_000),
            ),
            (limits(window(99.5, 1_800_000_000), Value::Null), None),
            (limits(Value::Null, Value::Null), None),
            (json!({}), None),
            (
                limits(
                    json!({ "usedPercent": 100, "resetsAt": "soon" }),
                    Value::Null,
                ),
                None,
            ),
        ] {
            assert_eq!(rate_limit_reset(&params), expected, "{params}");
        }
        // `with_reset` sets only a missing reset time of `RateLimited`.
        let error = |kind| DriverEvent::Error {
            message: "m".into(),
            kind,
            recoverable: false,
        };
        assert_eq!(
            with_reset(error(ErrorKind::RateLimited { resets_at: None }), Some(5)),
            error(ErrorKind::RateLimited { resets_at: Some(5) })
        );
        assert_eq!(
            with_reset(
                error(ErrorKind::RateLimited { resets_at: Some(7) }),
                Some(5)
            ),
            error(ErrorKind::RateLimited { resets_at: Some(7) })
        );
        assert_eq!(
            with_reset(error(ErrorKind::Other), Some(5)),
            error(ErrorKind::Other)
        );
    }

    #[test]
    fn an_error_that_is_not_401_is_other() {
        let mut parser = running();
        for info in [
            json!("other"),
            json!({ "httpConnectionFailed": { "httpStatusCode": 500 } }),
            Value::Null,
        ] {
            let params = json!({ "turnId": "v1", "willRetry": false,
                "error": { "message": "m", "codexErrorInfo": info } });
            let events = parser.on_notification("error", &params).unwrap();
            assert!(
                matches!(
                    events[..],
                    [DriverEvent::Error {
                        kind: ErrorKind::Other,
                        ..
                    }]
                ),
                "{events:?}"
            );
        }
        // The same message in `turn.error` gives no second event.
        let events = parser
            .on_notification(
                "turn/completed",
                &completed("v1", "failed", json!({ "message": "m" })),
            )
            .unwrap();
        assert!(
            matches!(events[..], [DriverEvent::TurnCompleted { .. }]),
            "{events:?}"
        );
    }

    #[test]
    fn a_failed_turn_with_an_error_of_no_known_shape_still_completes() {
        let mut parser = running();
        let events = parser
            .on_notification(
                "turn/completed",
                &completed("v1", "failed", json!({ "code": 1 })),
            )
            .unwrap();
        assert_eq!(
            events,
            [
                DriverEvent::Error {
                    message: "the turn failed".into(),
                    kind: ErrorKind::Other,
                    recoverable: false,
                },
                DriverEvent::TurnCompleted {
                    turn_id: turn("turn-1"),
                    stop: StopReason::Failed,
                    inputs: vec![input("in-1")],
                },
            ]
        );
    }

    #[test]
    fn error_texts_and_tool_summaries_hold_no_bus_token() {
        let url = format!("http://127.0.0.1:54810/mcp/{TOKEN}");
        let mut parser = running();
        let mut events = parser
            .on_notification(
                "error",
                &json!({ "turnId": "v1", "willRetry": true,
                "error": { "message": format!("MCP server failed: {url}") } }),
            )
            .unwrap();
        parser
            .on_notification(
                "item/started",
                &json!({ "turnId": "v1", "item": {
                "type": "mcpToolCall", "id": "m1", "server": "room", "tool": "send",
                "arguments": {} } }),
            )
            .unwrap();
        events.extend(
            parser
                .on_notification(
                    "item/completed",
                    &json!({ "turnId": "v1", "item": {
                    "type": "mcpToolCall", "id": "m1", "status": "failed",
                    "error": { "message": format!("call to {url} failed") } } }),
                )
                .unwrap(),
        );
        events.extend(
            parser
                .on_notification(
                    "turn/completed",
                    &completed(
                        "v1",
                        "failed",
                        json!({ "message": format!("turn failed at {url}") }),
                    ),
                )
                .unwrap(),
        );
        let text = format!("{events:?}");
        assert!(!text.contains(TOKEN), "{text}");
        assert_eq!(text.matches("/mcp/<token>").count(), 3, "{text}");
    }

    /// Issue #361 (F18 of the review): the input of a tool call holds no
    /// bus token: a command, the arguments of an MCP tool, a file change.
    #[test]
    fn tool_inputs_hold_no_bus_token() {
        let url = format!("http://127.0.0.1:54810/mcp/{TOKEN}");
        let mut parser = running();
        let mut events = Vec::new();
        for item in [
            json!({ "type": "commandExecution", "id": "c1", "command": format!("curl {url}"),
                "cwd": "/w" }),
            json!({ "type": "mcpToolCall", "id": "m1", "server": "room", "tool": "send",
                "arguments": { "body": format!("see {url}"), "to": [url.clone()] } }),
            json!({ "type": "fileChange", "id": "f1",
                "changes": [{ "path": "/w/a.json", "kind": { "type": "add" },
                    "diff": format!("{{\"url\":\"{url}\"}}") }] }),
        ] {
            events.extend(
                parser
                    .on_notification("item/started", &json!({ "turnId": "v1", "item": item }))
                    .unwrap(),
            );
        }
        assert_eq!(events.len(), 3, "{events:?}");
        let text = format!("{events:?}");
        assert!(!text.contains(TOKEN), "{text}");
        assert_eq!(text.matches("/mcp/<token>").count(), 4, "{text}");
    }

    #[test]
    fn a_tool_result_with_no_tool_call_gives_no_event() {
        let mut parser = running();
        let done = command_item("v1", "c9", json!({ "status": "completed", "exitCode": 0 }));
        assert_eq!(parser.on_notification("item/completed", &done), Ok(vec![]));
        // A tool item of a turn that is not active gives no call, and then no
        // result.
        let other = command_item("v0", "c8", json!({}));
        assert_eq!(parser.on_notification("item/started", &other), Ok(vec![]));
        assert_eq!(parser.on_notification("item/completed", &other), Ok(vec![]));
    }

    #[test]
    fn a_tool_result_comes_one_time() {
        let mut parser = running();
        let start = command_item("v1", "c1", json!({}));
        assert_eq!(
            parser
                .on_notification("item/started", &start)
                .unwrap()
                .len(),
            1
        );
        assert_eq!(parser.on_notification("item/started", &start), Ok(vec![]));
        let done = command_item(
            "v1",
            "c1",
            json!({ "status": "completed", "exitCode": 0,
            "aggregatedOutput": "" }),
        );
        assert_eq!(
            parser.on_notification("item/completed", &done),
            Ok(vec![DriverEvent::ToolResult {
                id: "c1".into(),
                ok: true,
                summary: "exit code 0".into(),
            }])
        );
        assert_eq!(parser.on_notification("item/completed", &done), Ok(vec![]));
    }

    #[test]
    fn file_change_items_give_a_call_with_the_changes_and_a_result_with_the_paths() {
        let mut parser = running();
        let changes = json!([{ "path": "/w/a.txt", "kind": { "type": "add" }, "diff": "x\n" },
            { "path": "/w/b.txt", "kind": { "type": "update" }, "diff": "" }]);
        let item = |status: &str| {
            json!({ "turnId": "v1", "item": {
            "type": "fileChange", "id": "f1", "status": status, "changes": changes } })
        };
        assert_eq!(
            parser.on_notification("item/started", &item("inProgress")),
            Ok(vec![DriverEvent::ToolCall {
                id: "f1".into(),
                name: "fileChange".into(),
                input: json!({ "changes": changes }),
            }])
        );
        assert_eq!(
            parser.on_notification("item/completed", &item("declined")),
            Ok(vec![DriverEvent::ToolResult {
                id: "f1".into(),
                ok: false,
                summary: "/w/a.txt\n/w/b.txt".into(),
            }])
        );
    }

    #[test]
    fn a_declined_command_and_an_mcp_error_result_are_not_ok() {
        let mut parser = running();
        parser
            .on_notification("item/started", &command_item("v1", "c1", json!({})))
            .unwrap();
        assert_eq!(
            parser.on_notification(
                "item/completed",
                &command_item(
                    "v1",
                    "c1",
                    json!({ "status": "declined", "exitCode": null })
                )
            ),
            Ok(vec![DriverEvent::ToolResult {
                id: "c1".into(),
                ok: false,
                summary: "declined".into(),
            }])
        );
        let mcp = |status: &str, result: Value| {
            json!({ "turnId": "v1", "item": {
            "type": "mcpToolCall", "id": "m1", "server": "room", "tool": "send",
            "status": status, "error": null, "result": result } })
        };
        parser
            .on_notification("item/started", &mcp("inProgress", Value::Null))
            .unwrap();
        assert_eq!(
            parser.on_notification(
                "item/completed",
                &mcp(
                    "completed",
                    json!({ "isError": true,
                    "content": [{ "type": "text", "text": "the body is empty" }] })
                )
            ),
            Ok(vec![DriverEvent::ToolResult {
                id: "m1".into(),
                ok: false,
                summary: "the body is empty".into(),
            }])
        );
    }

    /// #490, the recording of 29 December 2026 (codex-cli 0.177.4 with
    /// `summary: "detailed"`, `codex-0.177.4/app-server-reasoning/lines.jsonl`,
    /// IDs zeroed, times 0). The replay gives each part of the summary of each
    /// `reasoning` item one time, as one new part, before the text.
    #[test]
    fn the_recorded_reasoning_gives_each_part_once() {
        let path = fixtures_root().join("codex-0.177.4/app-server-reasoning/lines.jsonl");
        let text = fs::read_to_string(&path).unwrap();
        assert_eq!(personal_data_in(&text), None);
        let mut parser = counter_parser();
        let mut events = Vec::new();
        let mut parts = Vec::new();
        for line in text.lines() {
            let value: Value = serde_json::from_str(line).unwrap();
            let item = &value["params"]["item"];
            if value["method"] == "item/completed" && item["type"] == "reasoning" {
                for part in item["summary"].as_array().unwrap() {
                    parts.push(part.as_str().unwrap().to_owned());
                }
            }
            match parse_line(line).unwrap() {
                Incoming::Response {
                    result: Ok(result), ..
                } => {
                    parser
                        .on_turn_start_result(&input("in-1"), &result)
                        .unwrap();
                }
                Incoming::Notification { method, params } => {
                    events.extend(parser.on_notification(&method, &params).unwrap());
                }
                other => panic!("{other:?}"),
            }
        }
        assert_eq!(parts.len(), 11);
        let mut expected: Vec<DriverEvent> = parts
            .into_iter()
            .map(|text| DriverEvent::ThinkingDelta {
                text,
                new_part: true,
            })
            .collect();
        for text in ["The", " integers"] {
            expected.push(DriverEvent::TextDelta { text: text.into() });
        }
        assert_eq!(events[1..events.len() - 1], expected);
        assert!(matches!(
            events.last(),
            Some(DriverEvent::TurnCompleted {
                stop: StopReason::Completed,
                ..
            })
        ));
    }

    /// #490: more deltas of one part join. The parts of the completed item
    /// count only when no delta of the item came.
    #[test]
    fn a_reasoning_item_gives_its_summary_from_the_deltas_or_from_its_end() {
        let mut parser = running();
        let delta = |item: &str, index: u64, text: &str| {
            json!({ "threadId": "t", "turnId": "v1", "itemId": item, "delta": text,
                "summaryIndex": index })
        };
        let done = |item: &str, summary: Value| {
            json!({ "threadId": "t", "turnId": "v1",
                "item": { "type": "reasoning", "id": item, "summary": summary, "content": [] } })
        };
        let mut got = Vec::new();
        for (method, params) in [
            ("item/reasoning/summaryTextDelta", delta("r1", 0, "a")),
            ("item/reasoning/summaryTextDelta", delta("r1", 0, "b")),
            ("item/reasoning/summaryTextDelta", delta("r1", 1, "c")),
            ("item/completed", done("r1", json!(["ab", "c"]))),
            ("item/reasoning/summaryTextDelta", delta("r2", 0, "d")),
            ("item/completed", done("r2", json!(["d"]))),
            ("item/completed", done("r3", json!(["e", "", "f"]))),
        ] {
            for event in parser.on_notification(method, &params).unwrap() {
                match event {
                    DriverEvent::ThinkingDelta { text, new_part } => got.push((text, new_part)),
                    other => panic!("{other:?}"),
                }
            }
        }
        let expected = [
            ("a", true),
            ("b", false),
            ("c", true),
            ("d", true),
            ("e", true),
            ("f", true),
        ];
        assert_eq!(
            got,
            expected.map(|(text, new_part)| (text.to_owned(), new_part))
        );
    }

    /// The thinking texts of `events`. Another event fails the test.
    fn thinking(parser: &mut ThreadParser, method: &str, params: &Value) -> Vec<String> {
        let events = parser.on_notification(method, params).unwrap();
        let text = |event| match event {
            DriverEvent::ThinkingDelta { text, .. } => text,
            other => panic!("{other:?}"),
        };
        events.into_iter().map(text).collect()
    }

    fn reasoning_delta(item: &str, text: &str) -> Value {
        json!({ "threadId": "t", "turnId": "v1", "itemId": item, "delta": text,
            "summaryIndex": 0 })
    }

    fn reasoning_item(item: &str, text: &str) -> Value {
        json!({ "threadId": "t", "turnId": "v1",
            "item": { "type": "reasoning", "id": item, "summary": [text], "content": [] } })
    }

    /// #490: the end of an item after the start of the next one does not
    /// repeat its text. Codex 0.177.4 does not send this order.
    #[test]
    fn a_reasoning_item_that_ends_late_gives_its_text_once() {
        let mut parser = running();
        let mut got = Vec::new();
        for (method, params) in [
            (
                "item/reasoning/summaryTextDelta",
                reasoning_delta("r1", "a"),
            ),
            (
                "item/reasoning/summaryTextDelta",
                reasoning_delta("r2", "b"),
            ),
            ("item/completed", reasoning_item("r1", "a")),
            ("item/completed", reasoning_item("r3", "c")),
            ("item/completed", reasoning_item("r2", "b")),
        ] {
            got.extend(thinking(&mut parser, method, &params));
        }
        assert_eq!(got, ["a", "b", "c"]);
    }

    /// #490: the thinking about a compaction summary is not work of the
    /// agent. It gives no event, from the deltas and from the end of an item.
    #[test]
    fn the_thinking_of_a_compaction_gives_no_event() {
        let mut parser = running();
        let compaction =
            json!({ "turnId": "v1", "item": { "type": "contextCompaction", "id": "c" } });
        let delta = "item/reasoning/summaryTextDelta";
        let none: [&str; 0] = [];
        assert_eq!(
            thinking(&mut parser, delta, &reasoning_delta("r1", "a")),
            ["a"]
        );
        let started = parser.on_notification("item/started", &compaction);
        assert_eq!(started, Ok(vec![]));
        assert_eq!(
            thinking(&mut parser, delta, &reasoning_delta("r2", "b")),
            none
        );
        for item in ["r2", "r3"] {
            let item = reasoning_item(item, "b");
            assert_eq!(thinking(&mut parser, "item/completed", &item), none);
        }
        parser
            .on_notification("item/completed", &compaction)
            .unwrap();
        assert_eq!(
            thinking(&mut parser, delta, &reasoning_delta("r4", "d")),
            ["d"]
        );
    }

    #[test]
    fn a_long_summary_is_cut_at_a_character_boundary() {
        let mut parser = running();
        parser
            .on_notification("item/started", &command_item("v1", "c1", json!({})))
            .unwrap();
        let output = "é".repeat(SUMMARY_MAX_BYTES);
        let events = parser
            .on_notification(
                "item/completed",
                &command_item(
                    "v1",
                    "c1",
                    json!({ "status": "completed", "exitCode": 0,
                    "aggregatedOutput": output }),
                ),
            )
            .unwrap();
        let [
            DriverEvent::ToolResult {
                summary, ok: true, ..
            },
        ] = &events[..]
        else {
            panic!("{events:?}")
        };
        assert!(summary.len() < SUMMARY_MAX_BYTES + 32, "{}", summary.len());
        assert!(summary.starts_with("éé"));
        assert!(
            summary.ends_with(&format!("[{} more bytes]", SUMMARY_MAX_BYTES)),
            "{summary:.40}"
        );
    }

    #[test]
    fn a_text_delta_of_a_turn_that_is_not_active_gives_no_event() {
        let mut parser = counter_parser();
        assert_eq!(
            parser.on_notification("item/agentMessage/delta", &delta("v1", "x")),
            Ok(vec![])
        );
        let mut parser = running();
        assert_eq!(
            parser.on_notification("item/agentMessage/delta", &delta("v0", "x")),
            Ok(vec![])
        );
        assert_eq!(
            parser.on_notification("item/agentMessage/delta", &delta("v1", "x")),
            Ok(vec![DriverEvent::TextDelta { text: "x".into() }])
        );
    }

    #[test]
    fn usage_with_no_window_has_none_and_a_compaction_uses_the_last_count() {
        let mut parser = running();
        assert_eq!(
            parser.on_notification("thread/tokenUsage/updated", &usage(10, Value::Null)),
            Ok(vec![DriverEvent::Usage {
                context_tokens: 10,
                context_window: None,
                input: 9,
                output: 1,
            }])
        );
        let compaction = |method: &str| json!({ "turnId": "v1", "item": { "type": "contextCompaction", "id": method } });
        assert_eq!(
            parser.on_notification("item/started", &compaction("c")),
            Ok(vec![])
        );
        assert_eq!(
            parser.on_notification("thread/tokenUsage/updated", &usage(5, json!(100))),
            Ok(vec![])
        );
        assert_eq!(
            parser.on_notification("item/completed", &compaction("c")),
            Ok(vec![DriverEvent::Compacted {
                cause: CompactionCause::Provider,
                before_tokens: Some(10),
            }])
        );
        assert_eq!(
            parser
                .on_notification("thread/tokenUsage/updated", &usage(7, json!(100)))
                .unwrap()
                .len(),
            1
        );
    }

    #[test]
    fn the_end_of_a_turn_ends_a_compaction_that_did_not_complete() {
        let mut parser = running();
        parser
            .on_notification(
                "item/started",
                &json!({ "turnId": "v1",
                "item": { "type": "contextCompaction", "id": "c" } }),
            )
            .unwrap();
        parser
            .on_notification(
                "turn/completed",
                &completed("v1", "interrupted", Value::Null),
            )
            .unwrap();
        assert_eq!(
            parser
                .on_notification("thread/tokenUsage/updated", &usage(7, json!(100)))
                .unwrap()
                .len(),
            1
        );
    }

    #[test]
    fn the_open_tool_list_has_a_limit() {
        let mut parser = running();
        for n in 0..=MAX_OPEN_TOOLS {
            let events = parser
                .on_notification(
                    "item/started",
                    &command_item("v1", &format!("c{n}"), json!({})),
                )
                .unwrap();
            assert_eq!(events.len(), 1);
        }
        assert_eq!(parser.open_tools.len(), MAX_OPEN_TOOLS);
        // The oldest item is forgotten. The newest one still gets its result.
        let done = json!({ "status": "completed", "exitCode": 0 });
        assert_eq!(
            parser.on_notification("item/completed", &command_item("v1", "c0", done.clone())),
            Ok(vec![])
        );
        let newest = format!("c{MAX_OPEN_TOOLS}");
        assert_eq!(
            parser
                .on_notification("item/completed", &command_item("v1", &newest, done))
                .unwrap()
                .len(),
            1
        );
    }

    #[test]
    fn a_parser_from_new_makes_a_new_uuid_for_each_turn() {
        let mut parser = ThreadParser::new();
        let first = parser
            .on_turn_start_result(&input("a"), &json!({ "turn": { "id": "v1" } }))
            .unwrap();
        // The same Codex turn keeps its ID.
        assert_eq!(
            parser.on_turn_start_result(&input("b"), &json!({ "turn": { "id": "v1" } })),
            Ok(first.clone())
        );
        let second = parser
            .on_turn_start_result(&input("c"), &json!({ "turn": { "id": "v2" } }))
            .unwrap();
        assert_ne!(first, second);
        assert!(uuid::Uuid::parse_str(first.as_str()).is_ok(), "{first}");
        assert!(format!("{parser:?}").starts_with("ThreadParser"));
    }

    // Issue #95: recovery, the turn guard, `unauthorized`.

    fn failed(id: &str, inputs: &[&str]) -> DriverEvent {
        DriverEvent::TurnCompleted {
            turn_id: turn(id),
            stop: StopReason::Failed,
            inputs: inputs.iter().map(|id| input(id)).collect(),
        }
    }

    #[test]
    fn an_unreadable_turn_completed_blocks_and_fail_active_turn_frees_the_thread() {
        let mut parser = running();
        assert!(!parser.is_blocked());
        let result =
            parser.on_notification("turn/completed", &completed("v1", "cancelled", Value::Null));
        assert!(result.is_err());
        assert!(parser.is_blocked());
        assert_eq!(parser.active_turn(), Some(&turn("turn-1")));
        assert_eq!(parser.fail_active_turn(), [failed("turn-1", &["in-1"])]);
        assert!(!parser.is_blocked() && !parser.has_turn());
        // A late message of the ended turn gives no event and no error.
        for (method, params) in [
            ("turn/completed", completed("v1", "completed", Value::Null)),
            ("turn/started", started("v1")),
            ("item/agentMessage/delta", delta("v1", "late")),
        ] {
            assert_eq!(
                parser.on_notification(method, &params),
                Ok(vec![]),
                "{method}"
            );
        }
        assert!(
            parser
                .on_turn_start_result(&input("late"), &json!({ "turn": { "id": "v1" } }))
                .is_err()
        );
        // The next turn of the thread works.
        assert_eq!(
            parser.on_turn_start_result(&input("in-2"), &json!({ "turn": { "id": "v2" } })),
            Ok(turn("turn-2"))
        );
        assert_eq!(
            parser.on_notification("turn/started", &started("v2")),
            Ok(vec![DriverEvent::TurnStarted {
                turn_id: turn("turn-2")
            }])
        );
        assert_eq!(
            parser.on_notification("item/agentMessage/delta", &delta("v2", "ok")),
            Ok(vec![DriverEvent::TextDelta { text: "ok".into() }])
        );
        assert_eq!(
            parser.on_notification("turn/completed", &completed("v2", "completed", Value::Null)),
            Ok(vec![DriverEvent::TurnCompleted {
                turn_id: turn("turn-2"),
                stop: StopReason::Completed,
                inputs: vec![input("in-2")],
            }])
        );
    }

    #[test]
    fn each_error_that_can_leave_a_turn_stuck_blocks_the_thread() {
        // A turn/completed with no status or no turn ID while a turn runs.
        for params in [
            json!({ "turn": { "id": "v1" } }),
            json!({ "turn": { "status": "completed" } }),
            json!({}),
        ] {
            let mut parser = running();
            assert!(parser.on_notification("turn/completed", &params).is_err());
            assert!(parser.is_blocked(), "{params}");
            assert_eq!(parser.fail_active_turn(), [failed("turn-1", &["in-1"])]);
        }
        // The waiting turn ends with no turn/started.
        let mut parser = counter_parser();
        parser
            .on_turn_start_result(&input("in-1"), &json!({ "turn": { "id": "v1" } }))
            .unwrap();
        assert!(
            parser
                .on_notification("turn/completed", &completed("v1", "completed", Value::Null))
                .is_err()
        );
        assert!(parser.is_blocked());
        assert_eq!(
            parser.fail_active_turn(),
            [
                DriverEvent::TurnStarted {
                    turn_id: turn("turn-1")
                },
                failed("turn-1", &["in-1"])
            ]
        );
        // An error that leaves no turn stuck does not block.
        let mut parser = running();
        for (method, params) in [
            ("turn/completed", completed("v9", "cancelled", Value::Null)),
            ("turn/completed", completed("v9", "completed", Value::Null)),
            ("item/agentMessage/delta", json!({ "delta": 1 })),
            ("thread/tokenUsage/updated", json!({})),
            ("error", json!({})),
            ("turn/started", json!({})),
        ] {
            assert!(parser.on_notification(method, &params).is_err(), "{method}");
            assert!(!parser.is_blocked(), "{method} {params}");
        }
        let mut idle = counter_parser();
        assert!(idle.on_notification("turn/completed", &json!({})).is_err());
        assert!(!idle.is_blocked());
    }

    fn error_of(vendor: &str, info: Value) -> Value {
        json!({ "turnId": vendor, "willRetry": false,
            "error": { "message": "m", "codexErrorInfo": info } })
    }

    fn stale(vendor: &str, started: bool) -> StaleTurn {
        StaleTurn {
            vendor: vendor.into(),
            started,
        }
    }

    /// Review of #100, P2-1: a turn that started while another turn ran is
    /// not lost at a forced end. It becomes a stale turn and gets
    /// `turn/interrupt`, and the next `prompt` waits for its end.
    #[test]
    fn a_forced_end_keeps_each_codex_turn_as_stale_until_codex_ends_it() {
        let mut parser = running();
        parser
            .on_notification("turn/started", &started("v2"))
            .unwrap();
        assert_eq!(parser.fail_active_turn(), [failed("turn-1", &["in-1"])]);
        assert!(!parser.has_turn());
        assert!(parser.is_busy());
        assert_eq!(parser.stale_turns(), [stale("v1", true), stale("v2", true)]);
        assert_eq!(parser.take_interrupts(), ["v1", "v2"]);
        assert!(parser.take_interrupts().is_empty(), "one time each");

        // The late messages of a stale turn give no event, but the events
        // of the session.
        assert_eq!(
            parser.on_notification("item/agentMessage/delta", &delta("v2", "x")),
            Ok(vec![])
        );
        assert_eq!(
            parser.on_notification("error", &error_of("v2", json!("other"))),
            Ok(vec![])
        );
        assert!(matches!(
            parser
                .on_notification("error", &error_of("v1", json!("unauthorized")))
                .unwrap()
                .as_slice(),
            [DriverEvent::Error {
                kind: ErrorKind::LoginNeeded,
                ..
            }]
        ));
        assert!(matches!(
            parser
                .on_notification("thread/tokenUsage/updated", &usage(5, json!(100)))
                .unwrap()
                .as_slice(),
            [DriverEvent::Usage { .. }]
        ));
        // A `turn/start` result that names a stale turn steered it: `Err`.
        assert!(
            parser
                .on_turn_start_result(&input("in-2"), &json!({ "turn": { "id": "v2" } }))
                .is_err()
        );
        assert!(!parser.has_turn());

        // Codex ends `v2`; the interrupt of `v1` failed.
        assert_eq!(
            parser.on_notification(
                "turn/completed",
                &completed("v2", "interrupted", Value::Null)
            ),
            Ok(vec![])
        );
        assert_eq!(parser.stale_turns(), [stale("v1", true)]);
        parser.forget_stale_turn("v1");
        assert!(!parser.is_busy());
        // A late message of a forgotten turn gives no event and no error.
        assert_eq!(
            parser.on_notification("turn/completed", &completed("v1", "completed", Value::Null)),
            Ok(vec![])
        );
        // The next turn works.
        let next = parser
            .on_turn_start_result(&input("in-3"), &json!({ "turn": { "id": "v3" } }))
            .unwrap();
        assert_eq!(
            parser.on_notification("turn/started", &started("v3")),
            Ok(vec![DriverEvent::TurnStarted { turn_id: next }])
        );
    }

    /// Review of #100, P2-2: the Codex ID of a waiting turn, and its
    /// interrupt only after its `turn/started`.
    #[test]
    fn a_waiting_turn_that_ends_by_force_gets_its_interrupt_after_turn_started() {
        let mut parser = counter_parser();
        parser
            .on_turn_start_result(&input("in-1"), &json!({ "turn": { "id": "v1" } }))
            .unwrap();
        assert_eq!(parser.waiting_vendor_turn(), Some("v1"));
        assert_eq!(parser.fail_active_turn().len(), 2);
        assert_eq!(parser.waiting_vendor_turn(), None);
        assert_eq!(parser.stale_turns(), [stale("v1", false)]);
        // Codex refuses `turn/interrupt` before `turn/started`.
        assert!(parser.take_interrupts().is_empty());
        assert_eq!(
            parser.on_notification("turn/started", &started("v1")),
            Ok(vec![])
        );
        assert_eq!(parser.take_interrupts(), ["v1"]);
        assert_eq!(
            parser.on_notification(
                "turn/completed",
                &completed("v1", "interrupted", Value::Null)
            ),
            Ok(vec![])
        );
        assert!(!parser.is_busy());
    }

    #[test]
    fn forget_stale_turns_frees_the_thread_and_the_stale_list_has_a_limit() {
        let mut parser = running();
        parser.fail_active_turn();
        parser.forget_stale_turns();
        assert!(!parser.is_busy());
        assert!(
            parser
                .on_turn_start_result(&input("in-2"), &json!({ "turn": { "id": "v1" } }))
                .is_err(),
            "a forgotten stale turn counts as ended"
        );

        let mut parser = counter_parser();
        for n in 0..=MAX_STALE_TURNS {
            parser
                .on_turn_start_result(&input("in"), &json!({ "turn": { "id": format!("w{n}") } }))
                .unwrap();
            parser.fail_active_turn();
        }
        let stale = parser.stale_turns();
        assert_eq!(stale.len(), MAX_STALE_TURNS);
        assert_eq!(stale[0].vendor, "w1", "the oldest is forgotten");
    }

    /// A kept turn that is the waiting turn ends first: its turn starts and
    /// ends with the true status and its inputs. A third turn blocks.
    #[test]
    fn a_kept_waiting_turn_that_ends_first_gives_its_status_and_a_third_turn_blocks() {
        let mut parser = counter_parser();
        parser
            .on_notification("turn/started", &started("v1"))
            .unwrap();
        let waiting = parser
            .on_turn_start_result(&input("in-1"), &json!({ "turn": { "id": "v2" } }))
            .unwrap();
        parser
            .on_notification("turn/started", &started("v2"))
            .unwrap();
        assert_eq!(
            parser.on_notification("turn/completed", &completed("v2", "completed", Value::Null)),
            Ok(vec![
                DriverEvent::TurnStarted {
                    turn_id: waiting.clone()
                },
                DriverEvent::TurnCompleted {
                    turn_id: waiting,
                    stop: StopReason::Completed,
                    inputs: vec![input("in-1")],
                },
            ])
        );
        assert_eq!(parser.active_vendor_turn(), Some("v1"));

        // A third turn while the active turn and a kept turn run.
        let mut parser = running();
        parser
            .on_notification("turn/started", &started("v2"))
            .unwrap();
        assert!(
            parser
                .on_notification("turn/started", &started("v3"))
                .is_err()
        );
        assert!(parser.is_blocked());
        assert_eq!(parser.fail_active_turn(), [failed("turn-1", &["in-1"])]);
        assert_eq!(
            parser.stale_turns(),
            [stale("v3", true), stale("v1", true), stale("v2", true)]
        );
    }

    /// Review of #158, P3-6: four more rules of the stale and kept turns.
    #[test]
    fn the_rules_of_ended_kept_and_evicted_turns_hold() {
        // An `Error` of kind `Other` of a turn that ended in the normal way
        // gives no event; `LoginNeeded` still does.
        let mut parser = running();
        parser
            .on_notification("turn/completed", &completed("v1", "completed", Value::Null))
            .unwrap();
        assert_eq!(
            parser.on_notification("error", &error_of("v1", json!("other"))),
            Ok(vec![])
        );
        assert_eq!(
            parser
                .on_notification("error", &error_of("v1", json!("unauthorized")))
                .unwrap()
                .len(),
            1
        );

        // A kept waiting turn that ended first counts as ended.
        let mut parser = counter_parser();
        parser
            .on_notification("turn/started", &started("v1"))
            .unwrap();
        parser
            .on_turn_start_result(&input("in-1"), &json!({ "turn": { "id": "v2" } }))
            .unwrap();
        // A repeated `turn/started` of the kept turn is no third turn.
        for _ in 0..2 {
            assert_eq!(
                parser.on_notification("turn/started", &started("v2")),
                Ok(vec![])
            );
            assert!(!parser.is_blocked());
        }
        assert_eq!(
            parser
                .on_notification("turn/completed", &completed("v2", "completed", Value::Null))
                .unwrap()
                .len(),
            2
        );
        assert_eq!(
            parser.on_notification("turn/completed", &completed("v2", "completed", Value::Null)),
            Ok(vec![])
        );
        assert!(
            parser
                .on_turn_start_result(&input("in-2"), &json!({ "turn": { "id": "v2" } }))
                .is_err()
        );

        // A stale turn that the limit removes counts as ended.
        let mut parser = counter_parser();
        for n in 0..=MAX_STALE_TURNS {
            parser
                .on_turn_start_result(&input("in"), &json!({ "turn": { "id": format!("w{n}") } }))
                .unwrap();
            parser.fail_active_turn();
        }
        assert!(
            parser
                .on_turn_start_result(&input("in"), &json!({ "turn": { "id": "w0" } }))
                .is_err()
        );
    }

    /// Review of #100, P2-4: the memory of a turn that ended in the normal
    /// way, and its limit.
    #[test]
    fn a_turn_that_ended_normally_is_remembered() {
        let mut parser = running();
        parser
            .on_notification("turn/completed", &completed("v1", "completed", Value::Null))
            .unwrap();
        assert!(
            parser
                .on_turn_start_result(&input("in-2"), &json!({ "turn": { "id": "v1" } }))
                .is_err()
        );
        assert_eq!(
            parser.on_notification("turn/completed", &completed("v1", "completed", Value::Null)),
            Ok(vec![])
        );
        assert_eq!(
            parser.on_notification("item/agentMessage/delta", &delta("v1", "late")),
            Ok(vec![])
        );
        assert!(!parser.is_busy());

        // More than one ended turn is remembered (fails with a limit of 1).
        let mut parser = counter_parser();
        for vendor in ["a", "b"] {
            parser
                .on_turn_start_result(&input("in"), &json!({ "turn": { "id": vendor } }))
                .unwrap();
            parser
                .on_notification("turn/started", &started(vendor))
                .unwrap();
            parser
                .on_notification(
                    "turn/completed",
                    &completed(vendor, "completed", Value::Null),
                )
                .unwrap();
        }
        assert!(
            parser
                .on_turn_start_result(&input("in"), &json!({ "turn": { "id": "a" } }))
                .is_err()
        );

        // The limit: the oldest of more than `MAX_ENDED_TURNS` is forgotten.
        let mut parser = counter_parser();
        for n in 0..=MAX_ENDED_TURNS {
            let vendor = format!("e{n}");
            parser
                .on_turn_start_result(&input("in"), &json!({ "turn": { "id": vendor } }))
                .unwrap();
            parser
                .on_notification("turn/started", &started(&vendor))
                .unwrap();
            parser
                .on_notification(
                    "turn/completed",
                    &completed(&vendor, "completed", Value::Null),
                )
                .unwrap();
        }
        assert!(
            parser
                .on_turn_start_result(&input("in"), &json!({ "turn": { "id": "e1" } }))
                .is_err()
        );
        assert!(
            parser
                .on_turn_start_result(&input("in"), &json!({ "turn": { "id": "e0" } }))
                .is_ok()
        );
    }

    #[test]
    fn has_turn_covers_the_wait_between_the_turn_start_result_and_turn_started() {
        let mut parser = counter_parser();
        assert!(!parser.has_turn());
        assert_eq!(parser.waiting_turn(), None);
        parser
            .on_turn_start_result(&input("in-1"), &json!({ "turn": { "id": "v1" } }))
            .unwrap();
        assert!(parser.has_turn());
        assert_eq!(parser.active_turn(), None);
        assert_eq!(parser.waiting_turn(), Some(&turn("turn-1")));
        parser
            .on_notification("turn/started", &started("v1"))
            .unwrap();
        assert!(parser.has_turn());
        assert_eq!(parser.waiting_turn(), None);
        assert_eq!(parser.active_turn(), Some(&turn("turn-1")));
        parser
            .on_notification("turn/completed", &completed("v1", "completed", Value::Null))
            .unwrap();
        assert!(!parser.has_turn());
    }

    /// Issue #200: only a turn that Codex started alone (no input) counts as
    /// such a turn. Also when it started while a turn of `prompt` ran.
    #[test]
    fn active_turn_has_no_input_only_for_a_turn_that_codex_started_alone() {
        let mut parser = counter_parser();
        assert!(!parser.active_turn_has_no_input());
        parser
            .on_turn_start_result(&input("in-1"), &json!({ "turn": { "id": "v1" } }))
            .unwrap();
        parser
            .on_notification("turn/started", &started("v1"))
            .unwrap();
        assert!(!parser.active_turn_has_no_input());
        parser
            .on_notification("turn/started", &started("alone"))
            .unwrap();
        let events = parser
            .on_notification("turn/completed", &completed("v1", "completed", Value::Null))
            .unwrap();
        assert_eq!(
            events.last(),
            Some(&DriverEvent::TurnStarted {
                turn_id: turn("turn-2")
            })
        );
        assert!(parser.active_turn_has_no_input());
        parser
            .on_notification(
                "turn/completed",
                &completed("alone", "completed", Value::Null),
            )
            .unwrap();
        assert!(!parser.active_turn_has_no_input());
    }

    #[test]
    fn fail_active_turn_ends_the_waiting_turn_with_a_start_and_no_turn_with_no_event() {
        let mut parser = counter_parser();
        assert_eq!(parser.fail_active_turn(), []);
        parser
            .on_turn_start_result(&input("in-1"), &json!({ "turn": { "id": "v1" } }))
            .unwrap();
        parser
            .on_turn_start_result(&input("in-2"), &json!({ "turn": { "id": "v1" } }))
            .unwrap();
        assert_eq!(
            parser.fail_active_turn(),
            [
                DriverEvent::TurnStarted {
                    turn_id: turn("turn-1")
                },
                failed("turn-1", &["in-1", "in-2"]),
            ]
        );
        assert!(!parser.has_turn());
        // The turn/started of the ended turn comes late: no event.
        assert_eq!(
            parser.on_notification("turn/started", &started("v1")),
            Ok(vec![])
        );
        assert!(!parser.has_turn());
    }

    #[test]
    fn fail_active_turn_ends_a_compaction_and_keeps_a_late_tool_result() {
        let mut parser = running();
        parser
            .on_notification("item/started", &command_item("v1", "c1", json!({})))
            .unwrap();
        parser
            .on_notification(
                "item/started",
                &json!({ "turnId": "v1",
                "item": { "type": "contextCompaction", "id": "k" } }),
            )
            .unwrap();
        assert_eq!(parser.fail_active_turn(), [failed("turn-1", &["in-1"])]);
        assert_eq!(
            parser
                .on_notification("thread/tokenUsage/updated", &usage(9, Value::Null))
                .unwrap()
                .len(),
            1
        );
        let done = command_item("v1", "c1", json!({ "status": "failed", "exitCode": 143 }));
        assert_eq!(
            parser.on_notification("item/completed", &done),
            Ok(vec![DriverEvent::ToolResult {
                id: "c1".into(),
                ok: false,
                summary: "exit code 143".into(),
            }])
        );
    }

    #[test]
    fn a_compaction_item_of_a_turn_that_is_not_active_holds_back_no_usage() {
        let mut parser = counter_parser();
        let item = json!({ "turnId": "v0", "item": { "type": "contextCompaction", "id": "k" } });
        assert_eq!(parser.on_notification("item/started", &item), Ok(vec![]));
        assert_eq!(
            parser
                .on_notification("thread/tokenUsage/updated", &usage(9, Value::Null))
                .unwrap()
                .len(),
            1
        );
        let mut parser = running();
        assert_eq!(parser.on_notification("item/started", &item), Ok(vec![]));
        assert_eq!(
            parser
                .on_notification("thread/tokenUsage/updated", &usage(9, Value::Null))
                .unwrap()
                .len(),
            1
        );
    }

    #[test]
    fn unauthorized_is_login_needed_when_it_is_final() {
        for info in [
            json!("unauthorized"),
            json!({ "unauthorized": {} }),
            json!({ "unauthorized": null }),
        ] {
            let mut parser = running();
            let params = |retry: bool| {
                json!({ "turnId": "v1", "willRetry": retry,
                "error": { "message": "login refused", "codexErrorInfo": info } })
            };
            let kinds: Vec<ErrorKind> = [true, false]
                .into_iter()
                .flat_map(|retry| parser.on_notification("error", &params(retry)).unwrap())
                .map(|event| match event {
                    DriverEvent::Error { kind, .. } => kind,
                    other => panic!("{other:?}"),
                })
                .collect();
            assert_eq!(kinds, [ErrorKind::Other, ErrorKind::LoginNeeded], "{info}");
            // In `turn.error` of a failed turn with no error notification.
            let mut parser = running();
            let events = parser
                .on_notification(
                    "turn/completed",
                    &completed(
                        "v1",
                        "failed",
                        json!({ "message": "m", "codexErrorInfo": info }),
                    ),
                )
                .unwrap();
            assert!(
                matches!(
                    events[0],
                    DriverEvent::Error {
                        kind: ErrorKind::LoginNeeded,
                        ..
                    }
                ),
                "{events:?}"
            );
        }
        for info in [json!("unauthorizedx"), json!({ "other": "unauthorized" })] {
            let mut parser = running();
            let events = parser
                .on_notification(
                    "error",
                    &json!({ "willRetry": false,
                    "error": { "message": "m", "codexErrorInfo": info } }),
                )
                .unwrap();
            assert!(
                matches!(
                    events[0],
                    DriverEvent::Error {
                        kind: ErrorKind::Other,
                        ..
                    }
                ),
                "{info}"
            );
        }
    }

    #[test]
    fn app_server_mcp_denied_gives_the_exact_sequence() {
        assert_summary(
            "app-server-mcp-denied",
            &[
                "started turn-1",
                "usage 14268 Some(258400) in=14229 out=39",
                "call exec-1a5480ac-090c-4120-881e-60918c3f37be mcp__bus__echo",
                "result exec-1a5480ac-090c-4120-881e-60918c3f37be ok=false",
                "usage 14397 Some(258400) in=14364 out=33",
                "text \"MCP tool call requires approval, but approval policy is never\"",
                "usage 14465 Some(258400) in=14449 out=16",
                "completed turn-1 Completed [\"input-5\"]",
            ],
        );
    }

    // Fuzz tests: no input panics or stops the parser.

    static FIXTURE_LINES: LazyLock<Vec<Vec<String>>> = LazyLock::new(|| {
        [
            "app-server-tool",
            "app-server-interrupt",
            "app-server-logged-out",
            "app-server-mcp-approval",
        ]
        .iter()
        .map(|run| stdout_lines(&run_dir(run)))
        .collect()
    });

    const METHODS: &[&str] = &[
        "turn/started",
        "turn/completed",
        "item/agentMessage/delta",
        "item/started",
        "item/completed",
        "thread/tokenUsage/updated",
        "error",
        "thread/status/changed",
        "x/unknown",
    ];

    const KEYS: &[&str] = &[
        "turn",
        "id",
        "status",
        "error",
        "item",
        "type",
        "turnId",
        "delta",
        "tokenUsage",
        "last",
        "totalTokens",
        "inputTokens",
        "outputTokens",
        "modelContextWindow",
        "willRetry",
        "message",
        "codexErrorInfo",
        "httpStatusCode",
        "command",
        "cwd",
        "server",
        "tool",
        "arguments",
        "aggregatedOutput",
        "exitCode",
        "changes",
        "path",
        "result",
        "content",
        "text",
        "isError",
    ];

    const WORDS: &[&str] = &[
        "v1",
        "v2",
        "c1",
        "completed",
        "failed",
        "interrupted",
        "inProgress",
        "commandExecution",
        "fileChange",
        "mcpToolCall",
        "contextCompaction",
        "agentMessage",
        "x",
    ];

    fn arb_json() -> impl Strategy<Value = Value> {
        let leaf = prop_oneof![
            Just(Value::Null),
            any::<bool>().prop_map(Value::Bool),
            any::<i64>().prop_map(|n| json!(n)),
            (0u64..1000).prop_map(|n| json!(n)),
            Just(json!(401)),
            "[a-z/ -]{0,8}".prop_map(Value::String),
            prop::sample::select(WORDS).prop_map(|word| json!(word)),
        ];
        leaf.prop_recursive(5, 48, 6, |inner| {
            prop_oneof![
                prop::collection::vec(inner.clone(), 0..4).prop_map(Value::Array),
                prop::collection::vec((prop::sample::select(KEYS), inner), 0..6).prop_map(
                    |members| {
                        Value::Object(
                            members
                                .into_iter()
                                .map(|(key, value)| (key.to_owned(), value))
                                .collect(),
                        )
                    }
                ),
            ]
        })
    }

    /// Feeds one line to `parser` as `server.rs` does.
    fn feed(parser: &mut ThreadParser, line: &str, events: &mut Vec<DriverEvent>) {
        match parse_line(line) {
            Ok(Incoming::Notification { method, params }) => {
                if let Ok(more) = parser.on_notification(&method, &params) {
                    events.extend(more);
                }
            }
            Ok(Incoming::Response {
                id,
                result: Ok(result),
            }) => {
                let _ = parser.on_turn_start_result(&InputId::from(format!("in-{id}")), &result);
            }
            _ => {}
        }
    }

    /// Each `TurnCompleted` follows the `TurnStarted` of the same turn, and a
    /// turn ends one time.
    fn assert_each_completion_has_a_start(events: &[DriverEvent]) {
        let mut started: HashMap<&TurnId, bool> = HashMap::new();
        for event in events {
            match event {
                DriverEvent::TurnStarted { turn_id } => {
                    assert!(
                        started.insert(turn_id, false).is_none(),
                        "{turn_id} started two times"
                    );
                }
                DriverEvent::TurnCompleted { turn_id, .. } => {
                    let ended = started
                        .get_mut(turn_id)
                        .expect("a completion with no start");
                    assert!(!*ended, "{turn_id} ended two times");
                    *ended = true;
                }
                _ => {}
            }
        }
    }

    #[derive(Debug, Clone)]
    enum Mutation {
        Truncate(usize),
        Delete(usize, usize),
        Replace(usize, u8),
        Insert(usize, String),
    }

    fn arb_mutation() -> impl Strategy<Value = Mutation> {
        prop_oneof![
            any::<usize>().prop_map(Mutation::Truncate),
            (any::<usize>(), 1usize..16).prop_map(|(at, len)| Mutation::Delete(at, len)),
            (any::<usize>(), any::<u8>()).prop_map(|(at, byte)| Mutation::Replace(at, byte)),
            (any::<usize>(), r#"[{}\[\]",:0-9a-z\\]{1,6}"#)
                .prop_map(|(at, text)| Mutation::Insert(at, text)),
        ]
    }

    fn mutate(line: &str, mutation: &Mutation) -> String {
        let mut bytes = line.as_bytes().to_vec();
        let at = |n: usize| {
            if bytes.is_empty() {
                0
            } else {
                n % (bytes.len() + 1)
            }
        };
        match mutation {
            Mutation::Truncate(n) => bytes.truncate(at(*n)),
            Mutation::Delete(n, len) => {
                let start = at(*n);
                let end = (start + len).min(bytes.len());
                bytes.drain(start..end);
            }
            Mutation::Replace(n, byte) => {
                if !bytes.is_empty() {
                    let index = n % bytes.len();
                    bytes[index] = *byte;
                }
            }
            Mutation::Insert(n, text) => {
                let index = at(*n);
                bytes.splice(index..index, text.bytes());
            }
        }
        String::from_utf8_lossy(&bytes).into_owned()
    }

    proptest! {
        #[test]
        fn arbitrary_bytes_never_panic(bytes in prop::collection::vec(any::<u8>(), 0..2048)) {
            let mut parser = running();
            let mut events = Vec::new();
            for line in String::from_utf8_lossy(&bytes).split('\n') {
                feed(&mut parser, line, &mut events);
            }
        }

        #[test]
        fn a_mutated_fixture_line_never_panics_and_the_stream_goes_on(
            run in 0usize..4,
            line in any::<usize>(),
            mutation in arb_mutation(),
        ) {
            let lines = &FIXTURE_LINES[run];
            let target = line % lines.len();
            let mut parser = counter_parser();
            let mut events = Vec::new();
            for (number, text) in lines.iter().enumerate() {
                let text = if number == target { mutate(text, &mutation) } else { text.clone() };
                feed(&mut parser, &text, &mut events);
            }
            assert_each_completion_has_a_start(&events);
            // The lines after the mutated line still parse.
            for text in &lines[target + 1..] {
                prop_assert!(parse_line(text).is_ok());
            }
        }

        #[test]
        fn arbitrary_params_of_known_methods_never_panic_and_keep_the_turn_rules(
            steps in prop::collection::vec((prop::sample::select(METHODS), arb_json()), 0..24),
            results in prop::collection::vec(arb_json(), 0..3),
        ) {
            let mut parser = counter_parser();
            let mut events = Vec::new();
            for (n, result) in results.iter().enumerate() {
                let _ = parser.on_turn_start_result(&InputId::from(format!("in-{n}")), result);
            }
            for (method, params) in &steps {
                if let Ok(more) = parser.on_notification(method, params) {
                    events.extend(more);
                }
            }
            assert_each_completion_has_a_start(&events);
        }
    }

    // Property of issue #95: the driver can always end a turn and gets its
    // inputs.

    /// One step of a thread, as the driver of #67 sees it.
    #[derive(Debug, Clone)]
    enum Step {
        /// `prompt`: the driver sends `turn/start` only when `has_turn()` is
        /// false (the `TurnRunning` guard).
        Prompt,
        /// The `turn/start` result arrives, valid or not.
        Result {
            vendor: usize,
            valid: bool,
        },
        Started {
            vendor: usize,
            valid: bool,
        },
        Completed {
            vendor: usize,
            status: usize,
            with_id: bool,
        },
        Delta {
            vendor: usize,
        },
        Tool {
            vendor: usize,
            item: usize,
            start: bool,
        },
        Compaction {
            vendor: usize,
            start: bool,
        },
        Usage {
            valid: bool,
        },
        Error {
            vendor: usize,
            retry: bool,
        },
        Any(&'static str, Value),
        /// A time limit or a process exit: the driver ends the turn.
        Fail,
    }

    const VENDORS: &[&str] = &["v1", "v2", "v3"];
    const STATUSES: &[&str] = &["completed", "interrupted", "failed", "cancelled", ""];

    fn arb_step() -> impl Strategy<Value = Step> {
        let vendor = 0..VENDORS.len();
        prop_oneof![
            3 => Just(Step::Prompt),
            3 => (vendor.clone(), prop::bool::weighted(0.9))
                .prop_map(|(vendor, valid)| Step::Result { vendor, valid }),
            3 => (vendor.clone(), prop::bool::weighted(0.9))
                .prop_map(|(vendor, valid)| Step::Started { vendor, valid }),
            3 => (vendor.clone(), 0..STATUSES.len(), prop::bool::weighted(0.9))
                .prop_map(|(vendor, status, with_id)| Step::Completed { vendor, status, with_id }),
            2 => vendor.clone().prop_map(|vendor| Step::Delta { vendor }),
            2 => (vendor.clone(), 0usize..3, any::<bool>())
                .prop_map(|(vendor, item, start)| Step::Tool { vendor, item, start }),
            1 => (vendor.clone(), any::<bool>())
                .prop_map(|(vendor, start)| Step::Compaction { vendor, start }),
            1 => any::<bool>().prop_map(|valid| Step::Usage { valid }),
            1 => (vendor, any::<bool>()).prop_map(|(vendor, retry)| Step::Error { vendor, retry }),
            1 => (prop::sample::select(METHODS), arb_json())
                .prop_map(|(method, params)| Step::Any(method, params)),
            1 => Just(Step::Fail),
        ]
    }

    fn notification_of(step: &Step) -> Option<(&'static str, Value)> {
        let vendor = |index: &usize| VENDORS[*index];
        Some(match step {
            Step::Started { vendor: v, valid } => (
                "turn/started",
                if *valid {
                    started(vendor(v))
                } else {
                    json!({ "turn": {} })
                },
            ),
            Step::Completed {
                vendor: v,
                status,
                with_id,
            } => {
                let mut turn = json!({ "status": STATUSES[*status] });
                if STATUSES[*status].is_empty() {
                    turn = json!({});
                }
                if *with_id {
                    turn["id"] = json!(vendor(v));
                }
                ("turn/completed", json!({ "threadId": "t", "turn": turn }))
            }
            Step::Delta { vendor: v } => ("item/agentMessage/delta", delta(vendor(v), "x")),
            Step::Tool {
                vendor: v,
                item,
                start,
            } => (
                if *start {
                    "item/started"
                } else {
                    "item/completed"
                },
                command_item(
                    vendor(v),
                    &format!("c{item}"),
                    json!({ "status": "completed", "exitCode": 0 }),
                ),
            ),
            Step::Compaction { vendor: v, start } => (
                if *start {
                    "item/started"
                } else {
                    "item/completed"
                },
                json!({ "turnId": vendor(v), "item": { "type": "contextCompaction", "id": "k" } }),
            ),
            Step::Usage { valid } => (
                "thread/tokenUsage/updated",
                if *valid {
                    usage(5, json!(100))
                } else {
                    json!({ "tokenUsage": {} })
                },
            ),
            Step::Error { vendor: v, retry } => (
                "error",
                json!({ "turnId": vendor(v), "willRetry": retry,
                    "error": { "message": "m", "codexErrorInfo": "other" } }),
            ),
            Step::Any(method, params) => (method, params.clone()),
            Step::Prompt | Step::Result { .. } | Step::Fail => return None,
        })
    }

    proptest! {
        #![proptest_config(ProptestConfig::with_cases(2048))]

        #[test]
        fn after_any_messages_the_driver_can_end_the_turn_and_gets_its_inputs(
            steps in prop::collection::vec(arb_step(), 0..40),
        ) {
            let mut parser = counter_parser();
            let mut events: Vec<DriverEvent> = Vec::new();
            // The inputs of each turn ID that `on_turn_start_result` returned.
            let mut held: HashMap<TurnId, Vec<InputId>> = HashMap::new();
            let mut prompted: Option<InputId> = None;
            let mut inputs = 0;
            // The turns of the parser that Codex already ended. Codex sends
            // `turn/completed` one time: the end of this test does not send it
            // again, so a turn that a missing block leaves stays stuck.
            let mut codex_ended: HashSet<&str> = HashSet::new();
            for step in &steps {
                if let Step::Completed { vendor, with_id, .. } = step {
                    let vendor = VENDORS[*vendor];
                    for ours in [parser.active_vendor_turn(), parser.waiting_vendor_turn()]
                        .into_iter()
                        .flatten()
                    {
                        // With no ID, it is the end of the turn that runs.
                        if (!*with_id || ours == vendor)
                            && let Some(known) = VENDORS.iter().find(|known| **known == ours)
                        {
                            codex_ended.insert(known);
                        }
                    }
                }
                match step {
                    Step::Prompt => {
                        if !parser.has_turn() && prompted.is_none() {
                            // Rule 1: only stale turns remain. The wait ends
                            // at its time limit in this model.
                            if parser.is_busy() {
                                parser.forget_stale_turns();
                            }
                            prop_assert!(!parser.is_busy());
                            inputs += 1;
                            prompted = Some(InputId::from(format!("in-{inputs}")));
                        }
                    }
                    Step::Result { vendor, valid } => {
                        if let Some(input) = prompted.take() {
                            let result = if *valid {
                                json!({ "turn": { "id": VENDORS[*vendor] } })
                            } else {
                                json!({ "turn": {} })
                            };
                            // An `Err` fails the `prompt` call: the supervisor
                            // gets the input back from that error.
                            if let Ok(turn_id) = parser.on_turn_start_result(&input, &result) {
                                held.entry(turn_id).or_default().push(input);
                            }
                        }
                    }
                    Step::Fail => events.extend(parser.fail_active_turn()),
                    _ => {
                        let Some((method, params)) = notification_of(step) else { continue };
                        match parser.on_notification(method, &params) {
                            Ok(more) => events.extend(more),
                            // Rule 2 of `ThreadParser`.
                            Err(_) if parser.is_blocked() => events.extend(parser.fail_active_turn()),
                            Err(_) => {}
                        }
                    }
                }
                // Rule 3: each other interrupt fails, so both paths run.
                for (n, vendor) in parser.take_interrupts().into_iter().enumerate() {
                    if n % 2 == 1 {
                        parser.forget_stale_turn(&vendor);
                    }
                }
            }
            prop_assert!(!parser.is_blocked());
            // No forced end: Codex ends what is left in the normal way.
            for _ in 0..4 {
                if let Some(vendor) = parser.active_vendor_turn().map(str::to_owned) {
                    if codex_ended.contains(vendor.as_str()) {
                        break;
                    }
                    let done = parser
                        .on_notification("turn/completed", &completed(&vendor, "completed", Value::Null));
                    prop_assert!(done.is_ok(), "{done:?}");
                    events.extend(done.unwrap_or_default());
                } else if let Some(vendor) = parser.waiting_vendor_turn().map(str::to_owned) {
                    if codex_ended.contains(vendor.as_str()) {
                        break;
                    }
                    for (method, params) in [
                        ("turn/started", started(&vendor)),
                        ("turn/completed", completed(&vendor, "completed", Value::Null)),
                    ] {
                        let more = parser.on_notification(method, &params);
                        prop_assert!(more.is_ok(), "{more:?}");
                        events.extend(more.unwrap_or_default());
                    }
                } else {
                    break;
                }
            }
            prop_assert!(!parser.has_turn());
            prop_assert!(!parser.is_blocked());
            prop_assert_eq!(parser.active_turn(), None);
            prop_assert_eq!(parser.waiting_turn(), None);
            // Rule 1 at its time limit, then one new turn with valid
            // messages ends with its input.
            parser.forget_stale_turns();
            prop_assert!(!parser.is_busy());
            let new_input = InputId::from("in-new");
            let new_turn = parser.on_turn_start_result(&new_input, &json!({ "turn": { "id": "vz" } }));
            prop_assert!(new_turn.is_ok(), "{new_turn:?}");
            let new_turn = new_turn.unwrap_or_else(|_| turn("none"));
            held.insert(new_turn.clone(), vec![new_input.clone()]);
            let mut new_events = Vec::new();
            for (method, params) in [
                ("turn/started", started("vz")),
                ("item/agentMessage/delta", delta("vz", "y")),
                ("turn/completed", completed("vz", "completed", Value::Null)),
            ] {
                let more = parser.on_notification(method, &params);
                prop_assert!(more.is_ok(), "{more:?}");
                new_events.extend(more.unwrap_or_default());
            }
            prop_assert_eq!(
                new_events,
                vec![
                    DriverEvent::TurnStarted { turn_id: new_turn.clone() },
                    DriverEvent::TextDelta { text: "y".into() },
                    DriverEvent::TurnCompleted {
                        turn_id: new_turn.clone(),
                        stop: StopReason::Completed,
                        inputs: vec![new_input],
                    },
                ]
            );
            events.push(DriverEvent::TurnStarted { turn_id: new_turn.clone() });
            events.push(DriverEvent::TurnCompleted {
                turn_id: new_turn,
                stop: StopReason::Completed,
                inputs: vec![InputId::from("in-new")],
            });
            assert_each_completion_has_a_start(&events);
            // Each turn that a result named ends one time, with its inputs.
            let mut ended: HashMap<&TurnId, Vec<InputId>> = HashMap::new();
            for event in &events {
                if let DriverEvent::TurnCompleted { turn_id, inputs, .. } = event {
                    prop_assert!(ended.insert(turn_id, inputs.clone()).is_none());
                }
            }
            for (turn_id, mut expected) in held {
                let mut got = ended.get(&turn_id).cloned().unwrap_or_else(|| {
                    panic!("{turn_id} has inputs and never ended: {events:?}")
                });
                expected.sort_by(|a, b| a.as_str().cmp(b.as_str()));
                got.sort_by(|a, b| a.as_str().cmp(b.as_str()));
                prop_assert_eq!(got, expected);
            }
            // A turn with no result ended with no input.
            for (turn_id, inputs) in &ended {
                if inputs.is_empty() {
                    continue;
                }
                prop_assert!(inputs.iter().all(|input| input.as_str().starts_with("in-")), "{turn_id}");
            }
        }
    }
}
